//! Remote access contract shared by the daemon, TUI, Web PWA, and CLI: Web PWA device
//! sessions (cookie login), one-time QR pairing codes, and phone notification settings
//! (Web Push, `ntfy` actions, quiet hours).

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Default number of days a Web PWA device session stays valid without being used.
pub const DEFAULT_WEB_SESSION_DAYS: u32 = 30;

/// Default lifetime of a one-time pairing code, in seconds.
pub const DEFAULT_PAIRING_TTL_SECS: u64 = 300;

/// Longest lifetime a pairing code may be requested with, in seconds.
pub const MAX_PAIRING_TTL_SECS: u64 = 900;

/// Host name that `--demo` / `--replay` daemons and the TUI demo report instead of the
/// machine's real one (Web header, `hello`, Hub view, MCP), so screenshots of the demo
/// never show it.
pub const DEMO_HOST_NAME: &str = "macbook-pro";

/// Default minimum turn duration (seconds) before "turn finished" is pushed to phones.
pub const DEFAULT_LONG_TURN_SECS: u64 = 120;

/// `[remote]` section of `config.toml`: how phones and other browsers reach the daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct RemoteConfig {
    /// Base URL other devices use to reach the daemon, e.g.
    /// `https://workstation.tailnet-name.ts.net` behind `tailscale serve`. Used for pairing
    /// QR codes and notification links/actions. When unset the daemon picks the best
    /// reachable URL itself (Tailscale MagicDNS name, then LAN address, then loopback).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_url: Option<String>,
    /// Days a Web PWA device session stays valid without being used (sliding expiry).
    #[serde(
        default = "default_web_session_days",
        skip_serializing_if = "is_default_web_session_days"
    )]
    pub session_days: u32,
}

impl Default for RemoteConfig {
    fn default() -> Self {
        Self {
            public_url: None,
            session_days: DEFAULT_WEB_SESSION_DAYS,
        }
    }
}

impl RemoteConfig {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

const fn default_web_session_days() -> u32 {
    DEFAULT_WEB_SESSION_DAYS
}

#[allow(clippy::trivially_copy_pass_by_ref)]
const fn is_default_web_session_days(days: &u32) -> bool {
    *days == DEFAULT_WEB_SESSION_DAYS
}

/// How a Web PWA device session was created.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum WebSessionOrigin {
    /// Opened with `?token=<daemon auth token>`.
    #[default]
    Token,
    /// Exchanged a one-time pairing code (`hespa pair`, TUI or Web QR).
    Pairing,
}

impl WebSessionOrigin {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Token => "token",
            Self::Pairing => "pairing",
        }
    }
}

/// One signed-in browser (phone, tablet, other computer) as listed in device settings.
/// Never carries the session secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct WebSessionInfo {
    /// Short public id used to revoke the session (`hespa auth revoke <id>`).
    pub id: String,
    /// Human-readable device label derived from the browser's user agent.
    pub label: String,
    #[serde(default)]
    pub origin: WebSessionOrigin,
    pub created_at: DateTime<Utc>,
    pub last_seen_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    /// Web Push subscriptions registered by this browser.
    #[serde(default)]
    pub push_subscriptions: u32,
}

/// Where the URL inside a pairing QR code comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum ReachableUrlSource {
    /// `[remote] public_url` from `config.toml`.
    Configured,
    /// Tailscale MagicDNS name or Tailscale IP (detected via `tailscale` on `PATH`).
    Tailscale,
    /// The machine's LAN address.
    Lan,
    /// The address the daemon is bound to.
    Bind,
    /// Loopback only: other devices cannot reach this URL.
    #[default]
    Loopback,
}

impl ReachableUrlSource {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Configured => "configured public_url",
            Self::Tailscale => "Tailscale",
            Self::Lan => "LAN",
            Self::Bind => "bind address",
            Self::Loopback => "loopback only",
        }
    }
}

/// A freshly created one-time pairing code with the URL and QR code to scan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct PairingInfo {
    /// One-time code (8 characters, shown grouped as `XXXX-XXXX`).
    pub code: String,
    /// Full pairing URL encoded in the QR code (`<base_url>/?pair=<code>`).
    pub url: String,
    /// Base URL the phone will use afterwards.
    pub base_url: String,
    #[serde(default)]
    pub source: ReachableUrlSource,
    pub expires_at: DateTime<Utc>,
    /// QR code modules for `url`, one string per row, `'1'` = dark module. Includes no
    /// quiet zone; renderers add their own margin.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub qr: Vec<String>,
    /// Problems that may keep the phone from reaching `base_url`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

impl PairingInfo {
    /// Code grouped for display (`ABCD-EFGH`).
    pub fn display_code(&self) -> String {
        format_pairing_code(&self.code)
    }
}

/// Groups a pairing code for display (`ABCDEFGH` → `ABCD-EFGH`).
pub fn format_pairing_code(code: &str) -> String {
    let chars: Vec<char> = code.chars().collect();
    if chars.len() == 8 {
        let (a, b) = chars.split_at(4);
        format!(
            "{}-{}",
            a.iter().collect::<String>(),
            b.iter().collect::<String>()
        )
    } else {
        code.to_owned()
    }
}

/// Phone notification state shown next to the device list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct RemoteNotifyStatus {
    /// Web Push is enabled and the daemon's VAPID key is ready.
    #[serde(default)]
    pub web_push: bool,
    /// Registered Web Push subscriptions across all devices.
    #[serde(default)]
    pub push_subscriptions: u32,
    /// `ntfy` is configured.
    #[serde(default)]
    pub ntfy: bool,
    /// Configured quiet hours (`"22:00-07:00"`), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet_hours: Option<String>,
    /// Quiet hours are active right now.
    #[serde(default)]
    pub quiet_now: bool,
    /// Base URL used for notification links and actions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// Time zone the quiet hours are evaluated in (`None` = daemon local time).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    /// Hold or silently deliver during quiet hours.
    #[serde(default)]
    pub quiet_hours_mode: QuietHoursMode,
    /// `urgent` notifications get through quiet hours.
    #[serde(default)]
    pub urgent_bypasses_quiet_hours: bool,
    /// Kinds that get through quiet hours.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quiet_hours_bypass: Vec<NotifyKind>,
    /// Notifications held for the end-of-quiet-hours summary.
    #[serde(default)]
    pub held: u32,
    /// Effective priority per kind.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub priorities: NotifyPriorityMap,
    #[serde(default)]
    pub escalation: EscalationConfig,
    /// Needs-You items currently being escalated.
    #[serde(default)]
    pub escalating: u32,
}

/// Category of a notification; drives priority, quiet-hours bypass and actions.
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
    Default,
    schemars::JsonSchema,
)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum NotifyKind {
    /// A tool permission prompt (Allow / Deny actions).
    Permission,
    /// An `AskUserQuestion` prompt.
    Question,
    /// A plan waiting for review.
    Plan,
    /// A long turn finished.
    TurnFinished,
    /// A failed turn or an undeliverable channel message.
    Failure,
    /// A new Inbox entry.
    #[default]
    Inbox,
    /// Self-update notices.
    Update,
}

impl NotifyKind {
    pub const ALL: [Self; 7] = [
        Self::Permission,
        Self::Question,
        Self::Plan,
        Self::TurnFinished,
        Self::Failure,
        Self::Inbox,
        Self::Update,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Permission => "permission",
            Self::Question => "question",
            Self::Plan => "plan",
            Self::TurnFinished => "turn_finished",
            Self::Failure => "failure",
            Self::Inbox => "inbox",
            Self::Update => "update",
        }
    }

    /// Priority used when `[notifications.priority]` does not override it.
    pub const fn default_priority(self) -> NotifyPriority {
        match self {
            Self::Permission | Self::Question | Self::Plan | Self::Failure => NotifyPriority::High,
            Self::TurnFinished | Self::Inbox => NotifyPriority::Default,
            Self::Update => NotifyPriority::Low,
        }
    }
}

/// Notification priority (maps to ntfy priorities 1–5 and Web Push `Urgency`).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, Default,
)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum NotifyPriority {
    Min,
    Low,
    // `normal` in configs and the CLI.
    #[default]
    #[serde(alias = "normal")]
    Default,
    High,
    Urgent,
}

// Hand-written so the `normal` alias is accepted by editors and `hespa config validate`.
impl schemars::JsonSchema for NotifyPriority {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "NotifyPriority".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "description": "Notification priority (ntfy 1–5, Web Push urgency); `normal` = `default`.",
            "type": "string",
            "enum": ["min", "low", "normal", "default", "high", "urgent"]
        })
    }
}

impl NotifyPriority {
    pub const ALL: [Self; 5] = [
        Self::Min,
        Self::Low,
        Self::Default,
        Self::High,
        Self::Urgent,
    ];

    /// Wire / config name (`default` is shown as `normal`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Min => "min",
            Self::Low => "low",
            Self::Default => "normal",
            Self::High => "high",
            Self::Urgent => "urgent",
        }
    }

    /// Parses `min|low|normal|default|high|urgent` (case-insensitive).
    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "min" => Some(Self::Min),
            "low" => Some(Self::Low),
            "normal" | "default" => Some(Self::Default),
            "high" => Some(Self::High),
            "urgent" => Some(Self::Urgent),
            _ => None,
        }
    }

    /// Short prefix for chat channels (empty for normal and below).
    pub const fn channel_badge(self) -> &'static str {
        match self {
            Self::Urgent => "🚨 Urgent",
            Self::High => "❗ High",
            Self::Min | Self::Low | Self::Default => "",
        }
    }

    /// ntfy `Priority` header value (1 = min … 5 = urgent).
    pub const fn ntfy_level(self) -> u8 {
        match self {
            Self::Min => 1,
            Self::Low => 2,
            Self::Default => 3,
            Self::High => 4,
            Self::Urgent => 5,
        }
    }

    /// Web Push `Urgency` header value (RFC 8030).
    pub const fn web_push_urgency(self) -> &'static str {
        match self {
            Self::Min => "very-low",
            Self::Low => "low",
            Self::Default => "normal",
            Self::High | Self::Urgent => "high",
        }
    }
}

/// Default quiet-hours bypass list: only permission prompts get through.
pub fn default_quiet_hours_bypass() -> Vec<NotifyKind> {
    vec![NotifyKind::Permission]
}

/// What happens to notifications during quiet hours.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, schemars::JsonSchema,
)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum QuietHoursMode {
    /// Hold them and deliver one summary when quiet hours end (default).
    #[default]
    Hold,
    /// Deliver them right away without sound (lowest priority, no desktop banner).
    Silent,
}

impl QuietHoursMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hold => "hold",
            Self::Silent => "silent",
        }
    }

    pub const fn is_default(&self) -> bool {
        matches!(self, Self::Hold)
    }
}

/// Re-sending of unanswered high-urgency Needs-You items (`[notifications.escalation]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct EscalationConfig {
    /// Re-send unanswered high-urgency items (default `true`).
    #[serde(default = "escalation_enabled_default")]
    pub enabled: bool,
    /// Minutes between the first alert and each reminder (default 15, minimum 1).
    #[serde(default = "escalation_after_default")]
    pub after_mins: u32,
    /// Reminders per item (default 2; the last one is sent as `urgent`).
    #[serde(default = "escalation_retries_default")]
    pub max_retries: u32,
}

const fn escalation_enabled_default() -> bool {
    true
}
const fn escalation_after_default() -> u32 {
    15
}
const fn escalation_retries_default() -> u32 {
    2
}

impl Default for EscalationConfig {
    fn default() -> Self {
        Self {
            enabled: escalation_enabled_default(),
            after_mins: escalation_after_default(),
            max_retries: escalation_retries_default(),
        }
    }
}

impl EscalationConfig {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }
}

/// Per-kind priority overrides (`[notifications.priority]`).
pub type NotifyPriorityMap = BTreeMap<NotifyKind, NotifyPriority>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairing_code_display_groups_in_fours() {
        assert_eq!(format_pairing_code("ABCDEFGH"), "ABCD-EFGH");
        assert_eq!(format_pairing_code("ABC"), "ABC");
    }

    #[test]
    fn notify_kind_and_priority_serde_names() {
        let kinds: Vec<String> = NotifyKind::ALL
            .iter()
            .map(|k| serde_json::to_value(k).map(|v| v.as_str().unwrap_or("").to_owned()))
            .collect::<Result<_, _>>()
            .unwrap_or_default();
        let expected: Vec<String> = NotifyKind::ALL
            .iter()
            .map(|k| k.as_str().to_owned())
            .collect();
        assert_eq!(kinds, expected);
        assert_eq!(NotifyPriority::Urgent.ntfy_level(), 5);
        assert_eq!(NotifyPriority::Min.web_push_urgency(), "very-low");
        assert_eq!(
            NotifyKind::Permission.default_priority(),
            NotifyPriority::High
        );
    }
}
