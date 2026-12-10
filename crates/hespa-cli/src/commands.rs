//! CLI subcommand definitions and WebSocket handlers for bots, messaging, search,
//! jobs, inbox, knowledge, cognitive memory, War-Rooms, audit trail, quota,
//! skill/MCP library, and Tailscale remote hosts.

use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Subcommand, ValueEnum};
use hespa_proto::{
    AcpAgentConfig, Attachment, AuthMode, ClientFrame, CreateBotSpec, CreateJobSpec,
    CreateLibraryItemSpec, EngineKind, EpistemicState, EventPayload, InboxMode,
    JobAction as ProtoJobAction, JobDelivery, JobKind, JobRun, JobRunOutcome, JobTarget,
    LibraryItemKind, MemoryEmbeddingStatus, MemoryExportFormat, PermissionMode, QuotaPolicy,
    ReasoningEffort, RememberFactSpec, SandboxMode, ServerFrame, UpdateBotSpec, UpdateJobSpec,
    acp_config_from_command_line,
};
use serde_json::json;
use uuid::Uuid;

use crate::client::{
    WsStream, connect_and_hello, find_bot_by_name, find_bot_by_name_or_id, recv_frame, send_frame,
};
use crate::resolve::{SESSION_REF_HELP, resolve_bot_session, resolve_session};

#[derive(Debug, Subcommand)]
pub enum BotAction {
    /// List all bots with engine, model, permission mode and workspace.
    List,
    /// Create a bot with its own workspace directory (engine, model, effort, permissions, persona).
    Create {
        name: String,

        #[arg(long, value_enum, default_value_t = CliEngineKind::Claude)]
        engine: CliEngineKind,

        #[arg(long)]
        workspace: Option<PathBuf>,

        #[arg(long, default_value = "")]
        persona: String,

        #[arg(long)]
        model: Option<String>,

        /// Reasoning effort (`default`, `low`, `medium`, `high`, `xhigh`, `max`).
        #[arg(long, default_value = "default")]
        effort: String,

        #[arg(long, value_enum, default_value_t = CliPermissionMode::Bypass)]
        permissions: CliPermissionMode,

        /// Optional env var holding an API key (defaults to subscription login).
        #[arg(long)]
        api_key_env: Option<String>,

        /// Optional custom OpenAI/Anthropic-compatible endpoint base URL (used with `--api-key-env`).
        #[arg(long)]
        base_url: Option<String>,

        #[command(flatten)]
        acp: AcpArgs,
    },
    /// Update an existing bot's engine, model, effort, permission mode, or persona.
    Update {
        name: String,

        #[arg(long, value_enum)]
        engine: Option<CliEngineKind>,

        /// Model name, or `default`/`none` to clear the override.
        #[arg(long)]
        model: Option<String>,

        /// Reasoning effort (`default`, `low`, `medium`, `high`, `xhigh`, `max`).
        #[arg(long)]
        effort: Option<String>,

        #[arg(long, value_enum)]
        permissions: Option<CliPermissionMode>,

        #[arg(long)]
        persona: Option<String>,

        #[command(flatten)]
        acp: AcpArgs,
    },
    /// Delete a bot from Hespa (its workspace directory stays on disk).
    Delete {
        name: String,
    },
    /// Configure fail-closed Docker/Podman container sandboxing for a bot.
    Sandbox {
        /// Bot name or UUID.
        bot: String,

        /// Sandbox backend (`off`, `docker`, or `podman`).
        #[arg(value_enum)]
        mode: CliSandboxMode,

        /// Optional container image override (e.g. `hespa-sandbox:latest`).
        #[arg(long)]
        image: Option<String>,

        /// Disable outbound container networking (`--network none`).
        #[arg(long)]
        network_none: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum SessionAction {
    /// List sessions (Main + sub-threads) for a bot.
    List {
        /// Bot name or UUID.
        bot: String,
    },
    /// Open a new sub-thread session (optionally in an isolated Git worktree).
    Create {
        /// Bot name or UUID.
        bot: String,

        /// Thread title.
        title: String,

        /// Allocate an isolated Git worktree for the thread.
        #[arg(long)]
        worktree: bool,
    },
    /// Fork an existing session into a new thread.
    Fork {
        #[arg(help = SESSION_REF_HELP)]
        session: String,
        title: String,
    },
    /// Rename a session/thread.
    Rename {
        #[arg(help = SESSION_REF_HELP)]
        session: String,
        title: String,
    },
    /// Pin or unpin a thread at the top of its bot's sidebar.
    Pin {
        #[arg(help = SESSION_REF_HELP)]
        session: String,
        #[arg(long)]
        unpin: bool,
    },
    /// Archive or unarchive a non-main thread.
    Archive {
        #[arg(help = SESSION_REF_HELP)]
        session: String,
        #[arg(long)]
        unarchive: bool,
    },
    /// Permanently delete a non-main thread and its transcript.
    Delete {
        #[arg(help = SESSION_REF_HELP)]
        session: String,
    },
    /// Interrupt an active turn running in a session.
    Interrupt {
        #[arg(help = SESSION_REF_HELP)]
        session: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum InboxAction {
    /// List Inbox digests and pending `shared/USER.md` proposals.
    List {
        #[arg(long)]
        unread: bool,
    },
    /// Approve a pending `shared/USER.md` proposal by UUID.
    Approve { id: Uuid },
    /// Reject a pending `shared/USER.md` proposal by UUID.
    Reject { id: Uuid },
    /// Mark an Inbox digest item as read by UUID.
    Read { id: Uuid },
}

#[derive(Debug, Subcommand)]
pub enum JobAction {
    List {
        #[arg(long)]
        bot: Option<String>,
    },
    /// Ready-made routine recipes (morning briefing, CI triage, dependency audit, PR
    /// review via webhook, home-server checks, weekly memory review).
    Recipes,
    /// Create a routine from a recipe (see `hespa job recipes`) on a bot.
    FromRecipe {
        /// Recipe id, e.g. `morning-briefing`.
        recipe: String,
        #[arg(long)]
        bot: String,
    },
    Create {
        #[arg(long)]
        bot: String,

        #[arg(long)]
        name: String,

        #[arg(long, value_enum)]
        kind: CliJobKind,

        /// Cron expression, interval seconds, one-shot time for `at` (`+2h`, `tomorrow 09:00`,
        /// `fri 18:00`, ISO 8601), webhook label, directory path (file-watch), feed URL with
        /// options (feed-watch) or calendar URL / .ics path with options (calendar-watch).
        #[arg(long)]
        spec: String,

        /// Prompt text for `bot-prompt` actions, reminder text for `reminder`, extra
        /// instructions for `digest --summarize` (optional/empty for system actions).
        #[arg(long, default_value = "")]
        prompt: String,

        /// Routine action (`bot-prompt`, `reminder`, `digest`, `evolve-a`, `evolve-b`,
        /// `backup`, `playbook-queue`, `epic-report`).
        #[arg(long, value_enum, default_value_t = CliJobAction::BotPrompt)]
        action: CliJobAction,

        /// Let the bot summarize the digest instead of sending the plain list (for `--action digest`).
        #[arg(long)]
        summarize: bool,

        /// Evolution Layer-B campaign UUID (required for `--action evolve-b`).
        #[arg(long)]
        campaign: Option<Uuid>,

        /// Playbook name (required for `--action playbook-queue`).
        #[arg(long)]
        playbook: Option<String>,

        /// Kanban board for `--action epic-report` (omit for every board with tasks).
        #[arg(long)]
        board: Option<String>,

        /// Optional backup destination directory (for `--action backup`).
        #[arg(long)]
        backup_dir: Option<PathBuf>,

        /// Number of automatic backup snapshots to retain (for `--action backup`).
        #[arg(long)]
        keep_last: Option<u32>,

        /// Output delivery policy (`silent`, `inbox-on-output`, `inbox-always`, `channel-push`, `digest`).
        #[arg(long, value_enum, default_value_t = CliJobDelivery::InboxOnOutput)]
        delivery: CliJobDelivery,

        /// Delivery targets (repeatable or comma-separated): `inbox`, `ntfy`,
        /// `telegram[:chat_id]`, `discord[:channel_id]`, `slack[:channel_id]`, `matrix[:room_id]`,
        /// `signal[:number]`, `email[:address]`. Default: Inbox.
        #[arg(long = "to", value_name = "TARGET")]
        deliver_to: Vec<String>,

        /// IANA time zone for cron, active-hours and `at` times (e.g. `Europe/Berlin`).
        #[arg(long, conflicts_with = "utc")]
        timezone: Option<String>,

        /// Evaluate cron expressions and active-hours in UTC instead of the host local timezone.
        #[arg(long)]
        utc: bool,

        #[arg(long, value_enum, default_value_t = CliJobTarget::Thread)]
        target: CliJobTarget,

        #[arg(long)]
        active_hours: Option<String>,

        #[arg(long)]
        idle_only: bool,

        /// Zero-token pre-check shell command (exit 0 + empty stdout skips LLM wakeup).
        #[arg(long)]
        pre_check: Option<String>,

        #[arg(long, value_enum, default_value_t = CliQuotaPolicy::SkipWhenHigh)]
        quota_policy: CliQuotaPolicy,
    },
    /// Update an existing scheduled job / routine in place.
    Update {
        job_id: Uuid,

        #[arg(long)]
        name: Option<String>,

        #[arg(long, value_enum)]
        kind: Option<CliJobKind>,

        #[arg(long)]
        spec: Option<String>,

        #[arg(long)]
        prompt: Option<String>,

        #[arg(long, conflicts_with = "clear_active_hours")]
        active_hours: Option<String>,

        #[arg(long, conflicts_with = "active_hours")]
        clear_active_hours: bool,

        #[arg(long, conflicts_with = "clear_pre_check")]
        pre_check: Option<String>,

        #[arg(long, conflicts_with = "pre_check")]
        clear_pre_check: bool,

        #[arg(long, value_enum)]
        delivery: Option<CliJobDelivery>,

        /// Replace the delivery targets (repeatable or comma-separated).
        #[arg(long = "to", value_name = "TARGET", conflicts_with = "clear_to")]
        deliver_to: Vec<String>,

        /// Remove all delivery targets (deliver to the Inbox again).
        #[arg(long, conflicts_with = "deliver_to")]
        clear_to: bool,

        /// Set the IANA time zone (e.g. `America/New_York`).
        #[arg(long, conflicts_with = "clear_timezone")]
        timezone: Option<String>,

        /// Remove the job's time zone (use the host or UTC setting again).
        #[arg(long, conflicts_with = "timezone")]
        clear_timezone: bool,

        #[arg(long, conflicts_with = "disable")]
        enable: bool,

        #[arg(long, conflicts_with = "enable")]
        disable: bool,

        #[arg(long, conflicts_with = "local_tz")]
        utc: bool,

        #[arg(long, conflicts_with = "utc")]
        local_tz: bool,
    },
    /// Schedule a one-shot reminder that sends a fixed text (no LLM call).
    ///
    /// Examples: `hespa job remind +2h "Stretch"`, `hespa job remind "tomorrow 09:00"
    /// "Call the bank" --to telegram:123456`, `hespa job remind "fri 18:00" "Weekly review"`.
    Remind {
        /// When: `+2h`, `+30m`, `in 45 minutes`, `tomorrow 09:00`, `morgen 9:00`, `fri 18:00`,
        /// `18:00`, or ISO 8601.
        when: String,

        /// Reminder text.
        text: String,

        /// Delivery targets (repeatable or comma-separated); default: Inbox.
        #[arg(long = "to", value_name = "TARGET")]
        deliver_to: Vec<String>,

        /// Bot that owns the reminder (default: the first bot).
        #[arg(long)]
        bot: Option<String>,

        /// IANA time zone for the time expression (default: host time zone).
        #[arg(long)]
        timezone: Option<String>,

        /// Job name (default: derived from the text).
        #[arg(long)]
        name: Option<String>,
    },
    /// Trigger a scheduled job / routine immediately and print its execution outcome.
    Run {
        job_id: Uuid,
    },
    /// List durable run history for a specific routine or across all routines.
    Runs {
        job_id: Option<Uuid>,

        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
    Delete {
        id: Uuid,
    },
    Toggle {
        id: Uuid,
        #[arg(long, action = clap::ArgAction::Set)]
        enabled: bool,
    },
    /// Read or update a job's private 64 KiB persistent scratchpad.
    Scratch {
        job_id: Uuid,

        /// Replace scratchpad contents with this text (omit to read).
        #[arg(long)]
        set: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum KnowledgeAction {
    /// List shared/KNOWLEDGE docs and, when `[knowledge] vault_path` is set, vault notes.
    List,
    /// Search shared docs and the read-only vault.
    Search { query: String },
    /// Print one document (`name` or `vault:Folder/Note.md`).
    Show { name: String },
    /// Save a shared/KNOWLEDGE doc from a file (vault notes are never written).
    Save { name: String, file: PathBuf },
}

#[derive(Debug, Subcommand)]
pub enum MemoryAction {
    List {
        #[arg(long)]
        all: bool,
        #[arg(long, default_value_t = 40)]
        limit: u32,
    },
    Recall {
        query: String,
        #[arg(long, default_value_t = 10)]
        limit: u32,
    },
    /// Record a bi-temporal fact: either 3 args (`<subject> <predicate> <object>`)
    /// or a single note (`"<free text>"` or `"<subject> | <predicate> | <object>"`).
    Remember {
        /// Subject (in 3-arg form) or full note / `"subject | predicate | object"` (in 1-arg form).
        subject: String,
        /// Predicate (required when passing a 3-arg triple; omit for a free-text note).
        predicate: Option<String>,
        /// Object value (required when passing a 3-arg triple).
        object: Option<String>,
        #[arg(long)]
        inferred: bool,
    },
    Confirm {
        id: Uuid,
    },
    Invalidate {
        id: Uuid,
        #[arg(long)]
        reason: Option<String>,
    },
    History {
        subject: String,
        #[arg(long)]
        predicate: Option<String>,
    },
    /// Forget a fact. Without `--hard` the fact is invalidated (history is kept); with
    /// `--hard` it is permanently deleted together with its whole history.
    Forget {
        id: Uuid,
        /// Permanently delete the fact, every version it superseded or was superseded
        /// by, its access log, embeddings and audit mentions. Cannot be undone.
        #[arg(long)]
        hard: bool,
        /// Skip the interactive confirmation of `--hard`.
        #[arg(long, short = 'y')]
        yes: bool,
        /// Reason recorded for a soft forget.
        #[arg(long)]
        reason: Option<String>,
    },
    /// Export memory as JSON (lossless) or Markdown.
    Export {
        #[arg(long, value_enum, default_value_t = CliMemoryExportFormat::Json)]
        format: CliMemoryExportFormat,
        /// Include invalidated (historical) facts.
        #[arg(long)]
        all: bool,
        /// Only one bot's scope (plus global facts), by name or id.
        #[arg(long)]
        bot: Option<String>,
        /// Write to this file instead of stdout.
        #[arg(long, short = 'o')]
        output: Option<PathBuf>,
    },
    /// Show contradicting, low-confidence and stale facts (what the `memory_review`
    /// routine posts to the Inbox).
    Review {
        /// Only one bot's scope (plus global facts), by name or id.
        #[arg(long)]
        bot: Option<String>,
    },
    /// Compact the access log now (also runs daily in the daemon).
    Compact,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum CliMemoryExportFormat {
    Json,
    #[value(alias = "md")]
    Markdown,
}

impl From<CliMemoryExportFormat> for MemoryExportFormat {
    fn from(value: CliMemoryExportFormat) -> Self {
        match value {
            CliMemoryExportFormat::Json => Self::Json,
            CliMemoryExportFormat::Markdown => Self::Markdown,
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum RoomAction {
    List,
    Create {
        name: String,
        #[arg(long, value_delimiter = ',')]
        bots: Vec<String>,
    },
    Send {
        room: String,
        message: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum LibraryAction {
    List,
    /// Curated catalog of well-known MCP servers and skills with availability on the
    /// daemon host (`requires` binaries / environment variables, install hints).
    Catalog,
    /// Add a curated catalog recipe (`hespa library add github`) or a custom item
    /// (`--kind mcp --name <name> --file <path>`).
    Add {
        /// Catalog recipe id (see `hespa library catalog`). Omit to add a custom item.
        #[arg(value_name = "RECIPE", conflicts_with_all = ["kind", "name", "file"])]
        recipe: Option<String>,
        #[arg(long, value_enum, requires_all = ["name", "file"])]
        kind: Option<CliLibraryKind>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long, default_value = "")]
        description: String,
        #[arg(long)]
        file: Option<PathBuf>,
    },
    Delete {
        id: Uuid,
    },
    Assign {
        #[arg(long)]
        bot: String,
        #[arg(long)]
        item: String,
        #[arg(long)]
        remove: bool,
    },
    /// Install a portable `agentskills.io` `SKILL.md` from an HTTPS URL or Git repo.
    Install {
        /// HTTPS `SKILL.md` URL or Git repository. Uses its own argument id so it never
        /// collides with the global `--url` (daemon WebSocket URL) option.
        #[arg(id = "source_url", value_name = "URL")]
        url: String,

        /// Optional supply-chain pin: the full 64-hex SHA-256 of a raw `SKILL.md`, or the full
        /// 40-hex Git commit id of a repository. Abbreviated pins are rejected.
        #[arg(long)]
        sha: Option<String>,
    },
    /// Curate a library item (pin/unpin or archive/unarchive).
    Curate {
        id: Uuid,

        #[arg(long, conflicts_with = "unpin")]
        pin: bool,

        #[arg(long, conflicts_with = "pin")]
        unpin: bool,

        #[arg(long, conflicts_with = "unarchive")]
        archive: bool,

        #[arg(long, conflicts_with = "archive")]
        unarchive: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum HostAction {
    List,
    Live,
    Add {
        name: String,
        ws_url: String,
        #[arg(long)]
        tailscale_name: Option<String>,
    },
    Remove {
        id: Uuid,
    },
    Send {
        host: String,
        bot: String,
        message: String,
    },
    /// Configure or clear Bearer auth token env var for a remote Tailscale host.
    Auth {
        /// Host name or UUID.
        host: String,

        /// Environment variable holding the remote daemon Bearer token.
        #[arg(long, conflicts_with = "clear")]
        token_env: Option<String>,

        /// Clear the configured auth token env var for this host.
        #[arg(long, conflicts_with = "token_env")]
        clear: bool,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliSandboxMode {
    Off,
    Docker,
    Podman,
}

impl From<CliSandboxMode> for SandboxMode {
    fn from(value: CliSandboxMode) -> Self {
        match value {
            CliSandboxMode::Off => Self::Off,
            CliSandboxMode::Docker => Self::Docker,
            CliSandboxMode::Podman => Self::Podman,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliEngineKind {
    Claude,
    Codex,
    Gemini,
    #[value(alias = "agy")]
    Antigravity,
    /// Any Agent Client Protocol agent (`--acp-preset` or `--acp-command`).
    Acp,
}

/// ACP agent options for `hespa bot create` / `hespa bot update` (imply `--engine acp`).
#[derive(Debug, Clone, Default, clap::Args)]
pub struct AcpArgs {
    /// Built-in ACP agent preset: `gemini`, `agy`, `opencode`, or `goose` (found on PATH).
    #[arg(long, conflicts_with = "acp_command")]
    pub acp_preset: Option<String>,

    /// ACP agent command line, e.g. `"opencode acp"` or `"/opt/bin/my-agent --acp"`.
    #[arg(long)]
    pub acp_command: Option<String>,

    /// Extra environment variable for the ACP agent (`KEY=VALUE`, repeatable).
    #[arg(long = "acp-env", value_name = "KEY=VALUE")]
    pub acp_env: Vec<String>,
}

impl AcpArgs {
    fn is_empty(&self) -> bool {
        self.acp_preset.is_none() && self.acp_command.is_none() && self.acp_env.is_empty()
    }

    /// Builds the ACP config (`None` when no ACP option was given).
    pub fn to_config(&self) -> Result<Option<AcpAgentConfig>> {
        if self.is_empty() {
            return Ok(None);
        }
        let mut cfg = match (&self.acp_preset, &self.acp_command) {
            (Some(preset), _) => AcpAgentConfig::from_preset(preset.trim()),
            (None, Some(line)) => acp_config_from_command_line(line)
                .ok_or_else(|| anyhow::anyhow!("`--acp-command` must not be empty"))?,
            (None, None) => bail!("`--acp-env` requires `--acp-preset` or `--acp-command`"),
        };
        for pair in &self.acp_env {
            let Some((key, value)) = pair.split_once('=') else {
                bail!("`--acp-env` expects KEY=VALUE, got `{pair}`");
            };
            let key = key.trim();
            if key.is_empty() {
                bail!("`--acp-env` expects KEY=VALUE, got `{pair}`");
            }
            cfg.env.insert(key.to_owned(), value.to_owned());
        }
        Ok(Some(cfg))
    }
}

/// Resolves the engine for `bot create`: ACP options imply `--engine acp`; `--engine acp`
/// without an agent lists the presets detected on PATH.
async fn engine_with_acp(
    engine: CliEngineKind,
    acp: Option<&AcpAgentConfig>,
) -> Result<EngineKind> {
    match (engine, acp) {
        (CliEngineKind::Claude | CliEngineKind::Acp, Some(_)) => Ok(EngineKind::Acp),
        (_, Some(_)) => bail!("`--acp-preset` / `--acp-command` require `--engine acp`"),
        (CliEngineKind::Acp, None) => {
            let presets = hespa_engine::AcpEngineFactory::default()
                .detect_presets()
                .await;
            bail!("{}", acp_presets_hint(&presets))
        }
        (other, None) => Ok(other.into()),
    }
}

/// "pick a preset" help listing detected ACP presets.
pub fn acp_presets_hint(presets: &[hespa_proto::AcpPresetInfo]) -> String {
    let mut out = String::from(
        "`--engine acp` needs an agent: `--acp-preset <name>` or `--acp-command \"<cmd> <args>\"`.\nBuilt-in presets:",
    );
    for p in presets {
        let state = if p.available {
            format!("found ({} {})", p.command, p.args.join(" "))
        } else {
            format!("not found (`{}` on PATH)", p.command)
        };
        out.push_str(&format!(
            "\n  {:<10} {:<16} {state}",
            p.name, p.display_name
        ));
    }
    out
}

impl From<CliEngineKind> for EngineKind {
    fn from(value: CliEngineKind) -> Self {
        match value {
            CliEngineKind::Claude => Self::ClaudeCode,
            CliEngineKind::Codex => Self::Codex,
            CliEngineKind::Gemini => Self::Gemini,
            CliEngineKind::Antigravity => Self::Antigravity,
            CliEngineKind::Acp => Self::Acp,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliPermissionMode {
    Bypass,
    Manual,
    AcceptEdits,
    Plan,
    DontAsk,
    /// Claude Code classifier-based auto mode (other engines ask like `manual`).
    Auto,
}

impl From<CliPermissionMode> for PermissionMode {
    fn from(value: CliPermissionMode) -> Self {
        match value {
            CliPermissionMode::Bypass => Self::BypassPermissions,
            CliPermissionMode::Manual => Self::Manual,
            CliPermissionMode::AcceptEdits => Self::AcceptEdits,
            CliPermissionMode::Plan => Self::Plan,
            CliPermissionMode::DontAsk => Self::DontAsk,
            CliPermissionMode::Auto => Self::Auto,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum CliJobAction {
    BotPrompt,
    Reminder,
    Digest,
    EvolveA,
    EvolveB,
    Backup,
    PlaybookQueue,
    EpicReport,
    MemoryReview,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum CliJobDelivery {
    Silent,
    InboxOnOutput,
    InboxAlways,
    ChannelPush,
    Digest,
}

impl From<CliJobDelivery> for JobDelivery {
    fn from(value: CliJobDelivery) -> Self {
        match value {
            CliJobDelivery::Silent => Self::Silent,
            CliJobDelivery::InboxOnOutput => Self::InboxOnOutput,
            CliJobDelivery::InboxAlways => Self::InboxAlways,
            CliJobDelivery::ChannelPush => Self::ChannelPush,
            CliJobDelivery::Digest => Self::Digest,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliJobKind {
    Cron,
    Every,
    At,
    Heartbeat,
    Webhook,
    FileWatch,
    /// RSS/Atom feed: `<url> [every=30m] [mode=batch|per_item] [max=10]`.
    FeedWatch,
    /// iCalendar URL or `.ics` file: `<source> [every=15m] [lead=60m] [mode=reminder|briefing] [window=24h]`.
    CalendarWatch,
}

impl From<CliJobKind> for JobKind {
    fn from(value: CliJobKind) -> Self {
        match value {
            CliJobKind::Cron => Self::Cron,
            CliJobKind::Every => Self::Every,
            CliJobKind::At => Self::At,
            CliJobKind::Heartbeat => Self::Heartbeat,
            CliJobKind::Webhook => Self::Webhook,
            CliJobKind::FileWatch => Self::FileWatch,
            CliJobKind::FeedWatch => Self::FeedWatch,
            CliJobKind::CalendarWatch => Self::CalendarWatch,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliJobTarget {
    Main,
    Thread,
}

impl From<CliJobTarget> for JobTarget {
    fn from(value: CliJobTarget) -> Self {
        match value {
            CliJobTarget::Main => Self::Main,
            CliJobTarget::Thread => Self::Thread,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliQuotaPolicy {
    Run,
    SkipWhenHigh,
}

impl From<CliQuotaPolicy> for QuotaPolicy {
    fn from(value: CliQuotaPolicy) -> Self {
        match value {
            CliQuotaPolicy::Run => Self::Run,
            CliQuotaPolicy::SkipWhenHigh => Self::SkipWhenHigh,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliLibraryKind {
    Skill,
    Mcp,
}

impl From<CliLibraryKind> for LibraryItemKind {
    fn from(value: CliLibraryKind) -> Self {
        match value {
            CliLibraryKind::Skill => Self::Skill,
            CliLibraryKind::Mcp => Self::Mcp,
        }
    }
}

/// `acp` engines show their agent (`acp:gemini`, `acp:opencode acp`), others their kind.
fn engine_label(bot: &hespa_proto::Bot) -> String {
    match (&bot.engine, &bot.acp) {
        (EngineKind::Acp, Some(acp)) => match acp.preset_name() {
            Some(preset) if acp.command.trim().is_empty() => format!("acp:{preset}"),
            _ => format!("acp:{}", acp.command_line()),
        },
        (engine, _) => engine.as_str().to_owned(),
    }
}

pub async fn run_bot_command(
    url: &str,
    bots_dir: &Path,
    action: BotAction,
    json_output: bool,
) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    match action {
        BotAction::List => {
            send_frame(&mut ws, &ClientFrame::ListBots).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::Bots { bots } => {
                    if json_output {
                        println!("{}", serde_json::to_string_pretty(&bots)?);
                    } else if bots.is_empty() {
                        println!("No bots configured.");
                    } else {
                        for b in bots {
                            let model = b.model.as_deref().unwrap_or("default");
                            println!(
                                "{:<14} {:<12} {:<16} {:<10} {:<18} {}",
                                b.name,
                                engine_label(&b),
                                model,
                                b.effort.as_str(),
                                b.permissions.as_cli_arg(),
                                b.workspace_path
                            );
                        }
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        BotAction::Create {
            name,
            engine,
            workspace,
            persona,
            model,
            effort,
            permissions,
            api_key_env,
            base_url,
            acp,
        } => {
            let acp = acp.to_config()?;
            let engine = engine_with_acp(engine, acp.as_ref()).await?;
            let abs_ws = match workspace {
                Some(w) if w.is_absolute() => w,
                Some(w) => std::env::current_dir()?.join(w),
                None => bots_dir.join(&name),
            };
            let auth_mode = match (base_url, api_key_env) {
                (Some(base_url), Some(api_key_env)) => AuthMode::CustomEndpoint {
                    base_url,
                    api_key_env,
                },
                (Some(_), None) => {
                    bail!("`--base-url` requires `--api-key-env <ENV_VAR>`");
                }
                (None, Some(env_var)) => AuthMode::ApiKey { env_var },
                (None, None) => AuthMode::Subscription,
            };
            send_frame(
                &mut ws,
                &ClientFrame::CreateBot {
                    spec: CreateBotSpec {
                        acp,
                        name,
                        engine,
                        workspace_path: abs_ws.to_string_lossy().into_owned(),
                        persona,
                        model,
                        effort: ReasoningEffort::parse_str(&effort),
                        auth_mode,
                        permissions: permissions.into(),
                    },
                },
            )
            .await?;

            match recv_frame(&mut ws).await? {
                ServerFrame::BotCreated { bot, main_session } => {
                    if json_output {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&json!({
                                "bot": bot,
                                "main_session": main_session,
                            }))?
                        );
                    } else {
                        println!(
                            "Created bot `{}` (engine={}, id={}, main_session={}, workspace={})",
                            bot.name,
                            engine_label(&bot),
                            bot.id,
                            main_session.id,
                            bot.workspace_path
                        );
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        BotAction::Update {
            name,
            engine,
            model,
            effort,
            permissions,
            persona,
            acp,
        } => {
            let acp = acp.to_config()?;
            if engine.is_none()
                && model.is_none()
                && effort.is_none()
                && permissions.is_none()
                && persona.is_none()
                && acp.is_none()
            {
                bail!(
                    "specify at least one field to update (`--engine`, `--model`, `--effort`, `--permissions`, `--persona`, `--acp-preset`, `--acp-command`)"
                );
            }
            let engine: Option<EngineKind> = match (engine, &acp) {
                (None | Some(CliEngineKind::Acp), Some(_)) => Some(EngineKind::Acp),
                (Some(_), Some(_)) => {
                    bail!("`--acp-preset` / `--acp-command` require `--engine acp`")
                }
                (e, None) => e.map(Into::into),
            };
            let bot = find_bot_by_name_or_id(&mut ws, &name).await?;
            let parsed_model = model.map(|raw| {
                let trimmed = raw.trim();
                if trimmed.is_empty()
                    || trimmed.eq_ignore_ascii_case("default")
                    || trimmed.eq_ignore_ascii_case("none")
                    || trimmed.eq_ignore_ascii_case("reset")
                {
                    None
                } else {
                    Some(trimmed.to_owned())
                }
            });
            let parsed_effort = effort.map(|raw| ReasoningEffort::parse_str(&raw));
            send_frame(
                &mut ws,
                &ClientFrame::UpdateBot {
                    bot_id: bot.id,
                    spec: UpdateBotSpec {
                        acp,
                        engine,
                        persona,
                        model: parsed_model,
                        effort: parsed_effort,
                        permissions: permissions.map(Into::into),
                        auth_mode: None,
                    },
                },
            )
            .await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::BotUpdated { bot } => {
                    if json_output {
                        println!("{}", serde_json::to_string_pretty(&bot)?);
                    } else {
                        println!(
                            "Updated bot `{}` (engine={}, model={}, effort={}, permissions={}).",
                            bot.name,
                            engine_label(&bot),
                            bot.model.as_deref().unwrap_or("default"),
                            bot.effort.as_str(),
                            bot.permissions.as_cli_arg()
                        );
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        BotAction::Delete { name } => {
            let bot = find_bot_by_name(&mut ws, &name).await?;
            send_frame(&mut ws, &ClientFrame::DeleteBot { bot_id: bot.id }).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::BotDeleted { .. } => println!("Deleted bot `{name}`."),
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        BotAction::Sandbox {
            bot,
            mode,
            image,
            network_none,
        } => {
            let bot_obj = find_bot_by_name_or_id(&mut ws, &bot).await?;
            let sandbox_mode: SandboxMode = mode.into();
            send_frame(
                &mut ws,
                &ClientFrame::SetBotSandbox {
                    bot_id: bot_obj.id,
                    mode: sandbox_mode,
                    image: image.clone(),
                    network_none,
                },
            )
            .await?;
            let sandboxes = loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::BotSandboxes { sandboxes } => break sandboxes,
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            };
            if json_output {
                let entry = sandboxes.into_iter().find(|s| s.bot_id == bot_obj.id);
                println!("{}", serde_json::to_string_pretty(&entry)?);
            } else {
                println!(
                    "Updated sandbox for bot `{}`: mode={}, image={}, network_none={}.",
                    bot_obj.name,
                    sandbox_mode.as_str(),
                    image.as_deref().unwrap_or("default"),
                    network_none
                );
            }
        }
    }
    Ok(())
}

pub async fn run_session_command(
    url: &str,
    action: SessionAction,
    json_output: bool,
) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    match action {
        SessionAction::List { bot } => {
            let bot_obj = find_bot_by_name_or_id(&mut ws, &bot).await?;
            send_frame(&mut ws, &ClientFrame::ListSessions { bot_id: bot_obj.id }).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::Sessions { sessions, .. } => {
                    if json_output {
                        println!("{}", serde_json::to_string_pretty(&sessions)?);
                    } else if sessions.is_empty() {
                        println!("No sessions found for bot `{}`.", bot_obj.name);
                    } else {
                        for s in sessions {
                            let wt = s
                                .worktree_path
                                .as_deref()
                                .map(|p| format!("  wt={p}"))
                                .unwrap_or_default();
                            let mut tags = String::new();
                            if s.pinned {
                                tags.push_str("  [pinned]");
                            }
                            if s.archived {
                                tags.push_str("  [archived]");
                            }
                            if let Some(label) = s.context.and_then(|c| c.label()) {
                                tags.push_str(&format!("  ctx={label}"));
                            }
                            if let Some(park) = &s.parked {
                                tags.push_str(&format!("  [{}]", park.status_line()));
                            }
                            println!(
                                "{}  {:<6}  {:<18}  seq={:<4}  {}{}{}",
                                s.id,
                                s.kind.as_str(),
                                s.status.as_str(),
                                s.last_seq,
                                s.title,
                                tags,
                                wt
                            );
                        }
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        SessionAction::Create {
            bot,
            title,
            worktree,
        } => {
            let bot_obj = find_bot_by_name_or_id(&mut ws, &bot).await?;
            send_frame(
                &mut ws,
                &ClientFrame::CreateThread {
                    bot_id: bot_obj.id,
                    title,
                    worktree,
                    id: None,
                    untrusted: false,
                },
            )
            .await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::SessionUpdated { session } => {
                    if json_output {
                        println!("{}", serde_json::to_string_pretty(&session)?);
                    } else {
                        println!(
                            "Created thread `{}` (id={}, bot={}{}).",
                            session.title,
                            session.id,
                            bot_obj.name,
                            session
                                .worktree_path
                                .as_deref()
                                .map(|p| format!(", worktree={p}"))
                                .unwrap_or_default()
                        );
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        SessionAction::Fork { session, title } => {
            let session_id = resolve_session(&mut ws, &session).await?.session.id;
            send_frame(&mut ws, &ClientFrame::ForkSession { session_id, title }).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::SessionUpdated { session } => {
                    if json_output {
                        println!("{}", serde_json::to_string_pretty(&session)?);
                    } else {
                        println!(
                            "Forked session into `{}` (id={}).",
                            session.title, session.id
                        );
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        SessionAction::Rename { session, title } => {
            let session_id = resolve_session(&mut ws, &session).await?.session.id;
            send_frame(&mut ws, &ClientFrame::RenameSession { session_id, title }).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::SessionUpdated { session } => {
                    if json_output {
                        println!("{}", serde_json::to_string_pretty(&session)?);
                    } else {
                        println!("Renamed session {} to `{}`.", session.id, session.title);
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        SessionAction::Pin { session, unpin } => {
            let session_id = resolve_session(&mut ws, &session).await?.session.id;
            send_frame(
                &mut ws,
                &ClientFrame::PinSession {
                    session_id,
                    pinned: !unpin,
                },
            )
            .await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::SessionUpdated { session } => {
                    if json_output {
                        println!("{}", serde_json::to_string_pretty(&session)?);
                    } else if session.pinned {
                        println!("Pinned `{}` ({}).", session.title, session.id);
                    } else {
                        println!("Unpinned `{}` ({}).", session.title, session.id);
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        SessionAction::Archive { session, unarchive } => {
            let session_id = resolve_session(&mut ws, &session).await?.session.id;
            send_frame(
                &mut ws,
                &ClientFrame::ArchiveSession {
                    session_id,
                    archived: !unarchive,
                },
            )
            .await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::SessionUpdated { session } => {
                    if json_output {
                        println!("{}", serde_json::to_string_pretty(&session)?);
                    } else if session.archived {
                        println!("Archived `{}` ({}).", session.title, session.id);
                    } else {
                        println!(
                            "Restored `{}` ({}) from archive.",
                            session.title, session.id
                        );
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        SessionAction::Delete { session } => {
            let session_id = resolve_session(&mut ws, &session).await?.session.id;
            send_frame(&mut ws, &ClientFrame::DeleteSession { session_id }).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::SessionDeleted { session_id, .. } => {
                    if json_output {
                        println!(
                            "{}",
                            serde_json::json!({ "deleted": true, "session_id": session_id })
                        );
                    } else {
                        println!("Deleted session {session_id}.");
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        SessionAction::Interrupt { session } => {
            let session_id = resolve_session(&mut ws, &session).await?.session.id;
            send_frame(&mut ws, &ClientFrame::Interrupt { session_id }).await?;
            send_frame(&mut ws, &ClientFrame::Ping).await?;
            loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::Pong => {
                        println!("Sent interrupt to session {session_id}.");
                        break;
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            }
        }
    }
    Ok(())
}

fn attachment_from_path(path: &Path) -> Result<Attachment> {
    let meta = fs::metadata(path)
        .with_context(|| format!("attachment file not found: {}", path.display()))?;
    if meta.is_dir() {
        bail!("attachment path is a directory: {}", path.display());
    }
    let canonical = fs::canonicalize(path)
        .with_context(|| format!("failed to canonicalize attachment path: {}", path.display()))?;
    Ok(Attachment::from_path(
        canonical.to_string_lossy().into_owned(),
        meta.len(),
    ))
}

/// `hespa send --steer` line once the daemon recorded the message.
fn steer_outcome_line(steered: bool) -> &'static str {
    if steered {
        "[steered into the running turn]"
    } else {
        "[queued for next turn]"
    }
}

/// What the caller of [`EventPrinter::print`] should do next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Printed {
    /// The event was printed (or deliberately skipped).
    Continue,
    /// A turn finished; `is_error` mirrors the engine result.
    TurnComplete { is_error: bool },
}

/// Prints a session's event stream for the CLI: assistant text on stdout, tool calls,
/// tasks, goals, loops, deliverables and turn summaries as compact lines on stderr.
/// Shared by `hespa send` and `hespa follow`; user messages and interactive prompts are
/// left to the caller because the two commands treat them differently.
#[derive(Debug, Default)]
pub(crate) struct EventPrinter {
    streamed_any: bool,
}

impl EventPrinter {
    pub(crate) fn print(&mut self, payload: &EventPayload) -> Printed {
        match payload {
            EventPayload::TextDelta { text } => {
                self.streamed_any = true;
                print!("{text}");
                let _ = io::stdout().flush();
            }
            EventPayload::AssistantText { text, .. } => {
                if self.streamed_any {
                    println!();
                } else {
                    println!("{text}");
                }
                self.streamed_any = false;
            }
            EventPayload::ToolCall { tool_name, .. } => {
                eprintln!("[tool] {tool_name}");
            }
            EventPayload::SubagentActivity { .. }
            | EventPayload::TaskStarted { .. }
            | EventPayload::TaskFinished { .. } => {
                if let Some(line) = task_event_line(payload) {
                    eprintln!("{line}");
                }
            }
            EventPayload::PermissionCancelled { reason, .. } => {
                eprintln!("[prompt withdrawn] {reason}");
            }
            EventPayload::GoalStatusChanged {
                status,
                turns_used,
                max_turns,
                detail,
            } => {
                eprintln!(
                    "[goal:{status} {turns_used}/{max_turns}] {detail}",
                    status = status.as_str()
                );
            }
            EventPayload::LoopTick {
                tick,
                max_ticks,
                detail,
            } => {
                eprintln!("[loop {tick}/{max_ticks}] {detail}");
            }
            EventPayload::Deliverables { files } => {
                for f in files {
                    eprintln!(
                        "[deliverable] {} ({}, {} bytes) -> {}",
                        f.filename,
                        f.kind.as_str(),
                        f.size_bytes,
                        f.path
                    );
                }
            }
            EventPayload::TaskListUpdated { items } if !items.is_empty() => {
                for line in task_list_lines(items) {
                    eprintln!("{line}");
                }
            }
            EventPayload::ToolImage {
                file: Some(file),
                width,
                height,
                ..
            } => {
                eprintln!("{}", tool_image_line(file, *width, *height));
            }
            EventPayload::Error { message } => {
                eprintln!("[error] {message}");
            }
            EventPayload::SystemNotice { message } => {
                eprintln!("[notice] {message}");
            }
            EventPayload::ContextCompacted {
                trigger,
                pre_tokens,
                post_tokens,
            } => {
                eprintln!(
                    "[{}]",
                    hespa_proto::context_compacted_label(trigger, *pre_tokens, *post_tokens)
                );
            }
            EventPayload::TurnComplete {
                usage, is_error, ..
            } => {
                if self.streamed_any {
                    println!();
                    self.streamed_any = false;
                }
                eprintln!("{}", turn_summary_line(usage));
                return Printed::TurnComplete {
                    is_error: *is_error,
                };
            }
            _ => {}
        }
        Printed::Continue
    }
}

/// `[done] 1.2s · $0.0100 · 10in/20out · 5 cached · ctx …` line after a turn.
fn turn_summary_line(usage: &hespa_proto::TurnUsage) -> String {
    let context = usage
        .context
        .and_then(|c| c.label())
        .map(|label| format!(" · ctx {label}"))
        .unwrap_or_default();
    format!(
        "[done] {:.1}s · ${:.4} · {}in/{}out · {} cached{context}",
        usage.duration_ms as f64 / 1000.0,
        usage.cost_usd,
        usage.input_tokens,
        usage.output_tokens,
        usage.cache_read_tokens
    )
}

pub async fn run_send(
    url: &str,
    bot_name: &str,
    message: &str,
    images: &[PathBuf],
    explicit_session: Option<&str>,
    auto_approve: bool,
    mode: InboxMode,
) -> Result<()> {
    // Validate & canonicalize all attachments before connecting.
    let mut attachments = Vec::with_capacity(images.len());
    for p in images {
        attachments.push(attachment_from_path(p)?);
    }

    let mut ws = connect_and_hello(url).await?;
    let bot = find_bot_by_name_or_id(&mut ws, bot_name).await?;
    // Without `--session` the bot name itself resolves to its Main session.
    let target = resolve_bot_session(&mut ws, &bot, explicit_session.unwrap_or(&bot.name))
        .await?
        .session;

    send_frame(
        &mut ws,
        &ClientFrame::Subscribe {
            session_id: target.id,
            after_seq: target.last_seq,
        },
    )
    .await?;
    let _ = recv_frame(&mut ws).await?;

    let delivery_id = Uuid::new_v4();
    send_frame(
        &mut ws,
        &ClientFrame::SendMessage {
            session_id: target.id,
            delivery_id,
            text: message.to_owned(),
            mode,
            attachments,
            untrusted: false,
        },
    )
    .await?;

    let mut printer = EventPrinter::default();
    loop {
        match recv_frame(&mut ws).await? {
            ServerFrame::Event { event } if event.session_id == target.id => match event.payload {
                EventPayload::UserMessage {
                    delivery_id: recorded,
                    steered,
                    ..
                } if recorded == delivery_id && mode == InboxMode::Steer => {
                    eprintln!("{}", steer_outcome_line(steered));
                }
                EventPayload::PermissionRequest {
                    request_id,
                    tool_name,
                    description,
                    input,
                    suggestions,
                    ..
                } => {
                    let reply = if auto_approve {
                        eprintln!("[permission] auto-answering `{tool_name}`");
                        crate::prompts_cli::auto_reply(&tool_name, &input)
                    } else if io::stdin().is_terminal() {
                        crate::prompts_cli::ask_interactively(
                            &tool_name,
                            description.as_deref(),
                            &input,
                            &suggestions,
                        )
                        .await
                    } else {
                        eprintln!(
                            "{}
[permission] `{tool_name}` needs an answer (non-interactive CLI): run `hespa answer {}` or answer in TUI/Web; `--auto-approve` approves tools and plans",
                            crate::prompts_cli::render_prompt(
                                &tool_name,
                                description.as_deref(),
                                &input,
                                &suggestions
                            ),
                            target.id
                        );
                        continue;
                    };
                    send_frame(&mut ws, &reply.into_frame(target.id, request_id)).await?;
                }
                payload => {
                    if let Printed::TurnComplete { is_error } = printer.print(&payload) {
                        if is_error {
                            bail!("turn ended with error");
                        }
                        break;
                    }
                }
            },
            ServerFrame::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
    }

    Ok(())
}

/// `[tasks 1/3]` header plus one `  [x] item` line per checklist entry.
fn task_list_lines(items: &[hespa_proto::TaskListItem]) -> Vec<String> {
    let mut lines = vec![format!(
        "[tasks {}]",
        hespa_proto::task_list_progress(items)
    )];
    lines.extend(
        items
            .iter()
            .map(|item| format!("  {} {}", item.marker(), item.label())),
    );
    lines
}

/// `[image] name WxH -> /deliverables/<id> (<path>)` line for a stored tool-result image.
fn tool_image_line(
    file: &hespa_proto::DeliverableFile,
    width: Option<u32>,
    height: Option<u32>,
) -> String {
    format!(
        "[image] {} -> /deliverables/{} ({})",
        hespa_proto::tool_image_label(&file.filename, width, height),
        file.id,
        file.path
    )
}

/// Compact stderr line for subagent steps and engine tasks. Subagent work is indented under
/// the `Agent` call and never printed to stdout, which carries only the main answer.
fn task_event_line(payload: &EventPayload) -> Option<String> {
    match payload {
        EventPayload::SubagentActivity { event, .. } => match event.as_ref() {
            EventPayload::ToolCall { tool_name, .. } => Some(format!("  [subagent] {tool_name}")),
            EventPayload::ToolResult { is_error: true, .. } => {
                Some("  [subagent] tool error".to_owned())
            }
            EventPayload::ToolImage {
                file: Some(file),
                width,
                height,
                ..
            } => Some(format!(
                "  [subagent] {}",
                tool_image_line(file, *width, *height)
            )),
            _ => None,
        },
        EventPayload::TaskStarted {
            task_type,
            description,
            subagent_type,
            is_backgrounded,
            ..
        } => {
            let kind = match subagent_type {
                Some(sub) => format!("subagent {sub}"),
                None => task_type.clone(),
            };
            let mode = if *is_backgrounded { ", background" } else { "" };
            Some(format!("[task] started ({kind}{mode}): {description}"))
        }
        EventPayload::TaskFinished {
            status, summary, ..
        } => {
            let summary: String = summary.trim().chars().take(200).collect();
            Some(format!("[task] {status}: {summary}"))
        }
        _ => None,
    }
}

pub async fn run_search(
    url: &str,
    web_base: &str,
    query: &str,
    limit: u32,
    json_output: bool,
) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    send_frame(
        &mut ws,
        &ClientFrame::SearchHistory {
            query: query.to_owned(),
            bot_id: None,
            limit,
        },
    )
    .await?;
    let hits = match recv_frame(&mut ws).await? {
        ServerFrame::SearchResults { hits, .. } => hits,
        ServerFrame::Error { message, .. } => bail!("{message}"),
        other => bail!("unexpected reply: {other:?}"),
    };
    // Bot names make readable links; the Web PWA also accepts the bot id.
    let bot_names: std::collections::HashMap<Uuid, String> = if hits.is_empty() {
        std::collections::HashMap::new()
    } else {
        send_frame(&mut ws, &ClientFrame::ListBots).await?;
        loop {
            match recv_frame(&mut ws).await? {
                ServerFrame::Bots { bots } => {
                    break bots.into_iter().map(|b| (b.id, b.name)).collect();
                }
                ServerFrame::Error { .. } => break std::collections::HashMap::new(),
                _ => {}
            }
        }
    };
    let link = |hit: &hespa_proto::SearchHit| {
        let bot = bot_names
            .get(&hit.bot_id)
            .cloned()
            .unwrap_or_else(|| hit.bot_id.to_string());
        session_deep_link(web_base, &bot, hit.session_id, Some(hit.seq))
    };
    if json_output {
        let rows: Vec<serde_json::Value> = hits
            .iter()
            .map(|hit| {
                let mut value = serde_json::to_value(hit).unwrap_or_else(|_| json!({}));
                if let Some(obj) = value.as_object_mut() {
                    obj.insert("url".to_owned(), json!(link(hit)));
                }
                value
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&rows)?);
    } else if hits.is_empty() {
        println!("No matching events.");
    } else {
        for hit in &hits {
            println!(
                "[{} | session {} #{}] {}",
                hit.ts.format("%Y-%m-%d %H:%M"),
                &hit.session_id.to_string()[..8],
                hit.seq,
                hit.snippet
            );
            println!("    {}", link(hit));
        }
    }
    Ok(())
}

/// Base URL of the Web PWA for links: `[remote] public_url` when set, otherwise the
/// daemon's own address derived from its WebSocket URL (`ws://host:port/ws` →
/// `http://host:port`; wildcard binds are already loopback in the local WebSocket URL).
pub fn web_base_url(public_url: Option<&str>, ws_url: &str) -> String {
    if let Some(url) = public_url.map(str::trim).filter(|u| !u.is_empty()) {
        return url.trim_end_matches('/').to_owned();
    }
    let (scheme, rest) = if let Some(rest) = ws_url.strip_prefix("wss://") {
        ("https", rest)
    } else if let Some(rest) = ws_url.strip_prefix("ws://") {
        ("http", rest)
    } else {
        ("http", ws_url)
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let authority = match authority.parse::<std::net::SocketAddr>() {
        Ok(addr) if addr.ip().is_unspecified() => {
            let ip: std::net::IpAddr = if addr.is_ipv6() {
                std::net::Ipv6Addr::LOCALHOST.into()
            } else {
                std::net::Ipv4Addr::LOCALHOST.into()
            };
            std::net::SocketAddr::new(ip, addr.port()).to_string()
        }
        _ => authority.to_owned(),
    };
    format!("{scheme}://{authority}")
}

/// Web PWA deep link to a session (`<base>/b/<bot>/s/<session>#seq-<n>`), the same
/// shape the Web PWA router uses. `bot` is a bot name or id.
pub fn session_deep_link(base: &str, bot: &str, session_id: Uuid, seq: Option<i64>) -> String {
    let base = base.trim_end_matches('/');
    let path = format!("{base}/b/{}/s/{session_id}", encode_uri_component(bot));
    match seq {
        Some(seq) => format!("{path}#seq-{seq}"),
        None => path,
    }
}

/// Percent-encodes like JavaScript's `encodeURIComponent`.
fn encode_uri_component(text: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        let unreserved = byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            );
        if unreserved {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

#[cfg(test)]
mod deep_link_tests {
    use super::*;

    #[test]
    fn deep_links_encode_bot_names_like_encode_uri_component() {
        let sid = Uuid::nil();
        assert_eq!(
            session_deep_link("http://127.0.0.1:7420", "coder", sid, Some(42)),
            format!("http://127.0.0.1:7420/b/coder/s/{sid}#seq-42")
        );
        assert_eq!(
            session_deep_link("https://box.example/", "my bot/ä", sid, None),
            format!("https://box.example/b/my%20bot%2F%C3%A4/s/{sid}")
        );
        assert_eq!(
            encode_uri_component("a-b_c.d!e~f*g'h(i)"),
            "a-b_c.d!e~f*g'h(i)"
        );
        assert_eq!(encode_uri_component("#?&="), "%23%3F%26%3D");
    }

    #[test]
    fn web_base_prefers_public_url_then_daemon_address() {
        assert_eq!(
            web_base_url(
                Some("https://box.tailnet.ts.net/"),
                "ws://127.0.0.1:7420/ws"
            ),
            "https://box.tailnet.ts.net"
        );
        assert_eq!(
            web_base_url(Some("  "), "ws://127.0.0.1:7420/ws"),
            "http://127.0.0.1:7420"
        );
        assert_eq!(
            web_base_url(None, "wss://host.example:8443/ws"),
            "https://host.example:8443"
        );
        assert_eq!(
            web_base_url(None, "ws://0.0.0.0:7420/ws"),
            "http://127.0.0.1:7420"
        );
        assert_eq!(web_base_url(None, "ws://[::]:7420/ws"), "http://[::1]:7420");
    }
}

/// Parses repeatable / comma-separated `--to` values.
pub fn parse_deliver_to(values: &[String]) -> Result<Vec<hespa_proto::DeliveryTarget>> {
    let mut out: Vec<hespa_proto::DeliveryTarget> = Vec::new();
    for value in values {
        for target in hespa_proto::DeliveryTarget::parse_list(value).map_err(anyhow::Error::msg)? {
            if !out.contains(&target) {
                out.push(target);
            }
        }
    }
    Ok(out)
}

/// Default job name for a reminder: the first words of its text.
pub fn reminder_job_name(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut name: String = flat.chars().take(40).collect();
    if flat.chars().count() > 40 {
        name.push('…');
    }
    if name.is_empty() {
        "reminder".to_owned()
    } else {
        format!("remind: {name}")
    }
}

fn job_tz_label(job: &hespa_proto::Job) -> String {
    match job.timezone.as_deref() {
        Some(tz) => tz.to_owned(),
        None if job.use_local_tz => "local".to_owned(),
        None => "UTC".to_owned(),
    }
}

fn build_proto_job_action(
    action: CliJobAction,
    summarize: bool,
    campaign: Option<Uuid>,
    playbook: Option<String>,
    board: Option<String>,
    backup_dir: Option<PathBuf>,
    keep_last: Option<u32>,
) -> Result<ProtoJobAction> {
    match action {
        CliJobAction::BotPrompt => Ok(ProtoJobAction::BotPrompt),
        CliJobAction::Reminder => Ok(ProtoJobAction::Reminder),
        CliJobAction::Digest => Ok(ProtoJobAction::Digest { summarize }),
        CliJobAction::EvolveA => Ok(ProtoJobAction::EvolveLayerA),
        CliJobAction::EvolveB => {
            let campaign_id = campaign.ok_or_else(|| {
                anyhow::anyhow!("`--campaign <uuid>` is required for `--action evolve-b`")
            })?;
            Ok(ProtoJobAction::EvolveLayerB { campaign_id })
        }
        CliJobAction::Backup => Ok(ProtoJobAction::Backup {
            dest_dir: backup_dir.map(|p| p.to_string_lossy().into_owned()),
            keep_last,
        }),
        CliJobAction::PlaybookQueue => {
            let playbook = playbook
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    anyhow::anyhow!("`--playbook <name>` is required for `--action playbook-queue`")
                })?;
            Ok(ProtoJobAction::PlaybookQueue { playbook })
        }
        CliJobAction::MemoryReview => Ok(ProtoJobAction::MemoryReview),
        CliJobAction::EpicReport => Ok(ProtoJobAction::EpicReport {
            board: board.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()),
        }),
    }
}

fn format_run_duration(duration_ms: Option<u64>) -> String {
    match duration_ms {
        None => "-".to_owned(),
        Some(ms) if ms < 1_000 => format!("{ms}ms"),
        Some(ms) if ms < 60_000 => format!("{:.1}s", ms as f64 / 1_000.0),
        Some(ms) => {
            let secs = ms / 1_000;
            format!("{}m{}s", secs / 60, secs % 60)
        }
    }
}

fn format_job_run_row(run: &JobRun) -> String {
    let ts = run.started_at.format("%Y-%m-%d %H:%M:%S");
    let dur = format_run_duration(run.duration_ms);
    let summary = if run.summary.trim().is_empty() {
        "-"
    } else {
        run.summary.trim()
    };
    format!(
        "{ts} | {:<10} | {:<18} | {:>7} | {summary}",
        run.trigger,
        run.outcome.as_str(),
        dur
    )
}

fn print_next_run(job: &hespa_proto::Job) {
    if let Some(next) = job.next_run_at {
        let local = next.with_timezone(&chrono::Local);
        println!(
            "Next run: {} ({})",
            local.format("%a %Y-%m-%d %H:%M %Z"),
            next.format("%Y-%m-%d %H:%M UTC")
        );
    }
}

async fn first_bot(ws: &mut WsStream) -> Result<hespa_proto::Bot> {
    send_frame(ws, &ClientFrame::ListBots).await?;
    loop {
        match recv_frame(ws).await? {
            ServerFrame::Bots { bots } => {
                return bots
                    .into_iter()
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("no bots configured; create one first"));
            }
            ServerFrame::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
    }
}

pub async fn run_job_command(url: &str, action: JobAction, json_output: bool) -> Result<()> {
    match &action {
        JobAction::Recipes => {
            return crate::catalog_cmd::run_job_recipes(url, json_output).await;
        }
        JobAction::FromRecipe { recipe, bot } => {
            return crate::catalog_cmd::run_job_from_recipe(url, recipe, bot, json_output).await;
        }
        _ => {}
    }
    let mut ws = connect_and_hello(url).await?;
    match action {
        JobAction::Recipes | JobAction::FromRecipe { .. } => {}
        JobAction::List { bot } => {
            let bot_id = if let Some(name) = bot {
                Some(find_bot_by_name(&mut ws, &name).await?.id)
            } else {
                None
            };
            send_frame(&mut ws, &ClientFrame::ListJobs { bot_id }).await?;
            loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::Jobs { jobs } => {
                        if json_output {
                            println!("{}", serde_json::to_string_pretty(&jobs)?);
                        } else if jobs.is_empty() {
                            println!("No scheduled jobs.");
                        } else {
                            for j in jobs {
                                let state = if j.enabled { "on " } else { "off" };
                                let tz = job_tz_label(&j);
                                let to = if j.deliver_to.is_empty() {
                                    String::new()
                                } else {
                                    format!(
                                        " to={}",
                                        hespa_proto::DeliveryTarget::join(&j.deliver_to)
                                            .replace(", ", ",")
                                    )
                                };
                                let next = j.next_run_at.map_or_else(
                                    || "-".to_owned(),
                                    |t| t.format("%Y-%m-%d %H:%M UTC").to_string(),
                                );
                                let pre = j.pre_check_cmd.as_deref().unwrap_or("-");
                                println!(
                                    "{} [{}] {:<10} {:<18} action={:<24} delivery={:<15} tz={:<5} spec={:<14} pre={:<14} next={}{to}",
                                    j.id,
                                    state,
                                    j.kind.as_str(),
                                    j.name,
                                    j.action.display_label(),
                                    j.delivery.as_str(),
                                    tz,
                                    j.spec,
                                    pre,
                                    next
                                );
                            }
                        }
                        break;
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            }
        }
        JobAction::Create {
            bot,
            name,
            kind,
            spec,
            prompt,
            action,
            summarize,
            campaign,
            playbook,
            board,
            backup_dir,
            keep_last,
            delivery,
            deliver_to,
            timezone,
            utc,
            target,
            active_hours,
            idle_only,
            pre_check,
            quota_policy,
        } => {
            let proto_action = build_proto_job_action(
                action, summarize, campaign, playbook, board, backup_dir, keep_last,
            )?;
            if matches!(proto_action, ProtoJobAction::BotPrompt) && prompt.trim().is_empty() {
                bail!("`--prompt` is required for `--action bot-prompt`");
            }
            if matches!(proto_action, ProtoJobAction::Reminder) && prompt.trim().is_empty() {
                bail!("`--prompt` (the reminder text) is required for `--action reminder`");
            }
            let deliver_to = parse_deliver_to(&deliver_to)?;
            let bot_obj = find_bot_by_name(&mut ws, &bot).await?;
            send_frame(
                &mut ws,
                &ClientFrame::CreateJob {
                    spec: CreateJobSpec {
                        bot_id: bot_obj.id,
                        name,
                        kind: kind.into(),
                        spec,
                        prompt,
                        target: target.into(),
                        active_hours,
                        idle_only,
                        pre_check_cmd: pre_check,
                        quota_policy: quota_policy.into(),
                        action: proto_action,
                        delivery: delivery.into(),
                        use_local_tz: !utc,
                        timezone,
                        deliver_to,
                    },
                },
            )
            .await?;
            loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::JobUpdated { job } => {
                        if json_output {
                            println!("{}", serde_json::to_string_pretty(&job)?);
                        } else {
                            let tz = job_tz_label(&job);
                            println!(
                                "Created routine `{}` (id={}, kind={}, action={}, delivery={}, tz={})",
                                job.name,
                                job.id,
                                job.kind.as_str(),
                                job.action.display_label(),
                                job.delivery.as_str(),
                                tz
                            );
                            print_next_run(&job);
                            if let Some(secret) = job.webhook_secret {
                                println!(
                                    "Webhook endpoint: POST /hooks/{}  (Authorization: Bearer {secret})",
                                    job.id
                                );
                            }
                        }
                        break;
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            }
        }
        JobAction::Update {
            job_id,
            name,
            kind,
            spec,
            prompt,
            active_hours,
            clear_active_hours,
            pre_check,
            clear_pre_check,
            delivery,
            deliver_to,
            clear_to,
            timezone,
            clear_timezone,
            enable,
            disable,
            utc,
            local_tz,
        } => {
            let deliver_to = if clear_to {
                Some(Vec::new())
            } else if deliver_to.is_empty() {
                None
            } else {
                Some(parse_deliver_to(&deliver_to)?)
            };
            let update_spec = UpdateJobSpec {
                name,
                kind: kind.map(Into::into),
                spec,
                prompt,
                target: None,
                active_hours: if clear_active_hours {
                    Some(None)
                } else {
                    active_hours.map(Some)
                },
                idle_only: None,
                pre_check_cmd: if clear_pre_check {
                    Some(None)
                } else {
                    pre_check.map(Some)
                },
                quota_policy: None,
                action: None,
                delivery: delivery.map(Into::into),
                use_local_tz: if utc {
                    Some(false)
                } else if local_tz {
                    Some(true)
                } else {
                    None
                },
                timezone: if clear_timezone {
                    Some(None)
                } else {
                    timezone.map(Some)
                },
                deliver_to,
                enabled: if enable {
                    Some(true)
                } else if disable {
                    Some(false)
                } else {
                    None
                },
            };
            send_frame(
                &mut ws,
                &ClientFrame::UpdateJob {
                    job_id,
                    spec: update_spec,
                },
            )
            .await?;
            loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::JobUpdated { job } if job.id == job_id => {
                        if json_output {
                            println!("{}", serde_json::to_string_pretty(&job)?);
                        } else {
                            let tz = job_tz_label(&job);
                            let state = if job.enabled { "enabled" } else { "paused" };
                            println!(
                                "Updated routine `{}` (id={}, {state}, action={}, delivery={}, tz={})",
                                job.name,
                                job.id,
                                job.action.display_label(),
                                job.delivery.as_str(),
                                tz
                            );
                        }
                        break;
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            }
        }
        JobAction::Remind {
            when,
            text,
            deliver_to,
            bot,
            timezone,
            name,
        } => {
            let text = text.trim().to_owned();
            if text.is_empty() {
                bail!("the reminder text cannot be empty");
            }
            let deliver_to = parse_deliver_to(&deliver_to)?;
            let bot_obj = match bot {
                Some(name) => find_bot_by_name(&mut ws, &name).await?,
                None => first_bot(&mut ws).await?,
            };
            let name = name
                .map(|n| n.trim().to_owned())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| reminder_job_name(&text));
            send_frame(
                &mut ws,
                &ClientFrame::CreateJob {
                    spec: CreateJobSpec {
                        bot_id: bot_obj.id,
                        name,
                        kind: hespa_proto::JobKind::At,
                        spec: when,
                        prompt: text,
                        target: hespa_proto::JobTarget::Thread,
                        active_hours: None,
                        idle_only: false,
                        pre_check_cmd: None,
                        quota_policy: hespa_proto::QuotaPolicy::Run,
                        action: ProtoJobAction::Reminder,
                        delivery: JobDelivery::InboxOnOutput,
                        use_local_tz: true,
                        timezone,
                        deliver_to,
                    },
                },
            )
            .await?;
            loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::JobUpdated { job } => {
                        if json_output {
                            println!("{}", serde_json::to_string_pretty(&job)?);
                        } else {
                            let to = if job.deliver_to.is_empty() {
                                "inbox".to_owned()
                            } else {
                                hespa_proto::DeliveryTarget::join(&job.deliver_to)
                            };
                            println!("Reminder `{}` (id={}) to {to}", job.name, job.id);
                            print_next_run(&job);
                        }
                        break;
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            }
        }
        JobAction::Run { job_id } => {
            send_frame(&mut ws, &ClientFrame::RunJobNow { job_id }).await?;
            loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::JobRunUpdated { run }
                        if run.job_id == job_id && run.outcome != JobRunOutcome::Running =>
                    {
                        if json_output {
                            println!("{}", serde_json::to_string_pretty(&run)?);
                        } else {
                            println!("{}", format_job_run_row(&run));
                        }
                        break;
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            }
        }
        JobAction::Runs { job_id, limit } => {
            send_frame(&mut ws, &ClientFrame::ListJobRuns { job_id, limit }).await?;
            loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::JobRuns { runs, .. } => {
                        if json_output {
                            println!("{}", serde_json::to_string_pretty(&runs)?);
                        } else if runs.is_empty() {
                            println!("No routine runs recorded.");
                        } else {
                            println!(
                                "time                | {:<10} | {:<18} | {:>7} | summary",
                                "trigger", "outcome", "dur"
                            );
                            for run in &runs {
                                println!("{}", format_job_run_row(run));
                            }
                        }
                        break;
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            }
        }
        JobAction::Delete { id } => {
            send_frame(&mut ws, &ClientFrame::DeleteJob { job_id: id }).await?;
            loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::JobDeleted { .. } => {
                        println!("Deleted job {id}.");
                        break;
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            }
        }
        JobAction::Toggle { id, enabled } => {
            send_frame(
                &mut ws,
                &ClientFrame::ToggleJob {
                    job_id: id,
                    enabled,
                },
            )
            .await?;
            loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::JobUpdated { job } => {
                        println!(
                            "Job `{}` is now {}.",
                            job.name,
                            if job.enabled { "enabled" } else { "disabled" }
                        );
                        break;
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            }
        }
        JobAction::Scratch { job_id, set } => {
            if let Some(scratch) = set {
                send_frame(&mut ws, &ClientFrame::UpdateJobScratch { job_id, scratch }).await?;
            } else {
                send_frame(&mut ws, &ClientFrame::GetJobScratch { job_id }).await?;
            }
            loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::JobScratch {
                        job_id: resp_id,
                        scratch,
                    } if resp_id == job_id => {
                        if scratch.is_empty() {
                            println!("(empty scratchpad for job {job_id})");
                        } else {
                            println!("{scratch}");
                        }
                        break;
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            }
        }
    }
    Ok(())
}

pub async fn run_inbox_command(url: &str, action: InboxAction, json_output: bool) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    match action {
        InboxAction::List { unread } => {
            send_frame(
                &mut ws,
                &ClientFrame::ListPostfach {
                    unread_only: unread,
                },
            )
            .await?;
            let items = match recv_frame(&mut ws).await? {
                ServerFrame::Postfach { items } => items,
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            };

            send_frame(&mut ws, &ClientFrame::ListProposals).await?;
            let pending: Vec<_> = match recv_frame(&mut ws).await? {
                ServerFrame::Proposals { proposals } => proposals
                    .into_iter()
                    .filter(|p| p.status == hespa_proto::ProposalStatus::Pending)
                    .collect(),
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            };

            if json_output {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "items": items,
                        "pending_proposals": pending,
                    }))?
                );
                return Ok(());
            }

            println!("Inbox ({}):", items.len());
            for item in items {
                let mark = if item.read { " " } else { "●" };
                println!(
                    "{mark} {} [{}] {} — {}",
                    item.id,
                    item.created_at.format("%Y-%m-%d %H:%M"),
                    item.title,
                    item.summary
                );
            }

            println!("\nPending USER.md proposals ({}):", pending.len());
            for p in pending {
                println!("◆ {} — {} ({})", p.id, p.proposed_text, p.reason);
            }
        }
        InboxAction::Approve { id } => {
            send_frame(
                &mut ws,
                &ClientFrame::ResolveProposal {
                    proposal_id: id,
                    approve: true,
                },
            )
            .await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::ProposalUpdated { proposal } => {
                    if json_output {
                        println!("{}", serde_json::to_string_pretty(&proposal)?);
                    } else {
                        println!(
                            "Approved proposal {} ({}).",
                            proposal.id,
                            proposal.status.as_str()
                        );
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        InboxAction::Reject { id } => {
            send_frame(
                &mut ws,
                &ClientFrame::ResolveProposal {
                    proposal_id: id,
                    approve: false,
                },
            )
            .await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::ProposalUpdated { proposal } => {
                    if json_output {
                        println!("{}", serde_json::to_string_pretty(&proposal)?);
                    } else {
                        println!(
                            "Rejected proposal {} ({}).",
                            proposal.id,
                            proposal.status.as_str()
                        );
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        InboxAction::Read { id } => {
            send_frame(&mut ws, &ClientFrame::MarkPostfachRead { item_id: id }).await?;
            send_frame(&mut ws, &ClientFrame::Ping).await?;
            loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::Pong | ServerFrame::Postfach { .. } => {
                        println!("Marked Inbox item {id} as read.");
                        break;
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            }
        }
    }
    Ok(())
}

pub async fn run_knowledge_command(url: &str, action: KnowledgeAction) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    match action {
        KnowledgeAction::List => {
            send_frame(&mut ws, &ClientFrame::ListKnowledge).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::KnowledgeList { docs } => {
                    if docs.is_empty() {
                        println!("No knowledge docs yet.");
                    } else {
                        for d in docs {
                            if d.source.is_shared() {
                                println!(
                                    "{:<24} {} bytes  updated {}",
                                    d.name,
                                    d.content.len(),
                                    d.updated_at.format("%Y-%m-%d %H:%M")
                                );
                            } else {
                                println!(
                                    "{:<24} read-only  updated {}",
                                    d.name,
                                    d.updated_at.format("%Y-%m-%d %H:%M")
                                );
                            }
                        }
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        KnowledgeAction::Search { query } => {
            send_frame(&mut ws, &ClientFrame::SearchKnowledge { query }).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::KnowledgeSearchResults { hits, .. } => {
                    for h in hits {
                        println!("[{}] {}", h.name, h.snippet);
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        KnowledgeAction::Show { name } => {
            send_frame(&mut ws, &ClientFrame::ReadKnowledge { name }).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::KnowledgeDocument { doc } => {
                    println!("{}", doc.content);
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        KnowledgeAction::Save { name, file } => {
            if name.starts_with(hespa_proto::KNOWLEDGE_VAULT_PREFIX) {
                bail!("vault notes are read-only; save shared knowledge under a plain name");
            }
            let content = fs::read_to_string(&file)?;
            send_frame(
                &mut ws,
                &ClientFrame::SaveKnowledge {
                    name: name.clone(),
                    content,
                },
            )
            .await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::KnowledgeList { docs } => {
                    println!("Saved `{name}` ({} total knowledge docs).", docs.len());
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
    }
    Ok(())
}

pub async fn run_memory_command(url: &str, action: MemoryAction, json_output: bool) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    match action {
        MemoryAction::List { all, limit } => {
            send_frame(
                &mut ws,
                &ClientFrame::ListMemory {
                    bot_id: None,
                    include_invalidated: all,
                    limit,
                },
            )
            .await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::MemoryList { facts, stats } => {
                    if json_output {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&json!({
                                "stats": stats,
                                "facts": facts,
                            }))?
                        );
                        return Ok(());
                    }
                    println!(
                        "Memory: {} active ({} confirmed, {} inferred) · {} invalidated · {} recalls ({} log rows)",
                        stats.active_facts,
                        stats.confirmed_facts,
                        stats.inferred_facts,
                        stats.invalidated_facts,
                        stats.total_recalls,
                        stats.access_log_rows
                    );
                    if let Some(line) = embeddings_status_line(stats.embeddings.as_ref()) {
                        println!("{line}");
                    }
                    for f in facts {
                        let mark = if f.valid_until.is_some() {
                            "✕"
                        } else if f.epistemic == EpistemicState::Confirmed {
                            "✓"
                        } else {
                            "~"
                        };
                        println!(
                            "{mark} {}  {} · {} → {}  (from {}, accesses={})",
                            &f.id.to_string()[..8],
                            f.subject,
                            f.predicate,
                            f.object,
                            f.valid_from.format("%Y-%m-%d"),
                            f.access_count
                        );
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        MemoryAction::Recall { query, limit } => {
            send_frame(
                &mut ws,
                &ClientFrame::RecallMemory {
                    query,
                    bot_id: None,
                    as_of: None,
                    limit,
                },
            )
            .await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::MemoryRecalled { hits, .. } => {
                    if json_output {
                        println!("{}", serde_json::to_string_pretty(&hits)?);
                    } else if hits.is_empty() {
                        println!("No matching active facts.");
                    } else {
                        for h in hits {
                            println!(
                                "[score={:.2} act={:.2} hop={} {}] {} · {} → {}",
                                h.score,
                                h.activation,
                                h.hop_distance,
                                h.fact.epistemic.as_str(),
                                h.fact.subject,
                                h.fact.predicate,
                                h.fact.object
                            );
                        }
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        MemoryAction::Remember {
            subject,
            predicate,
            object,
            inferred,
        } => {
            let (subject, predicate, object) = parse_cli_remember_args(subject, predicate, object)?;
            let epistemic = if inferred {
                EpistemicState::Inferred
            } else {
                EpistemicState::Confirmed
            };
            send_frame(
                &mut ws,
                &ClientFrame::RememberMemory {
                    spec: RememberFactSpec {
                        bot_id: None,
                        subject,
                        predicate,
                        object,
                        valid_from: None,
                        source_session_id: None,
                        source_seq: None,
                        epistemic,
                        base_salience: None,
                    },
                },
            )
            .await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::MemoryUpdated { fact } => {
                    println!(
                        "Stored fact {} ({} · {} → {}, {}).",
                        fact.id,
                        fact.subject,
                        fact.predicate,
                        fact.object,
                        fact.epistemic.as_str()
                    );
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        MemoryAction::Confirm { id } => {
            send_frame(&mut ws, &ClientFrame::ConfirmMemory { fact_id: id }).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::MemoryUpdated { fact } => {
                    println!(
                        "Confirmed fact {} ({} · {} → {}).",
                        fact.id, fact.subject, fact.predicate, fact.object
                    );
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        MemoryAction::Invalidate { id, reason } => {
            send_frame(
                &mut ws,
                &ClientFrame::InvalidateMemory {
                    fact_id: id,
                    reason,
                },
            )
            .await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::MemoryUpdated { fact } => {
                    println!("Invalidated fact {}.", fact.id);
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        MemoryAction::Forget {
            id,
            hard,
            yes,
            reason,
        } => {
            if !hard {
                send_frame(
                    &mut ws,
                    &ClientFrame::InvalidateMemory {
                        fact_id: id,
                        reason,
                    },
                )
                .await?;
                loop {
                    match recv_frame(&mut ws).await? {
                        ServerFrame::MemoryUpdated { fact } if fact.id == id => {
                            println!(
                                "Invalidated fact {} (history kept; `--hard` deletes it permanently).",
                                fact.id
                            );
                            break;
                        }
                        ServerFrame::Error { message, .. } => bail!("{message}"),
                        _ => {}
                    }
                }
                return Ok(());
            }
            if !yes && !confirm_hard_forget(id)? {
                println!("Aborted; nothing was deleted.");
                return Ok(());
            }
            send_frame(
                &mut ws,
                &ClientFrame::ForgetMemory {
                    fact_id: id,
                    confirm: true,
                },
            )
            .await?;
            loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::MemoryForgotten { fact_ids } if fact_ids.contains(&id) => {
                        if json_output {
                            println!("{}", serde_json::to_string_pretty(&fact_ids)?);
                        } else {
                            println!(
                                "Permanently deleted {} fact(s) incl. history.",
                                fact_ids.len()
                            );
                        }
                        break;
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            }
        }
        MemoryAction::Export {
            format,
            all,
            bot,
            output,
        } => {
            let bot_id = match bot {
                Some(name) => Some(
                    crate::client::find_bot_by_name_or_id(&mut ws, &name)
                        .await?
                        .id,
                ),
                None => None,
            };
            send_frame(
                &mut ws,
                &ClientFrame::ExportMemory {
                    bot_id,
                    include_invalidated: all,
                    format: format.into(),
                },
            )
            .await?;
            let export = loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::MemoryExported { export } => break export,
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            };
            match output {
                Some(path) => {
                    std::fs::write(&path, export.content.as_bytes())
                        .with_context(|| format!("writing {}", path.display()))?;
                    eprintln!(
                        "Exported {} facts to {}.",
                        export.fact_count,
                        path.display()
                    );
                }
                None => print!("{}", export.content),
            }
        }
        MemoryAction::Review { bot } => {
            let bot_id = match bot {
                Some(name) => Some(
                    crate::client::find_bot_by_name_or_id(&mut ws, &name)
                        .await?
                        .id,
                ),
                None => None,
            };
            send_frame(&mut ws, &ClientFrame::ReviewMemory { bot_id }).await?;
            let report = loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::MemoryReview { report } => break report,
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            };
            if json_output {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!("{}", report.summary_line());
                for item in &report.items {
                    println!(
                        "{:<14} {}  {} · {} → {}  ({})",
                        item.reason.label(),
                        item.fact.id,
                        item.fact.subject,
                        item.fact.predicate,
                        item.fact.object,
                        item.detail
                    );
                }
                if !report.items.is_empty() {
                    println!(
                        "Keep: `hespa memory confirm <id>` · outdated: `hespa memory forget <id>` · delete: `hespa memory forget <id> --hard`"
                    );
                }
            }
        }
        MemoryAction::Compact => {
            send_frame(&mut ws, &ClientFrame::CompactMemory).await?;
            let report = loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::MemoryCompacted { report } => break report,
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            };
            println!(
                "Compacted the access log: {} rows folded into {} facts' summaries.",
                report.rows_removed, report.facts_compacted
            );
        }
        MemoryAction::History { subject, predicate } => {
            send_frame(&mut ws, &ClientFrame::MemoryHistory { subject, predicate }).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::MemoryHistoryResult { facts, .. } => {
                    for f in facts {
                        let until = f.valid_until.map_or_else(
                            || "present".to_owned(),
                            |t| t.format("%Y-%m-%d %H:%M").to_string(),
                        );
                        println!(
                            "[{} → {}] {} · {} → {} ({})",
                            f.valid_from.format("%Y-%m-%d %H:%M"),
                            until,
                            f.subject,
                            f.predicate,
                            f.object,
                            f.epistemic.as_str()
                        );
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
    }
    Ok(())
}

/// `Embeddings: 120/130 facts (nomic-embed-text)` when embeddings are enabled.
fn embeddings_status_line(status: Option<&MemoryEmbeddingStatus>) -> Option<String> {
    let status = status.filter(|s| s.enabled)?;
    let mut line = format!(
        "Embeddings: {}/{} facts ({})",
        status.embedded_facts,
        status.embedded_facts + status.pending_facts,
        status.model.as_deref().unwrap_or("?")
    );
    if let Some(err) = &status.last_error {
        line.push_str(&format!(" · last error: {err}"));
    }
    Some(line)
}

/// Asks for `forget` on a terminal; refuses on non-interactive stdin (use `--yes`).
fn confirm_hard_forget(id: Uuid) -> Result<bool> {
    use std::io::{IsTerminal, Write};
    if !std::io::stdin().is_terminal() {
        bail!("refusing to delete without confirmation on a non-interactive terminal; pass --yes");
    }
    print!(
        "Permanently delete fact {id} and its whole history (index, access log, embeddings, audit mentions)? This cannot be undone. Type `forget` to confirm: "
    );
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    Ok(line.trim() == "forget")
}

pub async fn run_room_command(url: &str, action: RoomAction) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    match action {
        RoomAction::List => {
            send_frame(&mut ws, &ClientFrame::ListRooms).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::Rooms { rooms } => {
                    if rooms.is_empty() {
                        println!("No War-Rooms created yet.");
                    } else {
                        for r in rooms {
                            println!("{} {:<18} ({} bots)", r.id, r.name, r.bot_ids.len());
                        }
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        RoomAction::Create { name, bots } => {
            send_frame(&mut ws, &ClientFrame::ListBots).await?;
            let all_bots = match recv_frame(&mut ws).await? {
                ServerFrame::Bots { bots } => bots,
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            };
            let mut bot_ids = Vec::new();
            for bname in bots {
                let found = all_bots
                    .iter()
                    .find(|b| b.name == bname)
                    .with_context(|| format!("bot `{bname}` not found"))?;
                bot_ids.push(found.id);
            }
            send_frame(&mut ws, &ClientFrame::CreateRoom { name, bot_ids }).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::RoomUpdated { room } => {
                    println!(
                        "Created War-Room `{}` (id={}, {} bots).",
                        room.name,
                        room.id,
                        room.bot_ids.len()
                    );
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        RoomAction::Send { room, message } => {
            send_frame(&mut ws, &ClientFrame::ListRooms).await?;
            let rooms = match recv_frame(&mut ws).await? {
                ServerFrame::Rooms { rooms } => rooms,
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            };
            let target = rooms
                .into_iter()
                .find(|r| r.name == room || r.id.to_string() == room)
                .with_context(|| format!("room `{room}` not found"))?;
            send_frame(
                &mut ws,
                &ClientFrame::SendRoomMessage {
                    room_id: target.id,
                    text: message,
                },
            )
            .await?;
            send_frame(&mut ws, &ClientFrame::Ping).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::Pong | ServerFrame::RoomMessageAdded { .. } => {
                    println!("Posted to War-Room `{}`.", target.name);
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
    }
    Ok(())
}

pub async fn run_audit_command(
    url: &str,
    kind: Option<String>,
    limit: u32,
    json_output: bool,
) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    send_frame(
        &mut ws,
        &ClientFrame::ListAudit {
            bot_id: None,
            kind,
            limit,
        },
    )
    .await?;
    match recv_frame(&mut ws).await? {
        ServerFrame::AuditLog { entries } => {
            if json_output {
                println!("{}", serde_json::to_string_pretty(&entries)?);
            } else if entries.is_empty() {
                println!("Audit log is empty.");
            } else {
                for e in entries {
                    println!(
                        "[{}] {:<18} {}",
                        e.ts.format("%Y-%m-%d %H:%M:%S"),
                        e.kind,
                        e.summary
                    );
                }
            }
        }
        ServerFrame::Error { message, .. } => bail!("{message}"),
        other => bail!("unexpected reply: {other:?}"),
    }
    Ok(())
}

pub async fn run_quota_command(url: &str, json_output: bool) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    send_frame(&mut ws, &ClientFrame::GetQuotaStats).await?;
    match recv_frame(&mut ws).await? {
        ServerFrame::QuotaStats { stats } => {
            if json_output {
                println!("{}", serde_json::to_string_pretty(&stats)?);
                return Ok(());
            }
            println!(
                "Quota utilization : {}",
                stats
                    .utilization_pct
                    .map_or_else(|| "unknown".to_owned(), |u| format!("{u:.1}%"))
            );
            println!("Throttle threshold: {:.0}%", stats.throttle_pct);
            println!("Total tracked cost: ${:.4}", stats.total_cost_usd);
            println!("Cache hit ratio   : {:.1}%", stats.cache_hit_ratio * 100.0);
            for b in stats.bot_costs {
                println!(
                    "  {:<16} {:>4} turns  ${:.4}  ({} cached / {} in / {} out)",
                    b.bot_name,
                    b.turns,
                    b.cost_usd,
                    b.cache_read_tokens,
                    b.input_tokens,
                    b.output_tokens
                );
            }
        }
        ServerFrame::Error { message, .. } => bail!("{message}"),
        other => bail!("unexpected reply: {other:?}"),
    }
    Ok(())
}

pub async fn run_library_command(
    url: &str,
    action: LibraryAction,
    json_output: bool,
) -> Result<()> {
    match &action {
        LibraryAction::Catalog => {
            return crate::catalog_cmd::run_library_catalog(url, json_output).await;
        }
        LibraryAction::Add {
            recipe: Some(recipe),
            ..
        } => {
            return crate::catalog_cmd::run_library_add_recipe(url, recipe, json_output).await;
        }
        _ => {}
    }
    let mut ws = connect_and_hello(url).await?;
    match action {
        LibraryAction::Catalog => {}
        LibraryAction::List => {
            send_frame(&mut ws, &ClientFrame::ListLibrary).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::Library { items } => {
                    if items.is_empty() {
                        println!("Library is empty.");
                    } else {
                        for item in items {
                            println!(
                                "{} {:<6} {:<20} {}",
                                item.id,
                                item.kind.as_str(),
                                item.name,
                                item.description
                            );
                        }
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        LibraryAction::Add {
            kind,
            name,
            description,
            file,
            ..
        } => {
            let (Some(kind), Some(name), Some(file)) = (kind, name, file) else {
                bail!(
                    "give a catalog recipe (`hespa library add github`, see `hespa library catalog`) \
                     or a custom item with --kind, --name and --file"
                );
            };
            let content = fs::read_to_string(&file)
                .with_context(|| format!("failed reading {}", file.display()))?;
            send_frame(
                &mut ws,
                &ClientFrame::CreateLibraryItem {
                    spec: CreateLibraryItemSpec {
                        kind: kind.into(),
                        name: name.clone(),
                        description,
                        content,
                    },
                },
            )
            .await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::Library { items } => {
                    println!("Saved library item `{name}` ({} total items).", items.len());
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        LibraryAction::Delete { id } => {
            send_frame(&mut ws, &ClientFrame::DeleteLibraryItem { item_id: id }).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::Library { .. } => println!("Deleted library item {id}."),
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        LibraryAction::Assign { bot, item, remove } => {
            let bot_obj = find_bot_by_name(&mut ws, &bot).await?;
            send_frame(&mut ws, &ClientFrame::ListLibrary).await?;
            let items = match recv_frame(&mut ws).await? {
                ServerFrame::Library { items } => items,
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            };
            let found = items
                .into_iter()
                .find(|i| i.name == item || i.id.to_string() == item)
                .with_context(|| format!("library item `{item}` not found"))?;
            send_frame(
                &mut ws,
                &ClientFrame::AssignLibraryItem {
                    bot_id: bot_obj.id,
                    item_id: found.id,
                    assigned: !remove,
                },
            )
            .await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::BotLibrary { item_ids, .. } => {
                    println!(
                        "{} `{}` for bot `{}` ({} assigned items synced).",
                        if remove { "Unassigned" } else { "Assigned" },
                        found.name,
                        bot_obj.name,
                        item_ids.len()
                    );
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        LibraryAction::Install { url, sha } => {
            send_frame(
                &mut ws,
                &ClientFrame::InstallLibrarySkill {
                    source_url: url.clone(),
                    pinned_sha: sha,
                },
            )
            .await?;
            loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::Library { items } => {
                        println!(
                            "Installed skill from `{url}` ({} total library items).",
                            items.len()
                        );
                        break;
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            }
        }
        LibraryAction::Curate {
            id,
            pin,
            unpin,
            archive,
            unarchive,
        } => {
            let pinned = if pin {
                Some(true)
            } else if unpin {
                Some(false)
            } else {
                None
            };
            let archived = if archive {
                Some(true)
            } else if unarchive {
                Some(false)
            } else {
                None
            };
            if pinned.is_none() && archived.is_none() {
                bail!("specify at least one of --pin, --unpin, --archive, or --unarchive");
            }
            send_frame(
                &mut ws,
                &ClientFrame::CurateLibraryItem {
                    item_id: id,
                    pinned,
                    archived,
                },
            )
            .await?;
            loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::LibraryMeta { items } => {
                        if let Some(meta) = items.into_iter().find(|m| m.item_id == id) {
                            println!(
                                "Updated library item {id}: pinned={}, archived={}, eligible={}.",
                                meta.pinned, meta.archived, meta.eligible
                            );
                        } else {
                            println!("Updated curation state for library item {id}.");
                        }
                        break;
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            }
        }
    }
    Ok(())
}

pub async fn run_host_command(url: &str, action: HostAction) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    match action {
        HostAction::List => {
            send_frame(&mut ws, &ClientFrame::ListHosts).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::Hosts { hosts } => {
                    if hosts.is_empty() {
                        println!("No remote Tailscale hosts registered.");
                    } else {
                        for h in hosts {
                            println!(
                                "{} {:<16} {} {}",
                                h.id,
                                h.name,
                                h.ws_url,
                                h.tailscale_name.as_deref().unwrap_or("")
                            );
                        }
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        HostAction::Live => {
            send_frame(&mut ws, &ClientFrame::ListRemoteBots).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::RemoteBots { hosts } => {
                    if hosts.is_empty() {
                        println!("No remote Tailscale hosts registered.");
                    } else {
                        for r in hosts {
                            let status = if r.connected { "connected" } else { "offline" };
                            println!("{} [{}] ({})", r.host.name, status, r.host.ws_url);
                            for b in r.bots {
                                println!("  - {} ({})", b.name, b.engine.as_str());
                            }
                        }
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        HostAction::Add {
            name,
            ws_url,
            tailscale_name,
        } => {
            send_frame(
                &mut ws,
                &ClientFrame::AddHost {
                    name: name.clone(),
                    ws_url,
                    tailscale_name,
                },
            )
            .await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::Hosts { hosts } => {
                    println!("Registered host `{name}` ({} total hosts).", hosts.len());
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        HostAction::Remove { id } => {
            send_frame(&mut ws, &ClientFrame::RemoveHost { host_id: id }).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::Hosts { .. } => println!("Removed host {id}."),
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        HostAction::Send { host, bot, message } => {
            send_frame(
                &mut ws,
                &ClientFrame::SendRemoteMessage {
                    host_name: host.clone(),
                    bot_name: bot.clone(),
                    text: message,
                },
            )
            .await?;
            // SendRemoteMessage returns no error frame on success; send Ping as sync barrier.
            send_frame(&mut ws, &ClientFrame::Ping).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::Pong => println!("Delivered message to {host}/{bot}."),
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        HostAction::Auth {
            host,
            token_env,
            clear,
        } => {
            if !clear && token_env.is_none() {
                bail!("specify either `--token-env <VAR>` or `--clear`");
            }
            send_frame(&mut ws, &ClientFrame::ListHosts).await?;
            let hosts = loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::Hosts { hosts } => break hosts,
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            };
            let parsed_id = Uuid::parse_str(&host).ok();
            let target = hosts
                .into_iter()
                .find(|h| h.name == host || parsed_id.is_some_and(|id| h.id == id))
                .with_context(|| format!("remote host `{host}` not found"))?;

            let auth_token_env = if clear { None } else { token_env };
            send_frame(
                &mut ws,
                &ClientFrame::SetHostAuth {
                    host_id: target.id,
                    auth_token_env: auth_token_env.clone(),
                },
            )
            .await?;
            loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::HostAuthUpdated {
                        host_id,
                        auth_token_env: saved,
                    } if host_id == target.id => {
                        match saved {
                            Some(var) => println!(
                                "Configured Bearer auth env `{var}` for host `{}`.",
                                target.name
                            ),
                            None => println!("Cleared Bearer auth for host `{}`.", target.name),
                        }
                        break;
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            }
        }
    }
    Ok(())
}

fn parse_cli_remember_args(
    subject: String,
    predicate: Option<String>,
    object: Option<String>,
) -> Result<(String, String, String)> {
    match (predicate, object) {
        (Some(p), Some(o)) => {
            let s = subject.trim().to_owned();
            let p = p.trim().to_owned();
            let o = o.trim().to_owned();
            if s.is_empty() || p.is_empty() || o.is_empty() {
                bail!("subject, predicate, and object must all be non-empty");
            }
            Ok((s, p, o))
        }
        (None, None) => {
            let trimmed = subject.trim();
            if trimmed.is_empty() {
                bail!(
                    "note must be non-empty — use `hespa memory remember \"<note>\"` \
                     or `hespa memory remember <subject> <predicate> <object>`"
                );
            }
            if trimmed.contains('|') {
                let mut parts = trimmed.splitn(3, '|').map(str::trim);
                if let (Some(s), Some(p), Some(o)) = (parts.next(), parts.next(), parts.next())
                    && !s.is_empty()
                    && !p.is_empty()
                    && !o.is_empty()
                {
                    return Ok((s.to_owned(), p.to_owned(), o.to_owned()));
                }
                bail!(
                    "pipe syntax requires 3 non-empty parts: `\"<subject> | <predicate> | <object>\"`"
                );
            }
            Ok(("user".to_owned(), "note".to_owned(), trimmed.to_owned()))
        }
        _ => bail!(
            "provide either 1 note (`hespa memory remember \"<note>\"`) \
             or 3 arguments (`hespa memory remember <subject> <predicate> <object>`)"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steer_outcome_line_follows_the_daemon_decision() {
        assert_eq!(steer_outcome_line(true), "[steered into the running turn]");
        assert_eq!(steer_outcome_line(false), "[queued for next turn]");
    }

    #[test]
    fn attachment_from_path_canonicalizes_and_validates_files() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("hespa-att-test-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir)?;

        // Missing file errors cleanly.
        assert!(attachment_from_path(&dir.join("missing.png")).is_err());
        // Directory errors cleanly.
        assert!(attachment_from_path(&dir).is_err());

        let image_cases = [
            ("shot.png", "image/png"),
            ("photo.JPG", "image/jpeg"),
            ("photo.jpeg", "image/jpeg"),
            ("anim.webp", "image/webp"),
            ("demo.gif", "image/gif"),
        ];
        for (file, expected_mime) in image_cases {
            let p = dir.join(file);
            fs::write(&p, b"img")?;
            let att = attachment_from_path(&p)?;
            assert!(att.is_image(), "expected image attachment for {file}");
            assert!(Path::new(att.path()).is_absolute());
            assert_eq!(att.media_type(), expected_mime);
            assert!(matches!(att, Attachment::Image { .. }));
        }

        let file_cases = [
            ("report.pdf", "application/pdf"),
            ("metrics.csv", "text/csv"),
            ("diagram.svg", "image/svg+xml"),
            ("bundle.zip", "application/zip"),
        ];
        for (file, expected_mime) in file_cases {
            let p = dir.join(file);
            fs::write(&p, b"doc")?;
            let att = attachment_from_path(&p)?;
            assert!(!att.is_image(), "expected file attachment for {file}");
            assert!(Path::new(att.path()).is_absolute());
            assert_eq!(att.filename(), file);
            assert_eq!(att.media_type(), expected_mime);
            assert!(matches!(att, Attachment::File { size_bytes: 3, .. }));
        }

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn cli_enum_conversions_match_proto() {
        assert_eq!(
            EngineKind::from(CliEngineKind::Claude),
            EngineKind::ClaudeCode
        );
        assert_eq!(EngineKind::from(CliEngineKind::Codex), EngineKind::Codex);
        assert_eq!(EngineKind::from(CliEngineKind::Gemini), EngineKind::Gemini);
        assert_eq!(
            EngineKind::from(CliEngineKind::Antigravity),
            EngineKind::Antigravity
        );
        assert_eq!(
            PermissionMode::from(CliPermissionMode::AcceptEdits),
            PermissionMode::AcceptEdits
        );
        assert_eq!(JobKind::from(CliJobKind::FileWatch), JobKind::FileWatch);
        assert_eq!(JobKind::from(CliJobKind::FeedWatch), JobKind::FeedWatch);
        assert_eq!(
            JobKind::from(CliJobKind::CalendarWatch),
            JobKind::CalendarWatch
        );
        assert_eq!(
            QuotaPolicy::from(CliQuotaPolicy::SkipWhenHigh),
            QuotaPolicy::SkipWhenHigh
        );
        assert_eq!(
            LibraryItemKind::from(CliLibraryKind::Mcp),
            LibraryItemKind::Mcp
        );
    }

    #[test]
    fn parse_cli_remember_args_supports_triple_pipe_and_natural_note() -> Result<()> {
        assert_eq!(
            parse_cli_remember_args(
                "deploy".to_owned(),
                Some("target".to_owned()),
                Some("eu-central-1".to_owned())
            )?,
            (
                "deploy".to_owned(),
                "target".to_owned(),
                "eu-central-1".to_owned()
            )
        );
        assert_eq!(
            parse_cli_remember_args("prefer dark mode".to_owned(), None, None)?,
            (
                "user".to_owned(),
                "note".to_owned(),
                "prefer dark mode".to_owned()
            )
        );
        assert_eq!(
            parse_cli_remember_args("editor | prefers | neovim".to_owned(), None, None)?,
            (
                "editor".to_owned(),
                "prefers".to_owned(),
                "neovim".to_owned()
            )
        );
        assert!(parse_cli_remember_args("only".to_owned(), Some("two".to_owned()), None).is_err());
        Ok(())
    }

    #[test]
    fn task_event_lines_are_compact_and_skip_subagent_prose() {
        let nested = |event: EventPayload| EventPayload::SubagentActivity {
            parent_tool_use_id: "toolu_agent".to_owned(),
            event: Box::new(event),
        };
        assert_eq!(
            task_event_line(&nested(EventPayload::ToolCall {
                tool_use_id: "toolu_sub".to_owned(),
                tool_name: "Bash".to_owned(),
                input: serde_json::json!({}),
            }))
            .as_deref(),
            Some("  [subagent] Bash")
        );
        assert!(
            task_event_line(&nested(EventPayload::AssistantText {
                text: "subagent answer".to_owned(),
                thinking_duration_ms: None,
            }))
            .is_none()
        );
        assert!(
            task_event_line(&nested(EventPayload::ToolResult {
                tool_use_id: "toolu_sub".to_owned(),
                content: "ok".to_owned(),
                is_error: false,
            }))
            .is_none()
        );
        assert_eq!(
            task_event_line(&EventPayload::TaskStarted {
                task_id: "a1".to_owned(),
                tool_use_id: None,
                task_type: "local_agent".to_owned(),
                description: "List and read txt files".to_owned(),
                subagent_type: Some("Explore".to_owned()),
                is_backgrounded: true,
            })
            .as_deref(),
            Some("[task] started (subagent Explore, background): List and read txt files")
        );
        assert_eq!(
            task_event_line(&EventPayload::TaskFinished {
                task_id: "b1".to_owned(),
                tool_use_id: None,
                status: "completed".to_owned(),
                summary: "Background command completed (exit code 0)".to_owned(),
                output_file: None,
                usage: Default::default(),
            })
            .as_deref(),
            Some("[task] completed: Background command completed (exit code 0)")
        );
    }

    #[test]
    fn task_list_and_tool_image_lines_render_for_cli() {
        use hespa_proto::{DeliverableFile, DeliverableKind, TaskListItem, TaskListStatus};
        let items = vec![
            TaskListItem {
                content: "Bump version".to_owned(),
                status: TaskListStatus::Completed,
                active_form: None,
            },
            TaskListItem {
                content: "Tag".to_owned(),
                status: TaskListStatus::InProgress,
                active_form: Some("Tagging".to_owned()),
            },
        ];
        assert_eq!(
            task_list_lines(&items),
            vec![
                "[tasks 1/2]".to_owned(),
                "  [x] Bump version".to_owned(),
                "  [~] Tagging".to_owned(),
            ]
        );
        let file = DeliverableFile {
            id: "abc".to_owned(),
            path: "/data/tool-images/s/abc.png".to_owned(),
            filename: "image-abc.png".to_owned(),
            kind: DeliverableKind::Image,
            mime_type: "image/png".to_owned(),
            size_bytes: 10,
        };
        assert_eq!(
            tool_image_line(&file, Some(4), Some(3)),
            "[image] image-abc.png 4x3 -> /deliverables/abc (/data/tool-images/s/abc.png)"
        );
    }

    #[test]
    fn epic_report_job_action_maps_optional_board() -> Result<()> {
        assert_eq!(
            build_proto_job_action(
                CliJobAction::EpicReport,
                false,
                None,
                None,
                Some(" auth ".to_owned()),
                None,
                None
            )?,
            ProtoJobAction::EpicReport {
                board: Some("auth".to_owned())
            }
        );
        assert_eq!(
            build_proto_job_action(
                CliJobAction::EpicReport,
                false,
                None,
                None,
                None,
                None,
                None
            )?,
            ProtoJobAction::EpicReport { board: None }
        );
        Ok(())
    }
}
