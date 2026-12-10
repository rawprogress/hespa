//! Configuration and live status of the Matrix, Signal and Email channel bridges, plus the
//! channel status view shared by every bridge (TUI, Web PWA, CLI, `hespa doctor`).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::{ChannelKind, default_true};

/// Client capability: understands `channel_statuses` server frames (channel status view).
pub const FEATURE_CHANNEL_STATUS: &str = "channel_status";

/// Matrix bridge (`[matrix]`): plain Client-Server API over HTTPS (`/sync` long-poll).
///
/// End-to-end encrypted rooms are not supported: the bridge only reads and sends unencrypted
/// events. Works with mautrix bridges (WhatsApp, Signal, …) through unencrypted portal rooms.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct MatrixConfig {
    /// Homeserver base URL, e.g. `https://matrix.example.org`. Plain `http://` is only
    /// accepted for loopback hosts (`localhost`, `127.0.0.0/8`, `::1`).
    pub homeserver_url: String,
    /// Bot account MXID (`@hespa:example.org`). Required for password login; with an access
    /// token it is read from `/account/whoami` when omitted.
    #[serde(default)]
    pub user_id: Option<String>,
    /// Environment variable (or `secret:<ref>`) holding an access token. Preferred.
    #[serde(default)]
    pub access_token_env: Option<String>,
    /// Environment variable (or `secret:<ref>`) holding the account password, used for
    /// `m.login.password` when no access token is configured.
    #[serde(default)]
    pub password_env: Option<String>,
    /// Device display name used for password login.
    #[serde(default = "default_matrix_device_name")]
    pub device_name: String,
    /// Strict allowlist of room IDs (`!abc:example.org`) the bridge acts in.
    #[serde(default)]
    pub allowed_room_ids: Vec<String>,
    /// Optional allowlist of sender MXIDs allowed to act in allowed shared rooms. Empty keeps
    /// room-level authorization. Direct-message rooms are authorized by `allowed_room_ids`.
    #[serde(default)]
    pub allowed_user_ids: Vec<String>,
    /// Default bot name when no `@bot` prefix is given.
    pub default_bot: String,
    /// Push Inbox items to direct-message rooms (or rooms routed with `inbox = true`).
    #[serde(default = "default_true")]
    pub push_postfach: bool,
    /// Join rooms the bot is invited to when the room is allowlisted (or the inviter is in
    /// `allowed_user_ids`); other invites are left pending.
    #[serde(default = "default_true")]
    pub auto_join: bool,
}

fn default_matrix_device_name() -> String {
    "Hespa".to_owned()
}

/// Signal bridge (`[signal]`) through `signal-cli` in JSON-RPC mode.
///
/// By default the bridge starts `signal-cli -a <account> jsonRpc` from `PATH` (or `cli_path`);
/// with `http_url` it talks to an already running `signal-cli daemon --http` instead.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct SignalConfig {
    /// The registered Signal account (E.164 number, e.g. `+4915112345678`).
    pub account: String,
    /// `signal-cli` executable; default: `signal-cli` found on `PATH`.
    #[serde(default)]
    pub cli_path: Option<String>,
    /// Base URL of a running `signal-cli daemon --http` (e.g. `http://127.0.0.1:8080`).
    #[serde(default)]
    pub http_url: Option<String>,
    /// Strict allowlist of chats: sender numbers / ACI UUIDs for direct messages and
    /// `group.<base64 group id>` for groups.
    #[serde(default)]
    pub allowed_chat_ids: Vec<String>,
    /// Optional allowlist of sender numbers / UUIDs allowed to act in allowed groups. Empty
    /// keeps chat-level authorization. Direct messages are authorized by `allowed_chat_ids`.
    #[serde(default)]
    pub allowed_user_ids: Vec<String>,
    /// Default bot name when no `@bot` prefix is given.
    pub default_bot: String,
    /// Push Inbox items to direct chats (or chats routed with `inbox = true`).
    #[serde(default = "default_true")]
    pub push_postfach: bool,
}

/// Transport security of an IMAP or SMTP connection.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, schemars::JsonSchema,
)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum MailSecurity {
    /// Implicit TLS (IMAPS 993, SMTPS 465).
    #[default]
    Tls,
    /// Plain connection upgraded with `STARTTLS` (IMAP 143, SMTP submission 587).
    Starttls,
    /// No encryption. Only accepted for loopback hosts (local relays, test servers).
    None,
}

impl MailSecurity {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tls => "tls",
            Self::Starttls => "starttls",
            Self::None => "none",
        }
    }
}

/// Email bridge (`[email]`): IMAP IDLE inbound, SMTP replies with threading headers.
///
/// Mail content is external input: every email lands in its own tainted thread (never in a
/// bot's Main session), whatever the sender.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct EmailConfig {
    pub imap_host: String,
    #[serde(default = "default_imap_port")]
    pub imap_port: u16,
    #[serde(default)]
    pub imap_security: MailSecurity,
    pub smtp_host: String,
    #[serde(default = "default_smtp_port")]
    pub smtp_port: u16,
    #[serde(default)]
    pub smtp_security: MailSecurity,
    /// Login name for IMAP and SMTP.
    pub username: String,
    /// Environment variable (or `secret:<ref>`) holding the password / app password.
    pub password_env: String,
    /// Address replies are sent from (default: `username`).
    #[serde(default)]
    pub from_address: Option<String>,
    /// Display name in the `From` header.
    #[serde(default = "default_from_name")]
    pub from_name: String,
    /// Mailbox watched with IDLE.
    #[serde(default = "default_mailbox")]
    pub mailbox: String,
    /// Strict allowlist of sender addresses (`alice@example.org`) or whole domains
    /// (`@example.org`). Mail from anyone else is left unread and ignored.
    #[serde(default)]
    pub allowed_senders: Vec<String>,
    /// Default bot name when the subject or body has no `@bot` prefix.
    pub default_bot: String,
    /// Push Inbox items by mail to addresses routed with `inbox = true` (never to every
    /// allowed sender).
    #[serde(default)]
    pub push_postfach: bool,
    /// Polling interval when the server does not support IDLE.
    #[serde(default = "default_poll_secs")]
    pub poll_interval_secs: u64,
    /// The `authserv-id` your receiving mail server writes into `Authentication-Results`
    /// (e.g. `mx.example.org`). Only those headers are evaluated; any others in a mail
    /// could have been added by the sender. Required while `require_authentication` is on.
    #[serde(default)]
    pub trusted_authserv_id: Option<String>,
    /// Accept mail only when the receiving server verified the sender (`dmarc=pass`, or a
    /// `dkim=pass` aligned with the `From` domain). Default `true`; turning it off makes
    /// the allowlist a plain `From` filter.
    #[serde(default = "crate::default_true")]
    pub require_authentication: bool,
    /// Let email threads keep the bot's permission mode (default `false`: threads holding
    /// mail never run with `bypassPermissions` / `acceptEdits`, so the bot asks first).
    #[serde(default)]
    pub trust_tools: bool,
}

const fn default_imap_port() -> u16 {
    993
}

const fn default_smtp_port() -> u16 {
    465
}

fn default_from_name() -> String {
    "Hespa".to_owned()
}

fn default_mailbox() -> String {
    "INBOX".to_owned()
}

const fn default_poll_secs() -> u64 {
    60
}

impl EmailConfig {
    /// The configured `trusted_authserv_id`, trimmed; `None` when unset or blank.
    pub fn authserv_id(&self) -> Option<&str> {
        self.trusted_authserv_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    /// The sender address of outgoing mail.
    pub fn from_address(&self) -> &str {
        self.from_address.as_deref().unwrap_or(&self.username)
    }

    /// `true` when `address` matches an `allowed_senders` entry (exact address or
    /// `@domain`), case-insensitively.
    pub fn sender_allowed(&self, address: &str) -> bool {
        let address = address.trim().to_ascii_lowercase();
        let Some((_, domain)) = address.rsplit_once('@') else {
            return false;
        };
        self.allowed_senders.iter().any(|entry| {
            let entry = entry.trim().to_ascii_lowercase();
            match entry.strip_prefix('@') {
                Some(allowed_domain) => !allowed_domain.is_empty() && domain == allowed_domain,
                None => !entry.is_empty() && entry == address,
            }
        })
    }
}

/// Lifecycle state of one channel bridge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum ChannelState {
    /// No config section for this channel.
    #[default]
    NotConfigured,
    /// Configured; the bridge is starting or reconnecting.
    Starting,
    /// Connected to the platform and to the daemon.
    Connected,
    /// Running but impaired (e.g. platform unreachable, retrying).
    Degraded,
    /// Stopped with an error (missing credentials, missing `signal-cli`, auth failure, …).
    Failed,
}

impl ChannelState {
    pub const fn label(self) -> &'static str {
        match self {
            Self::NotConfigured => "not configured",
            Self::Starting => "starting",
            Self::Connected => "connected",
            Self::Degraded => "degraded",
            Self::Failed => "failed",
        }
    }
}

/// Live status of one channel bridge, as reported by the bridge and the daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct ChannelStatus {
    pub channel: ChannelKind,
    pub state: ChannelState,
    /// Platform account the bridge runs as (bot username, MXID, Signal number, address).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// Human-readable detail: last error, fallback in use, …
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Number of allowlisted chats / rooms / senders.
    #[serde(default)]
    pub allowed_chats: usize,
    /// Number of `[[routes]]` for this channel.
    #[serde(default)]
    pub routes: usize,
    /// Pending entries in the durable outbound retry queue.
    #[serde(default)]
    pub outbound_pending: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_inbound_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
}

impl ChannelStatus {
    pub fn new(channel: ChannelKind, state: ChannelState) -> Self {
        Self {
            channel,
            state,
            account: None,
            detail: None,
            allowed_chats: 0,
            routes: 0,
            outbound_pending: 0,
            last_inbound_at: None,
            updated_at: Utc::now(),
        }
    }
}

/// A bridge's self-reported status (`report_channel_status`). The daemon merges it with
/// what it knows from the config and the bridge's WebSocket connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct ChannelStatusReport {
    pub channel: ChannelKind,
    pub state: ChannelState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default)]
    pub outbound_pending: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_inbound_at: Option<DateTime<Utc>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn email(allowed: &[&str]) -> EmailConfig {
        EmailConfig {
            imap_host: "imap.example.org".to_owned(),
            imap_port: default_imap_port(),
            imap_security: MailSecurity::Tls,
            smtp_host: "smtp.example.org".to_owned(),
            smtp_port: default_smtp_port(),
            smtp_security: MailSecurity::Tls,
            username: "hespa@example.org".to_owned(),
            password_env: "HESPA_EMAIL_PASSWORD".to_owned(),
            from_address: None,
            from_name: default_from_name(),
            mailbox: default_mailbox(),
            allowed_senders: allowed.iter().map(|s| (*s).to_owned()).collect(),
            default_bot: "coder".to_owned(),
            push_postfach: false,
            poll_interval_secs: default_poll_secs(),
            trusted_authserv_id: None,
            require_authentication: true,
            trust_tools: false,
        }
    }

    #[test]
    fn email_sender_allowlist_matches_addresses_and_domains() {
        let cfg = email(&["Alice@Example.org", "@team.example"]);
        assert!(cfg.sender_allowed("alice@example.org"));
        assert!(cfg.sender_allowed("bob@team.example"));
        assert!(!cfg.sender_allowed("bob@example.org"));
        assert!(!cfg.sender_allowed("eve@evilteam.example"));
        assert!(!cfg.sender_allowed("not-an-address"));
        assert!(!email(&["@", ""]).sender_allowed("x@y.z"));
        assert_eq!(cfg.from_address(), "hespa@example.org");
    }

    #[test]
    fn channel_configs_parse_from_toml_with_defaults() {
        #[derive(Deserialize)]
        struct Doc {
            matrix: MatrixConfig,
            signal: SignalConfig,
            email: EmailConfig,
        }
        let doc: Doc = toml::from_str(
            r#"
            [matrix]
            homeserver_url = "https://matrix.example.org"
            access_token_env = "HESPA_MATRIX_TOKEN"
            allowed_room_ids = ["!abc:example.org"]
            default_bot = "coder"

            [signal]
            account = "+4915112345678"
            allowed_chat_ids = ["+4915187654321", "group.abc="]
            default_bot = "coder"

            [email]
            imap_host = "imap.example.org"
            smtp_host = "smtp.example.org"
            smtp_port = 587
            smtp_security = "starttls"
            username = "hespa@example.org"
            password_env = "HESPA_EMAIL_PASSWORD"
            allowed_senders = ["@example.org"]
            default_bot = "coder"
            "#,
        )
        .unwrap_or_else(|e| panic!("{e}"));
        assert!(doc.matrix.push_postfach && doc.matrix.auto_join);
        assert_eq!(doc.matrix.device_name, "Hespa");
        assert_eq!(doc.signal.cli_path, None);
        assert!(doc.signal.push_postfach);
        assert_eq!(doc.email.imap_port, 993);
        assert_eq!(doc.email.imap_security, MailSecurity::Tls);
        assert_eq!(doc.email.smtp_security, MailSecurity::Starttls);
        assert_eq!(doc.email.mailbox, "INBOX");
        assert!(!doc.email.push_postfach);
    }
}
