//! Protocol v5 CLI subcommands: Multi-Agent Kanban Board, Event-Hooks & Outbound
//! Webhooks, Ralph-Loop Goals (`/goal`), Recurring Session Loops (`/loop`),
//! Session Export (`/save`), Ephemeral Side-Questions (`/btw`), and Bridge Handoffs (`/handoff`).

use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap::builder::BoolishValueParser;
use clap::{Args, Subcommand, ValueEnum};
use hespa_proto::{
    ClientFrame, DEFAULT_GOAL_MAX_TURNS, DEFAULT_HOOK_TIMEOUT_SECS, DEFAULT_LOOP_MAX_TICKS,
    ExportFormat, GoalActionKind, GoalContract, HandoffTarget, HookAction, HookConfig, HookEvent,
    KanbanBoardSettings, KanbanCiState, KanbanComment, KanbanGateIntegrityMode, KanbanMergeState,
    KanbanReviewVerdict, KanbanShipMode, KanbanShipState, KanbanStatus, KanbanTask,
    KanbanWorkspaceMode, LoopActionKind, ServerFrame, SessionGoal, SessionLoop, SessionPark,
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
    Show { task_id: TaskRef },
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
        task_id: TaskRef,

        #[arg(value_enum)]
        status: CliKanbanStatus,

        #[arg(long)]
        comment: Option<String>,
    },
    /// Append a comment to a Kanban task.
    Comment { task_id: TaskRef, text: String },
    /// Reply to a Kanban task with a human decision and immediately resume the bot (unless `--no-resume`).
    Reply {
        task_id: TaskRef,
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
    Delete { task_id: TaskRef },
    /// Set or clear a GitHub CI completion contract (`owner/repo` or `clear`) for a Kanban task.
    Contract {
        task_id: TaskRef,
        /// Target GitHub `owner/repo` whose CI checks must pass before `done`, or `clear`.
        contract: String,
    },
    /// Approve a task in review (moves it to `done` or into the ship pipeline).
    Approve {
        task_id: TaskRef,
        /// Optional review summary recorded on the task.
        #[arg(long)]
        summary: Option<String>,
    },
    /// Request changes on a task in review; findings go back to the coder's session.
    Changes {
        task_id: TaskRef,
        /// A finding the coder must fix (repeat for several findings).
        #[arg(long = "finding", required = true)]
        findings: Vec<String>,
        /// Optional review summary recorded on the task.
        #[arg(long)]
        summary: Option<String>,
    },
    /// Push the task's worktree branch and open its pull request now.
    Ship { task_id: TaskRef },
    /// Poll the task's pull request checks right away.
    Recheck { task_id: TaskRef },
    /// Add a shipped task to the merge queue (merges once CI is green).
    Merge { task_id: TaskRef },
}

/// `hespa epic` subcommands; without one, `hespa epic --bot <architect> "<spec>"` plans an epic.
#[derive(Debug, Subcommand)]
pub enum EpicAction {
    /// Print the epic morning digest (PRs, CI state, blockers, decisions needed).
    Report {
        /// Board name (omit for every board with tasks).
        board: Option<String>,
    },
    /// Show or change per-board ship pipeline settings (no flags = show current settings).
    Settings {
        /// Board (epic) name.
        board: String,
        #[command(flatten)]
        patch: BoardSettingsPatch,
    },
    /// List epic plans (planned DAGs) and their approval state.
    Plans,
    /// Approve a board's pending plan: its planned tasks start as dependencies finish.
    Approve {
        /// Board (epic) name.
        board: String,
    },
    /// Reject a board's plan: removes the planned tasks; feedback makes the architect re-plan.
    Reject {
        /// Board (epic) name.
        board: String,
        /// What the architect should change (omit to just discard the plan).
        #[arg(long)]
        feedback: Option<String>,
    },
}

/// Arguments that plan a new epic (`hespa epic --bot <architect> "<spec>"`).
#[derive(Debug, Args)]
pub struct EpicPlanArgs {
    /// Architect bot name or UUID that decomposes the epic into Kanban tasks.
    #[arg(long, required = true)]
    pub bot: Option<String>,

    /// High-level feature specification or architectural brief.
    #[arg(required = true)]
    pub spec: Option<String>,

    /// Default coder bot name or UUID for generated tasks.
    #[arg(long)]
    pub coder: Option<String>,

    /// Optional cross-engine reviewer bot name or UUID for generated tasks.
    #[arg(long)]
    pub reviewer: Option<String>,

    /// Target Kanban board name (defaults to `default`).
    #[arg(long)]
    pub board: Option<String>,

    /// How approved tasks leave the board (`pr` opens pull requests, `none` keeps them local).
    #[arg(long, value_enum)]
    pub ship: Option<CliShipMode>,

    /// Merge shipped pull requests automatically once CI is green (`true`/`false`).
    #[arg(long, value_parser = BoolishValueParser::new())]
    pub auto_merge: Option<bool>,

    /// Start the planned tasks without waiting for plan approval (overnight runs).
    #[arg(long)]
    pub auto_approve: bool,
}

/// Ship mode accepted by `hespa epic --ship`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum CliShipMode {
    Pr,
    None,
}

impl From<CliShipMode> for KanbanShipMode {
    fn from(value: CliShipMode) -> Self {
        match value {
            CliShipMode::Pr => Self::Pr,
            CliShipMode::None => Self::None,
        }
    }
}

/// One board-setting override: fall back to the inherited value, or set an explicit one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingPatch<T> {
    Inherit,
    Set(T),
}

impl<T> SettingPatch<T> {
    fn into_option(self) -> Option<T> {
        match self {
            Self::Inherit => None,
            Self::Set(value) => Some(value),
        }
    }
}

fn is_inherit(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "inherit" | "default" | "unset"
    )
}

fn parse_ship_setting(raw: &str) -> Result<SettingPatch<KanbanShipMode>, String> {
    if is_inherit(raw) {
        return Ok(SettingPatch::Inherit);
    }
    KanbanShipMode::parse_str(raw)
        .map(SettingPatch::Set)
        .ok_or_else(|| format!("expected `pr`, `none` or `inherit`, got `{raw}`"))
}

fn parse_integrity_setting(raw: &str) -> Result<SettingPatch<KanbanGateIntegrityMode>, String> {
    if is_inherit(raw) {
        return Ok(SettingPatch::Inherit);
    }
    KanbanGateIntegrityMode::parse_str(raw)
        .map(SettingPatch::Set)
        .ok_or_else(|| format!("expected `flag`, `fail`, `off` or `inherit`, got `{raw}`"))
}

fn parse_bool_setting(raw: &str) -> Result<SettingPatch<bool>, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "inherit" | "default" | "unset" => Ok(SettingPatch::Inherit),
        "on" | "true" | "yes" | "1" => Ok(SettingPatch::Set(true)),
        "off" | "false" | "no" | "0" => Ok(SettingPatch::Set(false)),
        _ => Err(format!("expected `on`, `off` or `inherit`, got `{raw}`")),
    }
}

fn parse_labels_setting(raw: &str) -> Result<SettingPatch<Vec<String>>, String> {
    if is_inherit(raw) {
        return Ok(SettingPatch::Inherit);
    }
    if raw.trim().eq_ignore_ascii_case("none") {
        return Ok(SettingPatch::Set(Vec::new()));
    }
    Ok(SettingPatch::Set(
        raw.split(',')
            .map(str::trim)
            .filter(|label| !label.is_empty())
            .map(str::to_owned)
            .collect(),
    ))
}

fn parse_rounds_setting(raw: &str) -> Result<SettingPatch<u32>, String> {
    if is_inherit(raw) {
        return Ok(SettingPatch::Inherit);
    }
    raw.trim()
        .parse::<u32>()
        .map(SettingPatch::Set)
        .map_err(|_| format!("expected a non-negative number or `inherit`, got `{raw}`"))
}

/// Flags of `hespa epic settings <board>`; every omitted flag keeps the current value.
#[derive(Debug, Clone, Default, Args)]
pub struct BoardSettingsPatch {
    /// Ship mode: `pr`, `none` or `inherit`.
    #[arg(long, value_name = "pr|none|inherit", value_parser = parse_ship_setting)]
    pub ship: Option<SettingPatch<KanbanShipMode>>,

    /// Merge queue: `on`, `off` or `inherit`.
    #[arg(long, value_name = "on|off|inherit", value_parser = parse_bool_setting)]
    pub auto_merge: Option<SettingPatch<bool>>,

    /// Open pull requests as drafts: `on`, `off` or `inherit`.
    #[arg(long, value_name = "on|off|inherit", value_parser = parse_bool_setting)]
    pub draft: Option<SettingPatch<bool>>,

    /// Pull request labels: comma-separated list, `none` or `inherit`.
    #[arg(long, value_name = "a,b|none|inherit", value_parser = parse_labels_setting)]
    pub labels: Option<SettingPatch<Vec<String>>>,

    /// Maximum `changes` review rounds before escalating: a number or `inherit`.
    #[arg(long, value_name = "N|inherit", value_parser = parse_rounds_setting)]
    pub max_review_rounds: Option<SettingPatch<u32>>,

    /// Maximum CI-fix rounds before escalating: a number or `inherit`.
    #[arg(long, value_name = "N|inherit", value_parser = parse_rounds_setting)]
    pub max_ci_fix_rounds: Option<SettingPatch<u32>>,

    /// Start epic plans without approval: `on`, `off` or `inherit`.
    #[arg(long, value_name = "on|off|inherit", value_parser = parse_bool_setting)]
    pub auto_approve_plan: Option<SettingPatch<bool>>,

    /// Conflict-resolver turns before a rebase conflict escalates (0 = no limit): a number or `inherit`.
    #[arg(long, value_name = "N|inherit", value_parser = parse_rounds_setting)]
    pub max_conflict_rounds: Option<SettingPatch<u32>>,

    /// Gate-integrity check (deleted tests, new skips, gate/CI config changes): `flag`
    /// (wait for the operator), `fail` (back to the coder), `off` or `inherit`.
    #[arg(long, value_name = "flag|fail|off|inherit", value_parser = parse_integrity_setting)]
    pub gate_integrity: Option<SettingPatch<KanbanGateIntegrityMode>>,
}

impl BoardSettingsPatch {
    /// Whether no flag was given (show-only invocation).
    pub const fn is_empty(&self) -> bool {
        self.ship.is_none()
            && self.auto_merge.is_none()
            && self.draft.is_none()
            && self.labels.is_none()
            && self.max_review_rounds.is_none()
            && self.max_ci_fix_rounds.is_none()
            && self.auto_approve_plan.is_none()
            && self.max_conflict_rounds.is_none()
            && self.gate_integrity.is_none()
    }

    /// Applies every given flag onto `settings`, leaving omitted ones untouched.
    pub fn apply(self, settings: &mut KanbanBoardSettings) {
        if let Some(patch) = self.ship {
            settings.ship = patch.into_option();
        }
        if let Some(patch) = self.auto_merge {
            settings.auto_merge = patch.into_option();
        }
        if let Some(patch) = self.draft {
            settings.draft = patch.into_option();
        }
        if let Some(patch) = self.labels {
            settings.labels = patch.into_option();
        }
        if let Some(patch) = self.max_review_rounds {
            settings.max_review_rounds = patch.into_option();
        }
        if let Some(patch) = self.max_ci_fix_rounds {
            settings.max_ci_fix_rounds = patch.into_option();
        }
        if let Some(patch) = self.auto_approve_plan {
            settings.auto_approve_plan = patch.into_option();
        }
        if let Some(patch) = self.max_conflict_rounds {
            settings.max_conflict_rounds = patch.into_option();
        }
        if let Some(patch) = self.gate_integrity {
            settings.gate_integrity = patch.into_option();
        }
    }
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
    #[value(alias = "awaiting_ci")]
    AwaitingCi,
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
            CliKanbanStatus::AwaitingCi => Self::AwaitingCi,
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
    Slack,
}

impl From<CliHandoffTarget> for HandoffTarget {
    fn from(value: CliHandoffTarget) -> Self {
        match value {
            CliHandoffTarget::Telegram => Self::Telegram,
            CliHandoffTarget::Discord => Self::Discord,
            CliHandoffTarget::Slack => Self::Slack,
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
            "{} [{:<11}] {:<8} {}{}{}{}",
            t.id,
            t.status.as_str(),
            ws,
            t.title,
            goal_flag,
            waiting,
            ship_suffix(&t.ship)
        );
    }
}

/// Compact one-line ship summary (` [PR #12 ci=failing (lint) merge=queued]`), empty when unshipped.
fn ship_suffix(ship: &KanbanShipState) -> String {
    let mut parts = Vec::new();
    if let Some(number) = ship.pr_number {
        parts.push(format!("PR #{number}"));
    }
    if ship.ci != KanbanCiState::Unknown {
        if ship.failing_checks.is_empty() {
            parts.push(format!("ci={}", ship.ci.as_str()));
        } else {
            parts.push(format!(
                "ci={} ({})",
                ship.ci.as_str(),
                ship.failing_checks.join(", ")
            ));
        }
    }
    if ship.merge != KanbanMergeState::None {
        parts.push(format!("merge={}", ship.merge.as_str()));
    }
    if ship.review_rounds > 0 {
        parts.push(format!("review={}", ship.review_rounds));
    }
    if ship.ci_fix_rounds > 0 {
        parts.push(format!("ci-fix={}", ship.ci_fix_rounds));
    }
    if ship.stack_parent.is_some() {
        parts.push("stacked".to_owned());
    }
    if ship.resolving {
        parts.push("resolving-conflict".to_owned());
    }
    let open_flags = ship.open_integrity_flags().len();
    if open_flags > 0 {
        parts.push(format!("integrity-flags={open_flags}"));
    }
    let feedback = ship.pr_feedback.len() + ship.pr_feedback_sent.len();
    if feedback > 0 {
        parts.push(format!("pr-feedback={feedback}"));
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!(" [{}]", parts.join(" "))
    }
}

/// Multi-line ship pipeline block for `hespa kanban show`.
fn ship_detail_lines(ship: &KanbanShipState) -> Vec<String> {
    let mut lines = Vec::new();
    if *ship == KanbanShipState::default() {
        return lines;
    }
    if let Some(number) = ship.pr_number {
        let mut line = format!("Ship     : PR #{number}");
        if let Some(base) = &ship.base_branch {
            line.push_str(&format!(" -> {base}"));
        }
        if let Some(sha) = &ship.head_sha {
            line.push_str(&format!(" @ {}", sha.get(..7).unwrap_or(sha)));
        }
        lines.push(line);
    }
    if ship.ci != KanbanCiState::Unknown
        || !ship.failing_checks.is_empty()
        || !ship.pending_checks.is_empty()
    {
        let mut detail = Vec::new();
        if !ship.failing_checks.is_empty() {
            detail.push(format!("failing: {}", ship.failing_checks.join(", ")));
        }
        if !ship.pending_checks.is_empty() {
            detail.push(format!("pending: {}", ship.pending_checks.join(", ")));
        }
        if detail.is_empty() {
            lines.push(format!("CI       : {}", ship.ci.as_str()));
        } else {
            lines.push(format!(
                "CI       : {} ({})",
                ship.ci.as_str(),
                detail.join("; ")
            ));
        }
    }
    if let Some(branch) = &ship.branch {
        lines.push(format!("Branch   : {branch}"));
    }
    if let Some(parent) = ship.stack_parent {
        let mut line = format!("Stacked  : on parent task {parent}");
        if let Some(sha) = &ship.stack_fork_sha {
            line.push_str(&format!(" (fork {})", sha.get(..7).unwrap_or(sha)));
        }
        lines.push(line);
    }
    if ship.resolving || ship.conflict_rounds > 0 {
        lines.push(format!(
            "Conflict : {}{} resolver round(s)",
            if ship.resolving { "resolving, " } else { "" },
            ship.conflict_rounds
        ));
    }
    if ship.merge != KanbanMergeState::None {
        lines.push(format!("Merge    : {}", ship.merge.as_str()));
    }
    if ship.review_rounds > 0 || ship.ci_fix_rounds > 0 {
        lines.push(format!(
            "Rounds   : review {}, ci-fix {}",
            ship.review_rounds, ship.ci_fix_rounds
        ));
    }
    if let Some(batch) = &ship.ci_batch {
        let names: Vec<&str> = batch.runs.iter().map(|r| r.name.as_str()).collect();
        lines.push(format!(
            "CI batch : {} failed run(s) at {} collected ({}); one fix turn follows",
            batch.runs.len(),
            batch.head_sha.get(..7).unwrap_or(&batch.head_sha),
            names.join(", ")
        ));
    }
    if !ship.pr_feedback.is_empty()
        || !ship.pr_feedback_sent.is_empty()
        || ship.pr_feedback_rounds > 0
    {
        let mut parts = Vec::new();
        if !ship.pr_feedback.is_empty() {
            parts.push(format!("{} collecting", ship.pr_feedback.len()));
        }
        if !ship.pr_feedback_sent.is_empty() {
            parts.push(format!("{} with the coder", ship.pr_feedback_sent.len()));
        }
        parts.push(format!(
            "{} round(s), {} answered",
            ship.pr_feedback_rounds, ship.pr_feedback_replied
        ));
        lines.push(format!("Feedback : {}", parts.join(", ")));
        for item in ship.pr_feedback.iter().chain(&ship.pr_feedback_sent) {
            let loc = match (&item.path, item.line) {
                (Some(p), Some(l)) => format!(" {p}:{l}"),
                (Some(p), None) => format!(" {p}"),
                _ => String::new(),
            };
            let first = item.body.lines().next().unwrap_or("");
            lines.push(format!(
                "           @{} ({}){loc}: {}",
                item.author,
                item.kind.as_str(),
                first.chars().take(100).collect::<String>()
            ));
        }
    }
    if !ship.integrity_flags.is_empty() {
        let open = ship.open_integrity_flags();
        lines.push(format!(
            "Integrity: {}",
            if open.is_empty() {
                "accepted by the operator".to_owned()
            } else {
                format!("{} finding(s) need the operator", open.len())
            }
        ));
        for flag in &ship.integrity_flags {
            let mark = if ship.integrity_accepted.contains(flag) {
                "accepted"
            } else {
                "open"
            };
            lines.push(format!("           [{mark}] {flag}"));
        }
    }
    if let Some(note) = &ship.note {
        lines.push(format!("Note     : {note}"));
    }
    if let Some(checked) = ship.checked_at {
        lines.push(format!(
            "Checked  : {}",
            checked.format("%Y-%m-%d %H:%M UTC")
        ));
    }
    lines
}

/// One-line result of a review verdict / ship / recheck / merge action.
fn task_action_line(verb: &str, task: &KanbanTask) -> String {
    let mut line = format!(
        "{verb} task `{}` ({}) -> {}{}",
        task.title,
        task.id,
        task.status.as_str(),
        ship_suffix(&task.ship)
    );
    if let Some(url) = &task.pr_url {
        line.push_str(&format!(" {url}"));
    }
    line.push('.');
    line
}

/// A Kanban task reference on the command line: a task UUID or a unique id prefix (as
/// shown by `hespa ps` and Needs You).
#[derive(Debug, Clone)]
pub struct TaskRef(String);

impl std::str::FromStr for TaskRef {
    type Err = std::convert::Infallible;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(Self(s.trim().to_owned()))
    }
}

impl PartialEq<Uuid> for TaskRef {
    fn eq(&self, other: &Uuid) -> bool {
        Uuid::parse_str(&self.0).is_ok_and(|id| id == *other)
    }
}

impl TaskRef {
    async fn resolve(&self, ws: &mut crate::client::WsStream) -> Result<Uuid> {
        if let Ok(id) = Uuid::parse_str(&self.0) {
            return Ok(id);
        }
        send_frame(ws, &ClientFrame::ListKanban { board: None }).await?;
        let tasks = recv_matching(ws, |frame| match frame {
            ServerFrame::KanbanBoard { tasks, .. } => Some(tasks),
            _ => None,
        })
        .await?;
        let ids: Vec<Uuid> = tasks.iter().map(|t| t.id).collect();
        resolve_id_prefix(&self.0, &ids, "Kanban task")
    }
}

/// The one id among `ids` that starts with `prefix` (case-insensitive, dashes optional).
pub(crate) fn resolve_id_prefix(prefix: &str, ids: &[Uuid], what: &str) -> Result<Uuid> {
    let needle = prefix.trim().to_ascii_lowercase().replace('-', "");
    if needle.is_empty() || !needle.chars().all(|c| c.is_ascii_hexdigit()) {
        bail!("`{prefix}` is not a {what} id or id prefix");
    }
    let matches: Vec<Uuid> = ids
        .iter()
        .copied()
        .filter(|id| id.simple().to_string().starts_with(&needle))
        .collect();
    match matches.as_slice() {
        [one] => Ok(*one),
        [] => bail!("no {what} matches `{prefix}`"),
        _ => bail!(
            "`{prefix}` matches {} {what}s; use more characters",
            matches.len()
        ),
    }
}

/// Waits for the reply `pick` accepts; skips the updates the daemon pushes to every
/// connection in between (they can arrive first while agents work).
async fn recv_matching<T>(
    ws: &mut crate::client::WsStream,
    mut pick: impl FnMut(ServerFrame) -> Option<T>,
) -> Result<T> {
    loop {
        match recv_frame(ws).await? {
            ServerFrame::Error { message, .. } => bail!("{message}"),
            frame => {
                if let Some(value) = pick(frame) {
                    return Ok(value);
                }
            }
        }
    }
}

/// Sends a task-scoped ship-pipeline frame and waits for the matching `KanbanTaskDetail`.
async fn send_task_action(
    ws: &mut crate::client::WsStream,
    frame: &ClientFrame,
    task_id: Uuid,
) -> Result<(KanbanTask, Vec<KanbanComment>)> {
    send_frame(ws, frame).await?;
    loop {
        match recv_frame(ws).await? {
            ServerFrame::KanbanTaskDetail { task, comments } if task.id == task_id => {
                return Ok((task, comments));
            }
            ServerFrame::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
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
            let (board, tasks) = recv_matching(&mut ws, |frame| match frame {
                ServerFrame::KanbanBoard { board, tasks } => Some((board, tasks)),
                _ => None,
            })
            .await?;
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
        KanbanAction::Show { task_id } => {
            let task_id = task_id.resolve(&mut ws).await?;
            send_frame(&mut ws, &ClientFrame::GetKanbanTask { task_id }).await?;
            let (task, comments) = recv_matching(&mut ws, |frame| match frame {
                ServerFrame::KanbanTaskDetail { task, comments } if task.id == task_id => {
                    Some((task, comments))
                }
                _ => None,
            })
            .await?;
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
            for line in ship_detail_lines(&task.ship) {
                println!("{line}");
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
                let parents: Vec<String> = task.parent_ids.iter().map(Uuid::to_string).collect();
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
            match crate::client::recv_matching(&mut ws, |f| {
                matches!(f, ServerFrame::KanbanTaskUpdated { .. })
            })
            .await?
            {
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
            let task_id = task_id.resolve(&mut ws).await?;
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
            let task = recv_matching(&mut ws, |frame| match frame {
                ServerFrame::KanbanTaskUpdated { task } if task.id == task_id => Some(task),
                _ => None,
            })
            .await?;
            println!(
                "Moved task `{}` ({}) -> {}.",
                task.title,
                task.id,
                task.status.as_str()
            );
        }
        KanbanAction::Comment { task_id, text } => {
            let task_id = task_id.resolve(&mut ws).await?;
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
            let task_id = task_id.resolve(&mut ws).await?;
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
            let mut started: Vec<KanbanTask> = Vec::new();
            let mut board_view = None;
            for frame in crate::client::recv_until_done(&mut ws).await? {
                match frame {
                    ServerFrame::KanbanBoard { board, tasks } => board_view = Some((board, tasks)),
                    ServerFrame::KanbanTaskUpdated { task }
                        if task.status == KanbanStatus::Running =>
                    {
                        match started.iter_mut().find(|t| t.id == task.id) {
                            Some(known) => *known = task,
                            None => started.push(task),
                        }
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            }
            for task in &started {
                println!(
                    "Dispatched task `{}` ({}) -> {}.",
                    task.title,
                    task.id,
                    task.status.as_str()
                );
            }
            if started.is_empty() {
                println!("No task was ready to dispatch.");
            }
            if let Some((board, tasks)) = board_view {
                print_kanban_tasks(&board, &tasks, &std::collections::HashMap::new());
            }
        }
        KanbanAction::Delete { task_id } => {
            let task_id = task_id.resolve(&mut ws).await?;
            send_frame(&mut ws, &ClientFrame::DeleteKanbanTask { task_id }).await?;
            let task_id = recv_matching(&mut ws, |frame| match frame {
                ServerFrame::KanbanTaskDeleted { task_id: deleted } if deleted == task_id => {
                    Some(deleted)
                }
                _ => None,
            })
            .await?;
            println!("Deleted Kanban task {task_id}.");
        }
        KanbanAction::Contract { task_id, contract } => {
            let task_id = task_id.resolve(&mut ws).await?;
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
                match crate::client::recv_matching(&mut ws, |f| {
                    matches!(f, ServerFrame::KanbanContracts { .. })
                })
                .await?
                {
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
        KanbanAction::Approve { task_id, summary } => {
            let task_id = task_id.resolve(&mut ws).await?;
            let frame = ClientFrame::KanbanReviewVerdict {
                task_id,
                verdict: KanbanReviewVerdict::Approve,
                findings: Vec::new(),
                summary,
            };
            let (task, comments) = send_task_action(&mut ws, &frame, task_id).await?;
            print_task_action("Approved", &task, &comments, json_output)?;
        }
        KanbanAction::Changes {
            task_id,
            findings,
            summary,
        } => {
            let task_id = task_id.resolve(&mut ws).await?;
            let frame = ClientFrame::KanbanReviewVerdict {
                task_id,
                verdict: KanbanReviewVerdict::Changes,
                findings,
                summary,
            };
            let (task, comments) = send_task_action(&mut ws, &frame, task_id).await?;
            print_task_action("Requested changes on", &task, &comments, json_output)?;
        }
        KanbanAction::Ship { task_id } => {
            let task_id = task_id.resolve(&mut ws).await?;
            let frame = ClientFrame::ShipKanbanTask { task_id };
            let (task, comments) = send_task_action(&mut ws, &frame, task_id).await?;
            print_task_action("Shipped", &task, &comments, json_output)?;
        }
        KanbanAction::Recheck { task_id } => {
            let task_id = task_id.resolve(&mut ws).await?;
            let frame = ClientFrame::RecheckKanbanCi { task_id };
            let (task, comments) = send_task_action(&mut ws, &frame, task_id).await?;
            print_task_action("Rechecked CI for", &task, &comments, json_output)?;
        }
        KanbanAction::Merge { task_id } => {
            let task_id = task_id.resolve(&mut ws).await?;
            let frame = ClientFrame::MergeKanbanTask { task_id };
            let (task, comments) = send_task_action(&mut ws, &frame, task_id).await?;
            print_task_action("Queued merge for", &task, &comments, json_output)?;
        }
    }
    Ok(())
}

fn print_task_action(
    verb: &str,
    task: &KanbanTask,
    comments: &[KanbanComment],
    json_output: bool,
) -> Result<()> {
    if json_output {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "task": task,
                "comments": comments,
            }))?
        );
    } else {
        println!("{}", task_action_line(verb, task));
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
        match crate::client::recv_matching(&mut ws, |f| {
            matches!(f, ServerFrame::GoalUpdated { .. })
        })
        .await?
        {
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
        match crate::client::recv_matching(&mut ws, |f| {
            matches!(f, ServerFrame::LoopUpdated { .. })
        })
        .await?
        {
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

pub async fn run_epic_command(url: &str, plan: EpicPlanArgs) -> Result<()> {
    let EpicPlanArgs {
        bot,
        spec,
        coder,
        reviewer,
        board,
        ship,
        auto_merge,
        auto_approve,
    } = plan;
    let bot = bot.context("`--bot <architect>` is required to plan an epic")?;
    let spec = spec.context("an epic specification is required")?;
    let mut ws = connect_and_hello(url).await?;
    let architect = find_bot_by_name_or_id(&mut ws, &bot).await?;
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
            ship: ship.map(Into::into),
            auto_merge,
            auto_approve: auto_approve.then_some(true),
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
            if auto_approve {
                println!("The plan starts without approval (auto-approve).");
            } else {
                println!(
                    "The plan waits for approval: `hespa epic plans`, then `hespa epic approve {board}`."
                );
            }
            Ok(())
        }
        ServerFrame::Error { message, .. } => bail!("{message}"),
        other => bail!("unexpected reply: {other:?}"),
    }
}

/// Runs `hespa epic report` / `hespa epic settings`.
pub async fn run_epic_action(url: &str, action: EpicAction, json_output: bool) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    match action {
        EpicAction::Report { board } => {
            send_frame(&mut ws, &ClientFrame::GetEpicReport { board }).await?;
            let report = loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::EpicReport { report } => break report,
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            };
            if json_output {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!("{}", report.markdown.trim_end());
            }
        }
        EpicAction::Settings { board, patch } => {
            let mut settings = request_board_settings(
                &mut ws,
                &ClientFrame::GetKanbanBoardSettings {
                    board: board.clone(),
                },
            )
            .await?;
            if !patch.is_empty() {
                settings.board.clone_from(&board);
                patch.apply(&mut settings);
                settings = request_board_settings(
                    &mut ws,
                    &ClientFrame::SetKanbanBoardSettings { settings },
                )
                .await?;
            }
            if json_output {
                println!("{}", serde_json::to_string_pretty(&settings)?);
            } else {
                for line in board_settings_lines(&settings) {
                    println!("{line}");
                }
            }
        }
        EpicAction::Plans => {
            let plans = request_kanban_plans(&mut ws, &ClientFrame::ListKanbanPlans).await?;
            print_kanban_plans(&plans, json_output)?;
        }
        EpicAction::Approve { board } => {
            let plans = request_kanban_plans(
                &mut ws,
                &ClientFrame::ApproveKanbanPlan {
                    board: board.clone(),
                },
            )
            .await?;
            if json_output {
                print_kanban_plans(&plans, true)?;
            } else {
                println!("Plan `{board}` approved; its tasks start as their dependencies finish.");
            }
        }
        EpicAction::Reject { board, feedback } => {
            let had_feedback = feedback.as_deref().is_some_and(|f| !f.trim().is_empty());
            let plans = request_kanban_plans(
                &mut ws,
                &ClientFrame::RejectKanbanPlan {
                    board: board.clone(),
                    feedback,
                },
            )
            .await?;
            if json_output {
                print_kanban_plans(&plans, true)?;
            } else if had_feedback {
                println!("Plan `{board}` rejected; feedback sent, the architect re-plans.");
            } else {
                println!("Plan `{board}` rejected; the planned tasks were removed.");
            }
        }
    }
    Ok(())
}

async fn request_kanban_plans(
    ws: &mut crate::client::WsStream,
    frame: &ClientFrame,
) -> Result<Vec<hespa_proto::KanbanPlan>> {
    send_frame(ws, frame).await?;
    loop {
        match recv_frame(ws).await? {
            ServerFrame::KanbanPlans { plans } => return Ok(plans),
            ServerFrame::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
    }
}

fn print_kanban_plans(plans: &[hespa_proto::KanbanPlan], json_output: bool) -> Result<()> {
    if json_output {
        println!("{}", serde_json::to_string_pretty(plans)?);
        return Ok(());
    }
    for line in kanban_plan_lines(plans) {
        println!("{line}");
    }
    Ok(())
}

fn kanban_plan_lines(plans: &[hespa_proto::KanbanPlan]) -> Vec<String> {
    if plans.is_empty() {
        return vec!["No epic plans.".to_owned()];
    }
    let mut lines = vec![format!(
        "{:<24} {:<9} {:>5}  {}",
        "BOARD", "STATUS", "TASKS", "UPDATED"
    )];
    for plan in plans {
        lines.push(format!(
            "{:<24} {:<9} {:>5}  {}",
            plan.board,
            plan.status.as_str(),
            plan.task_count,
            plan.updated_at.format("%Y-%m-%d %H:%M")
        ));
        if let Some(feedback) = plan.feedback.as_deref() {
            lines.push(format!("  feedback: {feedback}"));
        }
    }
    if plans
        .iter()
        .any(|p| p.status == hespa_proto::KanbanPlanStatus::Pending)
    {
        lines.push(String::new());
        lines.push(
            "Approve with `hespa epic approve <board>`, or `hespa epic reject <board> --feedback \"...\"`."
                .to_owned(),
        );
    }
    lines
}

async fn request_board_settings(
    ws: &mut crate::client::WsStream,
    frame: &ClientFrame,
) -> Result<KanbanBoardSettings> {
    send_frame(ws, frame).await?;
    loop {
        match recv_frame(ws).await? {
            ServerFrame::KanbanBoardSettings { settings } => return Ok(settings),
            ServerFrame::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
    }
}

fn board_settings_lines(settings: &KanbanBoardSettings) -> Vec<String> {
    const INHERIT: &str = "inherit";
    let on_off = |value: Option<bool>| match value {
        Some(true) => "on".to_owned(),
        Some(false) => "off".to_owned(),
        None => INHERIT.to_owned(),
    };
    let number = |value: Option<u32>| value.map_or_else(|| INHERIT.to_owned(), |n| n.to_string());
    let labels = match &settings.labels {
        None => INHERIT.to_owned(),
        Some(labels) if labels.is_empty() => "none".to_owned(),
        Some(labels) => labels.join(", "),
    };
    vec![
        format!("Board settings `{}`:", settings.board),
        format!(
            "  ship               : {}",
            settings.ship.map_or(INHERIT, KanbanShipMode::as_str)
        ),
        format!("  auto-merge         : {}", on_off(settings.auto_merge)),
        format!("  draft              : {}", on_off(settings.draft)),
        format!("  labels             : {labels}"),
        format!(
            "  max-review-rounds  : {}",
            number(settings.max_review_rounds)
        ),
        format!(
            "  max-ci-fix-rounds  : {}",
            number(settings.max_ci_fix_rounds)
        ),
        format!(
            "  auto-approve-plan  : {}",
            on_off(settings.auto_approve_plan)
        ),
        format!(
            "  max-conflict-rounds: {}",
            number(settings.max_conflict_rounds)
        ),
        format!(
            "  gate-integrity     : {}",
            settings
                .gate_integrity
                .map_or(INHERIT, KanbanGateIntegrityMode::as_str)
        ),
    ]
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

    fn shipped_task() -> Result<KanbanTask> {
        Ok(serde_json::from_value(json!({
            "id": "6f1c1d4e-8c4b-4d55-9f1e-2a7c0d7b9a01",
            "board": "auth",
            "title": "Add PKCE",
            "status": "awaiting_ci",
            "pr_url": "https://example.com/org/repo/pull/12",
            "ship": {
                "pr_number": 12,
                "base_branch": "main",
                "head_sha": "abcdef0123456789",
                "ci": "failing",
                "failing_checks": ["lint", "test"],
                "pending_checks": ["build"],
                "ci_fix_rounds": 1,
                "review_rounds": 2,
                "merge": "queued",
                "note": "CI fix dispatched"
            },
            "created_at": "2026-12-01T00:00:00Z",
            "updated_at": "2026-12-01T00:00:00Z"
        }))?)
    }

    #[test]
    fn awaiting_ci_status_maps_to_proto() -> Result<()> {
        assert_eq!(
            KanbanStatus::from(CliKanbanStatus::AwaitingCi),
            KanbanStatus::AwaitingCi
        );
        for raw in ["awaiting-ci", "awaiting_ci"] {
            let parsed = CliKanbanStatus::from_str(raw, true).map_err(|e| anyhow::anyhow!(e))?;
            assert!(matches!(parsed, CliKanbanStatus::AwaitingCi));
        }
        Ok(())
    }

    #[test]
    fn ship_summaries_render_pr_ci_merge_and_rounds() -> Result<()> {
        let task = shipped_task()?;
        assert_eq!(
            ship_suffix(&task.ship),
            " [PR #12 ci=failing (lint, test) merge=queued review=2 ci-fix=1]"
        );
        assert_eq!(ship_suffix(&KanbanShipState::default()), "");
        assert!(ship_detail_lines(&KanbanShipState::default()).is_empty());

        let lines = ship_detail_lines(&task.ship);
        assert_eq!(lines[0], "Ship     : PR #12 -> main @ abcdef0");
        assert_eq!(
            lines[1],
            "CI       : failing (failing: lint, test; pending: build)"
        );
        assert_eq!(lines[2], "Merge    : queued");
        assert_eq!(lines[3], "Rounds   : review 2, ci-fix 1");
        assert_eq!(lines[4], "Note     : CI fix dispatched");

        assert_eq!(
            task_action_line("Approved", &task),
            "Approved task `Add PKCE` (6f1c1d4e-8c4b-4d55-9f1e-2a7c0d7b9a01) -> awaiting_ci \
             [PR #12 ci=failing (lint, test) merge=queued review=2 ci-fix=1] \
             https://example.com/org/repo/pull/12."
        );
        Ok(())
    }

    #[test]
    fn ship_details_show_review_feedback_ci_batches_and_integrity_flags() -> Result<()> {
        let mut task = shipped_task()?;
        task.ship = serde_json::from_value(json!({
            "pr_number": 12,
            "pr_feedback": [{
                "id": 7, "kind": "review_comment", "author": "alice",
                "body": "Handle the empty key\nsecond line", "path": "src/cache.rs", "line": 4,
                "received_at": "2026-12-01T00:00:00Z"
            }],
            "pr_feedback_sent": [{
                "id": 8, "kind": "review", "author": "bob", "body": "Split this up",
                "received_at": "2026-12-01T00:00:00Z"
            }],
            "pr_feedback_rounds": 1,
            "pr_feedback_replied": 3,
            "integrity_flags": ["Added `#[ignore` in `tests/a.rs`", "Changed gate/CI configuration `.hespa.toml`"],
            "integrity_accepted": ["Changed gate/CI configuration `.hespa.toml`"],
            "ci_batch": {
                "head_sha": "0123456789abcdef",
                "runs": [{"name": "ci", "conclusion": "failure", "run_id": 5}, {"name": "lint", "conclusion": "failure"}],
                "first_at": "2026-12-01T00:00:00Z",
                "last_at": "2026-12-01T00:00:00Z"
            }
        }))?;
        assert_eq!(
            ship_suffix(&task.ship),
            " [PR #12 integrity-flags=1 pr-feedback=2]"
        );
        let lines = ship_detail_lines(&task.ship);
        let text = lines.join("\n");
        assert!(text.contains(
            "CI batch : 2 failed run(s) at 0123456 collected (ci, lint); one fix turn follows"
        ));
        assert!(text.contains("Feedback : 1 collecting, 1 with the coder, 1 round(s), 3 answered"));
        assert!(text.contains("@alice (review_comment) src/cache.rs:4: Handle the empty key"));
        assert!(text.contains("@bob (review): Split this up"));
        assert!(text.contains("Integrity: 1 finding(s) need the operator"));
        assert!(text.contains("[open] Added `#[ignore` in `tests/a.rs`"));
        assert!(text.contains("[accepted] Changed gate/CI configuration `.hespa.toml`"));
        Ok(())
    }

    #[test]
    fn board_settings_patch_parses_and_applies() -> Result<()> {
        let err = |e: String| anyhow::anyhow!(e);
        assert_eq!(
            parse_ship_setting("PR").map_err(err)?,
            SettingPatch::Set(KanbanShipMode::Pr)
        );
        assert_eq!(
            parse_ship_setting("inherit").map_err(err)?,
            SettingPatch::Inherit
        );
        assert!(parse_ship_setting("yolo").is_err());
        assert_eq!(
            parse_bool_setting("on").map_err(err)?,
            SettingPatch::Set(true)
        );
        assert_eq!(
            parse_bool_setting("false").map_err(err)?,
            SettingPatch::Set(false)
        );
        assert!(parse_bool_setting("maybe").is_err());
        assert_eq!(
            parse_labels_setting(" a, b ,,").map_err(err)?,
            SettingPatch::Set(vec!["a".to_owned(), "b".to_owned()])
        );
        assert_eq!(
            parse_labels_setting("none").map_err(err)?,
            SettingPatch::Set(Vec::new())
        );
        assert_eq!(
            parse_rounds_setting("3").map_err(err)?,
            SettingPatch::Set(3)
        );
        assert!(parse_rounds_setting("-1").is_err());

        let mut settings = KanbanBoardSettings {
            board: "auth".to_owned(),
            ship: Some(KanbanShipMode::None),
            auto_merge: Some(true),
            draft: Some(true),
            labels: Some(vec!["old".to_owned()]),
            max_review_rounds: Some(5),
            max_ci_fix_rounds: Some(5),
            ..KanbanBoardSettings::default()
        };
        assert!(BoardSettingsPatch::default().is_empty());
        let patch = BoardSettingsPatch {
            ship: Some(SettingPatch::Set(KanbanShipMode::Pr)),
            auto_merge: Some(SettingPatch::Inherit),
            labels: Some(SettingPatch::Set(vec!["autopilot".to_owned()])),
            max_ci_fix_rounds: Some(SettingPatch::Set(2)),
            ..BoardSettingsPatch::default()
        };
        assert!(!patch.is_empty());
        patch.apply(&mut settings);
        assert_eq!(settings.ship, Some(KanbanShipMode::Pr));
        assert_eq!(settings.auto_merge, None);
        assert_eq!(settings.draft, Some(true));
        assert_eq!(settings.labels, Some(vec!["autopilot".to_owned()]));
        assert_eq!(settings.max_review_rounds, Some(5));
        assert_eq!(settings.max_ci_fix_rounds, Some(2));

        let lines = board_settings_lines(&settings);
        assert_eq!(lines[0], "Board settings `auth`:");
        assert_eq!(lines[1], "  ship               : pr");
        assert_eq!(lines[2], "  auto-merge         : inherit");
        assert_eq!(lines[3], "  draft              : on");
        assert_eq!(lines[4], "  labels             : autopilot");
        Ok(())
    }
}
