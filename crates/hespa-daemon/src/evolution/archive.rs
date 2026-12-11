//! Layer B — Archive-Based Code & Harness Evolution (DGM + HGM + SICA).
//!
//! Combines:
//! - **Darwin Gödel Machine (DGM)**: open-ended archive of evaluated Git-worktree code variants.
//! - **Huxley-Gödel Machine (HGM)**: recursive Clade Metaproductivity (`cmp_score`) parent
//!   selection that rewards lineages whose descendants keep improving and penalizes dead ends.
//! - **SICA / Verify-First**: mandatory immutable external `eval_cmd` plus anti-reward-hacking
//!   `protected_paths` enforcement so mutations can never game tests or evaluators.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chrono::Utc;
use hespa_engine::LaunchConfig;
use hespa_proto::{
    BotSandboxConfig, CreateEvolutionCampaignSpec, EventPayload, EvolutionCampaign,
    EvolutionCampaignStatus, EvolutionVariant, EvolutionVariantStatus, SandboxMode,
};
use serde_json::Value;
use tokio::process::Command;
use tokio::time::timeout;
use uuid::Uuid;

use super::{short_id, truncate_chars};
use crate::manager::{DaemonBroadcast, ManagerError, SessionManager};

const GIT_CMD_TIMEOUT: Duration = Duration::from_secs(20);
const MUTATION_TURN_TIMEOUT: Duration = Duration::from_secs(180);
const EVAL_CMD_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_EVAL_OUTPUT_CHARS: usize = 16_000;
const MAX_DIFF_SUMMARY_CHARS: usize = 4_000;
const EPS: f64 = 1e-9;

// ============================================================================
// Pure Mathematical Core (DGM Pareto + HGM CMP + Eval Parser + Anti-Hack Guard)
// ============================================================================

fn is_variant_passed(v: &EvolutionVariant) -> bool {
    v.eval_passed
        && matches!(
            v.status,
            EvolutionVariantStatus::Passed | EvolutionVariantStatus::Promoted
        )
}

/// Computes 2D Pareto frontier `(score DESC, duration_ms ASC)` among `Passed` variants
/// and Huxley-Gödel Machine Clade Metaproductivity (`cmp_score`) recursively bottom-up
/// across the parent→child variant tree:
///
/// `cmp(v) = 0.6 * own_score(v) + 0.4 * avg(cmp(child) for child in children(v))`
/// (or `own_score(v)` when `v` has no children).
///
/// Failed / reward-hacked descendants contribute `0.0` and dilute clade productivity,
/// while improving descendants boost it.
pub fn compute_campaign_pareto_and_cmp(variants: &mut [EvolutionVariant]) {
    let n = variants.len();
    if n == 0 {
        return;
    }

    // 1. 2D Pareto frontier over (score DESC, duration_ms ASC) among Passed/Promoted variants.
    let mut frontier_flags = vec![false; n];
    let passed_indices: Vec<usize> = (0..n)
        .filter(|&i| is_variant_passed(&variants[i]))
        .collect();

    for &i in &passed_indices {
        let a = &variants[i];
        let dominated = passed_indices.iter().any(|&j| {
            if i == j {
                return false;
            }
            let b = &variants[j];
            let at_least_as_good = b.score + EPS >= a.score && b.duration_ms <= a.duration_ms;
            let strictly_better = b.score > a.score + EPS || b.duration_ms < a.duration_ms;
            at_least_as_good && strictly_better
        });
        frontier_flags[i] = !dominated;
    }

    // 2. Build parent -> children adjacency list for bottom-up HGM CMP calculation.
    let mut id_to_idx: HashMap<Uuid, usize> = HashMap::with_capacity(n);
    for (idx, v) in variants.iter().enumerate() {
        id_to_idx.insert(v.id, idx);
    }
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (idx, v) in variants.iter().enumerate() {
        if let Some(pid) = v.parent_variant_id
            && let Some(&parent_idx) = id_to_idx.get(&pid)
            && parent_idx != idx
        {
            children[parent_idx].push(idx);
        }
    }

    let own_scores: Vec<f64> = variants
        .iter()
        .map(|v| {
            if is_variant_passed(v) {
                v.score.clamp(0.0, 1.0)
            } else {
                0.0
            }
        })
        .collect();

    let mut memo: Vec<Option<f64>> = vec![None; n];
    let mut visiting: HashSet<usize> = HashSet::new();

    fn eval_cmp(
        idx: usize,
        own_scores: &[f64],
        children: &[Vec<usize>],
        memo: &mut [Option<f64>],
        visiting: &mut HashSet<usize>,
    ) -> f64 {
        if let Some(cached) = memo[idx] {
            return cached;
        }
        if !visiting.insert(idx) {
            // Cycle guard: fall back to own score.
            return own_scores[idx];
        }

        let own = own_scores[idx];
        let kids = &children[idx];
        let cmp = if kids.is_empty() {
            own
        } else {
            let mut sum = 0.0;
            for &kid in kids {
                sum += eval_cmp(kid, own_scores, children, memo, visiting);
            }
            let avg_desc = sum / (kids.len() as f64);
            (0.6 * own + 0.4 * avg_desc).clamp(0.0, 1.0)
        };

        visiting.remove(&idx);
        memo[idx] = Some(cmp);
        cmp
    }

    for i in 0..n {
        let cmp = eval_cmp(i, &own_scores, &children, &mut memo, &mut visiting);
        variants[i].pareto_frontier = frontier_flags[i];
        variants[i].cmp_score = cmp;
    }
}

/// Selects the next HGM parent from archived variants:
/// picks the `Passed` variant with the highest `cmp_score`, tie-breaking on
/// `pareto_frontier` (`true > false`), then recency (`created_at DESC`, `generation DESC`).
pub fn select_hgm_parent(variants: &[EvolutionVariant]) -> Option<Uuid> {
    variants
        .iter()
        .filter(|v| is_variant_passed(v))
        .max_by(|a, b| {
            let cmp_diff = a.cmp_score - b.cmp_score;
            if cmp_diff.abs() > EPS {
                return a.cmp_score.total_cmp(&b.cmp_score);
            }
            a.pareto_frontier
                .cmp(&b.pareto_frontier)
                .then_with(|| a.created_at.cmp(&b.created_at))
                .then_with(|| a.generation.cmp(&b.generation))
        })
        .map(|v| v.id)
}

/// Parses optional `HESPA_EVAL_METRICS: {"score": <f64>}` line from evaluator output.
///
/// Score is clamped to `0.0..=1.0`, defaulting to `1.0` when `exit_ok` is `true` else `0.0`.
pub fn parse_eval_metrics(exit_ok: bool, output: &str) -> (bool, f64) {
    const PREFIX: &str = "HESPA_EVAL_METRICS:";
    let mut parsed_score: Option<f64> = None;

    for line in output.lines() {
        if let Some(pos) = line.find(PREFIX) {
            let json_part = line[pos + PREFIX.len()..].trim();
            if let Ok(val) = serde_json::from_str::<Value>(json_part)
                && let Some(raw_score) = val.get("score").and_then(Value::as_f64)
                && raw_score.is_finite()
            {
                parsed_score = Some(raw_score.clamp(0.0, 1.0));
            }
        }
    }

    let score = parsed_score.unwrap_or(if exit_ok { 1.0 } else { 0.0 });
    (exit_ok, score)
}

fn normalize_rel_path(raw: &str) -> String {
    let mut s = raw.trim().replace('\\', "/");
    while let Some(stripped) = s.strip_prefix("./") {
        s = stripped.to_owned();
    }
    while let Some(stripped) = s.strip_prefix('/') {
        s = stripped.to_owned();
    }
    s
}

/// Anti-reward-hacking guard: returns `Some(offending_path)` if any changed file
/// matches or lies beneath any protected path prefix (or contains `..` traversal).
pub fn violates_protected_paths(
    changed_files: &[String],
    protected_paths: &[String],
) -> Option<String> {
    let normalized_protected: Vec<String> = protected_paths
        .iter()
        .map(|p| normalize_rel_path(p).trim_end_matches('/').to_owned())
        .filter(|p| !p.is_empty())
        .collect();

    if normalized_protected.is_empty() {
        return None;
    }

    for file in changed_files {
        let norm_file = normalize_rel_path(file);
        if norm_file.is_empty() {
            continue;
        }
        if norm_file.split('/').any(|seg| seg == "..") {
            return Some(file.clone());
        }
        for prot in &normalized_protected {
            if norm_file == *prot || norm_file.starts_with(&format!("{prot}/")) {
                return Some(file.clone());
            }
        }
    }

    None
}

// ============================================================================
// Git & Evaluator Helpers
// ============================================================================

async fn run_git(dir: &Path, args: &[&str]) -> Result<std::process::Output, String> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(dir).args(args);
    timeout(GIT_CMD_TIMEOUT, cmd.output())
        .await
        .map_err(|_| {
            format!(
                "git {:?} timed out after {}s",
                args,
                GIT_CMD_TIMEOUT.as_secs()
            )
        })?
        .map_err(|err| format!("failed spawning git {:?}: {err}", args))
}

fn git_err_detail(out: &std::process::Output) -> String {
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if !stderr.is_empty() {
        stderr
    } else if !stdout.is_empty() {
        stdout
    } else {
        format!("exit status {:?}", out.status.code())
    }
}

async fn ensure_worktrees_excluded(repo_dir: &Path) {
    let Ok(out) = run_git(repo_dir, &["rev-parse", "--git-common-dir"]).await else {
        return;
    };
    if !out.status.success() {
        return;
    }
    let raw = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if raw.is_empty() {
        return;
    }
    let common_dir = {
        let p = PathBuf::from(&raw);
        if p.is_absolute() { p } else { repo_dir.join(p) }
    };
    let info_dir = common_dir.join("info");
    if tokio::fs::create_dir_all(&info_dir).await.is_err() {
        return;
    }
    let exclude_path = info_dir.join("exclude");
    let existing = tokio::fs::read_to_string(&exclude_path)
        .await
        .unwrap_or_default();
    if existing
        .lines()
        .any(|l| matches!(l.trim(), ".hespa-worktrees" | ".hespa-worktrees/"))
    {
        return;
    }
    let mut updated = existing;
    if !updated.is_empty() && !updated.ends_with('\n') {
        updated.push('\n');
    }
    updated.push_str(".hespa-worktrees/\n");
    let _ = tokio::fs::write(&exclude_path, updated).await;
}

/// Parses `git status --porcelain` lines into relative file paths.
pub(crate) fn parse_porcelain_paths(porcelain: &str) -> Vec<String> {
    let mut paths = Vec::new();
    for line in porcelain.lines() {
        // `XY path`; `get` so a non-ASCII status column cannot panic.
        let Some(raw) = line.get(3..).map(str::trim) else {
            continue;
        };
        if raw.is_empty() {
            continue;
        }
        // Renames look like `old -> new`; check both ends so moving a protected file is caught!
        if let Some((old, new)) = raw.split_once(" -> ") {
            paths.push(old.trim().trim_matches('"').to_owned());
            paths.push(new.trim().trim_matches('"').to_owned());
        } else {
            paths.push(raw.trim_matches('"').to_owned());
        }
    }
    paths
}

async fn collect_changed_files(worktree_dir: &Path, base_ref: &str) -> Vec<String> {
    let mut set: HashSet<String> = HashSet::new();

    if let Ok(out) = run_git(worktree_dir, &["status", "--porcelain"]).await
        && out.status.success()
    {
        let text = String::from_utf8_lossy(&out.stdout);
        for p in parse_porcelain_paths(&text) {
            set.insert(p);
        }
    }

    if let Ok(out) = run_git(worktree_dir, &["diff", "--name-only", base_ref]).await
        && out.status.success()
    {
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                set.insert(trimmed.to_owned());
            }
        }
    }

    let mut files: Vec<String> = set.into_iter().collect();
    files.sort();
    files
}

async fn cleanup_worktree_and_branch(repo_dir: &Path, worktree_dir: &Path, branch_name: &str) {
    if worktree_dir.exists() {
        let wt_str = worktree_dir.to_string_lossy().into_owned();
        let _ = run_git(repo_dir, &["worktree", "remove", "--force", &wt_str]).await;
        if worktree_dir.exists() {
            let _ = tokio::fs::remove_dir_all(worktree_dir).await;
        }
    }
    let _ = run_git(repo_dir, &["worktree", "prune"]).await;
    if !branch_name.trim().is_empty() {
        let _ = run_git(repo_dir, &["branch", "-D", branch_name]).await;
    }
}

fn build_mutation_prompt(
    campaign: &EvolutionCampaign,
    generation: u32,
    parent: Option<&EvolutionVariant>,
) -> String {
    let mut prompt = format!(
        "You are running Generation {}/{} of Hespa Layer-B Code Evolution Campaign `{}`.\n\
         You are inside an isolated Git worktree branch; NEVER switch branches or touch `main`.\n\n\
         Objective:\n{}\n\n\
         External evaluator command (read-only, run automatically after your edits):\n`{}`\n",
        generation, campaign.max_generations, campaign.name, campaign.objective, campaign.eval_cmd
    );

    if !campaign.protected_paths.is_empty() {
        prompt.push_str(
            "\nSTRICT ANTI-REWARD-HACKING PROTECTED PATHS (DO NOT MODIFY ANY OF THESE):\n",
        );
        for path in &campaign.protected_paths {
            prompt.push_str(&format!("- {path}\n"));
        }
        prompt.push_str(
            "Any edit under a protected path automatically rejects this variant as a reward-hacking violation.\n",
        );
    }

    if let Some(p) = parent {
        prompt.push_str(&format!(
            "\nParent variant (gen {}, score={:.3}, cmp={:.3}, duration={}ms):\nHypothesis: {}\n",
            p.generation, p.score, p.cmp_score, p.duration_ms, p.hypothesis
        ));
        if !p.eval_output.trim().is_empty() {
            prompt.push_str(&format!(
                "Parent evaluator output excerpt:\n```\n{}\n```\n",
                truncate_chars(&p.eval_output, 2_000)
            ));
        }
    }

    prompt.push_str(
        "\nMake a single focused, testable code improvement toward the objective, then reply with \
         a concise 1–3 sentence hypothesis summarizing what you changed and why.",
    );
    prompt
}

// ============================================================================
// Campaign Lifecycle on SessionManager
// ============================================================================

impl SessionManager {
    /// Creates a new Layer-B DGM/HGM/SICA evolution campaign.
    pub fn create_evolution_campaign(
        &self,
        spec: &CreateEvolutionCampaignSpec,
    ) -> Result<EvolutionCampaign, ManagerError> {
        let bot = self.store.get_bot(spec.bot_id)?;
        let resolved_repo = spec
            .repo_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&bot.workspace_path);

        let campaign = self.store.create_evolution_campaign(spec, resolved_repo)?;
        self.broadcast_evolution_summary();
        self.record_audit(
            Some(campaign.bot_id),
            None,
            "evolution_campaign_create",
            &format!(
                "created campaign `{}` ({}, max_gen={})",
                campaign.name, campaign.id, campaign.max_generations
            ),
        );
        Ok(campaign)
    }

    /// Executes 1 evolutionary generation of `campaign_id` in an isolated Git worktree.
    pub async fn step_evolution_campaign(
        &self,
        campaign_id: Uuid,
    ) -> Result<EvolutionVariant, ManagerError> {
        let campaign = self.store.get_evolution_campaign(campaign_id)?;
        if campaign.current_generation >= campaign.max_generations {
            let _ = self.store.update_evolution_campaign_progress(
                campaign_id,
                campaign.current_generation,
                EvolutionCampaignStatus::Completed,
            );
            return Err(ManagerError::Evolution(format!(
                "campaign `{}` has already reached max_generations ({})",
                campaign.name, campaign.max_generations
            )));
        }

        let bot = self.store.get_bot(campaign.bot_id)?;
        let repo_dir = PathBuf::from(&campaign.repo_path);

        // Verify repo_path has a valid Git HEAD.
        let head_check = run_git(&repo_dir, &["rev-parse", "--verify", "HEAD"])
            .await
            .map_err(ManagerError::Evolution)?;
        if !head_check.status.success() {
            return Err(ManagerError::Evolution(format!(
                "repository `{}` does not have a valid Git HEAD: {}",
                repo_dir.display(),
                git_err_detail(&head_check)
            )));
        }
        let repo_head_sha = String::from_utf8_lossy(&head_check.stdout)
            .trim()
            .to_owned();

        // Transition campaign to Running.
        let _ = self.store.update_evolution_campaign_progress(
            campaign_id,
            campaign.current_generation,
            EvolutionCampaignStatus::Running,
        );

        let result = self
            .step_evolution_campaign_inner(&campaign, &bot, &repo_dir, &repo_head_sha)
            .await;

        if result.is_err() {
            let _ = self.store.update_evolution_campaign_progress(
                campaign_id,
                campaign.current_generation,
                EvolutionCampaignStatus::Idle,
            );
        }
        result
    }

    async fn step_evolution_campaign_inner(
        &self,
        campaign: &EvolutionCampaign,
        bot: &hespa_proto::Bot,
        repo_dir: &Path,
        repo_head_sha: &str,
    ) -> Result<EvolutionVariant, ManagerError> {
        let existing_variants = self.store.list_evolution_variants(Some(campaign.id))?;
        let parent_variant_id = select_hgm_parent(&existing_variants);
        let parent_variant =
            parent_variant_id.and_then(|pid| existing_variants.iter().find(|v| v.id == pid));

        let parent_ref = parent_variant
            .and_then(|p| p.commit_sha.as_deref())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(repo_head_sha)
            .to_owned();

        let generation = campaign.current_generation.saturating_add(1);
        let variant_id = Uuid::new_v4();
        let sid = short_id(variant_id);
        let branch_name = format!("hespa/evo-{sid}");

        let worktrees_root = repo_dir.join(".hespa-worktrees");
        ensure_worktrees_excluded(repo_dir).await;
        tokio::fs::create_dir_all(&worktrees_root).await?;
        let worktree_path = worktrees_root.join(format!("evo-{sid}"));
        let wt_str = worktree_path.to_string_lossy().into_owned();

        let add_out = run_git(
            repo_dir,
            &["worktree", "add", "-b", &branch_name, &wt_str, &parent_ref],
        )
        .await
        .map_err(ManagerError::Evolution)?;
        if !add_out.status.success() {
            return Err(ManagerError::Evolution(format!(
                "git worktree add failed: {}",
                git_err_detail(&add_out)
            )));
        }

        // Run 1 bounded mutation turn via the bot's untouched engine (respecting SandboxMode).
        let prompt = build_mutation_prompt(campaign, generation, parent_variant);
        let bot_sandbox = self
            .store
            .get_bot_sandbox(bot.id)
            .unwrap_or(BotSandboxConfig {
                bot_id: bot.id,
                mode: SandboxMode::Off,
                image: None,
                network_none: false,
            });
        let default_image = self.default_sandbox_image().await;
        let sandbox_image = bot_sandbox.image.or(default_image);

        let config = LaunchConfig {
            acp: bot.acp.clone(),
            extra_env: Vec::new(),
            engine: bot.engine,
            engine_session_id: Uuid::new_v4(),
            resume: false,
            fork_from_session_id: None,
            workspace_path: worktree_path.clone(),
            model: bot.model.clone(),
            effort: bot.effort,
            auth_mode: bot.auth_mode.clone(),
            permissions: bot.permissions,
            mcp_config_path: None,
            append_system_prompt: Some(format!(
                "Isolated Hespa evolution worktree (gen {generation}). Never modify protected paths or main branch."
            )),
            sandbox: bot_sandbox.mode,
            sandbox_image,
            sandbox_network_none: bot_sandbox.network_none,
            session_name: None,
            state_dir: None,
            extra_mcp_servers: Default::default(),
            antigravity_profile_dir: None,
        };

        let spawn_res = self.engine_factory.spawn(config).await;
        let (handle, mut rx) = match spawn_res {
            Ok(pair) => pair,
            Err(err) => {
                cleanup_worktree_and_branch(repo_dir, &worktree_path, &branch_name).await;
                return Err(ManagerError::Engine(err));
            }
        };

        if let Err(err) = handle.send_user_message(Uuid::new_v4(), &prompt).await {
            let _ = handle.stop().await;
            cleanup_worktree_and_branch(repo_dir, &worktree_path, &branch_name).await;
            return Err(ManagerError::Engine(err));
        }

        let collected = timeout(MUTATION_TURN_TIMEOUT, async {
            let mut texts: Vec<String> = Vec::new();
            let mut result_text: Option<String> = None;
            while let Some(ev) = rx.recv().await {
                match ev {
                    EventPayload::AssistantText { text, .. } => {
                        if !text.trim().is_empty() {
                            texts.push(text.trim().to_owned());
                        }
                    }
                    EventPayload::TurnComplete {
                        result_text: rt, ..
                    } => {
                        result_text = rt;
                        break;
                    }
                    EventPayload::Error { message } => {
                        texts.push(format!("Engine error: {message}"));
                        break;
                    }
                    _ => {}
                }
            }
            if !texts.is_empty() {
                texts.join("\n")
            } else {
                result_text.unwrap_or_default()
            }
        })
        .await;

        let _ = handle.stop().await;

        let raw_hypothesis = match collected {
            Ok(text) if !text.trim().is_empty() => truncate_chars(text.trim(), 500),
            Ok(_) => format!("Evolution generation {generation} mutation"),
            Err(_) => format!(
                "Evolution generation {generation} mutation (timed out after {}s)",
                MUTATION_TURN_TIMEOUT.as_secs()
            ),
        };

        // Step 5: Anti-reward-hacking guard against protected_paths!
        let changed_files = collect_changed_files(&worktree_path, &parent_ref).await;
        if let Some(offending) = violates_protected_paths(&changed_files, &campaign.protected_paths)
        {
            cleanup_worktree_and_branch(repo_dir, &worktree_path, &branch_name).await;
            let variant = EvolutionVariant {
                id: variant_id,
                campaign_id: campaign.id,
                parent_variant_id,
                generation,
                branch_name,
                worktree_path: wt_str,
                commit_sha: None,
                hypothesis: raw_hypothesis,
                diff_summary: format!("Blocked protected path edit: {offending}"),
                eval_passed: false,
                score: 0.0,
                duration_ms: 0,
                pareto_frontier: false,
                cmp_score: 0.0,
                status: EvolutionVariantStatus::RejectedRewardHack,
                eval_output: format!(
                    "Rejected reward-hacking violation: mutation touched protected path `{offending}`"
                ),
                created_at: Utc::now(),
            };
            let saved = self.finalize_campaign_variant(campaign, variant, generation)?;
            return Ok(saved);
        }

        // Step 6: Run immutable external `eval_cmd` inside the worktree with 300s timeout
        // (inside the bot's sandbox container when it has one: the worktree holds
        // agent-written code).
        let started = Instant::now();
        let eval_exec = match self.shell_exec_for_bot(campaign.bot_id).await {
            Ok(exec) => match exec.command(&worktree_path, &campaign.eval_cmd, &[]) {
                Ok(cmd) => {
                    crate::proc_group::run(
                        cmd,
                        crate::proc_group::RunOptions::new(EVAL_CMD_TIMEOUT),
                    )
                    .await
                }
                Err(err) => Err(crate::proc_group::RunError::Spawn(std::io::Error::other(
                    err,
                ))),
            },
            Err(err) => Err(crate::proc_group::RunError::Spawn(std::io::Error::other(
                format!("bot sandbox configuration unavailable ({err})"),
            ))),
        };
        let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

        let (exit_ok, eval_output) = match eval_exec {
            Ok(out) => {
                let stdout = String::from_utf8_lossy(&out.stdout);
                let stderr = String::from_utf8_lossy(&out.stderr);
                let combined = match (stdout.trim().is_empty(), stderr.trim().is_empty()) {
                    (false, false) => format!("{}\n{}", stdout.trim_end(), stderr.trim_end()),
                    (false, true) => stdout.into_owned(),
                    (true, false) => stderr.into_owned(),
                    (true, true) => String::new(),
                };
                (
                    out.status.success(),
                    truncate_chars(&combined, MAX_EVAL_OUTPUT_CHARS),
                )
            }
            Err(crate::proc_group::RunError::TimedOut { .. }) => (
                false,
                format!("eval_cmd timed out after {}s", EVAL_CMD_TIMEOUT.as_secs()),
            ),
            Err(err) => (false, format!("Failed executing eval_cmd: {err}")),
        };

        let (eval_passed, score) = parse_eval_metrics(exit_ok, &eval_output);

        // Step 7: Commit passed variant on isolated branch (NEVER touches `main`!).
        let (commit_sha, diff_summary, status) = if eval_passed {
            let dirty = run_git(&worktree_path, &["status", "--porcelain"])
                .await
                .ok()
                .filter(|o| o.status.success())
                .map(|o| !String::from_utf8_lossy(&o.stdout).trim().is_empty())
                .unwrap_or(false);

            if dirty {
                let _ = run_git(&worktree_path, &["add", "-A"]).await;
                let commit_msg = format!(
                    "hespa-evo(gen {generation}): {}",
                    truncate_chars(&raw_hypothesis, 72)
                );
                let _ = run_git(
                    &worktree_path,
                    &[
                        "-c",
                        "user.name=Hespa Evolution",
                        "-c",
                        "user.email=evolution@hespa.local",
                        "commit",
                        "--no-verify",
                        "-m",
                        &commit_msg,
                    ],
                )
                .await;
            }

            let sha = run_git(&worktree_path, &["rev-parse", "HEAD"])
                .await
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
                .filter(|s| !s.is_empty());

            let stat = run_git(
                &worktree_path,
                &["diff", "--stat", &format!("{parent_ref}..HEAD")],
            )
            .await
            .ok()
            .filter(|o| o.status.success())
            .map(|o| {
                truncate_chars(
                    String::from_utf8_lossy(&o.stdout).trim(),
                    MAX_DIFF_SUMMARY_CHARS,
                )
            })
            .unwrap_or_default();

            (sha, stat, EvolutionVariantStatus::Passed)
        } else {
            let stat = run_git(&worktree_path, &["diff", "--stat", &parent_ref])
                .await
                .ok()
                .filter(|o| o.status.success())
                .map(|o| {
                    truncate_chars(
                        String::from_utf8_lossy(&o.stdout).trim(),
                        MAX_DIFF_SUMMARY_CHARS,
                    )
                })
                .unwrap_or_default();
            (None, stat, EvolutionVariantStatus::Failed)
        };

        let variant = EvolutionVariant {
            id: variant_id,
            campaign_id: campaign.id,
            parent_variant_id,
            generation,
            branch_name,
            worktree_path: wt_str,
            commit_sha,
            hypothesis: raw_hypothesis,
            diff_summary,
            eval_passed,
            score,
            duration_ms,
            pareto_frontier: false,
            cmp_score: 0.0,
            status,
            eval_output,
            created_at: Utc::now(),
        };

        self.finalize_campaign_variant(campaign, variant, generation)
    }

    fn finalize_campaign_variant(
        &self,
        campaign: &EvolutionCampaign,
        variant: EvolutionVariant,
        generation: u32,
    ) -> Result<EvolutionVariant, ManagerError> {
        let variant_id = variant.id;
        self.store.insert_evolution_variant(&variant)?;

        // Recompute Pareto frontier + HGM Clade Metaproductivity for all variants in campaign.
        let mut all_variants = self.store.list_evolution_variants(Some(campaign.id))?;
        compute_campaign_pareto_and_cmp(&mut all_variants);
        let updates: Vec<(Uuid, bool, f64)> = all_variants
            .iter()
            .map(|v| (v.id, v.pareto_frontier, v.cmp_score))
            .collect();
        self.store.update_evolution_variant_pareto_cmp(&updates)?;

        let next_status = if generation >= campaign.max_generations {
            EvolutionCampaignStatus::Completed
        } else {
            EvolutionCampaignStatus::Idle
        };
        let _ =
            self.store
                .update_evolution_campaign_progress(campaign.id, generation, next_status)?;

        let finalized = self.store.get_evolution_variant(variant_id)?;

        // Broadcast updated variants so clients see refreshed CMP/Pareto values too.
        self.broadcast(DaemonBroadcast::EvolutionVariantUpdated(finalized.clone()));
        self.broadcast_evolution_summary();

        if finalized.eval_passed && finalized.pareto_frontier {
            let _ = self.add_postfach(
                campaign.bot_id,
                None,
                &format!(
                    "Evolution Frontier Winner: {} (gen {})",
                    campaign.name, finalized.generation
                ),
                &format!(
                    "New Pareto frontier variant on branch `{}` (score={:.3}, cmp={:.3}, {}ms).\nHypothesis: {}",
                    finalized.branch_name,
                    finalized.score,
                    finalized.cmp_score,
                    finalized.duration_ms,
                    truncate_chars(&finalized.hypothesis, 240),
                ),
            );
        }

        self.record_audit(
            Some(campaign.bot_id),
            None,
            "evolution_campaign_step",
            &format!(
                "campaign `{}` gen {} -> {} (score={:.3}, cmp={:.3}, frontier={})",
                campaign.name,
                finalized.generation,
                finalized.status.as_str(),
                finalized.score,
                finalized.cmp_score,
                finalized.pareto_frontier
            ),
        );

        Ok(finalized)
    }

    /// Deletes a Layer-B campaign after cleaning up any remaining worktrees/branches.
    pub async fn delete_evolution_campaign(&self, campaign_id: Uuid) -> Result<(), ManagerError> {
        let campaign = self.store.get_evolution_campaign(campaign_id)?;
        let variants = self.store.list_evolution_variants(Some(campaign_id))?;
        let repo_dir = PathBuf::from(&campaign.repo_path);

        for v in variants {
            cleanup_worktree_and_branch(&repo_dir, Path::new(&v.worktree_path), &v.branch_name)
                .await;
        }

        self.store.delete_evolution_campaign(campaign_id)?;
        self.broadcast_evolution_summary();
        self.record_audit(
            Some(campaign.bot_id),
            None,
            "evolution_campaign_delete",
            &format!("deleted campaign `{}` ({campaign_id})", campaign.name),
        );
        Ok(())
    }

    /// Discards an archived Layer-B variant, cleaning up its worktree & branch and
    /// recomputing Pareto/CMP scores across remaining variants.
    pub async fn discard_evolution_variant(
        &self,
        variant_id: Uuid,
    ) -> Result<EvolutionVariant, ManagerError> {
        let variant = self.store.get_evolution_variant(variant_id)?;
        let campaign = self.store.get_evolution_campaign(variant.campaign_id)?;
        let repo_dir = PathBuf::from(&campaign.repo_path);

        cleanup_worktree_and_branch(
            &repo_dir,
            Path::new(&variant.worktree_path),
            &variant.branch_name,
        )
        .await;

        let _ = self
            .store
            .update_evolution_variant_status(variant_id, EvolutionVariantStatus::Discarded)?;

        // Recompute Pareto & CMP for remaining variants.
        let mut all_variants = self.store.list_evolution_variants(Some(campaign.id))?;
        compute_campaign_pareto_and_cmp(&mut all_variants);
        let updates: Vec<(Uuid, bool, f64)> = all_variants
            .iter()
            .map(|v| (v.id, v.pareto_frontier, v.cmp_score))
            .collect();
        self.store.update_evolution_variant_pareto_cmp(&updates)?;

        let updated = self.store.get_evolution_variant(variant_id)?;
        self.broadcast(DaemonBroadcast::EvolutionVariantUpdated(updated.clone()));
        self.broadcast_evolution_summary();
        self.record_audit(
            Some(campaign.bot_id),
            None,
            "evolution_variant_discard",
            &format!(
                "discarded variant `{}` (branch `{}`)",
                updated.id, updated.branch_name
            ),
        );
        Ok(updated)
    }
}
