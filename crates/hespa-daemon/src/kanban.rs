//! Multi-Agent Kanban Board dispatcher: dependency promotion (`Todo -> Ready`),
//! workspace/worktree provisioning, bot routing, goal attachment, and retry/block transitions.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::Duration;

use hespa_proto::{
    DEFAULT_GOAL_MAX_TURNS, GoalContract, KanbanComment, KanbanStatus, KanbanTask,
    KanbanWorkspaceMode,
};
use serde_json::Value;
use tokio::process::Command;
use tokio::time::timeout;
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::manager::{DaemonBroadcast, ManagerError, SessionManager};
use crate::manifest::RepoManifest;

const KANBAN_DISPATCH_SECS: u64 = 15;
const GH_CI_CHECK_TIMEOUT: Duration = Duration::from_secs(20);

/// Spawns the background 15-second Kanban promotion & dispatch worker.
pub fn spawn_kanban_dispatcher(weak_mgr: Weak<SessionManager>) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(KANBAN_DISPATCH_SECS));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            let Some(mgr) = weak_mgr.upgrade() else {
                break;
            };
            if let Err(err) = dispatch_ready_tasks(&mgr, None).await {
                warn!(error = %err, "background kanban dispatcher failed");
            }
        }
    });
}

/// Why a card whose agent stopped without moving it is blocked.
pub(crate) const KANBAN_IDLE_TURN_REASON: &str = "the agent ended its turn without completing, handing off or blocking the task; reply to continue or move the card";

/// Why a card in review shows up in Needs You after its reviewer finished.
pub(crate) const KANBAN_NO_VERDICT_REASON: &str =
    "The reviewer finished without recording a verdict; approve or request changes yourself.";

/// Why an untrusted card approved by its reviewer waits for the operator.
pub(crate) const KANBAN_UNTRUSTED_APPROVED_REASON: &str = "The reviewer approved this task; it came from untrusted input, so it ships only after you approve it.";

/// Title prefix of a reviewer's thread (`review: <task title>`).
pub(crate) const REVIEW_THREAD_PREFIX: &str = "review: ";

/// Promotes `Todo -> Ready` tasks whose `parent_ids` are all `Done`, then claims
/// and launches all ready tasks that have an idle assigned bot.
/// Returns all tasks whose state changed (promoted or dispatched).
pub async fn dispatch_ready_tasks(
    mgr: &Arc<SessionManager>,
    board: Option<&str>,
) -> Result<Vec<KanbanTask>, ManagerError> {
    // Serialize Kanban dispatch cycles to prevent concurrent double-dispatch races.
    let _dispatch_guard = mgr.kanban_dispatch_lock.lock().await;
    let mut changed: Vec<KanbanTask> = Vec::new();

    // 1. Promote Todo -> Ready when all parent_ids are Done.
    let promoted = mgr.promote_ready_kanban(board)?;
    changed.extend(promoted);

    // 2. Track per-bot running counts so isolated Worktree tasks run truly in parallel
    //    (up to repo `.hespa.toml` `max_concurrency`, default 3), while shared `BotCwd`
    //    tasks remain serialized per bot to avoid clobbering the same directory.
    let all_tasks = mgr.list_kanban(board)?;
    let mut running_total_by_bot: HashMap<Uuid, usize> = HashMap::new();
    let mut busy_cwd_bots: HashSet<Uuid> = HashSet::new();
    for t in all_tasks
        .iter()
        .filter(|t| t.status == KanbanStatus::Running)
    {
        if let Some(bid) = t.assignee_bot_id {
            *running_total_by_bot.entry(bid).or_insert(0) += 1;
            if matches!(t.workspace_mode, KanbanWorkspaceMode::BotCwd) {
                busy_cwd_bots.insert(bid);
            }
        }
    }

    let ready_tasks: Vec<KanbanTask> = all_tasks
        .into_iter()
        .filter(|t| t.status == KanbanStatus::Ready && t.assignee_bot_id.is_some())
        .collect();

    for task in ready_tasks {
        let Some(bot_id) = task.assignee_bot_id else {
            continue;
        };
        let max_conc = mgr
            .get_bot(bot_id)
            .map(|b| RepoManifest::load(Path::new(&b.workspace_path)).effective_concurrency())
            .unwrap_or(crate::manifest::DEFAULT_WORKTREE_CONCURRENCY);
        let running_count = running_total_by_bot.get(&bot_id).copied().unwrap_or(0);
        if matches!(task.workspace_mode, KanbanWorkspaceMode::BotCwd)
            && busy_cwd_bots.contains(&bot_id)
        {
            debug!(task_id = %task.id, %bot_id, "skipping BotCwd kanban task; bot already running in main workspace");
            continue;
        }
        if running_count >= max_conc {
            debug!(task_id = %task.id, %bot_id, running_count, max_conc, "skipping ready kanban task; concurrency limit reached");
            continue;
        }

        match launch_kanban_task(mgr, &task, bot_id).await {
            Ok(updated) => {
                *running_total_by_bot.entry(bot_id).or_insert(0) += 1;
                if matches!(task.workspace_mode, KanbanWorkspaceMode::BotCwd) {
                    busy_cwd_bots.insert(bot_id);
                }
                changed.push(updated);
            }
            Err(err) => {
                warn!(task_id = %task.id, title = %task.title, error = %err, "failed launching kanban task");
                let err_msg = err.to_string();
                let next_retries = task.retries.saturating_add(1);
                let next_status = if next_retries >= task.max_retries {
                    KanbanStatus::Blocked
                } else {
                    KanbanStatus::Ready
                };
                if let Ok(updated) = mgr.set_kanban_runtime_state(
                    task.id,
                    next_status,
                    task.session_id,
                    task.worktree_path.as_deref(),
                    &task.artifacts,
                    next_retries,
                    Some(&err_msg),
                ) {
                    let _ = mgr.add_kanban_comment(
                        task.id,
                        "daemon",
                        &format!(
                            "Dispatch attempt {next_retries}/{} failed: {err_msg}",
                            task.max_retries
                        ),
                    );
                    changed.push(updated);
                }
            }
        }
    }

    Ok(changed)
}

/// The session and worktree of an earlier attempt of a worktree task, when they still
/// exist and belong to the same bot: a retry or re-dispatch continues there instead of
/// starting over in a fresh worktree (which lost the earlier work and leaked worktrees).
async fn reusable_task_session(
    mgr: &Arc<SessionManager>,
    task: &KanbanTask,
    bot_id: Uuid,
) -> Option<hespa_proto::Session> {
    if !matches!(task.workspace_mode, KanbanWorkspaceMode::Worktree) {
        return None;
    }
    let session_id = task.session_id?;
    let worktree = task.worktree_path.as_deref().filter(|p| !p.is_empty())?;
    let session = mgr.store.get_session(session_id).ok()?;
    if session.bot_id != bot_id || session.worktree_path.as_deref() != Some(worktree) {
        return None;
    }
    if !crate::worktree::is_git_repo(Path::new(worktree)).await {
        return None;
    }
    if session.archived {
        return mgr.archive_session(session_id, false).ok();
    }
    Some(session)
}

async fn launch_kanban_task(
    mgr: &Arc<SessionManager>,
    task: &KanbanTask,
    bot_id: Uuid,
) -> Result<KanbanTask, ManagerError> {
    let bot = mgr.get_bot(bot_id)?;
    let thread_title = format!("kanban: {}", task.title);
    let is_untrusted = task_is_untrusted(mgr, task).await;

    // Resolve session + workspace according to KanbanWorkspaceMode.
    let mut created_worktree: Option<(PathBuf, PathBuf)> = None;
    let mut stack = crate::dag::StackStart::default();
    let reused = reusable_task_session(mgr, task, bot_id).await;
    let continues_attempt = reused.is_some();
    let session = if let Some(existing) = reused {
        existing
    } else {
        match &task.workspace_mode {
            KanbanWorkspaceMode::BotCwd => mgr.create_thread(bot_id, &thread_title)?,
            KanbanWorkspaceMode::Worktree => {
                let repo_dir = PathBuf::from(&bot.workspace_path);
                let thread_id = Uuid::new_v4();
                let exec = mgr.shell_exec_for_bot(bot_id).await?;
                let wt_env = mgr.worktree_env(&crate::worktree::thread_worktree_path(
                    &repo_dir,
                    thread_id,
                    &task.title,
                ));
                // DAG children start on their unmerged parents' branches (stacked).
                stack = mgr.task_stack_start(task, &repo_dir).await;
                let wt_path = crate::worktree::create_thread_worktree_at(
                    &repo_dir,
                    thread_id,
                    &task.title,
                    &exec,
                    is_untrusted,
                    &wt_env,
                    stack.start_ref.as_deref(),
                )
                .await
                .map_err(ManagerError::Worktree)?;
                created_worktree = Some((repo_dir, wt_path.clone()));
                let wt_str = wt_path.to_string_lossy().into_owned();
                match mgr.create_thread_with_id_and_worktree(
                    thread_id,
                    bot_id,
                    &thread_title,
                    Some(&wt_str),
                ) {
                    Ok(s) => s,
                    Err(err) => {
                        if let Some((repo, wt)) = created_worktree.take() {
                            let _ = crate::worktree::discard_worktree(&repo, &wt).await;
                        }
                        return Err(err);
                    }
                }
            }
            KanbanWorkspaceMode::Dir { path } => {
                let trimmed = path.trim();
                if trimmed.is_empty() {
                    mgr.create_thread(bot_id, &thread_title)?
                } else {
                    mgr.create_thread_with_id_and_worktree(
                        Uuid::new_v4(),
                        bot_id,
                        &thread_title,
                        Some(trimmed),
                    )?
                }
            }
        }
    };

    let running_task = match mgr.set_kanban_runtime_state(
        task.id,
        KanbanStatus::Running,
        Some(session.id),
        session.worktree_path.as_deref(),
        &task.artifacts,
        task.retries,
        None,
    ) {
        Ok(t) => t,
        Err(err) => {
            if let Some((repo, wt)) = created_worktree.take() {
                let _ = crate::worktree::discard_worktree(&repo, &wt).await;
            }
            return Err(err);
        }
    };

    let stack_note = match created_worktree.as_ref() {
        Some((_, wt)) => {
            mgr.prepare_stacked_worktree(task, wt, &stack)
                .await
                .prompt_note
        }
        None => None,
    };
    let running_task = mgr.store.get_kanban_task(task.id).unwrap_or(running_task);
    let comments = mgr.list_kanban_comments(task.id).unwrap_or_default();
    let mut prompt = build_kanban_prompt(&running_task, &comments);
    if continues_attempt {
        prompt.push_str(
            "\nThis is a new attempt in the same worktree: your earlier changes are still there. \
             Check `git status` / `git diff` first and continue from that state instead of starting over.\n",
        );
    }
    if let Some(note) = stack_note {
        prompt.push_str(&note);
    }

    let manifest = RepoManifest::load(Path::new(&bot.workspace_path));
    if !manifest.playbooks.is_empty() {
        prompt.push_str(&format!(
            "\nDomain playbooks available for this repo via MCP `playbook_search`: {}\n",
            manifest.playbooks.join(", ")
        ));
    }
    if let Some(preview_hint) = manifest.preview_hint() {
        prompt.push_str(&format!("\n{preview_hint}\n"));
    }
    if let Some((repo, wt)) = created_worktree.as_ref()
        && let Some(notice) = mgr
            .start_worktree_preview(bot_id, repo, wt, is_untrusted)
            .await
    {
        let _ = mgr.record_system_notice(session.id, bot_id, notice);
    }
    let repo_gates = manifest.repo_gates();
    if task.goal_mode || task.quality_gate_cmd.is_some() {
        // The task's own gate and the repository gates (`.hespa.toml` `default_gates` +
        // `[[gates]]`) combine; the repository gates are stored as staged gates and always
        // count as agent-authored (the manifest lives in the agent-writable workspace).
        let gates: Vec<String> = task
            .quality_gate_cmd
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|cmd| vec![cmd.to_owned()])
            .unwrap_or_default();
        // Unknown provenance counts as agent-authored (fail closed).
        let gates_from_agent = mgr.store.kanban_gate_from_agent(task.id).unwrap_or(true);
        if task.goal_mode || !gates.is_empty() {
            // Persist goal without double-dispatching, then dispatch the full Kanban prompt.
            match mgr.attach_goal_record(
                session.id,
                task.title.clone(),
                GoalContract::default(),
                Vec::new(),
                gates,
                DEFAULT_GOAL_MAX_TURNS,
                gates_from_agent,
            ) {
                Ok(mut goal) => {
                    if !repo_gates.is_empty() {
                        goal.staged_gates = repo_gates;
                        if let Ok(saved) = mgr.store.update_session_goal(&goal) {
                            goal = saved;
                        }
                    }
                    let all = goal.all_gates();
                    if !all.is_empty() {
                        prompt.push_str(
                            "\nShell quality gates (all must exit 0 before the task completes):\n",
                        );
                        for gate in &all {
                            let stage = if gate.stage == hespa_proto::GateStage::Final {
                                " — final: runs when you declare completion"
                            } else {
                                ""
                            };
                            prompt.push_str(&format!("  - `{}`{stage}\n", gate.cmd));
                        }
                    }
                    mgr.broadcast(DaemonBroadcast::GoalUpdated(session.id, Some(goal)));
                }
                Err(err) => {
                    if let Some((repo, wt)) = created_worktree.take() {
                        let _ = crate::worktree::discard_worktree(&repo, &wt).await;
                    }
                    return Err(err);
                }
            }
        }
    }

    let dispatch_res = if is_untrusted {
        mgr.dispatch_untrusted_internal_turn(session.id, prompt)
            .await
    } else {
        mgr.dispatch_internal_turn(session.id, prompt).await
    };
    if let Err(err) = dispatch_res {
        if let Some((repo, wt)) = created_worktree.take() {
            let _ = crate::worktree::discard_worktree(&repo, &wt).await;
        }
        return Err(err);
    }
    mgr.record_audit(
        Some(bot_id),
        Some(session.id),
        "kanban_dispatch",
        &format!("dispatched kanban task `{}` ({})", task.title, task.id),
    );
    info!(task_id = %task.id, session_id = %session.id, bot = %bot.name, "dispatched kanban task");
    Ok(running_task)
}

/// Dispatches an automated cross-engine code review on `reviewer_bot_id` (e.g. Codex reviewing
/// Claude Code's worktree diff) after quality gates pass.
pub async fn dispatch_cross_engine_review(
    mgr: &Arc<SessionManager>,
    task: &KanbanTask,
    reviewer_bot_id: Uuid,
) -> Result<Uuid, ManagerError> {
    let reviewer = mgr.get_bot(reviewer_bot_id)?;
    let assignee_repo = task
        .assignee_bot_id
        .and_then(|aid| mgr.get_bot(aid).ok())
        .map(|b| PathBuf::from(b.workspace_path));
    let diff_text = if let Some(ref wt) = task.worktree_path {
        crate::worktree::full_diff_against_base(assignee_repo.as_deref(), Path::new(wt))
            .await
            .unwrap_or_else(|e| format!("(could not read worktree diff: {e})"))
    } else if let Some(ref repo) = assignee_repo {
        crate::worktree::full_diff_against_base(Some(repo), repo)
            .await
            .unwrap_or_else(|e| format!("(could not read workspace diff: {e})"))
    } else {
        "(no diff available)".to_owned()
    };

    let review_title = format!("{REVIEW_THREAD_PREFIX}{}", task.title);
    let session = match task.worktree_path.as_deref() {
        Some(wt) if !wt.is_empty() => mgr.create_thread_with_id_and_worktree(
            Uuid::new_v4(),
            reviewer_bot_id,
            &review_title,
            Some(wt),
        )?,
        _ => mgr.create_thread(reviewer_bot_id, &review_title)?,
    };

    // Reviewing an untrusted task means reading attacker-influenced text (issue body,
    // diff), so the reviewer session is tainted too and cannot complete the task or
    // message other bots; a human operator finalizes it from the board.
    let untrusted_task = task_is_untrusted(mgr, task).await;
    if untrusted_task {
        mgr.taint_session(session.id, crate::manager::TaintSource::GitHub)
            .await;
    }
    let verdict_instructions = if untrusted_task {
        format!(
            "This task originates from untrusted external input, so `kanban_complete` and `bot_message` are unavailable to you.\n\
             - Record your verdict with `kanban_review_verdict` on task `{}`: `approve` (a human operator still finalizes this task) or `changes` with exact file/line findings that MUST be fixed.",
            task.id
        )
    } else {
        format!(
            "Record your verdict with the `kanban_review_verdict` tool on task `{}`:\n\
             - `verdict: \"approve\"` (with a short `summary`) if the change is solid and ready to ship;\n\
             - `verdict: \"changes\"` with `findings` (one exact file/line finding per entry) if anything MUST be fixed. The findings go straight back to the coder, who fixes them and returns the task for re-review.",
            task.id
        )
    };
    let previous_round = if task.ship.review_rounds > 0 {
        let comments = mgr.list_kanban_comments(task.id).unwrap_or_default();
        let last = comments
            .iter()
            .rev()
            .find(|c| c.body.starts_with("Changes requested"))
            .map(|c| c.body.clone())
            .unwrap_or_default();
        format!(
            "This is re-review round {}: first verify that the previous findings were fixed.\n{last}\n\n",
            task.ship.review_rounds + 1
        )
    } else {
        String::new()
    };

    let open_flags = task.ship.open_integrity_flags();
    let integrity = if open_flags.is_empty() {
        String::new()
    } else {
        format!(
            "Gate-integrity check flagged this diff (an operator must accept these before it ships, whatever your verdict):\n{}\nRequest changes if these weaken the tests or gates without a good reason.\n\n",
            open_flags
                .iter()
                .map(|f| format!("- {f}"))
                .collect::<Vec<_>>()
                .join("\n")
        )
    };
    let previous_round = format!("{integrity}{previous_round}");
    let prompt = format!(
        "[Automated Cross-Engine Code Review — Kanban Task `{}` ({})]\n\
         You are acting as an independent code reviewer ({}).\n\
         Task description:\n{}\n\n\
         Worktree / workspace diff:\n```diff\n{}\n```\n\n\
         {}Inspect the diff rigorously for real bugs, logic regressions, missing edge cases, security flaws, or broken abstractions.\n\
         {}",
        task.title,
        task.id,
        reviewer.engine.display_name(),
        if task.body.trim().is_empty() {
            "(none)"
        } else {
            task.body.trim()
        },
        diff_text,
        previous_round,
        verdict_instructions,
    );

    mgr.dispatch_internal_turn(session.id, prompt).await?;
    mgr.record_audit(
        Some(reviewer_bot_id),
        Some(session.id),
        "kanban_cross_review",
        &format!(
            "dispatched cross-engine review on `{}` for task `{}`",
            reviewer.name, task.title
        ),
    );
    Ok(session.id)
}

/// Builds the full task briefing prompt sent to the assigned bot's session.
pub fn build_kanban_prompt(task: &KanbanTask, comments: &[KanbanComment]) -> String {
    let mut out = format!(
        "[Kanban Task `{}` — id={}]\nBoard: {}\n",
        task.title, task.id, task.board
    );
    if !task.body.trim().is_empty() {
        out.push_str(&format!("\nDescription:\n{}\n", task.body.trim()));
    }
    if let Some(ref gate) = task.quality_gate_cmd
        && !gate.trim().is_empty()
    {
        out.push_str(&format!(
            "\nRequired quality gate command: `{}`\n",
            gate.trim()
        ));
    }
    if !comments.is_empty() {
        out.push_str("\nRecent comments:\n");
        for c in comments.iter().rev().take(10).rev() {
            out.push_str(&format!("- {}: {}\n", c.author, c.body));
        }
    }
    out.push_str(
        "\nUse Hespa MCP tools `kanban_comment`, `kanban_request_review`, or `kanban_block` to update \
         this card. `kanban_complete` is only for tasks without a reviewer or quality gates; \
         reviewed tasks are completed by the reviewer. Commit your work in this worktree; when the \
         repository ships pull requests, Hespa pushes the branch and opens the PR after approval.",
    );
    if task.goal_mode || task.quality_gate_cmd.is_some() {
        out.push_str(
            " Goal mode is active: when finished and verified, call `goal_complete` or end with `GOAL_COMPLETE`.",
        );
    }
    out
}

/// Verifies remote GitHub PR CI checks for a Kanban task that has a `completion_contract`
/// (`OWNER/REPO`) before allowing transition to `KanbanStatus::Done`.
/// Fail-closed: returns `Err` if no PR/branch exists, `gh` fails, or any check is pending/failing.
pub async fn verify_kanban_completion_contract(
    task: &KanbanTask,
    owner_repo: &str,
) -> Result<(), String> {
    let pr_ref = resolve_kanban_pr_ref(task).await.ok_or_else(|| {
        format!(
            "CI completion contract ({owner_repo}) blocked transition to Done: \
             task has no associated PR URL or worktree branch"
        )
    })?;

    let mut cmd = Command::new("gh");
    cmd.args([
        "pr",
        "checks",
        &pr_ref,
        "--repo",
        owner_repo,
        "--json",
        "name,state,bucket",
    ])
    .kill_on_drop(true);

    let out = timeout(GH_CI_CHECK_TIMEOUT, cmd.output())
        .await
        .map_err(|_| {
            format!(
                "CI completion contract ({owner_repo}) timed out running `gh pr checks` after {}s",
                GH_CI_CHECK_TIMEOUT.as_secs()
            )
        })?
        .map_err(|err| {
            format!("CI completion contract ({owner_repo}) failed launching `gh` CLI: {err}")
        })?;

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    parse_gh_pr_checks_output(owner_repo, &stdout, out.status.success(), &stderr)
}

async fn resolve_kanban_pr_ref(task: &KanbanTask) -> Option<String> {
    if let Some(ref pr_url) = task.pr_url {
        let trimmed = pr_url.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    if let Some(ref wt_path) = task.worktree_path {
        let wt = Path::new(wt_path);
        if wt.is_dir()
            && let Ok(out) = crate::git_cmd::hardened_git(wt)
                .args(["rev-parse", "--abbrev-ref", "HEAD"])
                .output()
                .await
            && out.status.success()
        {
            let branch = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            if !branch.is_empty() && branch != "HEAD" {
                return Some(branch);
            }
        }
        if let Some(leaf) = wt.file_name().and_then(|n| n.to_str())
            && !leaf.is_empty()
        {
            return Some(format!("hespa/{leaf}"));
        }
    }
    None
}

/// Parses `gh pr checks --json name,state,bucket` output and enforces a fail-closed CI gate.
pub fn parse_gh_pr_checks_output(
    owner_repo: &str,
    stdout: &str,
    exit_success: bool,
    stderr: &str,
) -> Result<(), String> {
    let trimmed = stdout.trim();
    let parsed: Result<Vec<Value>, _> = serde_json::from_str(trimmed);
    let checks = match parsed {
        Ok(list) => list,
        Err(err) => {
            let detail = stderr.trim();
            let reason = if !detail.is_empty() {
                detail.to_owned()
            } else if !trimmed.is_empty() {
                trimmed.to_owned()
            } else {
                format!("invalid JSON from `gh pr checks`: {err}")
            };
            return Err(format!(
                "CI completion contract ({owner_repo}) check failed: {reason}"
            ));
        }
    };

    if checks.is_empty() {
        return Err(format!(
            "CI completion contract ({owner_repo}) blocked transition to Done: no CI check runs reported for PR"
        ));
    }

    let mut failing = Vec::new();
    let mut pending = Vec::new();

    for check in &checks {
        let name = check
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("unnamed-check");
        let bucket = check
            .get("bucket")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let state = check
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_uppercase();

        match bucket.as_str() {
            "pass" | "skipping" => continue,
            "fail" | "cancel" => {
                failing.push(name.to_owned());
                continue;
            }
            "pending" => {
                pending.push(name.to_owned());
                continue;
            }
            _ => {}
        }

        match state.as_str() {
            "SUCCESS" | "NEUTRAL" | "SKIPPED" | "PASS" => {}
            "PENDING" | "QUEUED" | "IN_PROGRESS" | "EXPECTED" | "WAITING" | "REQUESTED" => {
                pending.push(name.to_owned());
            }
            _ => {
                failing.push(name.to_owned());
            }
        }
    }

    if !failing.is_empty() {
        return Err(format!(
            "CI completion contract ({owner_repo}) failed — failing checks: {}",
            failing.join(", ")
        ));
    }
    if !pending.is_empty() {
        return Err(format!(
            "CI completion contract ({owner_repo}) blocked — checks still pending: {}",
            pending.join(", ")
        ));
    }
    if !exit_success {
        let detail = stderr.trim();
        let suffix = if detail.is_empty() {
            "non-zero exit status from `gh pr checks`".to_owned()
        } else {
            detail.to_owned()
        };
        return Err(format!(
            "CI completion contract ({owner_repo}) failed: {suffix}"
        ));
    }
    Ok(())
}

/// Whether `task` carries untrusted external input: either the durable taint flag or the
/// GitHub-issue marker embedded in its body (covers tasks created before the flag existed).
pub(crate) async fn task_is_untrusted(mgr: &SessionManager, task: &KanbanTask) -> bool {
    mgr.is_kanban_task_untrusted(task.id).await
        || task
            .body
            .contains("[Untrusted external GitHub issue content")
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn ci_contract_parser_accepts_all_passing_checks() {
        let json = r#"[
            {"name": "rust-ci", "state": "SUCCESS", "bucket": "pass"},
            {"name": "clippy", "state": "SKIPPED", "bucket": "skipping"}
        ]"#;
        assert!(parse_gh_pr_checks_output("acme/repo", json, true, "").is_ok());
    }

    #[test]
    fn ci_contract_parser_blocks_failing_pending_and_empty() {
        let failing = r#"[{"name": "unit-tests", "state": "FAILURE", "bucket": "fail"}]"#;
        let err = parse_gh_pr_checks_output("acme/repo", failing, false, "").unwrap_err();
        assert!(err.contains("unit-tests"));
        assert!(err.contains("failing"));

        let pending = r#"[{"name": "build", "state": "IN_PROGRESS", "bucket": "pending"}]"#;
        let err = parse_gh_pr_checks_output("acme/repo", pending, false, "").unwrap_err();
        assert!(err.contains("build"));
        assert!(err.contains("pending"));

        let empty = "[]";
        let err = parse_gh_pr_checks_output("acme/repo", empty, true, "").unwrap_err();
        assert!(err.contains("no CI check runs"));

        let gh_err = parse_gh_pr_checks_output("acme/repo", "", false, "no pull requests found")
            .unwrap_err();
        assert!(gh_err.contains("no pull requests found"));
    }
}
