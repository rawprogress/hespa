//! Shared wire protocol and domain model for Hespa v0.4.
//!
//! Covers untouched multi-engine CLIs, bi-temporal ACT-R cognitive memory,
//! Git-worktree actions & checkpoints, War-Rooms, live Tailscale remote session
//! streaming, native push notifications, Discord & Telegram channels, live
//! audit trails, Ralph-loop goals & recurring session loops, multi-agent Kanban
//! boards, power-user session commands (`/btw`, `/bg`, `/handoff`, `/save`) &
//! `@`-context completions, Deliverable Mode artifacts, and event-hooks /
//! outbound webhooks.

pub mod acp;
pub mod autopilot;
pub mod catalog;
pub mod channels;
pub mod cockpit;
pub mod config_issues;
pub mod delivery;
pub mod evolution;
pub mod goals;
pub mod hooks;
pub mod hub;
pub mod identity;
pub mod kanban;
pub mod memory;
pub mod playbooks;
pub mod prompts;
pub mod remote;
pub mod session_ops;
pub mod update;

pub use acp::{AcpAgentConfig, AcpPresetInfo, acp_config_from_command_line, split_command_line};
pub use autopilot::{
    AutopilotBotOverride, AutopilotConfig, AutopilotStop, AutopilotStopKind,
    DEFAULT_GATE_TIMEOUT_SECS, GateStage, ParkKind, QualityGate, SessionPark,
};
pub use catalog::{
    CatalogEntry, CatalogRecipe, GalleryEntry, GalleryRecipe, builtin_catalog, builtin_gallery,
    evaluate_catalog_recipe, evaluate_gallery_recipe, find_catalog_recipe, find_gallery_recipe,
};
pub use channels::{
    ChannelState, ChannelStatus, ChannelStatusReport, EmailConfig, FEATURE_CHANNEL_STATUS,
    MailSecurity, MatrixConfig, SignalConfig,
};
pub use cockpit::{
    FEATURE_NEEDS_YOU, MissionBackgroundTask, MissionGoal, MissionJobRun, MissionKanbanTask,
    MissionLoop, MissionParked, MissionShipping, MissionSnapshot, MissionTurn, NeedsYouAction,
    NeedsYouActionKind, NeedsYouHostStatus, NeedsYouItem, NeedsYouKind, NeedsYouSnapshot,
    NeedsYouUrgency, ParkAction, compact_age, compact_duration, sort_needs_you,
};
pub use config_issues::{ConfigIssue, ConfigIssueKind};
pub use delivery::{
    ChannelDelivery, ChannelRoute, DeliveryTarget, FEATURE_CHANNEL_DELIVERY, JobsConfig,
    inbox_route_chats, resolve_route, routes_for,
};
pub use evolution::{
    CreateEvolutionCampaignSpec, DEFAULT_EVOLUTION_MAX_GENERATIONS, EvolutionArtifactKind,
    EvolutionCampaign, EvolutionCampaignStatus, EvolutionCandidate, EvolutionCandidateStatus,
    EvolutionSummary, EvolutionVariant, EvolutionVariantStatus, FrictionEpisode, FrictionKind,
    ParetoStatus,
};
pub use goals::{
    DEFAULT_GOAL_MAX_TURNS, DEFAULT_LOOP_MAX_TICKS, GoalActionKind, GoalContract, GoalStatus,
    LoopActionKind, LoopStatus, SessionGoal, SessionLoop,
};
pub use hooks::{DEFAULT_HOOK_TIMEOUT_SECS, HookAction, HookConfig, HookEvent};
pub use hub::{
    BridgeClaim, BridgeState, HubHostStatus, HubInboxItem, HubOverview, HubReply, HubRequest,
    HubRequestStatus, HubSubmission, HubTarget, PeerScope, PeerTokenInfo,
};
pub use identity::{IdentityGroup, IdentityRef, link_into, unlink_from};
pub use kanban::{
    DEFAULT_KANBAN_BOARD, DEFAULT_KANBAN_MAX_RETRIES, EpicReport, EpicReportItem,
    KanbanBoardSettings, KanbanCiState, KanbanComment, KanbanMergeState, KanbanPlan,
    KanbanPlanStatus, KanbanReviewVerdict, KanbanShipMode, KanbanShipState, KanbanStatus,
    KanbanTask, KanbanWorkspaceMode,
};
pub use memory::{
    MemoryCompaction, MemoryConfig, MemoryEmbeddingStatus, MemoryEmbeddingsConfig, MemoryExport,
    MemoryExportFormat, MemoryReviewItem, MemoryReviewReason, MemoryReviewReport,
};
pub use playbooks::{
    DEFAULT_PLAYBOOK_FRAME_WIDTH, DEFAULT_PLAYBOOK_MAX_FRAMES, PlaybookCapabilities,
    PlaybookConfig, PlaybookGuideSummary, PlaybookIngestProgress, PlaybookLlmConfig,
    PlaybookObservationSummary, PlaybookSearchHit, PlaybookSourceKind, PlaybookSummary,
};
pub use remote::{
    EscalationConfig, NotifyKind, NotifyPriority, PairingInfo, QuietHoursMode, ReachableUrlSource,
    RemoteConfig, RemoteNotifyStatus, WebSessionInfo, WebSessionOrigin,
};
pub use session_ops::{
    ContextRefSuggestion, DeliverableFile, DeliverableKind, ExportFormat, HandoffTarget,
};
pub use update::{AppliedUpdate, InstallMethod, UpdateConfig, UpdatePhase, UpdateStatus};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::goals::{default_goal_max_turns, default_loop_max_ticks};
use crate::kanban::deserialize_double_option;

/// Current wire protocol version spoken by this binary.
pub const PROTOCOL_VERSION: u32 = 5;

/// Client capability: understands unsolicited `update_status` server frames.
pub const FEATURE_UPDATE_STATUS: &str = "update_status";

/// Client capability: understands `permission_cancelled` events (engine-withdrawn
/// permission prompts, questions and plan reviews). Clients without it never receive them.
pub const FEATURE_INTERACTIVE_PROMPTS: &str = "interactive_prompts";

/// Client capability: receives `identity_links` (after the handshake and on changes) and
/// `chat_retargeted` pushes. Channel bridges use them for cross-channel continuity.
pub const FEATURE_IDENTITY_LINKS: &str = "identity_links";

/// Client capability: understands unsolicited `hub_request_updated` server frames.
pub const FEATURE_HUB: &str = "hub";

/// Minimum wire protocol version accepted by the daemon.
pub const MIN_PROTOCOL_VERSION: u32 = 1;

/// Optional Telegram channel configuration in `~/.config/hespa/config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct TelegramConfig {
    /// Environment variable holding the Telegram bot token (never store raw tokens in TOML).
    pub bot_token_env: String,
    /// Strict allowlist of Telegram chat IDs permitted to interact with Hespa.
    #[serde(default)]
    pub allowed_chat_ids: Vec<i64>,
    /// Optional allowlist of Telegram user IDs allowed to act in allowed *group* chats (send
    /// prompts, run commands, answer permission buttons). Empty keeps chat-level authorization.
    /// Private chats are authorized by `allowed_chat_ids` alone.
    #[serde(default)]
    pub allowed_user_ids: Vec<i64>,
    /// Default bot name receiving messages when no `@bot` prefix is given.
    pub default_bot: String,
    /// Deprecated: custom transcription command; use `[voice] command` instead. Still
    /// honored when `[voice] command` is unset.
    #[serde(default)]
    pub whisper_cmd: Option<String>,
    /// Push Postfach notifications to allowed Telegram chats automatically.
    #[serde(default = "default_true")]
    pub push_postfach: bool,
}

/// Optional Discord channel configuration in `~/.config/hespa/config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct DiscordConfig {
    /// Environment variable holding the Discord bot token.
    pub bot_token_env: String,
    /// Strict allowlist of Discord channel/thread IDs permitted to interact with Hespa.
    #[serde(default)]
    pub allowed_channel_ids: Vec<String>,
    /// Optional allowlist of Discord user IDs allowed to act in allowed shared channels (send
    /// prompts, run commands, answer permission buttons). Empty keeps channel-level
    /// authorization. Direct messages are authorized by `allowed_channel_ids` alone.
    #[serde(default)]
    pub allowed_user_ids: Vec<String>,
    /// Default bot name when no `@bot` prefix is given.
    pub default_bot: String,
    /// Push Postfach notifications to the first allowed channel automatically.
    #[serde(default = "default_true")]
    pub push_postfach: bool,
}

/// Optional Slack channel configuration (Socket Mode) in `~/.config/hespa/config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct SlackConfig {
    /// Environment variable holding the Slack Bot User OAuth token (`xoxb-...`).
    pub bot_token_env: String,
    /// Environment variable holding the Slack App-Level token (`xapp-...`) for Socket Mode.
    pub app_token_env: String,
    /// Strict allowlist of Slack channel IDs permitted to interact with Hespa.
    #[serde(default)]
    pub allowed_channel_ids: Vec<String>,
    /// Optional allowlist of Slack user IDs allowed to act in allowed shared channels (send
    /// prompts, run commands, answer permission buttons). Empty keeps channel-level
    /// authorization. Direct messages are authorized by `allowed_channel_ids` alone.
    #[serde(default)]
    pub allowed_user_ids: Vec<String>,
    /// Default bot name when no `@bot` prefix is given.
    pub default_bot: String,
    /// Push Inbox notifications to the first allowed Slack channel automatically.
    #[serde(default = "default_true")]
    pub push_postfach: bool,
}

/// Optional container sandboxing backend for executing official engine CLIs in isolated
/// ephemeral containers (fail-closed — never silently falls back to host execution).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum SandboxMode {
    #[default]
    Off,
    Docker,
    Podman,
}

impl SandboxMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Docker => "docker",
            Self::Podman => "podman",
        }
    }

    pub fn from_str_loose(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" | "none" | "local" | "host" => Some(Self::Off),
            "docker" => Some(Self::Docker),
            "podman" => Some(Self::Podman),
            _ => None,
        }
    }
}

/// Per-bot container sandbox configuration stored by the daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct BotSandboxConfig {
    pub bot_id: Uuid,
    #[serde(default)]
    pub mode: SandboxMode,
    /// Optional container image override (defaults to `"ubuntu:24.04"` or user-configured image).
    #[serde(default)]
    pub image: Option<String>,
    /// Disable outbound container networking (`--network none`) for untrusted turns.
    #[serde(default)]
    pub network_none: bool,
}

/// Supported interactive messaging channel platforms.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    schemars::JsonSchema,
)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum ChannelKind {
    Telegram,
    Discord,
    Slack,
    Matrix,
    Signal,
    Email,
}

impl ChannelKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Telegram => "telegram",
            Self::Discord => "discord",
            Self::Slack => "slack",
            Self::Matrix => "matrix",
            Self::Signal => "signal",
            Self::Email => "email",
        }
    }

    /// Every channel, in display order.
    pub const ALL: [Self; 6] = [
        Self::Telegram,
        Self::Discord,
        Self::Slack,
        Self::Matrix,
        Self::Signal,
        Self::Email,
    ];

    /// Display name ("Telegram", "Matrix", …).
    pub const fn label(self) -> &'static str {
        match self {
            Self::Telegram => "Telegram",
            Self::Discord => "Discord",
            Self::Slack => "Slack",
            Self::Matrix => "Matrix",
            Self::Signal => "Signal",
            Self::Email => "Email",
        }
    }

    pub fn from_str_loose(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "telegram" | "tg" => Some(Self::Telegram),
            "discord" | "dc" => Some(Self::Discord),
            "slack" => Some(Self::Slack),
            "matrix" | "mx" => Some(Self::Matrix),
            "signal" => Some(Self::Signal),
            "email" | "mail" => Some(Self::Email),
            _ => None,
        }
    }
}

/// Short-lived (1-hour TTL) DM pairing code replacing manual numeric chat/channel ID lookup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct ChannelPairingCode {
    pub code: String,
    pub channel: ChannelKind,
    pub external_id: String,
    pub display_name: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

/// Extended portable `agentskills.io` metadata & deterministic curation state for a `LibraryItem`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct LibraryItemMeta {
    pub item_id: Uuid,
    #[serde(default)]
    pub source_url: Option<String>,
    #[serde(default)]
    pub pinned_sha: Option<String>,
    #[serde(default)]
    pub requires_bins: Vec<String>,
    #[serde(default)]
    pub requires_env: Vec<String>,
    #[serde(default)]
    pub requires_os: Vec<String>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub use_count: u64,
    #[serde(default)]
    pub last_used_at: Option<DateTime<Utc>>,
    /// True when all `requires_bins` / `requires_env` / `requires_os` checks currently pass.
    #[serde(default = "default_true")]
    pub eligible: bool,
    #[serde(default)]
    pub missing_requirements: Vec<String>,
}

/// Native desktop & phone push notification settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct NotificationConfig {
    /// Emit native OS notifications (macOS Notification Center / notify-send on Linux).
    #[serde(default = "default_true")]
    pub desktop: bool,
    /// Optional ntfy topic URL (e.g. `https://ntfy.sh/my-private-topic` or self-hosted).
    #[serde(default)]
    pub ntfy_url: Option<String>,
    /// Optional env var holding a Bearer token for self-hosted ntfy.
    #[serde(default)]
    pub ntfy_token_env: Option<String>,
    /// Add `Click` deep links and Allow/Deny `Actions` to ntfy messages (default `true`).
    /// Action URLs carry a short-lived, single-prompt action token, never the daemon
    /// auth token; they pass through the ntfy server.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub ntfy_actions: bool,
    /// Send Web Push notifications to subscribed Web PWA devices (default `true`).
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub web_push: bool,
    /// VAPID `sub` claim (a `mailto:` or `https:` contact for push services). Defaults to
    /// the Hespa project URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_push_subject: Option<String>,
    /// Quiet hours as `"HH:MM-HH:MM"` (may wrap midnight, e.g. `"22:00-07:00"`). During
    /// quiet hours phone notifications arrive silently and desktop notifications are
    /// skipped, except for kinds in `quiet_hours_bypass`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet_hours: Option<String>,
    /// IANA time zone for `quiet_hours` (e.g. `"Europe/Berlin"`); defaults to the
    /// daemon's local time zone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    /// Notification kinds that still alert during quiet hours (default: `["permission"]`).
    #[serde(
        default = "remote::default_quiet_hours_bypass",
        skip_serializing_if = "is_default_quiet_bypass"
    )]
    pub quiet_hours_bypass: Vec<NotifyKind>,
    /// Per-kind priority overrides (`[notifications.priority]`, e.g. `inbox = "low"`).
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub priority: remote::NotifyPriorityMap,
    /// `hold` (default): collect notifications during quiet hours and deliver one
    /// summary when they end; `silent`: deliver them right away without sound.
    #[serde(default, skip_serializing_if = "remote::QuietHoursMode::is_default")]
    pub quiet_hours_mode: remote::QuietHoursMode,
    /// `urgent` notifications always get through quiet hours (default `true`).
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub urgent_bypasses_quiet_hours: bool,
    /// Re-send unanswered high-urgency Needs-You items (`[notifications.escalation]`).
    #[serde(default, skip_serializing_if = "remote::EscalationConfig::is_default")]
    pub escalation: remote::EscalationConfig,
    /// Push "turn finished" only for turns that ran at least this many seconds
    /// (default 120; `0` disables these notifications).
    #[serde(
        default = "default_long_turn_secs",
        skip_serializing_if = "is_default_long_turn_secs"
    )]
    pub long_turn_secs: u64,
}

impl Default for NotificationConfig {
    fn default() -> Self {
        Self {
            desktop: true,
            ntfy_url: None,
            ntfy_token_env: None,
            ntfy_actions: true,
            web_push: true,
            web_push_subject: None,
            quiet_hours: None,
            timezone: None,
            quiet_hours_bypass: remote::default_quiet_hours_bypass(),
            priority: remote::NotifyPriorityMap::new(),
            quiet_hours_mode: remote::QuietHoursMode::Hold,
            urgent_bypasses_quiet_hours: true,
            escalation: remote::EscalationConfig::default(),
            long_turn_secs: remote::DEFAULT_LONG_TURN_SECS,
        }
    }
}

impl NotificationConfig {
    /// Effective priority for `kind` (override or built-in default).
    pub fn priority_for(&self, kind: NotifyKind) -> NotifyPriority {
        self.priority
            .get(&kind)
            .copied()
            .unwrap_or_else(|| kind.default_priority())
    }
}

#[allow(clippy::trivially_copy_pass_by_ref)]
const fn is_true(value: &bool) -> bool {
    *value
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_default_priority(p: &NotifyPriority) -> bool {
    *p == NotifyPriority::Default
}

fn is_default_quiet_bypass(kinds: &[NotifyKind]) -> bool {
    kinds == remote::default_quiet_hours_bypass().as_slice()
}

const fn default_long_turn_secs() -> u64 {
    remote::DEFAULT_LONG_TURN_SECS
}

#[allow(clippy::trivially_copy_pass_by_ref)]
const fn is_default_long_turn_secs(secs: &u64) -> bool {
    *secs == remote::DEFAULT_LONG_TURN_SECS
}

pub(crate) const fn default_true() -> bool {
    true
}

/// User preferences for the Ratatui TUI (`[tui]` in `config.toml`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct TuiUserConfig {
    /// Play the 4-phase `HESPA` startup intro animation on launch.
    #[serde(default = "default_true_tui")]
    pub intro: bool,
    /// Enable smooth 60 FPS motion, view sweeps, backdrop scrims, and shimmers.
    #[serde(default = "default_true_tui")]
    pub animations: bool,
}

const fn default_true_tui() -> bool {
    true
}

impl Default for TuiUserConfig {
    fn default() -> Self {
        Self {
            intro: true,
            animations: true,
        }
    }
}

/// Current `config.toml` format version (`config_version`). Bump it when a key is renamed
/// or its meaning changes; keep a serde alias for the old name.
pub const CONFIG_VERSION: u32 = 1;

const fn default_config_version() -> u32 {
    CONFIG_VERSION
}

/// Persisted user configuration stored at `~/.config/hespa/config.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct HespaConfig {
    /// Format version of this file (see [`CONFIG_VERSION`]). Files without it are read
    /// as version 1; a newer version than this build understands is reported by
    /// `hespa config validate` and at daemon start.
    #[serde(default = "default_config_version")]
    pub config_version: u32,
    #[serde(default = "default_theme_name")]
    pub theme: String,
    #[serde(default = "default_bind_addr")]
    pub daemon_bind: String,
    #[serde(default = "default_claude_bin")]
    pub claude_bin: String,
    #[serde(default = "default_codex_bin")]
    pub codex_bin: String,
    #[serde(default = "default_gemini_bin")]
    pub gemini_bin: String,
    #[serde(default = "default_agy_bin")]
    pub agy_bin: String,
    #[serde(default)]
    pub pin_claude_version: Option<String>,
    #[serde(default)]
    pub bots_dir: Option<String>,
    /// Pause/skip low-priority proactive jobs once rate-limit utilization crosses this percentage (0–100).
    #[serde(default = "default_quota_throttle")]
    pub quota_throttle_pct: f64,
    #[serde(default)]
    pub notifications: NotificationConfig,
    #[serde(default)]
    pub telegram: Option<TelegramConfig>,
    #[serde(default)]
    pub discord: Option<DiscordConfig>,
    #[serde(default)]
    pub slack: Option<SlackConfig>,
    #[serde(default)]
    pub matrix: Option<MatrixConfig>,
    #[serde(default)]
    pub signal: Option<SignalConfig>,
    #[serde(default)]
    pub email: Option<EmailConfig>,
    /// Optional external secret-manager resolver command (e.g. `"op read {ref}"` or `"bws secret get {ref}"`).
    /// When set, `*_env` fields starting with `secret:` are resolved via this command at startup.
    #[serde(default)]
    pub secret_cmd: Option<String>,
    /// Optional debounce window (ms) merging rapid consecutive chat messages into one turn (`0` = off).
    #[serde(default)]
    pub collect_debounce_ms: u64,
    /// Optional default container image used when a bot enables `SandboxMode::Docker` or `Podman`.
    #[serde(default)]
    pub sandbox_image: Option<String>,
    /// Automatically confirm trusted bot `memory_remember` writes and `USER.md` proposals (default `true`).
    /// Untrusted webhook turns always remain blocked.
    #[serde(default = "default_true")]
    pub auto_confirm_memory: bool,
    /// Automatically promote trusted Layer-A Evolution candidates & `skill_propose` skills (default `true`).
    /// GEPA Pareto auto-rollback still retires any active skill that regresses.
    #[serde(default = "default_true")]
    pub auto_confirm_evolution: bool,
    /// Let MCP `history_search` with `all_bots: true` read other bots' chat history
    /// (default `false`: a bot only ever searches its own history). Tainted sessions
    /// are always restricted to their own bot.
    #[serde(default)]
    pub allow_cross_bot_history: bool,
    /// Outbound fetch behavior for library and Playbook sources (`[network]`).
    #[serde(default)]
    pub network: NetworkConfig,
    #[serde(default)]
    pub playbooks: PlaybookConfig,
    #[serde(default)]
    pub tui: TuiUserConfig,
    /// Self-update behavior (`[update]`): automatic updates are on by default.
    #[serde(default)]
    pub update: UpdateConfig,
    /// Engine subprocess settings (`[engine]`; `[engines]` is accepted as an alias).
    #[serde(default, alias = "engines")]
    pub engine: EngineSettings,
    /// Remote access for phones and other browsers (`[remote]`).
    #[serde(default, skip_serializing_if = "RemoteConfig::is_default")]
    pub remote: RemoteConfig,
    /// Resilience of unattended runs (`[autopilot]`): restart resume, rate-limit
    /// sit-out, turn watchdog and per-worktree resources.
    #[serde(default)]
    pub autopilot: AutopilotConfig,
    /// Channel routes (`[[routes]]`): which bot answers which chat, and where Inbox items
    /// are pushed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routes: Vec<ChannelRoute>,
    /// Scheduled job behavior (`[jobs]`).
    #[serde(default, skip_serializing_if = "JobsConfig::is_default")]
    pub jobs: JobsConfig,
    /// Webhook job turns (`POST /hooks/<job>`, `[webhooks]`).
    #[serde(default, skip_serializing_if = "SourceTrustConfig::is_default")]
    pub webhooks: SourceTrustConfig,
    /// `feed_watch` / `calendar_watch` job turns (feed items, calendar events, `[watch]`).
    #[serde(default, skip_serializing_if = "SourceTrustConfig::is_default")]
    pub watch: SourceTrustConfig,
    /// GitHub events, untrusted Kanban tasks and CI / review follow-ups (`[github]`).
    #[serde(default, skip_serializing_if = "SourceTrustConfig::is_default")]
    pub github: SourceTrustConfig,
    /// Voice transcription for channel voice notes, audio attachments, `hespa transcribe`
    /// and Playbook audio ingest (`[voice]`).
    #[serde(default, skip_serializing_if = "VoiceConfig::is_default")]
    pub voice: VoiceConfig,
    /// Shared knowledge settings (`[knowledge]`): an optional read-only external vault.
    #[serde(default, skip_serializing_if = "KnowledgeConfig::is_default")]
    pub knowledge: KnowledgeConfig,
    /// Cognitive memory maintenance and optional embeddings (`[memory]`).
    #[serde(default, skip_serializing_if = "MemoryConfig::is_default")]
    pub memory: MemoryConfig,
}

/// `[knowledge]` in `config.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct KnowledgeConfig {
    /// Folder of Markdown notes (for example an Obsidian vault) that bots, the TUI, the
    /// Web PWA and the CLI can search and read next to `shared/KNOWLEDGE/`. Read
    /// recursively and never written. `~` expands to the home directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault_path: Option<String>,
    /// Let sessions that ingested untrusted content (webhooks, feeds, calendars, …)
    /// search, list and read vault notes. Default `false`: they only see the curated
    /// `shared/KNOWLEDGE/` documents.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub vault_untrusted_access: bool,
}

impl KnowledgeConfig {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }
}

/// Which transcription backend `[voice]` uses.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "lowercase")]
pub enum VoiceBackend {
    /// Detect: custom `command`, then local whisper.cpp, then the HTTP endpoint, then
    /// OpenAI's Python `whisper`. Later candidates are tried when an earlier one fails.
    #[default]
    Auto,
    /// Local `whisper-cli` (whisper.cpp) or Python `whisper` only.
    Local,
    /// The OpenAI-compatible `[voice.endpoint]` only.
    Http,
    /// Transcription disabled.
    Off,
}

/// OpenAI-compatible `/v1/audio/transcriptions` endpoint (`[voice.endpoint]`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct VoiceEndpointConfig {
    /// Base URL including the API prefix, e.g. `http://127.0.0.1:8000/v1` or
    /// `https://api.openai.com/v1`. Empty disables the endpoint.
    #[serde(default)]
    pub base_url: String,
    /// Model name sent with each request (default `whisper-1`).
    #[serde(default)]
    pub model: Option<String>,
    /// Environment variable holding the API key (optional; also `secret:<ref>`).
    #[serde(default)]
    pub api_key_env: Option<String>,
}

/// `[voice]` section of `config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct VoiceConfig {
    #[serde(default)]
    pub backend: VoiceBackend,
    /// Custom command (argv, no shell). `{input}` is replaced by the audio path, otherwise
    /// the path is appended; the transcript is read from stdout. Replaces the deprecated
    /// `[telegram] whisper_cmd`.
    #[serde(default)]
    pub command: Option<String>,
    /// whisper.cpp binary (default: `whisper-cli`, then `whisper-cpp` on `PATH`).
    #[serde(default)]
    pub whisper_bin: Option<String>,
    /// ggml model for whisper.cpp. Default: `$HESPA_WHISPER_MODEL`, then the first
    /// `ggml-*.bin` in `<data_dir>/models/`.
    #[serde(default)]
    pub model: Option<String>,
    /// Spoken language (`auto` detects it).
    #[serde(default = "default_voice_language")]
    pub language: String,
    /// `ffmpeg` binary used to convert input to 16 kHz mono WAV (default: `ffmpeg` on `PATH`).
    #[serde(default)]
    pub ffmpeg_bin: Option<String>,
    #[serde(default)]
    pub endpoint: VoiceEndpointConfig,
    /// Reply "Heard: …" in the chat before the bot answers a voice note.
    #[serde(default = "default_true")]
    pub echo_transcript: bool,
    /// Upper bound for one transcription, in seconds.
    #[serde(default = "default_voice_timeout_secs")]
    pub timeout_secs: u64,
    /// Spoken replies (`/voice on` in a chat).
    #[serde(default, skip_serializing_if = "SpeakConfig::is_default")]
    pub speak: SpeakConfig,
}

/// Text-to-speech backend for spoken chat replies.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "lowercase")]
pub enum SpeakBackend {
    /// First available: endpoint, `piper`, macOS `say`, `espeak-ng` / `espeak`.
    #[default]
    Auto,
    /// OpenAI-compatible `POST /v1/audio/speech`.
    Endpoint,
    /// Piper (`piper --model <voice.onnx>`).
    Piper,
    /// macOS `say`.
    Say,
    /// `espeak-ng` or `espeak`.
    Espeak,
    Off,
}

/// What a spoken reply contains when the text is longer than `max_chars`.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum LongReplyMode {
    /// The first `max_chars` characters, cut at a sentence boundary.
    #[default]
    Excerpt,
    /// A short spoken summary from an OpenAI-compatible chat endpoint
    /// (`[voice.speak.summary]`, else `[playbooks.llm]`); falls back to `excerpt`.
    Summary,
    /// Long replies stay text only.
    TextOnly,
}

/// OpenAI-compatible `/v1/audio/speech` endpoint.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct SpeakEndpointConfig {
    /// Base URL ending in `/v1`.
    #[serde(default)]
    pub base_url: String,
    /// Model (default `tts-1`).
    #[serde(default)]
    pub model: Option<String>,
    /// Voice name (default `alloy`).
    #[serde(default)]
    pub voice: Option<String>,
    /// Environment variable (or `secret:` reference) holding the API key.
    #[serde(default)]
    pub api_key_env: Option<String>,
}

/// OpenAI-compatible chat endpoint used to summarize long replies before speaking them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct SpeakSummaryConfig {
    pub base_url: String,
    pub model: String,
    #[serde(default)]
    pub api_key_env: Option<String>,
}

/// `[voice.speak]`: spoken replies in Telegram (voice notes), Discord and Slack (audio files).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct SpeakConfig {
    #[serde(default)]
    pub backend: SpeakBackend,
    #[serde(default)]
    pub endpoint: SpeakEndpointConfig,
    /// Piper voice model (`.onnx`). Default: `$HESPA_PIPER_MODEL`, then the first `*.onnx`
    /// in `<data_dir>/models/`.
    #[serde(default)]
    pub piper_model: Option<String>,
    /// Voice for `say` / `espeak` (e.g. `Samantha`, `en-us`).
    #[serde(default)]
    pub voice: Option<String>,
    /// Replies longer than this many characters use `long_reply`.
    #[serde(default = "default_speak_max_chars")]
    pub max_chars: usize,
    #[serde(default)]
    pub long_reply: LongReplyMode,
    #[serde(default)]
    pub summary: Option<SpeakSummaryConfig>,
    /// Spoken replies for chats that never used `/voice` (default off).
    #[serde(default)]
    pub default_on: bool,
}

const fn default_speak_max_chars() -> usize {
    600
}

impl Default for SpeakConfig {
    fn default() -> Self {
        Self {
            backend: SpeakBackend::Auto,
            endpoint: SpeakEndpointConfig::default(),
            piper_model: None,
            voice: None,
            max_chars: default_speak_max_chars(),
            long_reply: LongReplyMode::Excerpt,
            summary: None,
            default_on: false,
        }
    }
}

impl SpeakConfig {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

fn default_voice_language() -> String {
    "auto".to_owned()
}

const fn default_voice_timeout_secs() -> u64 {
    300
}

impl Default for VoiceConfig {
    fn default() -> Self {
        Self {
            backend: VoiceBackend::Auto,
            command: None,
            whisper_bin: None,
            model: None,
            language: default_voice_language(),
            ffmpeg_bin: None,
            endpoint: VoiceEndpointConfig::default(),
            echo_transcript: true,
            timeout_secs: default_voice_timeout_secs(),
            speak: SpeakConfig::default(),
        }
    }
}

impl VoiceConfig {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// `[engine]` section of `config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct EngineSettings {
    /// Extra daemon environment variable names passed to engine CLIs, their sandbox
    /// container runtime and host shell commands (quality gates, job pre-checks,
    /// `worktree_setup`) on top of Hespa's built-in allowlist. `HESPA_*` names are
    /// never passed through.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env_passthrough: Vec<String>,
    /// Codex CLI settings (`[engine.codex]`).
    #[serde(default, skip_serializing_if = "CodexEngineSettings::is_default")]
    pub codex: CodexEngineSettings,
    /// Run the `gemini` and `antigravity` engines over the Agent Client Protocol when the
    /// installed CLI supports it (warm process, interactive approvals, per-session MCP
    /// config). `false` keeps the per-turn headless adapters.
    #[serde(default = "default_true")]
    pub native_acp: bool,
}

impl Default for EngineSettings {
    fn default() -> Self {
        Self {
            env_passthrough: Vec::new(),
            codex: CodexEngineSettings::default(),
            native_acp: true,
        }
    }
}

/// `[engine.codex]` section of `config.toml`.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct CodexEngineSettings {
    /// How Hespa talks to Codex CLI (`"app-server"` by default, `"exec"` to force the
    /// per-turn `codex exec --json` transport).
    #[serde(default)]
    pub transport: CodexTransport,
}

impl CodexEngineSettings {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Transport used for Codex CLI sessions.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "kebab-case")]
pub enum CodexTransport {
    /// One warm `codex app-server` process per session (JSON-RPC over stdio) with
    /// steering, interactive approvals and questions. Falls back to `exec` with a
    /// notice when the app-server cannot be started or its handshake fails.
    #[default]
    AppServer,
    /// One `codex exec --json` process per turn (no approvals, no steering).
    Exec,
}

impl CodexTransport {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AppServer => "app-server",
            Self::Exec => "exec",
        }
    }
}

fn default_theme_name() -> String {
    "neutral".to_owned()
}

fn default_bind_addr() -> String {
    "127.0.0.1:7420".to_owned()
}

fn default_claude_bin() -> String {
    "claude".to_owned()
}

fn default_codex_bin() -> String {
    "codex".to_owned()
}

fn default_gemini_bin() -> String {
    "gemini".to_owned()
}

fn default_agy_bin() -> String {
    "agy".to_owned()
}

const fn default_quota_throttle() -> f64 {
    80.0
}

/// Outbound fetch settings (`[network]` in `config.toml`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct NetworkConfig {
    /// Route `hespa library install` and Playbook URL fetches through the system
    /// HTTP(S) proxy (`HTTPS_PROXY` / `ALL_PROXY`). Default `false`: fetches connect
    /// directly and are pinned to the validated, public DNS answer. When `true`, the
    /// proxy resolves host names itself, so DNS pinning cannot apply; the URL host
    /// and every redirect hop are still validated.
    #[serde(default)]
    pub fetch_via_proxy: bool,
}

impl Default for HespaConfig {
    fn default() -> Self {
        Self {
            config_version: CONFIG_VERSION,
            theme: default_theme_name(),
            daemon_bind: default_bind_addr(),
            claude_bin: default_claude_bin(),
            codex_bin: default_codex_bin(),
            gemini_bin: default_gemini_bin(),
            agy_bin: default_agy_bin(),
            pin_claude_version: None,
            bots_dir: None,
            quota_throttle_pct: default_quota_throttle(),
            notifications: NotificationConfig::default(),
            telegram: None,
            discord: None,
            slack: None,
            matrix: None,
            signal: None,
            email: None,
            secret_cmd: None,
            collect_debounce_ms: 0,
            sandbox_image: None,
            auto_confirm_memory: true,
            auto_confirm_evolution: true,
            allow_cross_bot_history: false,
            network: NetworkConfig::default(),
            playbooks: PlaybookConfig::default(),
            tui: TuiUserConfig::default(),
            update: UpdateConfig::default(),
            engine: EngineSettings::default(),
            remote: RemoteConfig::default(),
            autopilot: AutopilotConfig::default(),
            routes: Vec::new(),
            jobs: JobsConfig::default(),
            webhooks: SourceTrustConfig::default(),
            watch: SourceTrustConfig::default(),
            github: SourceTrustConfig::default(),
            voice: VoiceConfig::default(),
            knowledge: KnowledgeConfig::default(),
            memory: MemoryConfig::default(),
        }
    }
}

/// Tool trust of an external content source (`[webhooks]`, `[watch]`, `[github]`).
///
/// Sessions that ingest external content are tainted. By default a tainted session never
/// runs with `bypassPermissions` or `acceptEdits`: the bot keeps working, but asks before
/// it runs commands or edits files. `trust_tools = true` keeps the bot's own mode for
/// this source.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct SourceTrustConfig {
    /// Keep the bot's permission mode in sessions holding this source's content.
    #[serde(default)]
    pub trust_tools: bool,
}

impl SourceTrustConfig {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Untouched native CLI engine backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum EngineKind {
    #[default]
    ClaudeCode,
    Codex,
    Gemini,
    Antigravity,
    /// Any Agent Client Protocol agent, launched from the bot's [`AcpAgentConfig`].
    Acp,
}

impl EngineKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude_code",
            Self::Codex => "codex",
            Self::Gemini => "gemini",
            Self::Antigravity => "antigravity",
            Self::Acp => "acp",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "Codex CLI",
            Self::Gemini => "Gemini CLI",
            Self::Antigravity => "Antigravity CLI",
            Self::Acp => "ACP agent",
        }
    }

    /// Whether a message sent in steer mode reaches the running turn (Claude Code's
    /// stream-json input, Codex `turn/steer`) instead of being queued for the next turn.
    /// Codex sessions on the `exec` fallback transport still queue.
    pub const fn supports_mid_turn_steer(self) -> bool {
        matches!(self, Self::ClaudeCode | Self::Codex)
    }

    pub fn parse_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "codex" | "codex_cli" => Self::Codex,
            "gemini" | "gemini_cli" => Self::Gemini,
            "antigravity" | "antigravity_cli" | "agy" => Self::Antigravity,
            "acp" | "acp_agent" => Self::Acp,
            _ => Self::ClaudeCode,
        }
    }
}

/// Explicit authentication mode per bot. Hespa never silently falls back
/// across providers or reads credentials from keychains.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AuthMode {
    #[default]
    Subscription,
    ApiKey {
        env_var: String,
    },
    CustomEndpoint {
        base_url: String,
        api_key_env: String,
    },
}

/// Permission policy passed directly to the engine CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "camelCase")]
pub enum PermissionMode {
    #[default]
    BypassPermissions,
    Manual,
    AcceptEdits,
    Plan,
    DontAsk,
    /// Claude Code's classifier-based `auto` mode. Engines without an equivalent treat it
    /// like `Manual` (every risky action still asks).
    Auto,
}

impl PermissionMode {
    pub const fn as_cli_arg(self) -> &'static str {
        match self {
            Self::BypassPermissions => "bypassPermissions",
            Self::Manual => "manual",
            Self::AcceptEdits => "acceptEdits",
            Self::Plan => "plan",
            Self::DontAsk => "dontAsk",
            Self::Auto => "auto",
        }
    }
}

/// Reasoning effort level passed directly to the engine CLI (`--effort` on Claude Code).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningEffort {
    #[default]
    Default,
    Low,
    Medium,
    High,
    XHigh,
    Max,
}

impl ReasoningEffort {
    pub const ALL: &'static [Self] = &[
        Self::Default,
        Self::Low,
        Self::Medium,
        Self::High,
        Self::XHigh,
        Self::Max,
    ];

    pub const fn as_cli_arg(self) -> Option<&'static str> {
        match self {
            Self::Default => None,
            Self::Low => Some("low"),
            Self::Medium => Some("medium"),
            Self::High => Some("high"),
            Self::XHigh => Some("xhigh"),
            Self::Max => Some("max"),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh => "xhigh",
            Self::Max => "max",
        }
    }

    pub fn parse_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "low" => Self::Low,
            "medium" | "med" => Self::Medium,
            "high" => Self::High,
            "xhigh" | "extra" => Self::XHigh,
            "max" => Self::Max,
            _ => Self::Default,
        }
    }
}

/// Multimodal attachment submitted alongside a user message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Attachment {
    Image {
        path: String,
        media_type: String,
    },
    File {
        path: String,
        filename: String,
        media_type: String,
        #[serde(default)]
        size_bytes: u64,
    },
}

fn path_basename(path: &str) -> &str {
    let trimmed = path.trim_end_matches(['/', '\\']);
    match trimmed.rsplit(['/', '\\']).next() {
        Some(name) if !name.is_empty() => name,
        _ => path,
    }
}

impl Attachment {
    /// Returns the filesystem path of the attachment.
    pub fn path(&self) -> &str {
        match self {
            Self::Image { path, .. } | Self::File { path, .. } => path,
        }
    }

    /// Returns the MIME media type of the attachment.
    pub fn media_type(&self) -> &str {
        match self {
            Self::Image { media_type, .. } | Self::File { media_type, .. } => media_type,
        }
    }

    /// Returns the display filename (basename of `path` for `Image`, explicit `filename` for `File`).
    pub fn filename(&self) -> &str {
        match self {
            Self::Image { path, .. } => path_basename(path),
            Self::File { filename, .. } => filename,
        }
    }

    /// Returns `true` when this attachment is an inline raster [`Attachment::Image`].
    pub const fn is_image(&self) -> bool {
        matches!(self, Self::Image { .. })
    }

    /// Guesses a MIME media type from a file path's extension, falling back to
    /// `"application/octet-stream"`.
    pub fn guess_media_type(path: &str) -> &'static str {
        let name = path_basename(path);
        let ext = match name.rsplit_once('.') {
            Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => ext.to_ascii_lowercase(),
            _ => return "application/octet-stream",
        };
        match ext.as_str() {
            // Raster & vector images
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "webp" => "image/webp",
            "gif" => "image/gif",
            "svg" => "image/svg+xml",
            "bmp" => "image/bmp",
            "ico" => "image/x-icon",
            "tif" | "tiff" => "image/tiff",
            "avif" => "image/avif",
            "heic" | "heif" => "image/heic",
            // Documents
            "pdf" => "application/pdf",
            "doc" => "application/msword",
            "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            "xls" => "application/vnd.ms-excel",
            "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            "ppt" => "application/vnd.ms-powerpoint",
            "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            "rtf" => "application/rtf",
            "odt" => "application/vnd.oasis.opendocument.text",
            // Plain text & structured data
            "txt" | "log" => "text/plain",
            "md" | "markdown" => "text/markdown",
            "csv" => "text/csv",
            "tsv" => "text/tab-separated-values",
            "json" | "jsonl" => "application/json",
            "yaml" | "yml" => "application/yaml",
            "toml" => "application/toml",
            "xml" => "application/xml",
            "html" | "htm" => "text/html",
            "css" => "text/css",
            // Audio
            "mp3" => "audio/mpeg",
            "wav" => "audio/wav",
            "ogg" | "oga" => "audio/ogg",
            "m4a" => "audio/mp4",
            "flac" => "audio/flac",
            "aac" => "audio/aac",
            "opus" => "audio/opus",
            // Video
            "mp4" | "m4v" => "video/mp4",
            "webm" => "video/webm",
            "mov" => "video/quicktime",
            "mkv" => "video/x-matroska",
            "avi" => "video/x-msvideo",
            // Archives
            "zip" => "application/zip",
            "gz" | "tgz" => "application/gzip",
            "tar" => "application/x-tar",
            "bz2" => "application/x-bzip2",
            "xz" => "application/x-xz",
            "7z" => "application/x-7z-compressed",
            "rar" => "application/vnd.rar",
            // Source code
            "rs" => "text/x-rust",
            "py" => "text/x-python",
            "js" | "mjs" | "cjs" => "text/javascript",
            "ts" | "mts" | "cts" => "text/typescript",
            "jsx" | "tsx" => "text/plain",
            "sh" | "bash" | "zsh" => "text/x-shellscript",
            "sql" => "application/sql",
            "c" | "h" => "text/x-c",
            "cc" | "cpp" | "cxx" | "hpp" => "text/x-c++",
            "go" => "text/x-go",
            "java" => "text/x-java",
            _ => "application/octet-stream",
        }
    }

    /// Builds an [`Attachment`] from a local file path and byte size.
    ///
    /// Raster images (`png`, `jpeg`, `webp`, `gif`) produce [`Attachment::Image`];
    /// all other media and document types (including PDFs, SVGs, Office docs,
    /// audio, video, archives, and text) produce [`Attachment::File`].
    pub fn from_path(path: impl Into<String>, size_bytes: u64) -> Self {
        let path = path.into();
        let media_type = Self::guess_media_type(&path);
        if matches!(
            media_type,
            "image/png" | "image/jpeg" | "image/webp" | "image/gif"
        ) {
            Self::Image {
                path,
                media_type: media_type.to_owned(),
            }
        } else {
            let filename = path_basename(&path).to_owned();
            Self::File {
                path,
                filename,
                media_type: media_type.to_owned(),
                size_bytes,
            }
        }
    }
}

/// A configured bot managed by Hespa.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct Bot {
    pub id: Uuid,
    pub name: String,
    pub engine: EngineKind,
    pub model: Option<String>,
    #[serde(default)]
    pub effort: ReasoningEffort,
    pub auth_mode: AuthMode,
    pub workspace_path: String,
    pub persona: String,
    pub permissions: PermissionMode,
    pub created_at: DateTime<Utc>,
    /// ACP agent launch settings (only used by `EngineKind::Acp`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp: Option<AcpAgentConfig>,
}

/// Specification to create a new bot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "proto.gen.ts", optional_fields = nullable))]
pub struct CreateBotSpec {
    pub name: String,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<EngineKind>", optional))]
    pub engine: EngineKind,
    pub workspace_path: String,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<String>", optional))]
    pub persona: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<ReasoningEffort>", optional))]
    pub effort: ReasoningEffort,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<AuthMode>", optional))]
    pub auth_mode: AuthMode,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<PermissionMode>", optional))]
    pub permissions: PermissionMode,
    /// ACP agent launch settings (required for `EngineKind::Acp`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp: Option<AcpAgentConfig>,
}

/// Fields editable on an existing bot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "proto.gen.ts", optional_fields = nullable))]
pub struct UpdateBotSpec {
    #[serde(default)]
    pub engine: Option<EngineKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub persona: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub model: Option<Option<String>>,
    #[serde(default)]
    pub effort: Option<ReasoningEffort>,
    pub permissions: Option<PermissionMode>,
    pub auth_mode: Option<AuthMode>,
    /// Replaces the ACP agent launch settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp: Option<AcpAgentConfig>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    Main,
    Thread,
}

impl SessionKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::Thread => "thread",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    #[default]
    Idle,
    Running,
    WaitingPermission,
    Done,
    Error,
}

impl SessionStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Running => "running",
            Self::WaitingPermission => "waiting_permission",
            Self::Done => "done",
            Self::Error => "error",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct Session {
    pub id: Uuid,
    pub bot_id: Uuid,
    pub kind: SessionKind,
    pub engine_session_id: Uuid,
    pub title: String,
    pub status: SessionStatus,
    pub parent_id: Option<Uuid>,
    #[serde(default)]
    pub worktree_path: Option<String>,
    pub unread_count: u32,
    pub last_seq: i64,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub archived: bool,
    /// Latest known context-window fill of the engine conversation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<ContextUsage>,
    /// Set while an unattended run waits to continue automatically (rate-limit reset).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parked: Option<SessionPark>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "proto.gen.ts", optional_fields = nullable))]
#[serde(rename_all = "snake_case")]
pub enum InboxMode {
    #[default]
    Queue,
    Steer,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PermissionBehavior {
    AllowOnce,
    AllowAlways,
    Reject { reason: Option<String> },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct PendingPermission {
    pub request_id: String,
    pub session_id: Uuid,
    pub tool_use_id: Option<String>,
    pub tool_name: String,
    pub description: Option<String>,
    pub input: Value,
    /// Engine-suggested permission updates an "always allow" answer applies (Claude
    /// Code `permission_suggestions`); see [`prompts::describe_suggestions`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub suggestions: Vec<Value>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct TurnUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_creation_tokens: u64,
    pub thinking_tokens: u64,
    pub cost_usd: f64,
    pub duration_ms: u64,
    /// Context-window fill after this turn, when the engine reports it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<ContextUsage>,
}

/// How full a session's engine context window is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct ContextUsage {
    /// Tokens currently occupying the context window (prompt + cache + last output).
    pub used_tokens: u64,
    /// Effective context window size in tokens (`0` when unknown).
    pub window_tokens: u64,
}

impl ContextUsage {
    /// Fill level in percent (0..=100, rounded); `None` when the window is unknown.
    pub fn percent(&self) -> Option<u8> {
        if self.window_tokens == 0 {
            return None;
        }
        let pct =
            (self.used_tokens.saturating_mul(100) + self.window_tokens / 2) / self.window_tokens;
        Some(u8::try_from(pct.min(100)).unwrap_or(100))
    }

    /// Compact label such as `"42% (84k/200k)"`; `None` when the window is unknown.
    pub fn label(&self) -> Option<String> {
        let pct = self.percent()?;
        Some(format!(
            "{pct}% ({}/{})",
            compact_token_count(self.used_tokens),
            compact_token_count(self.window_tokens)
        ))
    }
}

/// Human-readable marker for a `ContextCompacted` event, shared by TUI, Web and CLI,
/// e.g. `"Context compacted (auto, 168k → 12k tokens)"`.
pub fn context_compacted_label(
    trigger: &str,
    pre_tokens: Option<u64>,
    post_tokens: Option<u64>,
) -> String {
    let trigger = match trigger.trim() {
        "" => "auto",
        other => other,
    };
    match (pre_tokens, post_tokens) {
        (Some(pre), Some(post)) => format!(
            "Context compacted ({trigger}, {} → {} tokens)",
            compact_token_count(pre),
            compact_token_count(post)
        ),
        (Some(pre), None) => format!(
            "Context compacted ({trigger}, {} tokens before)",
            compact_token_count(pre)
        ),
        _ => format!("Context compacted ({trigger})"),
    }
}

/// Formats a token count as `950`, `12.3k`, `84k` or `1.2M`.
pub fn compact_token_count(n: u64) -> String {
    if n < 1_000 {
        n.to_string()
    } else if n < 10_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else if n < 1_000_000 {
        format!("{}k", (n + 500) / 1_000)
    } else {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct RateLimitStatus {
    pub status: String,
    pub rate_limit_type: Option<String>,
    pub utilization: Option<f64>,
    pub resets_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct SlashCommandInfo {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub argument_hint: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EventPayload {
    UserMessage {
        delivery_id: Uuid,
        text: String,
        #[serde(default)]
        attachments: Vec<Attachment>,
        /// `true` when the daemon handed this message to the engine's running turn (steer
        /// mode); `false` (omitted) when it starts or waits for a turn of its own.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        steered: bool,
    },
    TextDelta {
        text: String,
    },
    ThinkingDelta {
        text: String,
    },
    AssistantThinking {
        text: String,
        #[serde(default)]
        duration_ms: Option<u64>,
    },
    AssistantText {
        text: String,
        #[serde(default)]
        thinking_duration_ms: Option<u64>,
    },
    ToolCall {
        tool_use_id: String,
        tool_name: String,
        input: Value,
    },
    ToolResult {
        tool_use_id: String,
        content: String,
        is_error: bool,
    },
    PermissionRequest {
        request_id: String,
        tool_use_id: Option<String>,
        tool_name: String,
        description: Option<String>,
        input: Value,
        /// Engine-suggested permission updates applied by "always allow"; empty when the
        /// engine offers none (then only "allow once" is available).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        suggestions: Vec<Value>,
    },
    PermissionDecision {
        request_id: String,
        behavior: PermissionBehavior,
    },
    /// A pending permission prompt, question or plan review was withdrawn without an
    /// answer (engine `control_cancel_request`, interrupt, turn end or process exit).
    /// Only sent to clients advertising [`FEATURE_INTERACTIVE_PROMPTS`].
    PermissionCancelled {
        request_id: String,
        #[serde(default)]
        reason: String,
    },
    SessionInit {
        model: String,
        claude_code_version: String,
        permission_mode: String,
        api_key_source: String,
        tools: Vec<String>,
        mcp_servers: Vec<String>,
        #[serde(default)]
        slash_commands: Vec<SlashCommandInfo>,
    },
    RateLimit {
        info: RateLimitStatus,
    },
    /// Snapshot of the engine's currently running background tasks (ephemeral).
    BackgroundTasksChanged {
        active_count: u32,
        /// Running tasks, when the engine reports them (Claude Code >= 2.1.340).
        #[serde(default)]
        tasks: Vec<BackgroundTaskInfo>,
    },
    /// One step performed *inside* a subagent (Claude Code `Agent` tool), nested under the
    /// `Agent` tool call `parent_tool_use_id`. `event` is one of `AssistantText`,
    /// `AssistantThinking`, `ToolCall` or `ToolResult`. Subagent output is never part of the
    /// main reply text (War-Room answers, goals, loops, deliverables, channel replies).
    SubagentActivity {
        parent_tool_use_id: String,
        event: Box<EventPayload>,
    },
    /// An engine task started: a subagent (`task_type = "local_agent"`), a background shell
    /// command or monitor (`"local_bash"`), or another engine-defined kind (kept verbatim).
    TaskStarted {
        task_id: String,
        /// The tool call that started the task (`Agent`, `Bash`, `Monitor`, …).
        #[serde(default)]
        tool_use_id: Option<String>,
        task_type: String,
        #[serde(default)]
        description: String,
        /// Subagent type such as `Explore` or `general-purpose` (agents only).
        #[serde(default)]
        subagent_type: Option<String>,
        /// `true` when the task keeps running after its tool call returned.
        #[serde(default)]
        is_backgrounded: bool,
    },
    /// Live progress of a running task (ephemeral, not persisted).
    TaskProgress {
        task_id: String,
        #[serde(default)]
        tool_use_id: Option<String>,
        #[serde(default)]
        description: String,
        #[serde(default)]
        last_tool_name: Option<String>,
        #[serde(default)]
        usage: TaskUsage,
    },
    /// A task finished. Emitted once per `task_id`.
    TaskFinished {
        task_id: String,
        #[serde(default)]
        tool_use_id: Option<String>,
        /// Engine status, e.g. `completed`, `failed`, `killed` (kept verbatim).
        status: String,
        #[serde(default)]
        summary: String,
        /// Engine-local file holding the task's full output, if any.
        #[serde(default)]
        output_file: Option<String>,
        #[serde(default)]
        usage: TaskUsage,
    },
    TurnComplete {
        usage: TurnUsage,
        is_error: bool,
        result_text: Option<String>,
    },
    Error {
        message: String,
    },
    SystemNotice {
        message: String,
    },
    GoalStatusChanged {
        status: GoalStatus,
        turns_used: u32,
        max_turns: u32,
        #[serde(default)]
        detail: String,
    },
    LoopTick {
        tick: u32,
        max_ticks: u32,
        #[serde(default)]
        detail: String,
    },
    Deliverables {
        #[serde(default)]
        files: Vec<DeliverableFile>,
    },
    /// Fresh context-window measurement from the engine (ephemeral; the daemon keeps the
    /// latest value on `Session::context`).
    ContextUsage {
        usage: ContextUsage,
    },
    /// The engine compacted the conversation (Claude Code `compact_boundary`).
    ContextCompacted {
        /// `auto` or `manual` (kept verbatim from the engine).
        trigger: String,
        #[serde(default)]
        pre_tokens: Option<u64>,
        #[serde(default)]
        post_tokens: Option<u64>,
    },
    /// The engine's current task checklist (Claude Code `TodoWrite` / `TaskCreate` /
    /// `TaskUpdate`, Codex `todo_list`). Always the complete list, replacing the previous one.
    TaskListUpdated {
        #[serde(default)]
        items: Vec<TaskListItem>,
    },
    /// An image returned inside a tool result (a screenshot from an MCP tool, `Read` of a
    /// PNG, …). Engines emit it with `data_base64`; the daemon stores the bytes under its
    /// data directory, registers them as a deliverable and strips `data_base64` before the
    /// event is persisted or broadcast.
    ToolImage {
        tool_use_id: String,
        media_type: String,
        #[serde(default)]
        width: Option<u32>,
        #[serde(default)]
        height: Option<u32>,
        #[serde(default)]
        size_bytes: u64,
        /// Stored image, served on `GET /deliverables/{id}`.
        #[serde(default)]
        file: Option<DeliverableFile>,
        /// Raw engine payload; never persisted or sent to clients.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        data_base64: Option<String>,
    },
}

/// Status of one [`TaskListItem`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum TaskListStatus {
    #[default]
    Pending,
    InProgress,
    Completed,
}

impl TaskListStatus {
    /// Parses engine spellings (`in_progress`, `inProgress`, `in-progress`, `done`, …).
    pub fn parse_lenient(raw: &str) -> Option<Self> {
        let norm: String = raw
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect::<String>()
            .to_ascii_lowercase();
        match norm.as_str() {
            "pending" | "todo" | "open" | "notstarted" => Some(Self::Pending),
            "inprogress" | "active" | "running" | "started" => Some(Self::InProgress),
            "completed" | "complete" | "done" | "finished" => Some(Self::Completed),
            _ => None,
        }
    }
}

/// One entry of an engine task checklist.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct TaskListItem {
    pub content: String,
    #[serde(default)]
    pub status: TaskListStatus,
    /// Present-continuous label shown while the item is in progress ("Running tests").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_form: Option<String>,
}

impl TaskListItem {
    /// Plain-text checkbox: `[x]` completed, `[~]` in progress, `[ ]` pending.
    pub const fn marker(&self) -> &'static str {
        match self.status {
            TaskListStatus::Completed => "[x]",
            TaskListStatus::InProgress => "[~]",
            TaskListStatus::Pending => "[ ]",
        }
    }

    /// Display text: the `active_form` while in progress, otherwise `content`.
    pub fn label(&self) -> &str {
        match (&self.status, self.active_form.as_deref()) {
            (TaskListStatus::InProgress, Some(active)) if !active.trim().is_empty() => active,
            _ => &self.content,
        }
    }
}

/// `"<completed>/<total>"` progress label for a task checklist.
pub fn task_list_progress(items: &[TaskListItem]) -> String {
    let done = items
        .iter()
        .filter(|i| i.status == TaskListStatus::Completed)
        .count();
    format!("{done}/{}", items.len())
}

/// `"name WxH"` (or just `name`) label for a stored tool image.
pub fn tool_image_label(filename: &str, width: Option<u32>, height: Option<u32>) -> String {
    match (width, height) {
        (Some(w), Some(h)) => format!("{filename} {w}x{h}"),
        _ => filename.to_owned(),
    }
}

/// A running engine background task as reported in `BackgroundTasksChanged`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct BackgroundTaskInfo {
    pub task_id: String,
    pub task_type: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub subagent_type: Option<String>,
    /// Start time in Unix milliseconds, if reported.
    #[serde(default)]
    pub start_time_ms: Option<u64>,
}

/// Resource usage of an engine task, as far as the engine reports it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct TaskUsage {
    #[serde(default)]
    pub total_tokens: Option<u64>,
    #[serde(default)]
    pub tool_uses: Option<u32>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
}

impl EventPayload {
    pub const fn is_durable(&self) -> bool {
        !matches!(
            self,
            Self::TextDelta { .. }
                | Self::ThinkingDelta { .. }
                | Self::RateLimit { .. }
                | Self::BackgroundTasksChanged { .. }
                | Self::TaskProgress { .. }
                | Self::ContextUsage { .. }
        )
    }

    pub fn searchable_text(&self) -> Option<String> {
        match self {
            Self::UserMessage { text, .. } | Self::AssistantText { text, .. } => Some(text.clone()),
            Self::ToolCall {
                tool_name, input, ..
            } => Some(format!("{tool_name} {input}")),
            Self::ToolResult { content, .. } => Some(content.clone()),
            Self::SubagentActivity { event, .. } => event.searchable_text(),
            Self::TaskStarted { description, .. } => {
                (!description.is_empty()).then(|| description.clone())
            }
            Self::TaskFinished { summary, .. } => (!summary.is_empty()).then(|| summary.clone()),
            Self::Error { message } | Self::SystemNotice { message } => Some(message.clone()),
            Self::GoalStatusChanged { detail, .. } | Self::LoopTick { detail, .. } => {
                (!detail.is_empty()).then(|| detail.clone())
            }
            Self::TaskListUpdated { items } => {
                if items.is_empty() {
                    None
                } else {
                    Some(
                        items
                            .iter()
                            .map(|i| i.content.as_str())
                            .collect::<Vec<_>>()
                            .join("\n"),
                    )
                }
            }
            Self::ToolImage { file, .. } => file.as_ref().map(|f| f.filename.clone()),
            Self::Deliverables { files } => {
                if files.is_empty() {
                    None
                } else {
                    Some(
                        files
                            .iter()
                            .map(|f| f.filename.as_str())
                            .collect::<Vec<_>>()
                            .join(" "),
                    )
                }
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct SessionEvent {
    pub seq: i64,
    pub session_id: Uuid,
    pub ts: DateTime<Utc>,
    pub payload: EventPayload,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct SearchHit {
    pub session_id: Uuid,
    pub bot_id: Uuid,
    pub seq: i64,
    pub ts: DateTime<Utc>,
    pub snippet: String,
}

// ============================================================================
// Bi-Temporal ACT-R Cognitive Memory (Zep/Graphiti + Anderson ACT-R)
// ============================================================================

/// Epistemic governance state of a semantic memory fact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum EpistemicState {
    /// Explicitly verified by the user or direct authoritative observation.
    Confirmed,
    /// Extracted/inferred by a bot; lower retrieval weight until confirmed.
    #[default]
    Inferred,
}

impl EpistemicState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Confirmed => "confirmed",
            Self::Inferred => "inferred",
        }
    }

    pub fn parse_str(s: &str) -> Self {
        if s.eq_ignore_ascii_case("confirmed") {
            Self::Confirmed
        } else {
            Self::Inferred
        }
    }
}

/// A bi-temporal semantic memory triple `(subject, predicate, object)` with
/// full episodic provenance and non-destructive contradiction invalidation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct MemoryFact {
    pub id: Uuid,
    /// `None` = shared across all bots; `Some(id)` = scoped to a specific bot.
    pub bot_id: Option<Uuid>,
    pub subject: String,
    pub predicate: String,
    pub object: String,
    /// Timeline 1 (world validity): when this fact became true.
    pub valid_from: DateTime<Utc>,
    /// Timeline 1 (world validity): `None` while currently valid; set when superseded/invalidated.
    pub valid_until: Option<DateTime<Utc>>,
    /// Timeline 2 (system observation): when Hespa learned this fact.
    pub observed_at: DateTime<Utc>,
    /// Exact episodic provenance back to the originating session & sequence number.
    pub source_session_id: Option<Uuid>,
    pub source_seq: Option<i64>,
    pub epistemic: EpistemicState,
    /// ACT-R base-level salience offset (`B_i`).
    pub base_salience: f64,
    pub access_count: u32,
    pub superseded_by: Option<Uuid>,
    pub invalidation_reason: Option<String>,
}

/// Input spec to record a new bi-temporal fact.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "proto.gen.ts", optional_fields = nullable))]
pub struct RememberFactSpec {
    pub bot_id: Option<Uuid>,
    pub subject: String,
    pub predicate: String,
    pub object: String,
    #[serde(default)]
    pub valid_from: Option<DateTime<Utc>>,
    #[serde(default)]
    pub source_session_id: Option<Uuid>,
    #[serde(default)]
    pub source_seq: Option<i64>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<EpistemicState>", optional))]
    pub epistemic: EpistemicState,
    #[serde(default)]
    pub base_salience: Option<f64>,
}

/// A recalled fact with its combined BM25 + ACT-R + spreading activation score.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct RecalledFact {
    pub fact: MemoryFact,
    pub score: f64,
    pub activation: f64,
    /// `0` = direct lexical/entity match, `1` = 1-hop entity spreading activation.
    pub hop_distance: u8,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct MemoryStats {
    pub active_facts: u64,
    pub invalidated_facts: u64,
    pub confirmed_facts: u64,
    pub inferred_facts: u64,
    /// Recalls and reinforcements, including those folded into compacted summaries.
    pub total_recalls: u64,
    /// Rows currently held in the access log (bounded by compaction).
    #[serde(default)]
    pub access_log_rows: u64,
    /// Embedding index state (`None` when the daemon did not report it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub embeddings: Option<MemoryEmbeddingStatus>,
}

// ============================================================================
// War-Rooms (Multi-Bot Shared Rooms)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct Room {
    pub id: Uuid,
    pub name: String,
    pub bot_ids: Vec<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct RoomMessage {
    pub id: i64,
    pub room_id: Uuid,
    /// `"user"` or the bot's name.
    pub sender: String,
    pub sender_bot_id: Option<Uuid>,
    pub text: String,
    pub ts: DateTime<Utc>,
}

// ============================================================================
// Git Worktree Actions & Turn Checkpoints (`/rewind`)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeActionKind {
    Diff,
    Merge,
    RebaseMerge,
    CreatePr,
    Discard,
}

/// Structured per-file diff entry for file-by-file worktree & Kanban code review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct WorktreeDiffFile {
    pub path: String,
    /// Git status indicator (`M`, `A`, `D`, `R`, `??`).
    pub status: String,
    pub additions: u32,
    pub deletions: u32,
    pub patch: String,
}

/// An inline review comment anchored to a file (and optional line number) in a worktree diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "proto.gen.ts", optional_fields = nullable))]
pub struct DiffReviewComment {
    pub file: String,
    #[serde(default)]
    pub line: Option<u32>,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct Checkpoint {
    pub id: Uuid,
    pub session_id: Uuid,
    pub seq: i64,
    pub git_head: String,
    /// Optional `git stash create` tree hash capturing dirty working tree state.
    pub stash_ref: Option<String>,
    pub label: String,
    pub created_at: DateTime<Utc>,
}

// ============================================================================
// Live Audit Trail (`/audit`)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct AuditEntry {
    pub id: i64,
    pub ts: DateTime<Utc>,
    pub bot_id: Option<Uuid>,
    pub session_id: Option<Uuid>,
    /// e.g. `"tool_call"`, `"permission"`, `"webhook"`, `"pre_check_skip"`, `"job_fired"`, `"memory_write"`, `"memory_invalidate"`, `"worktree_merge"`, `"rewind"`.
    pub kind: String,
    pub summary: String,
}

// ============================================================================
// Proactivity: Jobs, Zero-Token Pre-Checks, File Watchers & Quota Guardrails
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum JobKind {
    Cron,
    Every,
    At,
    Heartbeat,
    Webhook,
    FileWatch,
    /// Polls an RSS/Atom feed; new items wake the bot (untrusted content).
    FeedWatch,
    /// Polls an iCalendar URL or `.ics` file for reminders/briefings (untrusted content).
    CalendarWatch,
}

impl JobKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cron => "cron",
            Self::Every => "every",
            Self::At => "at",
            Self::Heartbeat => "heartbeat",
            Self::Webhook => "webhook",
            Self::FileWatch => "file_watch",
            Self::FeedWatch => "feed_watch",
            Self::CalendarWatch => "calendar_watch",
        }
    }

    pub fn parse_str(s: &str) -> Self {
        match s {
            "every" => Self::Every,
            "at" => Self::At,
            "heartbeat" => Self::Heartbeat,
            "webhook" => Self::Webhook,
            "file_watch" => Self::FileWatch,
            "feed_watch" => Self::FeedWatch,
            "calendar_watch" => Self::CalendarWatch,
            _ => Self::Cron,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum JobTarget {
    Main,
    #[default]
    Thread,
}

impl JobTarget {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::Thread => "thread",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum QuotaPolicy {
    Run,
    #[default]
    SkipWhenHigh,
}

impl QuotaPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Run => "run",
            Self::SkipWhenHigh => "skip_when_high",
        }
    }

    pub fn parse_str(s: &str) -> Self {
        match s {
            "run" => Self::Run,
            _ => Self::SkipWhenHigh,
        }
    }
}

/// Action executed when a scheduled Job / Routine fires.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum JobAction {
    /// Classic bot turn dispatching `job.prompt` to `job.target` (`Main` or `Thread`).
    #[default]
    BotPrompt,
    /// Layer-A Evolution routine: deterministic `mine_friction` -> 1 read-only ACE/GEPA reflection turn ONLY if open friction exists.
    EvolveLayerA,
    /// Layer-B Evolution routine: executes 1 isolated DGM/HGM worktree generation step on `campaign_id`.
    EvolveLayerB { campaign_id: Uuid },
    /// Consistent SQLite `VACUUM INTO` snapshot backup with automatic retention pruning (0 LLM tokens).
    Backup {
        #[serde(default)]
        dest_dir: Option<String>,
        #[serde(default)]
        keep_last: Option<u32>,
    },
    /// Drains queued sources in the named Playbook.
    PlaybookQueue { playbook: String },
    /// Morning digest: PRs, CI state, blockers and decisions for one board (or all boards),
    /// delivered to the Inbox, push notifications and channels (0 LLM tokens).
    EpicReport {
        #[serde(default)]
        board: Option<String>,
    },
    /// Sends `job.prompt` as a fixed reminder text to the job's delivery targets (0 LLM tokens).
    Reminder,
    /// Collects Inbox items since the previous digest into one summary. LLM-free list by
    /// default; `summarize = true` asks the job's bot for a short summary instead.
    Digest {
        #[serde(default)]
        summarize: bool,
    },
    /// Memory review: flags contradicting, low-confidence and stale facts and posts the
    /// digest to the Inbox (and Needs-You) when anything needs a look (0 LLM tokens).
    MemoryReview,
}

impl JobAction {
    pub const fn kind_str(&self) -> &'static str {
        match self {
            Self::BotPrompt => "bot_prompt",
            Self::EvolveLayerA => "evolve_layer_a",
            Self::EvolveLayerB { .. } => "evolve_layer_b",
            Self::Backup { .. } => "backup",
            Self::PlaybookQueue { .. } => "playbook_queue",
            Self::EpicReport { .. } => "epic_report",
            Self::Reminder => "reminder",
            Self::Digest { .. } => "digest",
            Self::MemoryReview => "memory_review",
        }
    }

    pub fn display_label(&self) -> String {
        match self {
            Self::BotPrompt => "Bot Prompt".to_owned(),
            Self::EvolveLayerA => "Evolution · Layer A (Skills)".to_owned(),
            Self::EvolveLayerB { campaign_id } => {
                let s = campaign_id.to_string();
                format!("Evolution · Layer B ({})", &s[..s.len().min(8)])
            }
            Self::Backup { .. } => "Auto Backup".to_owned(),
            Self::PlaybookQueue { playbook } => format!("Playbook Queue ({playbook})"),
            Self::EpicReport { board: Some(board) } => format!("Epic Report ({board})"),
            Self::EpicReport { board: None } => "Epic Report (all boards)".to_owned(),
            Self::Reminder => "Reminder".to_owned(),
            Self::Digest { summarize: false } => "Digest".to_owned(),
            Self::Digest { summarize: true } => "Digest (LLM summary)".to_owned(),
            Self::MemoryReview => "Memory Review".to_owned(),
        }
    }
}

/// Delivery policy controlling how routine outputs reach Inbox and messaging bridges.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum JobDelivery {
    /// Record run history only; never push to Inbox or channels.
    Silent,
    /// Post to Inbox only when actionable output is produced (silent on `nothing_to_do` / pre-check skip).
    #[default]
    InboxOnOutput,
    /// Always post a summary to Inbox (including quiet runs).
    InboxAlways,
    /// Push actionable output straight to messaging channels (`deliver_to`, or each
    /// bridge's Inbox targets) and record it quietly in the Inbox.
    ChannelPush,
    /// Record actionable output quietly in the Inbox (no push); a `digest` job sends it
    /// later as one summary.
    Digest,
}

impl JobDelivery {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Silent => "silent",
            Self::InboxOnOutput => "inbox_on_output",
            Self::InboxAlways => "inbox_always",
            Self::ChannelPush => "channel_push",
            Self::Digest => "digest",
        }
    }

    pub fn parse_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "silent" => Self::Silent,
            "inbox_always" | "always" => Self::InboxAlways,
            "channel_push" | "channel" | "push" => Self::ChannelPush,
            "digest" => Self::Digest,
            _ => Self::InboxOnOutput,
        }
    }
}

/// Recorded outcome for a single execution of a Job / Routine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum JobRunOutcome {
    Running,
    Succeeded,
    NothingToDo,
    SkippedPreCheck,
    SkippedQuota,
    SkippedActiveHours,
    SkippedIdleGuard,
    Failed,
}

impl JobRunOutcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::NothingToDo => "nothing_to_do",
            Self::SkippedPreCheck => "skipped_pre_check",
            Self::SkippedQuota => "skipped_quota",
            Self::SkippedActiveHours => "skipped_active_hours",
            Self::SkippedIdleGuard => "skipped_idle_guard",
            Self::Failed => "failed",
        }
    }

    pub fn parse_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "running" => Self::Running,
            "nothing_to_do" => Self::NothingToDo,
            "skipped_pre_check" => Self::SkippedPreCheck,
            "skipped_quota" => Self::SkippedQuota,
            "skipped_active_hours" => Self::SkippedActiveHours,
            "skipped_idle_guard" => Self::SkippedIdleGuard,
            "failed" => Self::Failed,
            _ => Self::Succeeded,
        }
    }
}

/// Durable execution log entry for a Job / Routine run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct JobRun {
    pub id: Uuid,
    pub job_id: Uuid,
    pub bot_id: Uuid,
    pub trigger: String,
    pub outcome: JobRunOutcome,
    #[serde(default)]
    pub session_id: Option<Uuid>,
    #[serde(default)]
    pub summary: String,
    pub started_at: DateTime<Utc>,
    #[serde(default)]
    pub finished_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct Job {
    pub id: Uuid,
    pub bot_id: Uuid,
    pub name: String,
    pub kind: JobKind,
    pub spec: String,
    pub prompt: String,
    pub target: JobTarget,
    pub active_hours: Option<String>,
    pub idle_only: bool,
    #[serde(default)]
    pub pre_check_cmd: Option<String>,
    #[serde(default)]
    pub quota_policy: QuotaPolicy,
    #[serde(default)]
    pub action: JobAction,
    #[serde(default)]
    pub delivery: JobDelivery,
    /// Evaluate Cron expressions and `active_hours` in the host's local timezone (default `true`).
    #[serde(default = "default_true")]
    pub use_local_tz: bool,
    /// IANA time zone for Cron, `active_hours` and `at` expressions (overrides `use_local_tz`).
    #[serde(default)]
    pub timezone: Option<String>,
    /// Where output goes. Empty = Inbox (and, for `channel_push`, each bridge's Inbox targets).
    #[serde(default)]
    pub deliver_to: Vec<DeliveryTarget>,
    pub enabled: bool,
    pub webhook_secret: Option<String>,
    pub next_run_at: Option<DateTime<Utc>>,
    pub last_run_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "proto.gen.ts", optional_fields = nullable))]
pub struct CreateJobSpec {
    pub bot_id: Uuid,
    pub name: String,
    pub kind: JobKind,
    pub spec: String,
    pub prompt: String,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<JobTarget>", optional))]
    pub target: JobTarget,
    #[serde(default)]
    pub active_hours: Option<String>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub idle_only: bool,
    #[serde(default)]
    pub pre_check_cmd: Option<String>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<QuotaPolicy>", optional))]
    pub quota_policy: QuotaPolicy,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<JobAction>", optional))]
    pub action: JobAction,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<JobDelivery>", optional))]
    pub delivery: JobDelivery,
    #[serde(default = "default_true")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub use_local_tz: bool,
    #[serde(default)]
    pub timezone: Option<String>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<DeliveryTarget>>", optional))]
    pub deliver_to: Vec<DeliveryTarget>,
}

/// Editable fields for updating an existing Job / Routine in place.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "proto.gen.ts", optional_fields = nullable))]
pub struct UpdateJobSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<JobKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<JobTarget>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub active_hours: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_only: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub pre_check_cmd: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_policy: Option<QuotaPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<JobAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<JobDelivery>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub use_local_tz: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub timezone: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deliver_to: Option<Vec<DeliveryTarget>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct PostfachItem {
    pub id: Uuid,
    pub bot_id: Uuid,
    pub session_id: Option<Uuid>,
    pub title: String,
    pub summary: String,
    pub read: bool,
    pub created_at: DateTime<Utc>,
    /// Carries content from an untrusted source (feeds, calendars, webhooks, or a
    /// session that ingested them). Digests that summarize it run untrusted.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub untrusted: bool,
}

// ============================================================================
// Shared User Core (`shared/USER.md`) & Shared Knowledge (`shared/KNOWLEDGE/`)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum ProposalStatus {
    Pending,
    Approved,
    Rejected,
}

impl ProposalStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct UserCoreProposal {
    pub id: Uuid,
    pub bot_id: Uuid,
    pub session_id: Option<Uuid>,
    pub proposed_text: String,
    pub reason: String,
    pub status: ProposalStatus,
    pub created_at: DateTime<Utc>,
}

/// Where a knowledge document lives.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum KnowledgeSource {
    /// Curated, editable `shared/KNOWLEDGE/<name>.md`.
    #[default]
    Shared,
    /// Read-only note in the external `[knowledge] vault_path` (name `vault:<relative path>`).
    Vault,
}

impl KnowledgeSource {
    pub const fn is_shared(&self) -> bool {
        matches!(self, Self::Shared)
    }
}

/// Name prefix of documents in the external vault (`vault:Projects/Plan.md`).
pub const KNOWLEDGE_VAULT_PREFIX: &str = "vault:";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct KnowledgeDoc {
    pub name: String,
    pub content: String,
    pub updated_at: DateTime<Utc>,
    /// Omitted for shared documents.
    #[serde(default, skip_serializing_if = "KnowledgeSource::is_shared")]
    #[cfg_attr(feature = "ts", ts(as = "Option<KnowledgeSource>", optional))]
    pub source: KnowledgeSource,
    /// `content` is empty or shortened: request the full text with `ReadKnowledge`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct KnowledgeHit {
    pub name: String,
    pub snippet: String,
    #[serde(default, skip_serializing_if = "KnowledgeSource::is_shared")]
    #[cfg_attr(feature = "ts", ts(as = "Option<KnowledgeSource>", optional))]
    pub source: KnowledgeSource,
}

// ============================================================================
// Central Skill & MCP Library
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum LibraryItemKind {
    Skill,
    Mcp,
}

impl LibraryItemKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Skill => "skill",
            Self::Mcp => "mcp",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct LibraryItem {
    pub id: Uuid,
    pub kind: LibraryItemKind,
    pub name: String,
    pub description: String,
    pub content: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "proto.gen.ts", optional_fields = nullable))]
pub struct CreateLibraryItemSpec {
    pub kind: LibraryItemKind,
    pub name: String,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<String>", optional))]
    pub description: String,
    pub content: String,
}

// ============================================================================
// Multi-Host Tailscale Mesh & Quota Analytics
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct HostNode {
    pub id: Uuid,
    pub name: String,
    pub ws_url: String,
    pub tailscale_name: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct RemoteHostState {
    pub host: HostNode,
    pub connected: bool,
    pub bots: Vec<Bot>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct BotCostSummary {
    pub bot_id: Uuid,
    pub bot_name: String,
    pub turns: u64,
    pub cost_usd: f64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct QuotaStats {
    pub utilization_pct: Option<f64>,
    pub throttle_pct: f64,
    pub total_cost_usd: f64,
    pub cache_hit_ratio: f64,
    pub bot_costs: Vec<BotCostSummary>,
}

/// Model descriptor discovered natively from an installed CLI engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct EngineModelInfo {
    pub id: String,
    pub display_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct EngineAvailability {
    pub engine: EngineKind,
    pub available: bool,
    pub version: Option<String>,
    pub logged_in: bool,
    #[serde(default)]
    pub models: Vec<EngineModelInfo>,
    /// Built-in ACP agent presets (only on the `EngineKind::Acp` entry).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub acp_presets: Vec<AcpPresetInfo>,
}

// ============================================================================
// WebSocket Wire Frames (v5)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "proto.gen.ts", optional_fields = nullable))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientFrame {
    Hello {
        protocol_version: u32,
        client_name: String,
        client_version: String,
        /// Optional capabilities the client understands (e.g. [`FEATURE_UPDATE_STATUS`]).
        /// The daemon only sends frames gated on a feature to clients advertising it.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>", optional))]
        features: Vec<String>,
    },
    Ping,
    ListBots,
    CreateBot {
        spec: CreateBotSpec,
    },
    UpdateBot {
        bot_id: Uuid,
        spec: UpdateBotSpec,
    },
    DeleteBot {
        bot_id: Uuid,
    },
    ListSessions {
        bot_id: Uuid,
    },
    CreateThread {
        bot_id: Uuid,
        title: String,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
        worktree: bool,
        /// Client-chosen session id (lets bridges match the `session_updated` broadcast
        /// without comparing titles). Not supported together with `worktree`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<Uuid>,
        /// Taint the thread from the start (it will hold external, untrusted content).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
        untrusted: bool,
    },
    ForkSession {
        session_id: Uuid,
        title: String,
    },
    /// Rename an existing thread/session cleanly.
    RenameSession {
        session_id: Uuid,
        title: String,
    },
    /// Pin or unpin a thread at the top of its bot's sidebar list.
    PinSession {
        session_id: Uuid,
        pinned: bool,
    },
    /// Archive or unarchive a non-main thread (moves it into/out of the collapsible Archive group).
    ArchiveSession {
        session_id: Uuid,
        archived: bool,
    },
    /// Permanently delete a non-main thread and its event history.
    DeleteSession {
        session_id: Uuid,
    },
    Subscribe {
        session_id: Uuid,
        after_seq: i64,
    },
    Unsubscribe {
        session_id: Uuid,
    },
    SendMessage {
        session_id: Uuid,
        delivery_id: Uuid,
        text: String,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<InboxMode>", optional))]
        mode: InboxMode,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<Vec<Attachment>>", optional))]
        attachments: Vec<Attachment>,
        /// External, untrusted content (e.g. email): the daemon taints the session before
        /// the message is enqueued and refuses it for a bot's Main session.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
        untrusted: bool,
    },
    Interrupt {
        session_id: Uuid,
    },
    /// Resets the active engine conversation context for `session_id` (`/clear`)
    /// so the next turn starts cleanly on any engine.
    ClearSession {
        session_id: Uuid,
    },
    RespondPermission {
        session_id: Uuid,
        request_id: String,
        behavior: PermissionBehavior,
    },
    /// Answers a pending `AskUserQuestion` prompt: question text -> answer (selected
    /// option label, labels joined with [`prompts::MULTI_SELECT_SEPARATOR`], or free text).
    AnswerQuestion {
        session_id: Uuid,
        request_id: String,
        answers: std::collections::BTreeMap<String, String>,
    },
    SearchHistory {
        query: String,
        bot_id: Option<Uuid>,
        #[serde(default = "default_search_limit")]
        #[cfg_attr(feature = "ts", ts(as = "Option<u32>", optional))]
        limit: u32,
    },
    MarkRead {
        session_id: Uuid,
    },
    // Proactivity & Postfach
    ListJobs {
        bot_id: Option<Uuid>,
    },
    CreateJob {
        spec: CreateJobSpec,
    },
    UpdateJob {
        job_id: Uuid,
        spec: UpdateJobSpec,
    },
    RunJobNow {
        job_id: Uuid,
    },
    ListJobRuns {
        #[serde(default)]
        job_id: Option<Uuid>,
        #[serde(default = "default_job_runs_limit")]
        #[cfg_attr(feature = "ts", ts(as = "Option<u32>", optional))]
        limit: u32,
    },
    DeleteJob {
        job_id: Uuid,
    },
    ToggleJob {
        job_id: Uuid,
        enabled: bool,
    },
    ListPostfach {
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
        unread_only: bool,
    },
    MarkPostfachRead {
        item_id: Uuid,
    },
    // Shared User Core & Knowledge Base
    ListProposals,
    ResolveProposal {
        proposal_id: Uuid,
        approve: bool,
    },
    ListKnowledge,
    SearchKnowledge {
        query: String,
    },
    SaveKnowledge {
        name: String,
        content: String,
    },
    /// Full text of one document (shared or `vault:<path>`), answered with `KnowledgeDocument`.
    ReadKnowledge {
        name: String,
    },
    // Bi-Temporal ACT-R Cognitive Memory
    ListMemory {
        bot_id: Option<Uuid>,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
        include_invalidated: bool,
        #[serde(default = "default_memory_limit")]
        #[cfg_attr(feature = "ts", ts(as = "Option<u32>", optional))]
        limit: u32,
    },
    RecallMemory {
        query: String,
        bot_id: Option<Uuid>,
        #[serde(default)]
        as_of: Option<DateTime<Utc>>,
        #[serde(default = "default_recall_limit")]
        #[cfg_attr(feature = "ts", ts(as = "Option<u32>", optional))]
        limit: u32,
    },
    RememberMemory {
        spec: RememberFactSpec,
    },
    ConfirmMemory {
        fact_id: Uuid,
    },
    InvalidateMemory {
        fact_id: Uuid,
        #[serde(default)]
        reason: Option<String>,
    },
    MemoryHistory {
        subject: String,
        #[serde(default)]
        predicate: Option<String>,
    },
    /// Renders every fact (optionally one bot's scope plus global facts) as JSON or
    /// Markdown; answered with `MemoryExported`.
    ExportMemory {
        #[serde(default)]
        bot_id: Option<Uuid>,
        #[serde(default)]
        include_invalidated: bool,
        #[serde(default)]
        format: MemoryExportFormat,
    },
    /// Permanently deletes a fact and its whole supersession history (indexes, access
    /// log, embeddings, audit mentions). Requires `confirm: true`.
    ForgetMemory {
        fact_id: Uuid,
        #[serde(default)]
        confirm: bool,
    },
    /// Runs the memory review now; answered with `MemoryReview`.
    ReviewMemory {
        #[serde(default)]
        bot_id: Option<Uuid>,
    },
    /// Compacts the access log now; answered with `MemoryCompacted`.
    CompactMemory,
    // War-Rooms
    ListRooms,
    CreateRoom {
        name: String,
        bot_ids: Vec<Uuid>,
    },
    DeleteRoom {
        room_id: Uuid,
    },
    ListRoomMessages {
        room_id: Uuid,
    },
    SendRoomMessage {
        room_id: Uuid,
        text: String,
    },
    // Git Worktree Actions & Turn Checkpoints (`/rewind`)
    WorktreeAction {
        session_id: Uuid,
        action: WorktreeActionKind,
    },
    ListCheckpoints {
        session_id: Uuid,
    },
    RewindCheckpoint {
        session_id: Uuid,
        checkpoint_id: Uuid,
    },
    // Live Audit Trail
    ListAudit {
        bot_id: Option<Uuid>,
        #[serde(default)]
        kind: Option<String>,
        #[serde(default = "default_audit_limit")]
        #[cfg_attr(feature = "ts", ts(as = "Option<u32>", optional))]
        limit: u32,
    },
    // Skill & MCP Library
    ListLibrary,
    CreateLibraryItem {
        spec: CreateLibraryItemSpec,
    },
    DeleteLibraryItem {
        item_id: Uuid,
    },
    AssignLibraryItem {
        bot_id: Uuid,
        item_id: Uuid,
        assigned: bool,
    },
    /// Curated catalog of well-known MCP servers / skills and the onboarding recipe
    /// gallery, with availability evaluated on the daemon host.
    ListCatalog,
    /// Adds a curated catalog recipe to the library (idempotent: an existing item with
    /// the recipe id as name is left untouched). Replies with `Catalog`.
    AddCatalogRecipe {
        recipe_id: String,
    },
    ListBotLibrary {
        bot_id: Uuid,
    },
    // Multi-Host Tailscale Mesh + Live Remote Session Streaming
    ListHosts,
    AddHost {
        name: String,
        ws_url: String,
        tailscale_name: Option<String>,
    },
    RemoveHost {
        host_id: Uuid,
    },
    ListRemoteBots,
    SendRemoteMessage {
        host_name: String,
        bot_name: String,
        text: String,
    },
    RemoteListSessions {
        host_name: String,
        bot_id: Uuid,
    },
    RemoteSubscribe {
        host_name: String,
        session_id: Uuid,
        after_seq: i64,
    },
    RemoteSendMessage {
        host_name: String,
        session_id: Uuid,
        delivery_id: Uuid,
        text: String,
    },
    RemoteInterrupt {
        host_name: String,
        session_id: Uuid,
    },
    RemoteRespondPermission {
        host_name: String,
        session_id: Uuid,
        request_id: String,
        behavior: PermissionBehavior,
    },
    RemoteAnswerQuestion {
        host_name: String,
        session_id: Uuid,
        request_id: String,
        answers: std::collections::BTreeMap<String, String>,
    },
    GetQuotaStats,
    // Goals (`/goal`) & Session Loops (`/loop`)
    SetGoal {
        session_id: Uuid,
        objective: String,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<GoalContract>", optional))]
        contract: GoalContract,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>", optional))]
        subgoals: Vec<String>,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>", optional))]
        quality_gates: Vec<String>,
        #[serde(default = "default_goal_max_turns")]
        #[cfg_attr(feature = "ts", ts(as = "Option<u32>", optional))]
        max_turns: u32,
    },
    GoalAction {
        session_id: Uuid,
        action: GoalActionKind,
    },
    SetLoop {
        session_id: Uuid,
        prompt: String,
        #[serde(default)]
        interval_secs: Option<u64>,
        #[serde(default = "default_loop_max_ticks")]
        #[cfg_attr(feature = "ts", ts(as = "Option<u32>", optional))]
        max_ticks: u32,
    },
    LoopAction {
        session_id: Uuid,
        action: LoopActionKind,
    },
    // Multi-Agent Kanban Board
    ListKanban {
        #[serde(default)]
        board: Option<String>,
    },
    GetKanbanTask {
        task_id: Uuid,
    },
    CreateKanbanTask {
        #[serde(default)]
        board: Option<String>,
        title: String,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<String>", optional))]
        body: String,
        #[serde(default)]
        assignee_bot_id: Option<Uuid>,
        #[serde(default)]
        reviewer_bot_id: Option<Uuid>,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<KanbanWorkspaceMode>", optional))]
        workspace_mode: KanbanWorkspaceMode,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<Vec<Uuid>>", optional))]
        parent_ids: Vec<Uuid>,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
        goal_mode: bool,
        #[serde(default)]
        quality_gate_cmd: Option<String>,
    },
    UpdateKanbanTask {
        task_id: Uuid,
        #[serde(default)]
        status: Option<KanbanStatus>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_double_option"
        )]
        assignee_bot_id: Option<Option<Uuid>>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_double_option"
        )]
        reviewer_bot_id: Option<Option<Uuid>>,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        body: Option<String>,
        #[serde(default)]
        comment: Option<String>,
    },
    AddKanbanComment {
        task_id: Uuid,
        author: String,
        body: String,
    },
    /// Posts a human decision/reply onto a Kanban task and (when `resume` is true)
    /// unblocks the card and delivers the decision straight into the task's live session.
    ReplyKanbanTask {
        task_id: Uuid,
        message: String,
        #[serde(default = "default_true")]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
        resume: bool,
    },
    DeleteKanbanTask {
        task_id: Uuid,
    },
    DispatchKanban {
        #[serde(default)]
        board: Option<String>,
    },
    /// Operator review verdict on a task in `Review` (same effect as MCP `kanban_review_verdict`).
    KanbanReviewVerdict {
        task_id: Uuid,
        verdict: KanbanReviewVerdict,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>", optional))]
        findings: Vec<String>,
        #[serde(default)]
        summary: Option<String>,
    },
    /// Pushes the task's worktree branch and opens its pull request now (ship pipeline).
    ShipKanbanTask {
        task_id: Uuid,
    },
    /// Polls the task's pull request checks right away instead of waiting for the next tick.
    RecheckKanbanCi {
        task_id: Uuid,
    },
    /// Adds a shipped task to the merge queue (merges once CI is green).
    MergeKanbanTask {
        task_id: Uuid,
    },
    GetKanbanBoardSettings {
        board: String,
    },
    SetKanbanBoardSettings {
        settings: KanbanBoardSettings,
    },
    /// Morning digest for one board/epic (`None` = every board with tasks).
    GetEpicReport {
        #[serde(default)]
        board: Option<String>,
    },
    /// Lists epic plans (open ones first). Replies with `kanban_plans`.
    ListKanbanPlans,
    /// Releases a board's planned tasks into the DAG.
    ApproveKanbanPlan {
        board: String,
    },
    /// Removes a board's planned tasks; feedback goes back to the architect to re-plan.
    RejectKanbanPlan {
        board: String,
        #[serde(default)]
        feedback: Option<String>,
    },
    // Power-User Session Commands (`/btw`, `/bg`, `/handoff`, `/save`) & `@`-ContextRef
    AskBtw {
        session_id: Uuid,
        question: String,
    },
    RunBackground {
        bot_id: Uuid,
        prompt: String,
        #[serde(default)]
        title: Option<String>,
    },
    HandoffSession {
        session_id: Uuid,
        target: HandoffTarget,
        #[serde(default)]
        chat_id: Option<String>,
    },
    ExportSession {
        session_id: Uuid,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<ExportFormat>", optional))]
        format: ExportFormat,
        #[serde(default = "default_true")]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
        redact_secrets: bool,
    },
    CompleteContextRef {
        session_id: Uuid,
        prefix: String,
    },
    /// Re-checks `config.toml` and returns every known configuration problem
    /// (answered with `ConfigIssues`).
    ListConfigIssues,
    // Event-Hooks & Outbound Webhooks
    ListHooks,
    UpsertHook {
        hook: HookConfig,
    },
    DeleteHook {
        id: String,
    },
    TestHook {
        id: String,
    },
    // Autonomous Coding: File-by-File Code Review, Inline Comments, PR & Epic DAG Planner
    WorktreeDiffFiles {
        session_id: Uuid,
    },
    SubmitReviewComments {
        session_id: Uuid,
        #[serde(default)]
        task_id: Option<Uuid>,
        comments: Vec<DiffReviewComment>,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<String>", optional))]
        summary: String,
    },
    OpenWorktreePr {
        session_id: Uuid,
        #[serde(default)]
        task_id: Option<Uuid>,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        body: Option<String>,
    },
    PlanEpic {
        bot_id: Uuid,
        #[serde(default)]
        coder_bot_id: Option<Uuid>,
        #[serde(default)]
        reviewer_bot_id: Option<Uuid>,
        #[serde(default)]
        board: Option<String>,
        spec: String,
        /// Optional per-epic ship override stored as board settings.
        #[serde(default)]
        ship: Option<KanbanShipMode>,
        /// Optional per-epic merge-queue override stored as board settings.
        #[serde(default)]
        auto_merge: Option<bool>,
        /// Start the planned tasks without waiting for plan approval (stored as board settings).
        #[serde(default)]
        auto_approve: Option<bool>,
    },
    // Native Multi-Media AI Playbooks
    ListPlaybooks,
    InitPlaybook {
        name: String,
    },
    GetPlaybook {
        name: String,
    },
    ReadPlaybookDoc {
        playbook: String,
        rel_path: String,
    },
    SearchPlaybook {
        playbook: String,
        query: String,
        #[serde(default = "default_playbook_search_limit")]
        #[cfg_attr(feature = "ts", ts(as = "Option<u32>", optional))]
        limit: u32,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
        context: bool,
    },
    IngestPlaybookSource {
        playbook: String,
        target: String,
        #[serde(default)]
        bot_id: Option<Uuid>,
        #[serde(default)]
        lang: Option<String>,
        #[serde(default)]
        vision: Option<bool>,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
        text_only: bool,
        #[serde(default)]
        max_frames: Option<u32>,
    },
    AddPlaybookQueue {
        playbook: String,
        targets: Vec<String>,
    },
    RunPlaybookQueue {
        playbook: String,
        #[serde(default)]
        bot_id: Option<Uuid>,
        #[serde(default)]
        lang: Option<String>,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
        synthesize_after: bool,
    },
    SynthesizePlaybook {
        playbook: String,
        #[serde(default)]
        topic: Option<String>,
        #[serde(default)]
        bot_id: Option<Uuid>,
        #[serde(default)]
        lang: Option<String>,
        #[serde(default)]
        min_guide_sources: Option<u32>,
    },
    ConsultPlaybook {
        playbook: String,
        question: String,
        #[serde(default)]
        bot_id: Option<Uuid>,
        #[serde(default)]
        lang: Option<String>,
        #[serde(default)]
        limit: Option<u32>,
    },
    ContributePlaybook {
        playbook: String,
        title: String,
        body: String,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>", optional))]
        tags: Vec<String>,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>", optional))]
        stack: Vec<String>,
        #[serde(default)]
        skill_level: Option<String>,
    },
    // v0.4 Competitive Upgrades: Sandbox, Mesh Auth, Pairing, Portable Skills, Job Scratch, CI Contracts
    SetBotSandbox {
        bot_id: Uuid,
        mode: SandboxMode,
        #[serde(default)]
        image: Option<String>,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
        network_none: bool,
    },
    ListBotSandboxes,
    SetHostAuth {
        host_id: Uuid,
        #[serde(default)]
        auth_token_env: Option<String>,
    },
    ListPairingCodes,
    /// Channel status view (`channel_statuses`).
    ListChannels,
    /// Sent by channel bridges whenever their platform connection changes.
    ReportChannelStatus {
        report: ChannelStatusReport,
    },
    CreatePairingCode {
        channel: ChannelKind,
        external_id: String,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<String>", optional))]
        display_name: String,
    },
    ApprovePairingCode {
        code: String,
    },
    RejectPairingCode {
        code: String,
    },
    /// Lists cross-channel identity links (answered with `IdentityLinks`).
    ListIdentityLinks,
    /// Links identities into one group (existing groups of any of them are merged).
    LinkIdentities {
        identities: Vec<IdentityRef>,
    },
    /// Removes one identity from its group (a group left with one member is deleted).
    UnlinkIdentity {
        identity: IdentityRef,
    },
    /// Sent by a channel bridge when a queued outbound message exhausted its retry window;
    /// the daemon records it as an Inbox entry so the operator learns about the loss.
    ReportOutboundDeadLetter {
        channel: ChannelKind,
        /// Channel-specific chat/channel id the message was addressed to.
        target: String,
        /// Bridge default bot name, used to file the Inbox entry (falls back to any bot).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bot: Option<String>,
        /// Truncated preview of the undelivered text.
        preview: String,
        /// Last delivery error.
        error: String,
        attempts: u32,
        first_failed_at: DateTime<Utc>,
    },
    InstallLibrarySkill {
        source_url: String,
        #[serde(default)]
        pinned_sha: Option<String>,
    },
    CurateLibraryItem {
        item_id: Uuid,
        #[serde(default)]
        pinned: Option<bool>,
        #[serde(default)]
        archived: Option<bool>,
    },
    ListLibraryMeta,
    GetJobScratch {
        job_id: Uuid,
    },
    UpdateJobScratch {
        job_id: Uuid,
        scratch: String,
    },
    SetKanbanContract {
        task_id: Uuid,
        /// Optional GitHub `OWNER/REPO` whose branch-protection CI checks must pass before `done`.
        #[serde(default)]
        completion_contract: Option<String>,
    },
    ListKanbanContracts,
    // Scientific Recursive Self-Improvement (Layer A: ACE/GEPA/Memento + Layer B: DGM/HGM/SICA)
    ListEvolution,
    MineFriction {
        #[serde(default)]
        bot_id: Option<Uuid>,
    },
    EvolveBot {
        bot_id: Uuid,
    },
    PromoteEvolutionCandidate {
        candidate_id: Uuid,
    },
    RejectEvolutionCandidate {
        candidate_id: Uuid,
    },
    RollbackEvolutionCandidate {
        candidate_id: Uuid,
    },
    CreateEvolutionCampaign {
        spec: CreateEvolutionCampaignSpec,
    },
    StepEvolutionCampaign {
        campaign_id: Uuid,
    },
    DeleteEvolutionCampaign {
        campaign_id: Uuid,
    },
    DiscardEvolutionVariant {
        variant_id: Uuid,
    },
    GetAutoConfirm,
    SetAutoConfirm {
        memory: bool,
        evolution: bool,
    },
    /// Consistent online snapshot of `hespa.db` and `memory.db` (SQLite `VACUUM INTO`)
    /// into a fresh daemon-chosen directory under `<data_dir>/backups/`. Replies with
    /// `databases_backed_up` (used by `hespa backup` while the daemon runs).
    BackupDatabases,
    // Self-Update
    /// Check GitHub Releases for a newer version now (replies with `update_status`).
    CheckForUpdate,
    /// Apply the latest release now: download if needed, wait until idle, restart.
    ApplyUpdate,
    /// Enable or disable automatic updates (persisted as `[update] auto` in config.toml).
    SetAutoUpdate {
        enabled: bool,
    },
    /// Dismiss the "what's new" notice (clears `just_updated`).
    AckUpdateNotes,
    // Remote access (Web PWA devices, pairing, phone notifications)
    /// Create a one-time pairing code for another device (replies with `pairing_created`).
    CreatePairing {
        /// Code lifetime in seconds (default 300, at most 900).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ttl_secs: Option<u64>,
    },
    /// List signed-in Web PWA devices (replies with `web_sessions`).
    ListWebSessions,
    /// Sign out one Web PWA device (`id` from `web_sessions`, or `"all"`); removes its
    /// push subscriptions and replies with `web_sessions`.
    RevokeWebSession {
        id: String,
    },
    /// Send a test notification through every configured channel (replies with
    /// `test_notification_sent`). `priority` tests how that priority is delivered
    /// (quiet hours included); default: normal.
    SendTestNotification {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        priority: Option<NotifyPriority>,
    },
    // "What needs me?" cockpit
    /// Lists everything waiting for a human (replies with `needs_you`). With
    /// `include_remote`, registered mesh hosts are queried too (best effort).
    ListNeedsYou {
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
        include_remote: bool,
    },
    /// Answers or acknowledges one Needs-You item (replies with `needs_you_acted`).
    /// `host` routes the action to the mesh peer that owns the item.
    NeedsYouAct {
        item_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host: Option<String>,
        action: NeedsYouAction,
    },
    /// Live overview of running turns, goals, loops, jobs, Kanban cards and background
    /// tasks (replies with `mission_control`).
    ListRunning,
    /// Resumes or cancels a run waiting for a rate-limit reset (replies with
    /// `park_acted`).
    ParkAct {
        session_id: Uuid,
        action: ParkAction,
    },

    // Hub (`@bot@host`, peer tokens, bridge ownership)
    /// Hub view: `@bot@host` requests, peers, their unread Inbox items, bridge claims and
    /// peer tokens (replies with `hub_overview`). Without `include_remote`, peers are not
    /// contacted.
    HubOverview {
        #[serde(default)]
        include_remote: bool,
    },
    /// Sends `text` to `target` (`bot@host`) through the hub (replies with
    /// `hub_request_updated`). The reply goes to `origin` (default: the Inbox).
    HubSend {
        target: String,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        origin: Option<DeliveryTarget>,
    },
    /// Peer → peer: run a message on a bot's Main session (replies with `hub_submitted`).
    HubSubmit {
        submission: HubSubmission,
    },
    /// Peer → peer: state of earlier submissions (replies with `hub_replies`).
    HubPoll {
        correlation_ids: Vec<Uuid>,
    },
    /// Channel bridge claims of this daemon (replies with `bridge_claims`).
    ListBridgeClaims,
    /// Lists peer tokens (replies with `peer_tokens`).
    ListPeerTokens,
    /// Creates a peer token (replies with `peer_token_created`; the secret is shown once).
    CreatePeerToken {
        name: String,
        scopes: Vec<PeerScope>,
    },
    /// Revokes a peer token by id, or `"all"` (replies with `peer_tokens`).
    RevokePeerToken {
        id: String,
    },
}

const fn default_playbook_search_limit() -> u32 {
    10
}

const fn default_search_limit() -> u32 {
    25
}

const fn default_memory_limit() -> u32 {
    50
}

const fn default_recall_limit() -> u32 {
    10
}

const fn default_job_runs_limit() -> u32 {
    30
}

const fn default_audit_limit() -> u32 {
    100
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerFrame {
    HelloAck {
        protocol_version: u32,
        min_protocol_version: u32,
        daemon_version: String,
        claude_version: Option<String>,
        host_name: String,
        #[serde(default)]
        engines: Vec<EngineAvailability>,
        #[serde(default)]
        active_goals: Vec<SessionGoal>,
        #[serde(default)]
        active_loops: Vec<SessionLoop>,
        #[serde(default)]
        kanban_open_count: usize,
        #[serde(default)]
        hooks_count: usize,
        /// Problems in `config.toml`, `.hespa.toml` files and stored bot settings
        /// (unknown keys, newer `config_version`, unreadable values).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        config_issues: Vec<ConfigIssue>,
    },
    Pong,
    Bots {
        bots: Vec<Bot>,
    },
    BotCreated {
        bot: Bot,
        main_session: Session,
    },
    BotUpdated {
        bot: Bot,
    },
    BotDeleted {
        bot_id: Uuid,
    },
    Sessions {
        bot_id: Uuid,
        sessions: Vec<Session>,
    },
    SessionUpdated {
        session: Session,
    },
    SessionDeleted {
        bot_id: Uuid,
        session_id: Uuid,
    },
    Replay {
        session_id: Uuid,
        events: Vec<SessionEvent>,
        pending_permissions: Vec<PendingPermission>,
    },
    Event {
        event: SessionEvent,
    },
    SearchResults {
        query: String,
        hits: Vec<SearchHit>,
    },
    Jobs {
        jobs: Vec<Job>,
    },
    JobUpdated {
        job: Job,
    },
    JobDeleted {
        job_id: Uuid,
    },
    JobRuns {
        #[serde(default)]
        job_id: Option<Uuid>,
        runs: Vec<JobRun>,
    },
    JobRunUpdated {
        run: JobRun,
    },
    Postfach {
        items: Vec<PostfachItem>,
    },
    PostfachAdded {
        item: PostfachItem,
        /// `false` = record only: channel bridges do not push this item.
        #[serde(default = "default_true", skip_serializing_if = "is_true")]
        push: bool,
        /// Notification priority of the item (channel bridges badge high / urgent).
        #[serde(default, skip_serializing_if = "is_default_priority")]
        priority: NotifyPriority,
    },
    /// Targeted job output for one messaging channel (only for clients announcing
    /// [`FEATURE_CHANNEL_DELIVERY`]).
    ChannelDelivery {
        delivery: ChannelDelivery,
    },
    /// Every channel bridge with its live status (reply to `list_channels`; pushed on
    /// change to clients announcing [`FEATURE_CHANNEL_STATUS`]).
    ChannelStatuses {
        channels: Vec<ChannelStatus>,
    },
    Proposals {
        proposals: Vec<UserCoreProposal>,
    },
    ProposalUpdated {
        proposal: UserCoreProposal,
    },
    KnowledgeList {
        docs: Vec<KnowledgeDoc>,
    },
    KnowledgeSearchResults {
        query: String,
        hits: Vec<KnowledgeHit>,
    },
    KnowledgeDocument {
        doc: KnowledgeDoc,
    },
    // Bi-Temporal ACT-R Cognitive Memory
    MemoryList {
        facts: Vec<MemoryFact>,
        stats: MemoryStats,
    },
    MemoryRecalled {
        query: String,
        hits: Vec<RecalledFact>,
    },
    MemoryUpdated {
        fact: MemoryFact,
    },
    MemoryHistoryResult {
        subject: String,
        facts: Vec<MemoryFact>,
    },
    MemoryExported {
        export: MemoryExport,
    },
    /// Facts that were permanently deleted (broadcast to every client).
    MemoryForgotten {
        fact_ids: Vec<Uuid>,
    },
    MemoryReview {
        report: MemoryReviewReport,
    },
    MemoryCompacted {
        report: MemoryCompaction,
    },
    // War-Rooms
    Rooms {
        rooms: Vec<Room>,
    },
    RoomUpdated {
        room: Room,
    },
    RoomDeleted {
        room_id: Uuid,
    },
    RoomMessages {
        room_id: Uuid,
        messages: Vec<RoomMessage>,
    },
    RoomMessageAdded {
        message: RoomMessage,
    },
    // Git Worktree & Checkpoints
    WorktreeActionResult {
        session_id: Uuid,
        action: WorktreeActionKind,
        output: String,
    },
    Checkpoints {
        session_id: Uuid,
        checkpoints: Vec<Checkpoint>,
    },
    RewindResult {
        session_id: Uuid,
        checkpoint_id: Uuid,
        message: String,
    },
    // Live Audit Trail
    AuditLog {
        entries: Vec<AuditEntry>,
    },
    // Library
    Library {
        items: Vec<LibraryItem>,
    },
    Catalog {
        entries: Vec<CatalogEntry>,
        #[serde(default)]
        gallery: Vec<GalleryEntry>,
    },
    BotLibrary {
        bot_id: Uuid,
        item_ids: Vec<Uuid>,
    },
    // Multi-Host + Live Remote Streaming
    Hosts {
        hosts: Vec<HostNode>,
    },
    RemoteBots {
        hosts: Vec<RemoteHostState>,
    },
    RemoteSessions {
        host_name: String,
        bot_id: Uuid,
        sessions: Vec<Session>,
    },
    RemoteReplay {
        host_name: String,
        session_id: Uuid,
        events: Vec<SessionEvent>,
        pending_permissions: Vec<PendingPermission>,
    },
    RemoteEvent {
        host_name: String,
        event: SessionEvent,
    },
    QuotaStats {
        stats: QuotaStats,
    },
    // Goals & Session Loops
    GoalUpdated {
        session_id: Uuid,
        goal: Option<SessionGoal>,
    },
    LoopUpdated {
        session_id: Uuid,
        session_loop: Option<SessionLoop>,
    },
    // Multi-Agent Kanban Board
    KanbanBoard {
        board: String,
        tasks: Vec<KanbanTask>,
    },
    KanbanTaskDetail {
        task: KanbanTask,
        comments: Vec<KanbanComment>,
    },
    KanbanTaskUpdated {
        task: KanbanTask,
    },
    KanbanTaskDeleted {
        task_id: Uuid,
    },
    // Power-User Session Commands & `@`-ContextRef
    BtwReply {
        session_id: Uuid,
        question: String,
        answer: String,
        #[serde(default)]
        error: Option<String>,
    },
    BackgroundStarted {
        session: Session,
    },
    HandoffResult {
        session_id: Uuid,
        target: HandoffTarget,
        ok: bool,
        detail: String,
    },
    SessionExported {
        session_id: Uuid,
        format: ExportFormat,
        filename: String,
        content: String,
        #[serde(default)]
        redacted_count: usize,
    },
    ContextRefCompletions {
        prefix: String,
        items: Vec<ContextRefSuggestion>,
    },
    // Event-Hooks & Outbound Webhooks
    HooksList {
        hooks: Vec<HookConfig>,
    },
    /// Configuration problems (`config.toml`, `.hespa.toml`, stored bot / job / hook settings).
    ConfigIssues {
        issues: Vec<ConfigIssue>,
    },
    HookTested {
        id: String,
        ok: bool,
        detail: String,
    },
    // Autonomous Coding: File-by-File Review, PR & Epic DAG Planner
    WorktreeDiffFiles {
        session_id: Uuid,
        branch: String,
        base_branch: String,
        files: Vec<WorktreeDiffFile>,
        #[serde(default)]
        pr_url: Option<String>,
    },
    WorktreePrOpened {
        session_id: Uuid,
        #[serde(default)]
        task_id: Option<Uuid>,
        pr_url: String,
        output: String,
    },
    EpicPlanned {
        session: Session,
        board: String,
    },
    // Native Multi-Media AI Playbooks
    PlaybooksList {
        playbooks: Vec<PlaybookSummary>,
        capabilities: PlaybookCapabilities,
    },
    PlaybookDetail {
        summary: PlaybookSummary,
        handbook_md: String,
        guides: Vec<PlaybookGuideSummary>,
        observations: Vec<PlaybookObservationSummary>,
        queue_lines: Vec<String>,
    },
    PlaybookDoc {
        playbook: String,
        rel_path: String,
        content: String,
    },
    PlaybookSearchResults {
        playbook: String,
        query: String,
        hits: Vec<PlaybookSearchHit>,
    },
    PlaybookIngestProgress {
        progress: PlaybookIngestProgress,
    },
    PlaybookConsultResult {
        playbook: String,
        question: String,
        answer: String,
        citations: Vec<PlaybookSearchHit>,
    },
    // v0.4 Competitive Upgrades
    BotSandboxes {
        sandboxes: Vec<BotSandboxConfig>,
    },
    HostAuthUpdated {
        host_id: Uuid,
        auth_token_env: Option<String>,
    },
    PairingCodes {
        codes: Vec<ChannelPairingCode>,
    },
    /// All identity link groups (reply to `ListIdentityLinks`; broadcast after changes).
    IdentityLinks {
        groups: Vec<IdentityGroup>,
    },
    /// A session was handed off to a chat (`/handoff`): the chat now routes to the session
    /// and receives its replies. Broadcast to every client (channel bridges act on it).
    ChatRetargeted {
        channel: ChannelKind,
        chat_id: String,
        bot_id: Uuid,
        session_id: Uuid,
    },
    PairingResolved {
        code: String,
        approved: bool,
        channel: ChannelKind,
        external_id: String,
        /// `true` when the daemon saved the approved id into the `config.toml` allowlist.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        persisted: bool,
        /// Why the approved id could not be saved to `config.toml` (approval still applies
        /// to running bridges until the next restart).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        persist_error: Option<String>,
    },
    LibraryMeta {
        items: Vec<LibraryItemMeta>,
    },
    JobScratch {
        job_id: Uuid,
        scratch: String,
    },
    KanbanContracts {
        contracts: Vec<(Uuid, String)>,
    },
    KanbanBoardSettings {
        settings: KanbanBoardSettings,
    },
    EpicReport {
        report: EpicReport,
    },
    /// Epic plans (reply to `list_kanban_plans`, also broadcast when a plan changes).
    KanbanPlans {
        plans: Vec<KanbanPlan>,
    },
    /// Reply to `backup_databases`: absolute snapshot directory and the database files in it.
    DatabasesBackedUp {
        dir: String,
        files: Vec<String>,
    },
    // Scientific Recursive Self-Improvement (Layer A + Layer B)
    EvolutionSnapshot {
        episodes: Vec<FrictionEpisode>,
        candidates: Vec<EvolutionCandidate>,
        campaigns: Vec<EvolutionCampaign>,
        variants: Vec<EvolutionVariant>,
        summary: EvolutionSummary,
    },
    EvolutionCandidateUpdated {
        candidate: EvolutionCandidate,
    },
    EvolutionVariantUpdated {
        variant: EvolutionVariant,
    },
    EvolutionSummaryUpdated {
        summary: EvolutionSummary,
    },
    AutoConfirmSettings {
        memory: bool,
        evolution: bool,
    },
    /// Self-update state; sent right after `hello_ack` and broadcast on every change.
    UpdateStatus {
        status: UpdateStatus,
    },
    /// Reply to `create_pairing`.
    PairingCreated {
        pairing: PairingInfo,
    },
    /// Reply to `list_web_sessions` / `revoke_web_session`.
    WebSessions {
        sessions: Vec<WebSessionInfo>,
        #[serde(default)]
        notify: RemoteNotifyStatus,
    },
    /// Reply to `send_test_notification`: channels the test was handed to.
    TestNotificationSent {
        channels: Vec<String>,
    },
    /// Reply to `list_needs_you`.
    NeedsYou {
        snapshot: NeedsYouSnapshot,
    },
    /// Fresh local Needs-You queue, pushed whenever it changes. Only sent to clients
    /// advertising [`FEATURE_NEEDS_YOU`]; it never carries remote items (merge with
    /// [`NeedsYouSnapshot::merge_local`]).
    NeedsYouUpdated {
        snapshot: NeedsYouSnapshot,
    },
    /// Reply to `needs_you_act`.
    NeedsYouActed {
        item_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host: Option<String>,
        #[serde(default)]
        detail: String,
    },
    /// Reply to `list_running`.
    MissionControl {
        snapshot: MissionSnapshot,
    },
    /// Reply to `park_act`.
    ParkActed {
        session_id: Uuid,
        action: ParkAction,
        #[serde(default)]
        detail: String,
    },
    /// Reply to `hub_overview`.
    HubOverview {
        overview: HubOverview,
    },
    /// Reply to `hub_send`, and pushed whenever a request changes (only to clients
    /// advertising [`FEATURE_HUB`]).
    HubRequestUpdated {
        request: HubRequest,
    },
    /// Reply to `hub_submit`.
    HubSubmitted {
        correlation_id: Uuid,
    },
    /// Reply to `hub_poll`.
    HubReplies {
        replies: Vec<HubReply>,
    },
    /// Reply to `list_bridge_claims`.
    BridgeClaims {
        claims: Vec<BridgeClaim>,
    },
    /// Reply to `list_peer_tokens` / `revoke_peer_token`.
    PeerTokens {
        tokens: Vec<PeerTokenInfo>,
    },
    /// Reply to `create_peer_token`: `secret` is the only copy of the token.
    PeerTokenCreated {
        token: PeerTokenInfo,
        secret: String,
    },
    Error {
        code: String,
        message: String,
    },
}

#[cfg(test)]
mod tests;
