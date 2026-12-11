//! Warm session manager with durable per-session inbox, active-task reaper guard,
//! and reconnect-safe permission tracking.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use hespa_engine::sandbox::SandboxSpec;
use hespa_engine::{EngineError, EngineFactory, EngineHandle, LaunchConfig};
use hespa_memory::{MemoryError, MemoryStore, RecallQuery, RememberOutcome};
use hespa_proto::prompts::{self, PromptKind};
use hespa_proto::{
    Attachment, AuditEntry, Bot, BotSandboxConfig, ChannelKind, ChannelPairingCode, Checkpoint,
    ClientFrame, ContextUsage, CreateBotSpec, CreateJobSpec, CreateLibraryItemSpec, DiscordConfig,
    EngineAvailability, EngineKind, EventPayload, EvolutionCandidate, EvolutionSummary,
    EvolutionVariant, EvolutionVariantStatus, HookEvent, HostNode, InboxMode, Job, JobAction,
    JobDelivery, JobRun, JobRunOutcome, JobTarget, KanbanTask, KnowledgeDoc, KnowledgeHit,
    LibraryItem, LibraryItemMeta, MemoryFact, MemoryStats, NotificationConfig, PendingPermission,
    PermissionBehavior, PostfachItem, QuotaStats, RecalledFact, RememberFactSpec, RemoteHostState,
    ReviewDraft, Room, RoomMessage, SearchHit, ServerFrame, Session, SessionEvent, SessionGoal,
    SessionKind, SessionLoop, SessionStatus, TelegramConfig, UpdateBotSpec, UpdateJobSpec,
    UpdatePhase, UpdateStatus, UserCoreProposal, WorktreeActionKind,
};
use serde_json::Value;
use thiserror::Error;
use tokio::sync::{Mutex, RwLock, broadcast, mpsc};
use tracing::{debug, error, info, warn};
use uuid::Uuid;

use crate::db::{DbError, Store};
use crate::engine_tasks::{EngineTaskTracker, TaskSnapshot, empty_snapshot_payload};
use crate::mcp::{McpRegistry, write_session_mcp_config};
use crate::mesh::MeshClient;
use crate::notify::{Notification, Notifier};
use crate::remote::RemoteAccess;

mod bots_sessions;
pub(crate) mod channel_send;
mod endpoint_bots;
pub(crate) use channel_send::ChannelSendWaiter;
mod engine_events;
mod goals_loops;
mod hooks;
mod inbox;
mod job_dispatch;
mod jobs;
mod kanban;
mod library;
mod memory;
mod pairing_sandbox;
mod playbooks;
mod processes;
mod pump;
pub(crate) use pump::bot_runs_antigravity;
mod quota;
mod remote;
mod rooms;
mod session_commands;
mod settings;
mod startup;
mod turns;
mod worktrees;

/// Default idle timeout before a warm engine process is shut down (can be resumed).
const IDLE_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// Maximum number of concurrent warm engine subprocesses.
const MAX_WARM_PROCESSES: usize = 16;

/// Maximum number of top active cognitive memory facts injected into startup context.
const ACTIVE_MEMORY_SNAPSHOT_LIMIT: usize = 12;

/// Strict byte budget for the `[Active Memory]` startup snapshot block (UTF-8 safe).
const ACTIVE_MEMORY_SNAPSHOT_MAX_BYTES: usize = 1500;

/// Deny message for an `AskUserQuestion` raised in a turn nobody attends.
pub const UNATTENDED_QUESTION_REPLY: &str = "No user is attached to this run. Continue with your best judgment and state the assumptions you made.";

/// External text must never be read as an engine slash command (`/clear`, custom
/// commands, …): untrusted content that starts with `/` (or a slash look-alike) once
/// whitespace and invisible format characters are skipped gets a neutral header line first.
pub(crate) fn neutralize_untrusted_text(text: String) -> String {
    let first = text
        .chars()
        .find(|c| !c.is_whitespace() && !is_invisible_format_char(*c));
    if first.is_some_and(|c| matches!(c, '/' | '\u{FF0F}' | '\u{2215}' | '\u{2044}' | '\u{29F8}')) {
        format!("External message:\n{text}")
    } else {
        text
    }
}

/// Unicode format (`Cf`) characters and other zero-width code points that render as
/// nothing (soft hyphen, zero-width spaces and joiners, bidi marks and isolates, word
/// joiner, invisible operators, BOM, tags, interlinear annotation, Mongolian vowel
/// separator, Hangul fillers).
pub(crate) const fn is_invisible_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{0600}'..='\u{0605}'
            | '\u{061C}'
            | '\u{06DD}'
            | '\u{070F}'
            | '\u{0890}'..='\u{0891}'
            | '\u{08E2}'
            | '\u{115F}'..='\u{1160}'
            | '\u{17B4}'..='\u{17B5}'
            | '\u{180B}'..='\u{180F}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206F}'
            | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF9}'..='\u{FFFB}'
            | '\u{110BD}'
            | '\u{110CD}'
            | '\u{13430}'..='\u{1343F}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0001}'
            | '\u{E0020}'..='\u{E007F}'
            | '\u{E0100}'..='\u{E01EF}'
    )
}

#[derive(Debug, Error)]
pub enum ManagerError {
    #[error(transparent)]
    Db(#[from] DbError),
    #[error(transparent)]
    Engine(#[from] EngineError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("permission request `{0}` is not pending")]
    PermissionNotFound(String),
    #[error("invalid answer: {0}")]
    InvalidAnswer(String),
    #[error("bot `{0}` has no Main session")]
    NoMainSession(Uuid),
    #[error("worktree error: {0}")]
    Worktree(String),
    #[error("knowledge error: {0}")]
    Knowledge(String),
    #[error("mesh error: {0}")]
    Mesh(String),
    #[error("memory error: {0}")]
    Memory(String),
    #[error("goal error: {0}")]
    Goal(String),
    #[error("handoff error: {0}")]
    Handoff(String),
    #[error("evolution error: {0}")]
    Evolution(String),
    #[error("{0}")]
    CommandRefused(String),
    #[error("{0}")]
    NeedsYou(String),
    #[error("watch error: {0}")]
    Watch(String),
}

impl From<MemoryError> for ManagerError {
    fn from(err: MemoryError) -> Self {
        Self::Memory(err.to_string())
    }
}

/// Live notifications broadcast from the daemon to connected clients.
#[derive(Debug, Clone)]
pub enum DaemonBroadcast {
    Event(SessionEvent),
    SessionUpdated(Session),
    SessionDeleted {
        bot_id: Uuid,
        session_id: Uuid,
    },
    BotCreated {
        bot: Bot,
        main_session: Session,
    },
    /// A bot changed; the report is set when its persona files were touched.
    BotUpdated(Bot, Option<hespa_proto::PersonaSyncReport>),
    BotDeleted(Uuid),
    JobUpdated(Job),
    JobDeleted(Uuid),
    JobRunUpdated(JobRun),
    /// A new Inbox item to push, with the notification priority of its kind.
    PostfachAdded(PostfachItem, hespa_proto::NotifyPriority),
    /// An Inbox item recorded without pushing it to channels or notifications.
    PostfachRecorded(PostfachItem),
    /// Targeted job output for one messaging channel (forwarded to channel bridges).
    ChannelDelivery(Box<hespa_proto::ChannelDelivery>),
    /// Channel bridge status changed (forwarded to clients announcing `channel_status`).
    ChannelStatuses(Vec<hespa_proto::ChannelStatus>),
    /// An `@bot@host` request changed (only sent to clients advertising
    /// [`hespa_proto::FEATURE_HUB`]).
    HubRequestUpdated(Box<hespa_proto::HubRequest>),
    ProposalUpdated(UserCoreProposal),
    MemoryUpdated(MemoryFact),
    /// Facts permanently deleted by `forget --hard`.
    MemoryForgotten(Vec<Uuid>),
    RoomUpdated(Room),
    RoomDeleted(Uuid),
    RoomMessageAdded(RoomMessage),
    GoalUpdated(Uuid, Option<SessionGoal>),
    LoopUpdated(Uuid, Option<SessionLoop>),
    KanbanTaskUpdated(Box<KanbanTask>),
    KanbanTaskDeleted(Uuid),
    PlaybookIngestProgress(hespa_proto::PlaybookIngestProgress),
    BotSandboxes(Vec<BotSandboxConfig>),
    HostAuthUpdated {
        host_id: Uuid,
        auth_token_env: Option<String>,
    },
    PairingCodes(Vec<ChannelPairingCode>),
    IdentityLinks(Vec<hespa_proto::IdentityGroup>),
    ChatRetargeted {
        channel: hespa_proto::ChannelKind,
        chat_id: String,
        bot_id: Uuid,
        session_id: Uuid,
    },
    PairingResolved {
        code: String,
        approved: bool,
        channel: ChannelKind,
        external_id: String,
        persisted: bool,
        persist_error: Option<String>,
    },
    LibraryMeta(Vec<LibraryItemMeta>),
    JobScratch {
        job_id: Uuid,
        scratch: String,
    },
    KanbanContracts(Vec<(Uuid, String)>),
    /// The unsent diff review of a session was saved or cleared.
    ReviewDraft {
        session_id: Uuid,
        draft: Box<ReviewDraft>,
    },
    KanbanPlans(Vec<hespa_proto::KanbanPlan>),
    EvolutionCandidateUpdated(EvolutionCandidate),
    EvolutionVariantUpdated(EvolutionVariant),
    EvolutionSummaryUpdated(EvolutionSummary),
    AutoConfirmUpdated {
        memory: bool,
        evolution: bool,
    },
    UpdateStatus(Box<UpdateStatus>),
    /// The local Needs-You queue changed (only sent to clients advertising
    /// [`hespa_proto::FEATURE_NEEDS_YOU`]).
    NeedsYouUpdated(Box<hespa_proto::NeedsYouSnapshot>),
    /// The inbox pump handed `delivery_id` to the engine as a new turn: every later
    /// engine event of the session belongs to it until its `TurnComplete`.
    /// Daemon-internal (used to correlate API requests); never forwarded to clients.
    TurnDispatched {
        session_id: Uuid,
        delivery_id: Uuid,
    },
    /// The inbox item `delivery_id` failed: before its turn started, or because its
    /// engine process went away mid-turn. Daemon-internal.
    DeliveryFailed {
        session_id: Uuid,
        delivery_id: Uuid,
        message: String,
    },
}

struct RoomDispatchTarget {
    room_id: Uuid,
    bot_id: Uuid,
    bot_name: String,
}

struct ActiveRoomTurn {
    room_id: Uuid,
    bot_id: Uuid,
    bot_name: String,
    collected_text: Vec<String>,
}

pub(crate) struct ActiveJobRun {
    run_id: Uuid,
    job_id: Option<Uuid>,
    job_name: String,
    bot_id: Uuid,
    delivery: JobDelivery,
    started_at: Instant,
    nothing_to_do: bool,
    nothing_to_do_reason: Option<String>,
    thread_done_summary: Option<String>,
}

/// Which job a delivered output belongs to.
pub(crate) struct JobOutputCtx<'a> {
    pub job_id: Option<Uuid>,
    pub bot_id: Uuid,
    pub session_id: Option<Uuid>,
    pub job_name: &'a str,
    pub delivery: JobDelivery,
    /// The output carries untrusted content (its Inbox item is marked untrusted).
    pub untrusted: bool,
}

impl<'a> JobOutputCtx<'a> {
    pub fn for_job(job: &'a Job, session_id: Option<Uuid>) -> Self {
        Self {
            job_id: Some(job.id),
            bot_id: job.bot_id,
            session_id,
            job_name: &job.name,
            delivery: job.delivery,
            untrusted: false,
        }
    }

    #[must_use]
    pub fn untrusted(mut self, untrusted: bool) -> Self {
        self.untrusted = untrusted;
        self
    }
}

impl ActiveJobRun {
    pub(crate) fn output_ctx(&self, session_id: Option<Uuid>) -> JobOutputCtx<'_> {
        JobOutputCtx {
            job_id: self.job_id,
            bot_id: self.bot_id,
            session_id,
            job_name: &self.job_name,
            delivery: self.delivery,
            untrusted: false,
        }
    }

    /// Durable form of a job run parked on a rate limit (survives a daemon restart).
    pub(crate) fn to_parked_row(&self, session_id: Uuid) -> crate::db::ParkedJobRunRow {
        let elapsed = chrono::Duration::from_std(self.started_at.elapsed()).unwrap_or_default();
        crate::db::ParkedJobRunRow {
            session_id,
            run_id: self.run_id,
            job_id: self.job_id,
            job_name: self.job_name.clone(),
            bot_id: self.bot_id,
            delivery: self.delivery,
            started_at: Utc::now() - elapsed,
            nothing_to_do: self.nothing_to_do,
            nothing_to_do_reason: self.nothing_to_do_reason.clone(),
            thread_done_summary: self.thread_done_summary.clone(),
        }
    }

    pub(crate) fn run_id(&self) -> Uuid {
        self.run_id
    }

    pub(crate) fn job_name(&self) -> &str {
        &self.job_name
    }

    pub(crate) fn elapsed_ms(&self) -> u64 {
        u64::try_from(self.started_at.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// Rebuilds a parked job run after a restart; its duration keeps counting from the
    /// original start.
    pub(crate) fn from_parked_row(row: crate::db::ParkedJobRunRow) -> Self {
        let elapsed = (Utc::now() - row.started_at).to_std().unwrap_or_default();
        Self {
            run_id: row.run_id,
            job_id: row.job_id,
            job_name: row.job_name,
            bot_id: row.bot_id,
            delivery: row.delivery,
            started_at: Instant::now()
                .checked_sub(elapsed)
                .unwrap_or_else(Instant::now),
            nothing_to_do: row.nothing_to_do,
            nothing_to_do_reason: row.nothing_to_do_reason,
            thread_done_summary: row.thread_done_summary,
        }
    }
}

impl WarmProcess {
    /// Inbox rows of the turn in flight (dispatched item plus steered ones).
    fn take_turn_inbox_ids(&mut self) -> Vec<i64> {
        let mut ids = std::mem::take(&mut self.steered_inbox_ids);
        ids.extend(self.active_inbox_id.take());
        ids
    }
}

/// Outcome of offering a steer message to the session's running turn.
enum SteerClaim {
    /// Claimed for the running turn; deliver it through this handle.
    Steer(Arc<dyn EngineHandle>),
    /// The inbox pump already took it as a turn of its own.
    AlreadyClaimed,
    /// No running turn, or the engine cannot join messages to one: queue it.
    NotSteerable,
}

struct WarmProcess {
    handle: Arc<dyn EngineHandle>,
    last_activity: Instant,
    running: bool,
    background_tasks: u32,
    active_inbox_id: Option<i64>,
    /// Inbox entries steered into the running turn; they finish with that turn.
    steered_inbox_ids: Vec<i64>,
    /// Main-thread output (text, thinking, tools) arrived since the current turn began.
    turn_output_seen: bool,
    /// A `TaskFinished` arrived since the current turn began, before any turn output.
    turn_saw_task_finish: bool,
    /// Tool call ids this process already reported. An engine can still report a tool of
    /// a turn that already ended (Codex finishing the command of an interrupted turn, an
    /// ACP agent's late update of a cancelled call); such an event is shown but never
    /// counts as a turn the engine started on its own.
    known_tool_ids: std::collections::HashSet<String>,
    /// Tool name of each open tool call (id → name), so `tool_post` hooks can say which
    /// tool finished. Bounded like `known_tool_ids`.
    open_tool_names: HashMap<String, String>,
    /// Tool hook callbacks registered with the engine at startup (`None` = none).
    /// While set, `tool_pre` hooks are answered through the engine's own hook callbacks,
    /// so the interactive permission path must not evaluate them a second time.
    tool_hooks: Option<ToolHookRegistration>,
    /// Restart at the next idle point (before the next turn) to apply changed settings
    /// that cannot be switched on a running process, such as tool hook registration.
    restart_when_idle: bool,
    /// The process's `<runtime_dir>/mcp-*.json`, kept by the stale-file sweep.
    mcp_config_path: Option<PathBuf>,
    /// Permission mode the process currently runs with (launch or last live switch).
    permissions: hespa_proto::PermissionMode,
}

/// Tool hook registration of a warm engine process, compared after hook changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ToolHookRegistration {
    timeout: Duration,
    fail_open: bool,
}

impl ToolHookRegistration {
    pub(crate) fn of(hooks: &hespa_engine::ToolHooks) -> Self {
        Self {
            timeout: hooks.timeout,
            fail_open: hooks.fail_open,
        }
    }
}

/// Bridge configs `/handoff` delivers through (Telegram, Discord, Slack).
pub(crate) type ChannelConfigs = (
    Option<TelegramConfig>,
    Option<DiscordConfig>,
    Option<hespa_proto::SlackConfig>,
);

/// Coordinates bots, sessions, durable inboxes, and warm engine processes.
pub struct SessionManager {
    pub(crate) store: Arc<Store>,
    memory: Option<Arc<MemoryStore>>,
    pub(crate) engine_factory: Arc<dyn EngineFactory>,
    warm: Arc<Mutex<HashMap<Uuid, WarmProcess>>>,
    pump_state: Arc<Mutex<HashMap<Uuid, bool>>>,
    pending_perms: Arc<Mutex<HashMap<Uuid, HashMap<String, PendingPermission>>>>,
    /// Tainted sessions -> whether their source is trusted with tools (see `taint`).
    untrusted_sessions: Arc<Mutex<HashMap<Uuid, bool>>>,
    source_tool_trust: taint::SourceToolTrust,
    channels: Arc<crate::channel_status::ChannelRegistry>,
    room_deliveries: Arc<Mutex<HashMap<Uuid, RoomDispatchTarget>>>,
    active_room_turns: Arc<Mutex<HashMap<Uuid, ActiveRoomTurn>>>,
    job_run_deliveries: Arc<Mutex<HashMap<Uuid, ActiveJobRun>>>,
    active_job_runs: Arc<Mutex<HashMap<Uuid, ActiveJobRun>>>,
    pub(crate) loop_deliveries: Arc<Mutex<HashSet<Uuid>>>,
    /// Deliveries a connected client (TUI, Web, CLI, channel bridge) sent: a human can
    /// answer the turn's questions. Every other origin (jobs, Kanban, goals, loops,
    /// War-Rooms, MCP delegation, `/v1`, webhooks) runs unattended.
    pub(crate) attended_deliveries: Arc<Mutex<HashSet<Uuid>>>,
    /// Direct channel sends waiting for their bridge's `channel_delivery_result`.
    pub(crate) channel_send_waiters: Arc<std::sync::Mutex<HashMap<Uuid, ChannelSendWaiter>>>,
    /// Sessions whose running turn started from an unattended delivery.
    unattended_turns: Arc<Mutex<HashSet<Uuid>>>,
    /// Origin of each queued message (by delivery id) until its turn starts; carried into
    /// the `turn_started` event. In memory only: after a restart bridges fall back to the
    /// origin of the `user_message` they saw.
    queued_origins: Arc<std::sync::Mutex<HashMap<Uuid, hespa_proto::MessageOrigin>>>,
    pub(crate) active_loop_turns: Arc<Mutex<HashSet<Uuid>>>,
    pub(crate) active_turn_text: Arc<Mutex<HashMap<Uuid, Vec<String>>>>,
    active_turn_errors: Arc<Mutex<HashMap<Uuid, u32>>>,
    /// Latest engine background task snapshot per session (sent to new subscribers).
    task_snapshots: Arc<Mutex<HashMap<Uuid, TaskSnapshot>>>,
    /// Task ids closed as `lost` per session, so a later engine report is not duplicated.
    lost_tasks: Arc<Mutex<HashMap<Uuid, HashSet<String>>>>,
    pub(crate) gate_failure_streaks: Arc<Mutex<HashMap<Uuid, (String, u32)>>>,
    pub(crate) tx: broadcast::Sender<DaemonBroadcast>,
    pub(crate) pump_tx: mpsc::UnboundedSender<Uuid>,
    pub(crate) kanban_dispatch_lock: Arc<Mutex<()>>,
    untrusted_kanban_tasks: Arc<Mutex<HashSet<Uuid>>>,
    auth_token: String,
    auth_token_env_override: bool,
    github_webhook_secret_override: Arc<RwLock<Option<String>>>,
    github_seen_deliveries: Arc<Mutex<std::collections::VecDeque<String>>>,
    mcp_registry: Arc<McpRegistry>,
    mcp_url: Arc<RwLock<Option<String>>>,
    claude_version: Option<String>,
    host_name: String,
    last_rate_limit_pct: Arc<RwLock<Option<f64>>>,
    /// Latest observed usage limits per engine (persisted in `engine_quotas`).
    engine_quotas: Arc<RwLock<HashMap<EngineKind, hespa_proto::EngineQuota>>>,
    /// When an on-demand quota read was last started per engine (unix seconds).
    quota_refresh_attempts: Arc<std::sync::Mutex<HashMap<EngineKind, i64>>>,
    /// Held while `refresh_engine_quotas` runs; concurrent requests wait for that run.
    quota_refresh_lock: Arc<Mutex<()>>,
    engines: Arc<RwLock<Vec<EngineAvailability>>>,
    mesh: MeshClient,
    notifier: Notifier,
    /// Web PWA device sessions, pairing codes, Web Push and notification actions.
    remote: Arc<RemoteAccess>,
    pub(crate) http_client: reqwest::Client,
    pub(crate) channel_configs: Arc<RwLock<ChannelConfigs>>,
    pub(crate) playbooks_config: Arc<RwLock<hespa_proto::PlaybookConfig>>,
    pub(crate) default_sandbox_image: Arc<RwLock<Option<String>>>,
    openai_idempotency: Arc<crate::openai_api::IdempotencyStore>,
    auto_confirm_memory: Arc<AtomicBool>,
    auto_confirm_evolution: Arc<AtomicBool>,
    allow_cross_bot_history: Arc<AtomicBool>,
    /// `[engine.antigravity] isolated_profile`: default for bots without their own setting.
    antigravity_isolated_default: Arc<AtomicBool>,
    /// `[jobs] archive_nothing_to_do`: archive quiet job threads (default `true`).
    archive_nothing_to_do: Arc<AtomicBool>,
    update_status: std::sync::RwLock<UpdateStatus>,
    /// `[knowledge] vault_path`: read-only external notes folder.
    knowledge_vault: std::sync::RwLock<Option<std::path::PathBuf>>,
    /// `[knowledge] vault_untrusted_access`: tainted sessions may use the vault.
    knowledge_vault_untrusted: AtomicBool,
    update_tx: std::sync::OnceLock<mpsc::Sender<crate::update::UpdateCommand>>,
    /// `config.toml` the daemon was started with; approved DM pairings are persisted here.
    config_path: std::sync::OnceLock<std::path::PathBuf>,
    /// Inbox items are only dispatched once startup (config + listener bind) completed.
    startup_complete: AtomicBool,
    /// Needs-You / Mission Control activity tracker and push state.
    cockpit: cockpit::CockpitState,
    /// Restart resume, rate-limit parking, turn watchdog and worktree resources.
    pub(crate) autopilot: crate::autopilot::AutopilotState,
    /// Ship pipeline worker state (`crate::ship`).
    pub(crate) ship_runtime: Arc<crate::ship::ShipRuntime>,
    /// Memory maintenance state (`crate::memory_ops`).
    pub(crate) memory_runtime: Arc<crate::memory_ops::MemoryRuntime>,
    /// Retention, daily maintenance and log rotation (`crate::maintenance`).
    pub(crate) maintenance: Arc<crate::maintenance::MaintenanceRuntime>,
    /// Model lists of OpenAI-compatible endpoints (`crate::endpoint`).
    pub(crate) endpoints: Arc<crate::endpoint::EndpointRuntime>,
    /// `@bot@host` routing, peer tokens and bridge claims (`crate::hub`).
    hub: crate::hub::HubState,
}

impl std::fmt::Debug for SessionManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionManager")
            .field("claude_version", &self.claude_version)
            .field("host_name", &self.host_name)
            .finish()
    }
}

/// Removes a persisted native-engine session sidecar (`native-session-<id>.txt`)
/// if present so subsequent turns start a fresh conversation.
fn remove_native_session_sidecar(runtime_dir: &Path, engine_session_id: Uuid) {
    let sidecar = runtime_dir.join(format!("native-session-{engine_session_id}.txt"));
    if let Err(err) = std::fs::remove_file(&sidecar)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        warn!(
            path = %sidecar.display(),
            error = %err,
            "failed removing stale native session sidecar"
        );
    }
}

/// Loads or auto-generates a 256-bit hex daemon auth token at `<data_dir>/auth.token`
/// (`0o600` on Unix), overridable via `HESPA_AUTH_TOKEN`.
fn load_or_generate_auth_token(data_dir: &Path) -> (String, bool) {
    let env_token = std::env::var("HESPA_AUTH_TOKEN")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let token_path = data_dir.join("auth.token");

    if let Some(tok) = env_token {
        return (tok, true);
    }

    if let Ok(existing) = std::fs::read_to_string(&token_path) {
        let trimmed = existing.trim();
        if !trimmed.is_empty() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ =
                    std::fs::set_permissions(&token_path, std::fs::Permissions::from_mode(0o600));
            }
            return (trimmed.to_owned(), false);
        }
    }

    // Generate 256-bit hex token from 366 bits of CSPRNG UUIDv4 entropy via SHA-256.
    let entropy = format!(
        "{}:{}:{}",
        Uuid::new_v4().simple(),
        Uuid::new_v4().simple(),
        Uuid::new_v4().simple()
    );
    let generated = crate::hooks::sha256_hex(entropy.as_bytes());
    let _ = std::fs::create_dir_all(data_dir);
    if let Err(err) = hespa_engine::secure_file::write_private_file_atomic(
        &token_path,
        format!("{generated}\n").as_bytes(),
    ) {
        warn!(error = %err, "failed persisting daemon auth token");
    }
    (generated, false)
}

/// Helper used by HTTP health endpoint.
pub fn health_json(mgr: &SessionManager) -> Value {
    serde_json::json!({
        "status": "ok",
        "daemon_version": env!("CARGO_PKG_VERSION"),
        "claude_version": mgr.claude_version(),
        "host_name": mgr.host_name(),
        "uptime_secs": mgr.uptime_secs(),
    })
}

/// [`health_json`] plus details for authorized callers: database schema and size, running
/// turns, queued messages, channel bridge states and the last maintenance run. Carries no
/// secrets, paths, chat ids or message content.
pub async fn health_json_detailed(mgr: &SessionManager) -> Value {
    let mut health = health_json(mgr);
    let running_turns = mgr.warm.lock().await.values().filter(|p| p.running).count();
    let store = Arc::clone(&mgr.store);
    let db = tokio::task::spawn_blocking(move || {
        let stats = store.db_page_stats().ok();
        let wal_bytes = std::fs::metadata(store.data_dir().join("hespa.db-wal"))
            .map(|m| m.len())
            .unwrap_or(0);
        (
            store.schema_version().ok(),
            stats,
            wal_bytes,
            store.pending_inbox_count().ok(),
            store.last_maintenance_run().ok().flatten(),
        )
    })
    .await
    .ok();
    let channels: Vec<Value> = mgr
        .channel_statuses()
        .into_iter()
        .filter(|c| c.state != hespa_proto::ChannelState::NotConfigured)
        .map(|c| {
            serde_json::json!({
                "channel": c.channel,
                "state": c.state,
                "outbound_pending": c.outbound_pending,
            })
        })
        .collect();
    if let Some(obj) = health.as_object_mut() {
        obj.insert("running_turns".to_owned(), running_turns.into());
        obj.insert("channels".to_owned(), Value::Array(channels));
        obj.insert(
            "maintenance_running".to_owned(),
            mgr.maintenance.is_running().into(),
        );
        if let Some((schema, stats, wal_bytes, queued, last_run)) = db {
            obj.insert("queued_messages".to_owned(), serde_json::json!(queued));
            obj.insert(
                "db".to_owned(),
                serde_json::json!({
                    "schema_version": schema,
                    "size_bytes": stats.map(|s| s.file_bytes()),
                    "free_bytes": stats.map(|s| s.free_bytes()),
                    "wal_bytes": wal_bytes,
                }),
            );
            obj.insert(
                "last_maintenance".to_owned(),
                serde_json::json!(last_run.map(|r| serde_json::json!({
                    "finished_at": r.finished_at,
                    "reclaimed_bytes": r.reclaimed_bytes(),
                    "errors": r.errors.len(),
                }))),
            );
        }
    }
    health
}

/// Parses `@botname` mentions from a War-Room user message.
/// If any room bots are explicitly mentioned, returns only those (deduplicated, in order);
/// otherwise returns all bots in the room.
fn select_room_targets(text: &str, room_bots: &[Bot]) -> Vec<Bot> {
    let mut mentioned_ids = Vec::new();
    let mut targets = Vec::new();

    for token in text.split_whitespace() {
        let Some(rest) = token.strip_prefix('@') else {
            continue;
        };
        let cleaned = rest.trim_end_matches(|c: char| !c.is_alphanumeric() && c != '_' && c != '-');
        if cleaned.is_empty() {
            continue;
        }
        if let Some(bot) = room_bots
            .iter()
            .find(|b| b.name.eq_ignore_ascii_case(cleaned))
            && !mentioned_ids.contains(&bot.id)
        {
            mentioned_ids.push(bot.id);
            targets.push(bot.clone());
        }
    }

    if targets.is_empty() {
        room_bots.to_vec()
    } else {
        targets
    }
}

fn checkpoint_label_from_turn(prompt: &str, attachments: &[Attachment]) -> String {
    let first_line = prompt.lines().next().unwrap_or("").trim();
    if first_line.is_empty() {
        if let Some(first) = attachments.first() {
            return format!("attach: {}", first.filename());
        }
        return "turn".to_owned();
    }
    if first_line.chars().count() <= 60 {
        return first_line.to_owned();
    }
    let mut out: String = first_line.chars().take(60).collect();
    out.push('…');
    out
}

fn format_active_memory_snapshot(facts: &[MemoryFact]) -> Option<String> {
    if facts.is_empty() {
        return None;
    }
    let mut block = String::from("\n\n[Active Memory]");
    let mut added = 0usize;
    for fact in facts {
        let subject = collapse_whitespace(&fact.subject);
        let predicate = collapse_whitespace(&fact.predicate);
        let object = collapse_whitespace(&fact.object);
        let line = format!("\n- {subject} {predicate}: {object}");
        if block.len() + line.len() <= ACTIVE_MEMORY_SNAPSHOT_MAX_BYTES {
            block.push_str(&line);
            added += 1;
        } else if added == 0 {
            let avail = ACTIVE_MEMORY_SNAPSHOT_MAX_BYTES.saturating_sub(block.len());
            if avail > 3 {
                block.push_str(truncate_utf8_bytes(&line, avail - 3));
                block.push_str("...");
                added += 1;
            }
            break;
        } else {
            break;
        }
    }
    (added > 0).then_some(block)
}

fn collapse_whitespace(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Copies `hespa.db` and `memory.db` into `snap_dir`; the names of the copied files.
fn snapshot_databases(store: &Store, snap_dir: &Path) -> Result<Vec<String>, String> {
    let mut backed_up = Vec::new();
    store
        .backup_to(&snap_dir.join("hespa.db"))
        .map_err(|e| format!("failed backing up hespa.db: {e}"))?;
    backed_up.push("hespa.db".to_owned());
    let memory_src = store.data_dir().join("memory.db");
    if memory_src.is_file() {
        crate::backup::vacuum_sqlite_file(&memory_src, &snap_dir.join("memory.db"))
            .map_err(|e| format!("failed backing up memory.db: {e}"))?;
        backed_up.push("memory.db".to_owned());
    }
    Ok(backed_up)
}

/// Performs a consistent SQLite `VACUUM INTO` snapshot of `hespa.db` (and `memory.db`
/// if present) into `<root_dir>/auto-<YYYYMMDD-HHMMSS>/`, pruning oldest `auto-*`
/// backup directories beyond `keep_last`. Uses 0 LLM tokens.
fn run_auto_backup(
    store: &Store,
    root_dir: &Path,
    keep_last: usize,
) -> Result<(PathBuf, Vec<String>, usize), String> {
    std::fs::create_dir_all(root_dir)
        .map_err(|e| format!("failed creating backup dir `{}`: {e}", root_dir.display()))?;

    let base_ts = Utc::now().format("%Y%m%d-%H%M%S").to_string();
    let mut snap_dir = root_dir.join(format!("auto-{base_ts}"));
    if snap_dir.exists() {
        let mut idx = 1u32;
        loop {
            let candidate = root_dir.join(format!("auto-{base_ts}-{idx:02}"));
            if !candidate.exists() {
                snap_dir = candidate;
                break;
            }
            idx = idx.saturating_add(1);
        }
    }
    std::fs::create_dir_all(&snap_dir)
        .map_err(|e| format!("failed creating snapshot dir `{}`: {e}", snap_dir.display()))?;

    let backed_up = match snapshot_databases(store, &snap_dir) {
        Ok(files) => files,
        Err(err) => {
            // A partial snapshot must not count toward `keep_last` (repeated failures
            // would otherwise rotate out every good snapshot).
            let _ = std::fs::remove_dir_all(&snap_dir);
            return Err(err);
        }
    };

    // Prune oldest `auto-*` directories beyond `keep_last`.
    let keep = keep_last.max(1);
    let mut auto_dirs: Vec<(String, PathBuf)> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(root_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            // Only complete snapshots count (and are pruned); a leftover partial folder of
            // an older release never displaces a good snapshot.
            if path.is_dir()
                && path.join("hespa.db").is_file()
                && let Some(name) = entry.file_name().to_str()
                && name.starts_with("auto-")
            {
                auto_dirs.push((name.to_owned(), path));
            }
        }
    }
    auto_dirs.sort_by(|a, b| a.0.cmp(&b.0));

    let mut pruned = 0usize;
    if auto_dirs.len() > keep {
        let to_remove = auto_dirs.len() - keep;
        for (_, old_path) in auto_dirs.into_iter().take(to_remove) {
            if std::fs::remove_dir_all(&old_path).is_ok() {
                pruned += 1;
            }
        }
    }

    Ok((snap_dir, backed_up, pruned))
}

fn truncate_run_summary(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    let mut out: String = trimmed.chars().take(max_chars).collect();
    out.push('…');
    out
}

/// Main-thread engine output that only occurs inside a turn. Seeing one while no turn is
/// tracked means the engine started a turn by itself. Task lifecycle events, background
/// task snapshots, subagent steps, notices and errors may legitimately arrive between turns
/// and never open one.
/// An engine `result` that carries no work at all: no tokens and no error.
fn is_phantom_turn_complete(payload: &EventPayload) -> bool {
    matches!(
        payload,
        EventPayload::TurnComplete { usage, is_error: false, .. }
            if usage.input_tokens == 0 && usage.output_tokens == 0
    )
}

/// The tool call id of a `ToolCall` / `ToolResult` / `ToolImage` / tool permission prompt.
fn event_tool_id(payload: &EventPayload) -> Option<&str> {
    match payload {
        EventPayload::ToolCall { tool_use_id, .. }
        | EventPayload::ToolResult { tool_use_id, .. }
        | EventPayload::ToolImage { tool_use_id, .. } => Some(tool_use_id.as_str()),
        EventPayload::PermissionRequest { tool_use_id, .. } => tool_use_id.as_deref(),
        _ => None,
    }
}

/// Upper bound of [`WarmProcess::known_tool_ids`] (cleared when exceeded).
const KNOWN_TOOL_IDS_MAX: usize = 4096;

fn opens_engine_turn(payload: &EventPayload) -> bool {
    // `SessionInit` is deliberately excluded: some engines emit it when a process starts,
    // before any turn. A real self-started turn always produces text, thinking or tool output.
    matches!(
        payload,
        EventPayload::TextDelta { .. }
            | EventPayload::ThinkingDelta { .. }
            | EventPayload::AssistantText { .. }
            | EventPayload::AssistantThinking { .. }
            | EventPayload::ToolCall { .. }
            | EventPayload::ToolResult { .. }
            | EventPayload::ToolImage { .. }
            | EventPayload::TaskListUpdated { .. }
            | EventPayload::PermissionRequest { .. }
    )
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod race_tests;

#[cfg(test)]
mod engine_control_tests;

#[cfg(test)]
mod autopilot_tests;

#[cfg(test)]
mod quota_tests;

#[cfg(test)]
mod endpoint_tests;

mod cockpit;
mod taint;
pub use taint::{TaintSource, ToolTrustOptIns};

/// Audit label and taint source of an untrusted job run: feed / calendar watches and
/// webhooks have their own `trust_tools` opt-in; anything else (a digest summarizing
/// untrusted Inbox items) always runs with restricted tools.
fn job_taint_source(job: &Job) -> (&'static str, TaintSource) {
    if crate::watch::is_watch_kind(job.kind) {
        (job.kind.as_str(), TaintSource::Watch)
    } else if job.kind == hespa_proto::JobKind::Webhook {
        ("webhook", TaintSource::Webhook)
    } else {
        ("untrusted_job", TaintSource::Other)
    }
}
#[cfg(test)]
mod delivery_tests;

#[cfg(test)]
mod channel_tests;
mod escalation;
mod hub_ops;
#[cfg(test)]
mod memory_tests;
