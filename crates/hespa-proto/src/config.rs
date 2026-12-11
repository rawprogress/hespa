use super::*;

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
pub(super) const fn is_true(value: &bool) -> bool {
    *value
}

#[allow(clippy::trivially_copy_pass_by_ref)]
pub(super) fn is_default_priority(p: &NotifyPriority) -> bool {
    *p == NotifyPriority::Default
}

pub(super) fn is_default_quiet_bypass(kinds: &[NotifyKind]) -> bool {
    kinds == remote::default_quiet_hours_bypass().as_slice()
}

pub(super) const fn default_long_turn_secs() -> u64 {
    remote::DEFAULT_LONG_TURN_SECS
}

#[allow(clippy::trivially_copy_pass_by_ref)]
pub(super) const fn is_default_long_turn_secs(secs: &u64) -> bool {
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
    /// Show images in the chat (attachments, tool screenshots, image deliverables) as small
    /// inline thumbnails. Off: a one-line `🖼 name · size` entry instead; Enter on it, a
    /// click or `v` still opens the full-screen viewer.
    #[serde(default = "default_true_tui")]
    pub inline_images: bool,
    /// How the TUI draws image pixels: detect the terminal's graphics protocol (`auto`),
    /// force one (`kitty`, `iterm2`, `sixel`), use Unicode half blocks (`halfblocks`, any
    /// true-color terminal) or never draw pixels (`off`, metadata lines only).
    #[serde(default)]
    pub image_protocol: TuiImageProtocol,
}

/// Graphics protocol the TUI uses for images (`[tui] image_protocol`).
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "lowercase")]
pub enum TuiImageProtocol {
    /// Ask the terminal: Kitty graphics, iTerm2 inline images or Sixel when supported,
    /// otherwise half blocks on true-color terminals and metadata lines elsewhere.
    #[default]
    Auto,
    /// Kitty graphics protocol (kitty, Ghostty).
    Kitty,
    /// iTerm2 inline images (iTerm2, WezTerm, VS Code).
    Iterm2,
    /// Sixel graphics (foot, xterm with Sixel, Windows Terminal, recent Konsole).
    Sixel,
    /// Unicode half blocks with 24-bit colors; works in any true-color terminal, over SSH and
    /// in tmux.
    Halfblocks,
    /// Never draw image pixels; images show as metadata lines.
    Off,
}

impl TuiImageProtocol {
    /// Config spelling (`auto`, `kitty`, …).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Kitty => "kitty",
            Self::Iterm2 => "iterm2",
            Self::Sixel => "sixel",
            Self::Halfblocks => "halfblocks",
            Self::Off => "off",
        }
    }
}

pub(super) const fn default_true_tui() -> bool {
    true
}

impl Default for TuiUserConfig {
    fn default() -> Self {
        Self {
            intro: true,
            animations: true,
            inline_images: true,
            image_protocol: TuiImageProtocol::Auto,
        }
    }
}

/// Current `config.toml` format version (`config_version`). Bump it when a key is renamed
/// or its meaning changes; keep a serde alias for the old name.
pub const CONFIG_VERSION: u32 = 1;

pub(super) const fn default_config_version() -> u32 {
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
    /// Deprecated and ignored: jobs are never skipped because of engine usage. Still
    /// accepted so existing files validate; `hespa config validate` warns about it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_throttle_pct: Option<f64>,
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
    /// Data retention and the daily database maintenance (`[retention]`).
    #[serde(default, skip_serializing_if = "RetentionConfig::is_default")]
    pub retention: RetentionConfig,
    /// Daemon log format and rotation (`[log]`).
    #[serde(default, skip_serializing_if = "LogConfig::is_default")]
    pub log: LogConfig,
    /// `@bot@host` requests to peer daemons (`[hub]`).
    #[serde(default, skip_serializing_if = "HubConfig::is_default")]
    pub hub: HubConfig,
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

pub(super) const fn default_speak_max_chars() -> usize {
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

pub(super) fn default_voice_language() -> String {
    "auto".to_owned()
}

pub(super) const fn default_voice_timeout_secs() -> u64 {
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
    /// Antigravity CLI settings (`[engine.antigravity]`).
    #[serde(default, skip_serializing_if = "AntigravityEngineSettings::is_default")]
    pub antigravity: AntigravityEngineSettings,
}

impl Default for EngineSettings {
    fn default() -> Self {
        Self {
            env_passthrough: Vec::new(),
            codex: CodexEngineSettings::default(),
            native_acp: true,
            antigravity: AntigravityEngineSettings::default(),
        }
    }
}

/// `[engine.antigravity]` section of `config.toml`.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct AntigravityEngineSettings {
    /// Default for bots without their own setting: run `agy acp` with a Hespa-owned
    /// profile per bot (`--gemini-dir <data_dir>/engines/antigravity/<bot_id>`), so the
    /// bot does not load the global skills, commands and MCP servers of your own
    /// Antigravity profile. Requires `native_acp`. Sign-in is shared either way.
    #[serde(default)]
    pub isolated_profile: bool,
}

impl AntigravityEngineSettings {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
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

pub(super) fn default_theme_name() -> String {
    "neutral".to_owned()
}

pub(super) fn default_bind_addr() -> String {
    "127.0.0.1:7420".to_owned()
}

pub(super) fn default_claude_bin() -> String {
    "claude".to_owned()
}

pub(super) fn default_codex_bin() -> String {
    "codex".to_owned()
}

pub(super) fn default_gemini_bin() -> String {
    "gemini".to_owned()
}

pub(super) fn default_agy_bin() -> String {
    "agy".to_owned()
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
            quota_throttle_pct: None,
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
            retention: RetentionConfig::default(),
            log: LogConfig::default(),
            hub: HubConfig::default(),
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
