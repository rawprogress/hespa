//! Protocol v5 CLI subcommands: Multi-Agent Kanban Board, Event-Hooks & Outbound
//! Webhooks, Ralph-Loop Goals (`/goal`), Recurring Session Loops (`/loop`),
//! Session Export (`/save`), Ephemeral Side-Questions (`/btw`), and Bridge Handoffs (`/handoff`).

use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap::{Subcommand, ValueEnum};
use hespa_proto::{
    ClientFrame, DEFAULT_GOAL_MAX_TURNS, DEFAULT_HOOK_TIMEOUT_SECS, DEFAULT_LOOP_MAX_TICKS,
    ExportFormat, GoalActionKind, GoalContract, HandoffTarget, HookAction, HookConfig, HookEvent,
    KanbanStatus, KanbanTask, KanbanWorkspaceMode, LoopActionKind, ServerFrame, SessionGoal,
    SessionLoop, SessionPark,
};
use serde_json::json;
use uuid::Uuid;

use crate::client::{connect_and_hello, find_bot_by_name_or_id, recv_frame, send_frame};
use crate::resolve::{SESSION_REF_HELP, resolve_session};

#[derive(Debug, Subcommand)]
pub enum KanbanAction {
    /// List tasks on a Kanban board.
    List {
        #[arg(long)]
        board: Option<String>,
    },
    /// Show task details and comments.
    Show { task_id: Uuid },
    /// Create a new Kanban task.
    Create {
        title: String,

        #[arg(long, default_value = "")]
        body: String,

        /// Assignee bot name or UUID.
        #[arg(long)]
        bot: Option<String>,

        /// Optional cross-engine reviewer bot name or UUID (reviews diff after gates pass).
        #[arg(long)]
        reviewer: Option<String>,

        /// Allocate an isolated Git worktree for execution.
        #[arg(long, conflicts_with = "dir")]
        worktree: bool,

        /// Run inside an explicit directory path.
        #[arg(long)]
        dir: Option<String>,

        /// Parent dependency task ID(s) that must finish first.
        #[arg(long = "parent")]
        parents: Vec<Uuid>,

        /// Attach autonomous Ralph-loop goal mode when dispatched.
        #[arg(long)]
        goal: bool,

        /// Optional shell quality-gate command required before completion.
        #[arg(long)]
        gate: Option<String>,

        #[arg(long)]
        board: Option<String>,
    },
    /// Move a task to a new workflow column.
    Move {
        task_id: Uuid,

        #[arg(value_enum)]
        status: CliKanbanStatus,

        #[arg(long)]
        comment: Option<String>,
    },
    /// Append a comment to a Kanban task.
    Comment { task_id: Uuid, text: String },
    /// Reply to a Kanban task with a human decision and immediately resume the bot (unless `--no-resume`).
    Reply {
        task_id: Uuid,
        message: String,
        /// Record the reply comment without unblocking or waking the bot.
        #[arg(long)]
        no_resume: bool,
    },
    /// Trigger immediate Kanban promotion and dispatch of ready tasks.
    Dispatch {
        #[arg(long)]
        board: Option<String>,
    },
    /// Delete a Kanban task.
    Delete { task_id: Uuid },
    /// Set or clear a GitHub CI completion contract (`owner/repo` or `clear`) for a Kanban task.
    Contract {
        task_id: Uuid,
        /// Target GitHub `owner/repo` whose CI checks must pass before `done`, or `clear`.
        contract: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum PlaybookAction {
    /// List all Playbooks and auto-detected media capabilities.
    List,
    /// Initialize a new Playbook directory.
    Init { name: String },
    /// Show Playbook overview (handbook, guides, observations, queue).
    Show { name: String },
    /// Chapter-level SQLite FTS5 BM25 search inside a Playbook.
    Search {
        playbook: String,
        query: String,
        /// Print full matching chapter bodies (ideal for piping into agents).
        #[arg(long)]
        context: bool,
        #[arg(long, default_value_t = 10)]
        limit: u32,
    },
    /// Ingest any supported source (URL, YouTube/video, podcast/audio, PDF, DOCX, EPUB, image, codebase, file, or `session:<uuid>`).
    Ingest {
        playbook: String,
        target: String,
        /// Optional Hespa bot name or UUID to run the observation.
        #[arg(long)]
        bot: Option<String>,
        /// Output language (`en` or `de`).
        #[arg(long)]
        lang: Option<String>,
        /// Force text-only mode (skip frame/page rendering).
        #[arg(long)]
        text_only: bool,
        /// Explicitly enable/disable visual frame extraction.
        #[arg(long)]
        vision: Option<bool>,
        /// Maximum visual frames per chapter/segment.
        #[arg(long)]
        max_frames: Option<u32>,
    },
    /// Manage or process a Playbook's batch ingest queue (`queue.txt`).
    Queue {
        #[command(subcommand)]
        action: PlaybookQueueAction,
    },
    /// Synthesize `PLAYBOOK.md` and emergent topic guides (or a single `--topic` guide).
    Synthesize {
        playbook: String,
        #[arg(long)]
        topic: Option<String>,
        #[arg(long)]
        bot: Option<String>,
        #[arg(long)]
        lang: Option<String>,
        #[arg(long)]
        min_sources: Option<u32>,
    },
    /// Ask a grounded engineering question answered strictly from retrieved Playbook chapters.
    Consult {
        playbook: String,
        question: String,
        #[arg(long)]
        bot: Option<String>,
        #[arg(long)]
        lang: Option<String>,
        #[arg(long)]
        limit: Option<u32>,
    },
    /// Contribute a structured craft lesson/recipe directly into a Playbook.
    Contribute {
        playbook: String,
        title: String,
        body: String,
        #[arg(long = "tag")]
        tags: Vec<String>,
        #[arg(long = "stack")]
        stack: Vec<String>,
        #[arg(long)]
        skill: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum PlaybookQueueAction {
    /// Append one or more URLs or local paths to `queue.txt`.
    Add {
        playbook: String,
        #[arg(required = true)]
        targets: Vec<String>,
    },
    /// Sequentially ingest all pending entries in `queue.txt`.
    Run {
        playbook: String,
        #[arg(long)]
        bot: Option<String>,
        #[arg(long)]
        lang: Option<String>,
        /// Automatically synthesize `PLAYBOOK.md` + guides after the queue finishes.
        #[arg(long)]
        synthesize: bool,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliKanbanStatus {
    Todo,
    Ready,
    Running,
    Review,
    Blocked,
    Done,
    Archived,
}

impl From<CliKanbanStatus> for KanbanStatus {
    fn from(value: CliKanbanStatus) -> Self {
        match value {
            CliKanbanStatus::Todo => Self::Todo,
            CliKanbanStatus::Ready => Self::Ready,
            CliKanbanStatus::Running => Self::Running,
            CliKanbanStatus::Review => Self::Review,
            CliKanbanStatus::Blocked => Self::Blocked,
            CliKanbanStatus::Done => Self::Done,
            CliKanbanStatus::Archived => Self::Archived,
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum HookActionCmd {
    /// List configured Shell and Webhook event hooks.
    List,
    /// Add a local shell command hook.
    AddShell {
        name: String,

        /// Comma-separated hook events (turn_start,turn_end,tool_pre,tool_post,memory_write,kanban_done,goal_achieved).
        #[arg(long)]
        events: String,

        /// Shell command executed via `sh -c` with event JSON on stdin.
        #[arg(long)]
        cmd: String,

        #[arg(long, default_value_t = DEFAULT_HOOK_TIMEOUT_SECS)]
        timeout: u64,

        /// `tool_pre` only: let the tool call continue when the hook itself fails (spawn
        /// error, timeout, non-zero exit other than 2). Default: the call is denied.
        #[arg(long)]
        fail_open: bool,
    },
    /// Add an outbound HTTP(S) webhook hook.
    AddWebhook {
        name: String,

        /// Comma-separated hook events.
        #[arg(long)]
        events: String,

        /// Target HTTP(S) endpoint URL. Not `--url`: that is the global daemon
        /// WebSocket URL option and would otherwise capture this value.
        #[arg(long = "webhook-url", id = "webhook_url", value_name = "URL")]
        url: String,

        /// Optional env var holding HMAC-SHA256 signing secret (`X-Hespa-Signature-256`).
        #[arg(long)]
        secret_env: Option<String>,

        #[arg(long, default_value_t = DEFAULT_HOOK_TIMEOUT_SECS)]
        timeout: u64,
    },
    /// Enable or disable an existing hook.
    Toggle {
        id: String,

        #[arg(long, action = clap::ArgAction::Set)]
        enabled: bool,
    },
    /// Fire a synthetic test event against a configured hook.
    Test { id: String },
    /// Delete a hook by ID.
    Delete { id: String },
}

#[derive(Debug, Subcommand)]
pub enum GoalActionCmd {
    /// Attach or replace a Ralph-loop goal on a session.
    Set {
        #[arg(help = SESSION_REF_HELP)]
        session: String,
        objective: String,

        /// Verification criteria for the goal contract.
        #[arg(long)]
        verify: Option<String>,

        /// Constraints for the goal contract.
        #[arg(long)]
        constraints: Option<String>,

        /// Out-of-bounds boundaries for the goal contract.
        #[arg(long)]
        boundaries: Option<String>,

        /// Stop condition for the goal contract.
        #[arg(long)]
        stop_when: Option<String>,

        /// Shell quality-gate command(s) required to pass before completion.
        #[arg(long = "gate")]
        gates: Vec<String>,

        #[arg(long, default_value_t = DEFAULT_GOAL_MAX_TURNS)]
        max_turns: u32,
    },
    /// Show the current goal state for a session.
    Status {
        #[arg(help = SESSION_REF_HELP)]
        session: String,
    },
    /// Pause autonomous goal continuation.
    Pause {
        #[arg(help = SESSION_REF_HELP)]
        session: String,
    },
    /// Resume a paused goal.
    Resume {
        #[arg(help = SESSION_REF_HELP)]
        session: String,
    },
    /// Clear/cancel the session goal.
    Clear {
        #[arg(help = SESSION_REF_HELP)]
        session: String,
    },
    /// Add a shell quality gate command to the active session goal.
    GateAdd {
        #[arg(help = SESSION_REF_HELP)]
        session: String,
        cmd: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum LoopActionCmd {
    /// Start a recurring session loop (fixed interval or self-paced adaptive backoff).
    Set {
        #[arg(help = SESSION_REF_HELP)]
        session: String,
        prompt: String,

        /// Fixed interval in seconds (omit for adaptive backoff).
        #[arg(long)]
        every: Option<u64>,

        /// Maximum number of ticks to fire.
        #[arg(long, conflicts_with = "forever")]
        times: Option<u32>,

        /// Run indefinitely (`max_ticks = 0`) until stopped or `LOOP_COMPLETE`.
        #[arg(long)]
        forever: bool,
    },
    /// Show the current loop state for a session.
    Status {
        #[arg(help = SESSION_REF_HELP)]
        session: String,
    },
    /// Pause a running loop.
    Pause {
        #[arg(help = SESSION_REF_HELP)]
        session: String,
    },
    /// Resume a paused loop.
    Resume {
        #[arg(help = SESSION_REF_HELP)]
        session: String,
    },
    /// Stop a session loop permanently.
    Stop {
        #[arg(help = SESSION_REF_HELP)]
        session: String,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliExportFormat {
    #[value(alias = "markdown")]
    Md,
    Json,
    Html,
}

impl From<CliExportFormat> for ExportFormat {
    fn from(value: CliExportFormat) -> Self {
        match value {
            CliExportFormat::Md => Self::Markdown,
            CliExportFormat::Json => Self::Json,
            CliExportFormat::Html => Self::Html,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliHandoffTarget {
    Telegram,
    Discord,
}

impl From<CliHandoffTarget> for HandoffTarget {
    fn from(value: CliHandoffTarget) -> Self {
        match value {
            CliHandoffTarget::Telegram => Self::Telegram,
            CliHandoffTarget::Discord => Self::Discord,
        }
    }
}

pub fn parse_hook_events_csv(raw: &str) -> Result<Vec<HookEvent>> {
    let mut events = Vec::new();
    for part in raw.split(',') {
        let token = part.trim();
        if token.is_empty() {
            continue;
        }
        let normalized = token.replace([':', '-'], "_");
        let Some(ev) = HookEvent::parse_str(&normalized) else {
            bail!(
                "unknown hook event `{token}` (expected: turn_start, turn_end, tool_pre, tool_post, memory_write, kanban_done, goal_achieved)"
            );
        };
        if !events.contains(&ev) {
            events.push(ev);
        }
    }
    if events.is_empty() {
        bail!("at least one hook event is required");
    }
    Ok(events)
}

fn workspace_mode_from_args(worktree: bool, dir: Option<String>) -> KanbanWorkspaceMode {
    if let Some(path) = dir {
        KanbanWorkspaceMode::Dir { path }
    } else if worktree {
        KanbanWorkspaceMode::Worktree
    } else {
        KanbanWorkspaceMode::BotCwd
    }
}

/// Parked sessions (rate-limit sit-out) of the bots running `tasks`, by session id.
async fn parked_task_sessions(
    ws: &mut crate::client::WsStream,
    tasks: &[KanbanTask],
) -> std::collections::HashMap<Uuid, SessionPark> {
    let mut bots: Vec<Uuid> = tasks
        .iter()
        .filter(|t| t.status == KanbanStatus::Running && t.session_id.is_some())
        .filter_map(|t| t.assignee_bot_id)
        .collect();
    bots.sort_unstable();
    bots.dedup();
    let mut parked = std::collections::HashMap::new();
    for bot_id in bots {
        if send_frame(ws, &ClientFrame::ListSessions { bot_id })
            .await
            .is_err()
        {
            break;
        }
        if let Ok(ServerFrame::Sessions { sessions, .. }) = recv_frame(ws).await {
            for s in sessions {
                if let Some(park) = s.parked {
                    parked.insert(s.id, park);
                }
            }
        }
    }
    parked
}

fn print_kanban_tasks(
    board: &str,
    tasks: &[KanbanTask],
    parked: &std::collections::HashMap<Uuid, SessionPark>,
) {
    if tasks.is_empty() {
        println!("Kanban board `{board}` has no tasks.");
        return;
    }
    println!("Kanban board `{board}` ({} tasks):", tasks.len());
    for t in tasks {
        let ws = match &t.workspace_mode {
            KanbanWorkspaceMode::BotCwd => "cwd",
            KanbanWorkspaceMode::Worktree => "worktree",
            KanbanWorkspaceMode::Dir { .. } => "dir",
        };
        let goal_flag = if t.goal_mode { " [goal]" } else { "" };
        let waiting = t
            .session_id
            .and_then(|sid| parked.get(&sid))
            .map(|p| format!("  [{}]", p.status_line()))
            .unwrap_or_default();
        println!(
            "{} [{:<8}] {:<8} {}{}{}",
            t.id,
            t.status.as_str(),
            ws,
            t.title,
            goal_flag,
            waiting
        );
    }
}

fn format_workspace_mode(mode: &KanbanWorkspaceMode) -> String {
    match mode {
        KanbanWorkspaceMode::BotCwd => "bot workspace".to_owned(),
        KanbanWorkspaceMode::Worktree => "git worktree".to_owned(),
        KanbanWorkspaceMode::Dir { path } => format!("directory ({path})"),
    }
}

pub async fn run_kanban_command(url: &str, action: KanbanAction, json_output: bool) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    match action {
        KanbanAction::List { board } => {
            send_frame(&mut ws, &ClientFrame::ListKanban { board }).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::KanbanBoard { board, tasks } => {
                    if json_output {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&json!({
                                "board": board,
                                "tasks": tasks,
                            }))?
                        );
                    } else {
                        let parked = parked_task_sessions(&mut ws, &tasks).await;
                        print_kanban_tasks(&board, &tasks, &parked);
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        KanbanAction::Show { task_id } => {
            send_frame(&mut ws, &ClientFrame::GetKanbanTask { task_id }).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::KanbanTaskDetail { task, comments } => {
                    if json_output {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&json!({
                                "task": task,
                                "comments": comments,
                            }))?
                        );
                        return Ok(());
                    }
                    println!("Task     : {} ({})", task.title, task.id);
                    println!("Board    : {}", task.board);
                    println!("Status   : {}", task.status.as_str());
                    println!(
                        "Assignee : {}",
                        task.assignee_bot_id
                            .map_or_else(|| "unassigned".to_owned(), |id| id.to_string())
                    );
                    if let Some(rev) = task.reviewer_bot_id {
                        println!("Reviewer : {rev}");
                    }
                    if let Some(pr) = &task.pr_url {
                        println!("PR       : {pr}");
                    }
                    println!("Workspace: {}", format_workspace_mode(&task.workspace_mode));
                    if let Some(wt) = &task.worktree_path {
                        println!("Worktree : {wt}");
                    }
                    if let Some(sid) = task.session_id {
                        println!("Session  : {sid}");
                    }
                    println!(
                        "Goal     : {} (gate={})",
                        task.goal_mode,
                        task.quality_gate_cmd.as_deref().unwrap_or("-")
                    );
                    println!("Retries  : {}/{}", task.retries, task.max_retries);
                    if let Some(park) = parked_task_sessions(&mut ws, std::slice::from_ref(&task))
                        .await
                        .values()
                        .next()
                    {
                        println!("Autopilot: {} ({})", park.status_line(), park.reason);
                    }
                    if !task.parent_ids.is_empty() {
                        let parents: Vec<String> =
                            task.parent_ids.iter().map(Uuid::to_string).collect();
                        println!("Parents  : {}", parents.join(", "));
                    }
                    if let Some(err) = &task.last_error {
                        println!("Last err : {err}");
                    }
                    if !task.body.trim().is_empty() {
                        println!("\n{}", task.body);
                    }
                    if !comments.is_empty() {
                        println!("\nComments ({}):", comments.len());
                        for c in comments {
                            println!(
                                "  [{}] {}: {}",
                                c.created_at.format("%Y-%m-%d %H:%M"),
                                c.author,
                                c.body
                            );
                        }
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        KanbanAction::Create {
            title,
            body,
            bot,
            reviewer,
            worktree,
            dir,
            parents,
            goal,
            gate,
            board,
        } => {
            let assignee_bot_id = match bot {
                Some(ref b) => Some(find_bot_by_name_or_id(&mut ws, b).await?.id),
                None => None,
            };
            let reviewer_bot_id = match reviewer {
                Some(ref r) => Some(find_bot_by_name_or_id(&mut ws, r).await?.id),
                None => None,
            };
            send_frame(
                &mut ws,
                &ClientFrame::CreateKanbanTask {
                    board,
                    title,
                    body,
                    assignee_bot_id,
                    reviewer_bot_id,
                    workspace_mode: workspace_mode_from_args(worktree, dir),
                    parent_ids: parents,
                    goal_mode: goal,
                    quality_gate_cmd: gate,
                },
            )
            .await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::KanbanTaskUpdated { task } => {
                    println!(
                        "Created Kanban task `{}` (id={}, board={}, status={}).",
                        task.title,
                        task.id,
                        task.board,
                        task.status.as_str()
                    );
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        KanbanAction::Move {
            task_id,
            status,
            comment,
        } => {
            send_frame(
                &mut ws,
                &ClientFrame::UpdateKanbanTask {
                    task_id,
                    status: Some(status.into()),
                    assignee_bot_id: None,
                    reviewer_bot_id: None,
                    title: None,
                    body: None,
                    comment,
                },
            )
            .await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::KanbanTaskUpdated { task } => {
                    println!(
                        "Moved task `{}` ({}) -> {}.",
                        task.title,
                        task.id,
                        task.status.as_str()
                    );
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        KanbanAction::Comment { task_id, text } => {
            let author = std::env::var("USER").unwrap_or_else(|_| "operator".to_owned());
            send_frame(
                &mut ws,
                &ClientFrame::AddKanbanComment {
                    task_id,
                    author,
                    body: text,
                },
            )
            .await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::KanbanTaskDetail { task, comments } => {
                    println!(
                        "Added comment to `{}` ({} total comments).",
                        task.title,
                        comments.len()
                    );
                }
                ServerFrame::KanbanTaskUpdated { task } => {
                    println!("Added comment to `{}`.", task.title);
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        KanbanAction::Reply {
            task_id,
            message,
            no_resume,
        } => {
            let resume = !no_resume;
            send_frame(
                &mut ws,
                &ClientFrame::ReplyKanbanTask {
                    task_id,
                    message,
                    resume,
                },
            )
            .await?;
            let (task, comments) = loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::KanbanTaskDetail { task, comments } if task.id == task_id => {
                        break (task, comments);
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            };
            if json_output {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "task": task,
                        "comments": comments,
                        "resumed": resume,
                    }))?
                );
            } else {
                let verb = if resume {
                    "Replied & resumed"
                } else {
                    "Replied to"
                };
                println!(
                    "{verb} task `{}` ({}) -> {} ({} comments).",
                    task.title,
                    task.id,
                    task.status.as_str(),
                    comments.len()
                );
            }
        }
        KanbanAction::Dispatch { board } => {
            send_frame(&mut ws, &ClientFrame::DispatchKanban { board }).await?;
            send_frame(&mut ws, &ClientFrame::Ping).await?;
            let mut printed = false;
            loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::KanbanBoard { board, tasks } => {
                        print_kanban_tasks(&board, &tasks, &std::collections::HashMap::new());
                        printed = true;
                    }
                    ServerFrame::KanbanTaskUpdated { task } => {
                        println!(
                            "Dispatched task `{}` ({}) -> {}.",
                            task.title,
                            task.id,
                            task.status.as_str()
                        );
                        printed = true;
                    }
                    ServerFrame::Pong => {
                        if !printed {
                            println!("Kanban dispatch complete.");
                        }
                        break;
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            }
        }
        KanbanAction::Delete { task_id } => {
            send_frame(&mut ws, &ClientFrame::DeleteKanbanTask { task_id }).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::KanbanTaskDeleted { task_id } => {
                    println!("Deleted Kanban task {task_id}.");
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        KanbanAction::Contract { task_id, contract } => {
            let trimmed = contract.trim();
            let completion_contract = if trimmed.eq_ignore_ascii_case("clear")
                || trimmed.eq_ignore_ascii_case("none")
                || trimmed.is_empty()
            {
                None
            } else {
                Some(trimmed.to_owned())
            };
            send_frame(
                &mut ws,
                &ClientFrame::SetKanbanContract {
                    task_id,
                    completion_contract: completion_contract.clone(),
                },
            )
            .await?;
            let contracts = loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::KanbanContracts { contracts } => break contracts,
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            };
            if json_output {
                let entry = contracts.into_iter().find(|(id, _)| *id == task_id);
                println!("{}", serde_json::to_string_pretty(&entry)?);
            } else if let Some(repo) = completion_contract {
                println!("Set CI completion contract `{repo}` on Kanban task {task_id}.");
            } else {
                println!("Cleared CI completion contract on Kanban task {task_id}.");
            }
        }
    }
    Ok(())
}

fn print_hooks(hooks: &[HookConfig]) {
    if hooks.is_empty() {
        println!("No event hooks configured.");
        return;
    }
    for h in hooks {
        let state = if h.enabled { "on " } else { "off" };
        let events: Vec<&str> = h.events.iter().map(|e| e.as_str()).collect();
        let target = match &h.action {
            HookAction::Shell {
                command,
                timeout_secs,
                fail_open,
            } => {
                let policy = if *fail_open { ", fail-open" } else { "" };
                format!("shell({timeout_secs}s{policy}): {command}")
            }
            HookAction::Webhook {
                url,
                secret_env,
                timeout_secs,
            } => format!(
                "webhook({timeout_secs}s, secret={}): {url}",
                secret_env.as_deref().unwrap_or("none")
            ),
        };
        println!(
            "{} [{}] {:<18} events=[{}] {}",
            h.id,
            state,
            h.name,
            events.join(","),
            target
        );
    }
}

/// Next reply to a hook request. Session notices broadcast while the daemon applies a
/// hook change (e.g. "Tool hooks changed") may arrive first and are skipped.
async fn recv_hook_reply(ws: &mut crate::client::WsStream) -> Result<ServerFrame> {
    loop {
        let frame = recv_frame(ws).await?;
        if matches!(
            frame,
            ServerFrame::HooksList { .. }
                | ServerFrame::HookTested { .. }
                | ServerFrame::Error { .. }
        ) {
            return Ok(frame);
        }
    }
}

pub async fn run_hook_command(url: &str, action: HookActionCmd) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    match action {
        HookActionCmd::List => {
            send_frame(&mut ws, &ClientFrame::ListHooks).await?;
            match recv_hook_reply(&mut ws).await? {
                ServerFrame::HooksList { hooks } => print_hooks(&hooks),
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        HookActionCmd::AddShell {
            name,
            events,
            cmd,
            timeout,
            fail_open,
        } => {
            let parsed_events = parse_hook_events_csv(&events)?;
            let id = format!("hook-{}", &Uuid::new_v4().simple().to_string()[..8]);
            let hook = HookConfig {
                id: id.clone(),
                name: name.clone(),
                enabled: true,
                events: parsed_events,
                action: HookAction::Shell {
                    command: cmd,
                    timeout_secs: timeout,
                    fail_open,
                },
            };
            send_frame(&mut ws, &ClientFrame::UpsertHook { hook }).await?;
            match recv_hook_reply(&mut ws).await? {
                ServerFrame::HooksList { hooks } => {
                    println!(
                        "Saved shell hook `{name}` (id={id}, {} total hooks).",
                        hooks.len()
                    );
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        HookActionCmd::AddWebhook {
            name,
            events,
            url: webhook_url,
            secret_env,
            timeout,
        } => {
            let parsed_events = parse_hook_events_csv(&events)?;
            let id = format!("hook-{}", &Uuid::new_v4().simple().to_string()[..8]);
            let hook = HookConfig {
                id: id.clone(),
                name: name.clone(),
                enabled: true,
                events: parsed_events,
                action: HookAction::Webhook {
                    url: webhook_url,
                    secret_env,
                    timeout_secs: timeout,
                },
            };
            send_frame(&mut ws, &ClientFrame::UpsertHook { hook }).await?;
            match recv_hook_reply(&mut ws).await? {
                ServerFrame::HooksList { hooks } => {
                    println!(
                        "Saved webhook hook `{name}` (id={id}, {} total hooks).",
                        hooks.len()
                    );
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        HookActionCmd::Toggle { id, enabled } => {
            send_frame(&mut ws, &ClientFrame::ListHooks).await?;
            let hooks = match recv_hook_reply(&mut ws).await? {
                ServerFrame::HooksList { hooks } => hooks,
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            };
            let mut hook = hooks
                .into_iter()
                .find(|h| h.id == id || h.name == id)
                .with_context(|| format!("hook `{id}` not found"))?;
            hook.enabled = enabled;
            let hook_name = hook.name.clone();
            let hook_id = hook.id.clone();
            send_frame(&mut ws, &ClientFrame::UpsertHook { hook }).await?;
            match recv_hook_reply(&mut ws).await? {
                ServerFrame::HooksList { .. } => {
                    println!(
                        "Hook `{hook_name}` ({hook_id}) is now {}.",
                        if enabled { "enabled" } else { "disabled" }
                    );
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        HookActionCmd::Test { id } => {
            send_frame(&mut ws, &ClientFrame::TestHook { id }).await?;
            match recv_hook_reply(&mut ws).await? {
                ServerFrame::HookTested { id, ok, detail } => {
                    if ok {
                        println!("Hook `{id}` test PASSED: {detail}");
                    } else {
                        bail!("hook `{id}` test FAILED: {detail}");
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        HookActionCmd::Delete { id } => {
            send_frame(&mut ws, &ClientFrame::DeleteHook { id: id.clone() }).await?;
            match recv_hook_reply(&mut ws).await? {
                ServerFrame::HooksList { hooks } => {
                    println!("Deleted hook `{id}` ({} remaining).", hooks.len());
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
    }
    Ok(())
}

fn print_goal(session_id: Uuid, goal: Option<SessionGoal>) {
    let Some(g) = goal else {
        println!("Session {session_id}: no active goal.");
        return;
    };
    println!(
        "Goal [{}] ({}/{} turns): {}",
        g.status.as_str(),
        g.turns_used,
        g.max_turns,
        g.objective
    );
    if let Some(v) = &g.contract.verification {
        println!("  verify     : {v}");
    }
    if let Some(c) = &g.contract.constraints {
        println!("  constraints: {c}");
    }
    if let Some(b) = &g.contract.boundaries {
        println!("  boundaries : {b}");
    }
    if let Some(s) = &g.contract.stop_when {
        println!("  stop_when  : {s}");
    }
    if !g.quality_gates.is_empty() {
        println!("  gates ({}):", g.quality_gates.len());
        for (idx, cmd) in g.quality_gates.iter().enumerate() {
            println!("    {idx}: {cmd}");
        }
    }
    if !g.staged_gates.is_empty() {
        println!("  repo gates (.hespa.toml, {}):", g.staged_gates.len());
        for gate in &g.staged_gates {
            println!("    - {}", gate.label());
        }
    }
    if let Some(summary) = &g.last_gate_summary {
        println!("  last_gate  : {summary}");
    }
}

impl GoalActionCmd {
    /// Session reference the action targets.
    fn session_ref(&self) -> &str {
        match self {
            Self::Set { session, .. }
            | Self::Status { session }
            | Self::Pause { session }
            | Self::Resume { session }
            | Self::Clear { session }
            | Self::GateAdd { session, .. } => session,
        }
    }
}

pub async fn run_goal_command(url: &str, action: GoalActionCmd) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    let session_id = resolve_session(&mut ws, action.session_ref())
        .await?
        .session
        .id;
    let frame = match action {
        GoalActionCmd::Set {
            session: _,
            objective,
            verify,
            constraints,
            boundaries,
            stop_when,
            gates,
            max_turns,
        } => ClientFrame::SetGoal {
            session_id,
            objective,
            contract: GoalContract {
                verification: verify,
                constraints,
                boundaries,
                stop_when,
            },
            subgoals: Vec::new(),
            quality_gates: gates,
            max_turns,
        },
        GoalActionCmd::Status { .. } => ClientFrame::GoalAction {
            session_id,
            action: GoalActionKind::Status,
        },
        GoalActionCmd::Pause { .. } => ClientFrame::GoalAction {
            session_id,
            action: GoalActionKind::Pause,
        },
        GoalActionCmd::Resume { .. } => ClientFrame::GoalAction {
            session_id,
            action: GoalActionKind::Resume,
        },
        GoalActionCmd::Clear { .. } => ClientFrame::GoalAction {
            session_id,
            action: GoalActionKind::Clear,
        },
        GoalActionCmd::GateAdd { cmd, .. } => ClientFrame::GoalAction {
            session_id,
            action: GoalActionKind::AddGate { command: cmd },
        },
    };
    send_frame(&mut ws, &frame).await?;
    loop {
        match recv_frame(&mut ws).await? {
            ServerFrame::GoalUpdated {
                session_id: updated,
                goal,
            } if updated == session_id => {
                print_goal(session_id, goal);
                return Ok(());
            }
            ServerFrame::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
    }
}

fn print_loop(session_id: Uuid, session_loop: Option<SessionLoop>) {
    let Some(l) = session_loop else {
        println!("Session {session_id}: no active loop.");
        return;
    };
    let cadence = l.interval_secs.map_or_else(
        || format!("self-paced ({}s)", l.current_delay_secs),
        |s| format!("every {s}s"),
    );
    let ticks = if l.max_ticks == 0 {
        format!("{}/inf", l.ticks_fired)
    } else {
        format!("{}/{}", l.ticks_fired, l.max_ticks)
    };
    println!(
        "Loop [{}] ({cadence}, ticks={ticks}, next={}): {}",
        l.status.as_str(),
        l.next_run_at.format("%Y-%m-%d %H:%M:%S UTC"),
        l.prompt
    );
}

impl LoopActionCmd {
    /// Session reference the action targets.
    fn session_ref(&self) -> &str {
        match self {
            Self::Set { session, .. }
            | Self::Status { session }
            | Self::Pause { session }
            | Self::Resume { session }
            | Self::Stop { session } => session,
        }
    }
}

pub async fn run_loop_command(url: &str, action: LoopActionCmd) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    let session_id = resolve_session(&mut ws, action.session_ref())
        .await?
        .session
        .id;
    let frame = match action {
        LoopActionCmd::Set {
            session: _,
            prompt,
            every,
            times,
            forever,
        } => {
            let max_ticks = if forever {
                0
            } else {
                times.unwrap_or(DEFAULT_LOOP_MAX_TICKS)
            };
            ClientFrame::SetLoop {
                session_id,
                prompt,
                interval_secs: every,
                max_ticks,
            }
        }
        LoopActionCmd::Status { .. } => ClientFrame::LoopAction {
            session_id,
            action: LoopActionKind::Status,
        },
        LoopActionCmd::Pause { .. } => ClientFrame::LoopAction {
            session_id,
            action: LoopActionKind::Pause,
        },
        LoopActionCmd::Resume { .. } => ClientFrame::LoopAction {
            session_id,
            action: LoopActionKind::Resume,
        },
        LoopActionCmd::Stop { .. } => ClientFrame::LoopAction {
            session_id,
            action: LoopActionKind::Stop,
        },
    };
    send_frame(&mut ws, &frame).await?;
    loop {
        match recv_frame(&mut ws).await? {
            ServerFrame::LoopUpdated {
                session_id: updated,
                session_loop,
            } if updated == session_id => {
                print_loop(session_id, session_loop);
                return Ok(());
            }
            ServerFrame::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
    }
}

pub async fn run_export_command(
    url: &str,
    session: &str,
    format: CliExportFormat,
    out: Option<PathBuf>,
    no_redact: bool,
) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    let session_id = resolve_session(&mut ws, session).await?.session.id;
    send_frame(
        &mut ws,
        &ClientFrame::ExportSession {
            session_id,
            format: format.into(),
            redact_secrets: !no_redact,
        },
    )
    .await?;
    match recv_frame(&mut ws).await? {
        ServerFrame::SessionExported {
            filename,
            content,
            redacted_count,
            ..
        } => {
            if let Some(path) = out {
                if let Some(parent) = path.parent()
                    && !parent.as_os_str().is_empty()
                {
                    fs::create_dir_all(parent)?;
                }
                fs::write(&path, &content)
                    .with_context(|| format!("failed writing export to {}", path.display()))?;
                println!(
                    "Exported {} ({} bytes, {} secrets redacted).",
                    path.display(),
                    content.len(),
                    redacted_count
                );
            } else {
                print!("{content}");
                eprintln!(
                    "[export] {filename} ({} bytes, {redacted_count} secrets redacted)",
                    content.len()
                );
            }
            Ok(())
        }
        ServerFrame::Error { message, .. } => bail!("{message}"),
        other => bail!("unexpected reply: {other:?}"),
    }
}

pub async fn run_btw_command(url: &str, session: &str, question: String) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    let session_id = resolve_session(&mut ws, session).await?.session.id;
    send_frame(
        &mut ws,
        &ClientFrame::AskBtw {
            session_id,
            question,
        },
    )
    .await?;
    match recv_frame(&mut ws).await? {
        ServerFrame::BtwReply { answer, error, .. } => {
            if let Some(err) = error {
                bail!("btw failed: {err}");
            }
            println!("{answer}");
            Ok(())
        }
        ServerFrame::Error { message, .. } => bail!("{message}"),
        other => bail!("unexpected reply: {other:?}"),
    }
}

pub async fn run_handoff_command(
    url: &str,
    session: &str,
    target: CliHandoffTarget,
    chat_id: Option<String>,
) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    let session_id = resolve_session(&mut ws, session).await?.session.id;
    send_frame(
        &mut ws,
        &ClientFrame::HandoffSession {
            session_id,
            target: target.into(),
            chat_id,
        },
    )
    .await?;
    match recv_frame(&mut ws).await? {
        ServerFrame::HandoffResult {
            target, ok, detail, ..
        } => {
            if ok {
                println!("Handoff to {} succeeded: {detail}", target.as_str());
                Ok(())
            } else {
                bail!("handoff to {} failed: {detail}", target.as_str());
            }
        }
        ServerFrame::Error { message, .. } => bail!("{message}"),
        other => bail!("unexpected reply: {other:?}"),
    }
}

pub async fn run_epic_command(
    url: &str,
    bot: &str,
    coder: Option<String>,
    reviewer: Option<String>,
    board: Option<String>,
    spec: String,
) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    let architect = find_bot_by_name_or_id(&mut ws, bot).await?;
    let coder_bot_id = match coder {
        Some(ref c) => Some(find_bot_by_name_or_id(&mut ws, c).await?.id),
        None => None,
    };
    let reviewer_bot_id = match reviewer {
        Some(ref r) => Some(find_bot_by_name_or_id(&mut ws, r).await?.id),
        None => None,
    };

    send_frame(
        &mut ws,
        &ClientFrame::PlanEpic {
            bot_id: architect.id,
            board,
            spec,
            coder_bot_id,
            reviewer_bot_id,
        },
    )
    .await?;

    match recv_frame(&mut ws).await? {
        ServerFrame::EpicPlanned { session, board } => {
            println!(
                "Epic planner started on `{}` (board={}, session={}).",
                architect.name, board, session.id
            );
            println!("Title: {}", session.title);
            Ok(())
        }
        ServerFrame::Error { message, .. } => bail!("{message}"),
        other => bail!("unexpected reply: {other:?}"),
    }
}

pub async fn run_playbook_command(
    url: &str,
    action: PlaybookAction,
    json_output: bool,
) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    match action {
        PlaybookAction::List => {
            send_frame(&mut ws, &ClientFrame::ListPlaybooks).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::PlaybooksList {
                    playbooks,
                    capabilities,
                } => {
                    if json_output {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&json!({
                                "playbooks": playbooks,
                                "capabilities": capabilities,
                            }))?
                        );
                        return Ok(());
                    }
                    println!("Playbooks dir: {}", capabilities.playbooks_dir);
                    if playbooks.is_empty() {
                        println!("No Playbooks yet. Create one with `hespa playbook init <name>`.");
                    } else {
                        for p in playbooks {
                            let tags = p
                                .top_tags
                                .iter()
                                .take(5)
                                .map(|(t, c)| format!("{t}({c})"))
                                .collect::<Vec<_>>()
                                .join(", ");
                            println!(
                                "  {:<20} {:>3} obs | {:>2} guides | {:>2} queued{}",
                                p.slug,
                                p.observation_count,
                                p.guide_count,
                                p.queue_pending,
                                if tags.is_empty() {
                                    String::new()
                                } else {
                                    format!("  [{tags}]")
                                }
                            );
                        }
                    }
                    Ok(())
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        PlaybookAction::Init { name } => {
            send_frame(&mut ws, &ClientFrame::InitPlaybook { name }).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::PlaybookDetail { summary, .. } => {
                    println!(
                        "Initialized Playbook `{}` ({} obs, {} guides).",
                        summary.slug, summary.observation_count, summary.guide_count
                    );
                    Ok(())
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        PlaybookAction::Show { name } => {
            send_frame(&mut ws, &ClientFrame::GetPlaybook { name }).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::PlaybookDetail {
                    summary,
                    guides,
                    observations,
                    ..
                } => {
                    println!(
                        "Playbook `{}` — {} observations, {} guides, {} queued",
                        summary.slug,
                        summary.observation_count,
                        summary.guide_count,
                        summary.queue_pending
                    );
                    if !guides.is_empty() {
                        println!("\nGuides:");
                        for g in guides {
                            println!("  - {} ({})", g.title, g.rel_path);
                        }
                    }
                    if !observations.is_empty() {
                        println!("\nObservations:");
                        for o in observations {
                            println!(
                                "  - [{}] {} ({}) — {}",
                                o.source_kind.as_str(),
                                o.title,
                                o.creator,
                                o.rel_path
                            );
                        }
                    }
                    Ok(())
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        PlaybookAction::Search {
            playbook,
            query,
            context,
            limit,
        } => {
            send_frame(
                &mut ws,
                &ClientFrame::SearchPlaybook {
                    playbook,
                    query,
                    limit,
                    context,
                },
            )
            .await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::PlaybookSearchResults {
                    playbook,
                    query,
                    hits,
                } => {
                    if json_output {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&json!({
                                "playbook": playbook,
                                "query": query,
                                "hits": hits,
                            }))?
                        );
                        return Ok(());
                    }
                    if hits.is_empty() {
                        println!("No matches in Playbook `{playbook}` for \"{query}\".");
                        return Ok(());
                    }
                    println!("Playbook `{playbook}` search ({} hits):", hits.len());
                    for h in hits {
                        let ts = if h.time_range.is_empty() {
                            String::new()
                        } else {
                            format!(" [{}]", h.time_range)
                        };
                        println!("\n=== {} ({}){ts} ===", h.title, h.rel_path);
                        if let Some(body) = h.body {
                            println!("{body}");
                        } else {
                            println!("{}", h.snippet);
                        }
                    }
                    Ok(())
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        PlaybookAction::Ingest {
            playbook,
            target,
            bot,
            lang,
            text_only,
            vision,
            max_frames,
        } => {
            let bot_id = match bot {
                Some(ref b) => Some(find_bot_by_name_or_id(&mut ws, b).await?.id),
                None => None,
            };
            send_frame(
                &mut ws,
                &ClientFrame::IngestPlaybookSource {
                    playbook,
                    target,
                    bot_id,
                    lang,
                    vision,
                    text_only,
                    max_frames,
                },
            )
            .await?;
            loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::PlaybookIngestProgress { progress } => {
                        println!(
                            "[{} {}/{}] {}",
                            progress.stage,
                            progress.chapter_current,
                            progress.chapter_total,
                            progress.message
                        );
                    }
                    ServerFrame::PlaybookDetail { summary, .. } => {
                        println!(
                            "Done! Playbook `{}` now has {} observations and {} guides.",
                            summary.slug, summary.observation_count, summary.guide_count
                        );
                        return Ok(());
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            }
        }
        PlaybookAction::Queue { action } => match action {
            PlaybookQueueAction::Add { playbook, targets } => {
                send_frame(
                    &mut ws,
                    &ClientFrame::AddPlaybookQueue { playbook, targets },
                )
                .await?;
                match recv_frame(&mut ws).await? {
                    ServerFrame::PlaybookDetail { summary, .. } => {
                        println!(
                            "Queue updated for `{}` ({} pending items).",
                            summary.slug, summary.queue_pending
                        );
                        Ok(())
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    other => bail!("unexpected reply: {other:?}"),
                }
            }
            PlaybookQueueAction::Run {
                playbook,
                bot,
                lang,
                synthesize,
            } => {
                let bot_id = match bot {
                    Some(ref b) => Some(find_bot_by_name_or_id(&mut ws, b).await?.id),
                    None => None,
                };
                send_frame(
                    &mut ws,
                    &ClientFrame::RunPlaybookQueue {
                        playbook,
                        bot_id,
                        lang,
                        synthesize_after: synthesize,
                    },
                )
                .await?;
                loop {
                    match recv_frame(&mut ws).await? {
                        ServerFrame::PlaybookIngestProgress { progress } => {
                            println!(
                                "[{} {}/{}] {}",
                                progress.stage,
                                progress.chapter_current,
                                progress.chapter_total,
                                progress.message
                            );
                        }
                        ServerFrame::PlaybookDetail { summary, .. } => {
                            println!(
                                "Queue complete for `{}` ({} obs, {} guides, {} remaining).",
                                summary.slug,
                                summary.observation_count,
                                summary.guide_count,
                                summary.queue_pending
                            );
                            return Ok(());
                        }
                        ServerFrame::Error { message, .. } => bail!("{message}"),
                        _ => {}
                    }
                }
            }
        },
        PlaybookAction::Synthesize {
            playbook,
            topic,
            bot,
            lang,
            min_sources,
        } => {
            let bot_id = match bot {
                Some(ref b) => Some(find_bot_by_name_or_id(&mut ws, b).await?.id),
                None => None,
            };
            send_frame(
                &mut ws,
                &ClientFrame::SynthesizePlaybook {
                    playbook,
                    topic,
                    bot_id,
                    lang,
                    min_guide_sources: min_sources,
                },
            )
            .await?;
            loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::PlaybookIngestProgress { progress } => {
                        println!("[{}] {}", progress.stage, progress.message);
                    }
                    ServerFrame::PlaybookDetail { summary, .. } => {
                        println!(
                            "Synthesized Playbook `{}` ({} obs, {} guides).",
                            summary.slug, summary.observation_count, summary.guide_count
                        );
                        return Ok(());
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            }
        }
        PlaybookAction::Consult {
            playbook,
            question,
            bot,
            lang,
            limit,
        } => {
            let bot_id = match bot {
                Some(ref b) => Some(find_bot_by_name_or_id(&mut ws, b).await?.id),
                None => None,
            };
            send_frame(
                &mut ws,
                &ClientFrame::ConsultPlaybook {
                    playbook,
                    question,
                    bot_id,
                    lang,
                    limit,
                },
            )
            .await?;
            loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::PlaybookConsultResult { answer, .. } => {
                        println!("{answer}");
                        return Ok(());
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            }
        }
        PlaybookAction::Contribute {
            playbook,
            title,
            body,
            tags,
            stack,
            skill,
        } => {
            send_frame(
                &mut ws,
                &ClientFrame::ContributePlaybook {
                    playbook,
                    title,
                    body,
                    tags,
                    stack,
                    skill_level: skill,
                },
            )
            .await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::PlaybookDetail { summary, .. } => {
                    println!(
                        "Contributed observation to `{}` (now {} obs).",
                        summary.slug, summary.observation_count
                    );
                    Ok(())
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hook_events_csv_with_colon_and_underscore_aliases() -> Result<()> {
        let events = parse_hook_events_csv("tool:pre, turn_end, kanban-done, tool_pre")?;
        assert_eq!(
            events,
            vec![
                HookEvent::ToolPre,
                HookEvent::TurnEnd,
                HookEvent::KanbanDone
            ]
        );
        assert!(parse_hook_events_csv("not_an_event").is_err());
        assert!(parse_hook_events_csv(" , ").is_err());
        Ok(())
    }

    #[test]
    fn workspace_mode_resolution_matches_flags() {
        assert_eq!(
            workspace_mode_from_args(false, None),
            KanbanWorkspaceMode::BotCwd
        );
        assert_eq!(
            workspace_mode_from_args(true, None),
            KanbanWorkspaceMode::Worktree
        );
        assert_eq!(
            workspace_mode_from_args(false, Some("/tmp/repo".to_owned())),
            KanbanWorkspaceMode::Dir {
                path: "/tmp/repo".to_owned()
            }
        );
    }

    #[test]
    fn cli_v04_enum_conversions_match_proto() {
        assert_eq!(
            KanbanStatus::from(CliKanbanStatus::Review),
            KanbanStatus::Review
        );
        assert_eq!(
            KanbanStatus::from(CliKanbanStatus::Archived),
            KanbanStatus::Archived
        );
        assert_eq!(
            ExportFormat::from(CliExportFormat::Md),
            ExportFormat::Markdown
        );
        assert_eq!(
            ExportFormat::from(CliExportFormat::Html),
            ExportFormat::Html
        );
        assert_eq!(
            HandoffTarget::from(CliHandoffTarget::Telegram),
            HandoffTarget::Telegram
        );
        assert_eq!(
            HandoffTarget::from(CliHandoffTarget::Discord),
            HandoffTarget::Discord
        );
        assert_eq!(
            format_workspace_mode(&KanbanWorkspaceMode::BotCwd),
            "bot workspace"
        );
        assert_eq!(
            format_workspace_mode(&KanbanWorkspaceMode::Worktree),
            "git worktree"
        );
        assert_eq!(
            format_workspace_mode(&KanbanWorkspaceMode::Dir {
                path: "/tmp/repo".to_owned()
            }),
            "directory (/tmp/repo)"
        );
    }
}
