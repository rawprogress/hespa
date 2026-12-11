//! Hub: one Hespa daemon as the front door for bots on several hosts.
//!
//! - `@bot@host` messages from channels, the TUI, the Web PWA or the CLI are submitted
//!   to the peer daemon `host` ([`crate::ClientFrame::HubSend`]). The peer runs the turn
//!   on `bot`'s Main session and keeps the reply under the request's correlation id;
//!   the hub polls for it ([`crate::ClientFrame::HubPoll`]) and routes it back to where
//!   the message came from (a channel chat, or the Inbox).
//! - Peers authenticate with **peer tokens** (`hpt1.…`) instead of the daemon's own
//!   auth token. A peer token carries [`PeerScope`]s and is never able to run shell
//!   commands, answer permission prompts or questions, or change configuration.
//! - Channel bridges claim their bot token by fingerprint so only one host runs a
//!   given bot token (Telegram answers concurrent long polls with `409 Conflict`).

use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{ChannelKind, DeliveryTarget, PostfachItem};

/// Default for [`HubConfig::offline_timeout_secs`].
pub const DEFAULT_HUB_OFFLINE_TIMEOUT_SECS: u64 = 30;

/// `[hub]` section of `config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct HubConfig {
    /// Seconds a peer may stay unreachable while it holds an open `@bot@host` request;
    /// after that the request fails ("peer offline") and the failure goes back to where
    /// the message came from. `0` keeps open requests waiting for the peer indefinitely.
    #[serde(default = "default_hub_offline_timeout_secs")]
    pub offline_timeout_secs: u64,
}

impl Default for HubConfig {
    fn default() -> Self {
        Self {
            offline_timeout_secs: DEFAULT_HUB_OFFLINE_TIMEOUT_SECS,
        }
    }
}

impl HubConfig {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

const fn default_hub_offline_timeout_secs() -> u64 {
    DEFAULT_HUB_OFFLINE_TIMEOUT_SECS
}

/// What a peer token may do. Shell commands, permission and question answers,
/// configuration and bot management are never grantable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts", optional_fields = nullable)
)]
#[serde(rename_all = "snake_case")]
pub enum PeerScope {
    /// List bots and sessions, follow session streams, read Needs-You, the Inbox and
    /// bridge claims.
    Read,
    /// Submit `@bot@host` messages to Main sessions and poll their replies.
    Message,
}

impl PeerScope {
    pub const ALL: [Self; 2] = [Self::Read, Self::Message];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Message => "message",
        }
    }

    /// Parses `"read,message"` (comma or whitespace separated, duplicates dropped).
    pub fn parse_list(raw: &str) -> Result<Vec<Self>, String> {
        let mut out: Vec<Self> = Vec::new();
        for part in raw
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|s| !s.is_empty())
        {
            let scope = part.parse::<Self>()?;
            if !out.contains(&scope) {
                out.push(scope);
            }
        }
        if out.is_empty() {
            return Err("at least one scope is required (read, message)".to_owned());
        }
        out.sort();
        Ok(out)
    }

    /// Renders scopes as `"read, message"`.
    pub fn join(scopes: &[Self]) -> String {
        scopes
            .iter()
            .map(|s| s.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

impl fmt::Display for PeerScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for PeerScope {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "read" => Ok(Self::Read),
            "message" | "messages" | "send" => Ok(Self::Message),
            other => Err(format!(
                "unknown peer scope `{other}` (use read, message; shell and permission \
                 answers are never grantable)"
            )),
        }
    }
}

/// A peer token as listed (the secret is shown once, on creation).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts", optional_fields = nullable)
)]
pub struct PeerTokenInfo {
    /// Short public id used to revoke the token.
    pub id: String,
    /// Who the token is for, usually the peer's host name.
    pub name: String,
    pub scopes: Vec<PeerScope>,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub last_used_at: Option<DateTime<Utc>>,
}

/// An `@bot@host` address.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HubTarget {
    pub bot: String,
    pub host: String,
}

impl HubTarget {
    /// Splits `bot@host` (a leading `@` is allowed). `None` for plain bot names and
    /// malformed addresses.
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        let trimmed = trimmed.strip_prefix('@').unwrap_or(trimmed);
        let (bot, host) = trimmed.split_once('@')?;
        let bot = bot.trim();
        let host = host.trim().trim_end_matches([':', ',']);
        let valid_host = !host.is_empty()
            && host.len() <= 128
            && host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
        let valid_bot = !bot.is_empty() && bot.len() <= 128 && !bot.contains(char::is_whitespace);
        (valid_host && valid_bot).then(|| Self {
            bot: bot.to_owned(),
            host: host.to_owned(),
        })
    }
}

impl fmt::Display for HubTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{}", self.bot, self.host)
    }
}

/// Lifecycle of an `@bot@host` request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts", optional_fields = nullable)
)]
#[serde(rename_all = "snake_case")]
pub enum HubRequestStatus {
    /// Accepted by the peer, waiting in the bot's queue.
    #[default]
    Queued,
    /// The peer's bot is working on it.
    Running,
    /// The reply arrived.
    Done,
    /// The peer rejected it, the turn failed, or the peer lost it.
    Failed,
}

impl HubRequestStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw {
            "running" => Self::Running,
            "done" => Self::Done,
            "failed" => Self::Failed,
            _ => Self::Queued,
        }
    }

    /// Whether the request is finished (no more polling).
    pub const fn is_final(self) -> bool {
        matches!(self, Self::Done | Self::Failed)
    }
}

/// An `@bot@host` request sent from this daemon (the hub side).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts", optional_fields = nullable)
)]
pub struct HubRequest {
    pub correlation_id: Uuid,
    pub host: String,
    pub bot: String,
    pub text: String,
    /// Where the reply goes; `None` = the Inbox.
    #[serde(default)]
    pub origin: Option<DeliveryTarget>,
    #[serde(default)]
    pub status: HubRequestStatus,
    #[serde(default)]
    pub reply: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    /// The reply (or failure) was handed to `origin`.
    #[serde(default)]
    pub delivered: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl HubRequest {
    pub fn target(&self) -> String {
        format!("{}@{}", self.bot, self.host)
    }

    /// `"telegram:123"`, `"inbox"`, …
    pub fn origin_label(&self) -> String {
        self.origin
            .as_ref()
            .map_or_else(|| "inbox".to_owned(), ToString::to_string)
    }
}

/// A message one daemon submits to a peer (`hub_submit`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts", optional_fields = nullable)
)]
pub struct HubSubmission {
    pub correlation_id: Uuid,
    pub bot: String,
    pub text: String,
    /// Host name of the submitting daemon (shown in the peer's transcript).
    pub from_host: String,
}

/// State of a submitted message on the peer that runs it (`hub_poll` reply).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts", optional_fields = nullable)
)]
pub struct HubReply {
    pub correlation_id: Uuid,
    pub status: HubRequestStatus,
    #[serde(default)]
    pub reply: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    pub updated_at: DateTime<Utc>,
}

/// Whether this host runs a channel bridge or leaves it to a peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts", optional_fields = nullable)
)]
#[serde(rename_all = "snake_case")]
pub enum BridgeState {
    /// This host runs the bridge.
    #[default]
    Running,
    /// A peer already runs the same bot token; this host waits and takes over when
    /// that peer goes away.
    Standby,
}

/// A channel bridge's claim on its bot token. `fingerprint` is a truncated SHA-256 of
/// the token; the token itself never leaves the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts", optional_fields = nullable)
)]
pub struct BridgeClaim {
    pub channel: ChannelKind,
    pub fingerprint: String,
    /// Host that reported the claim.
    pub host: String,
    #[serde(default)]
    pub state: BridgeState,
    /// For `standby`: the peer that runs the bridge.
    #[serde(default)]
    pub owner: Option<String>,
    pub since: DateTime<Utc>,
}

/// One registered peer as seen from the hub.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts", optional_fields = nullable)
)]
pub struct HubHostStatus {
    pub name: String,
    pub connected: bool,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub bots: Vec<String>,
    #[serde(default)]
    pub inbox_unread: usize,
}

/// An unread Inbox item that lives on a peer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts", optional_fields = nullable)
)]
pub struct HubInboxItem {
    pub host: String,
    pub item: PostfachItem,
}

/// Everything the hub view shows (`hub_overview` reply).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts", optional_fields = nullable)
)]
pub struct HubOverview {
    pub host_name: String,
    #[serde(default)]
    pub hosts: Vec<HubHostStatus>,
    /// Recent `@bot@host` requests from this hub, newest first.
    #[serde(default)]
    pub requests: Vec<HubRequest>,
    /// Unread Inbox items of every reachable peer, newest first.
    #[serde(default)]
    pub inbox: Vec<HubInboxItem>,
    /// Bridge claims of this host and every reachable peer.
    #[serde(default)]
    pub bridges: Vec<BridgeClaim>,
    #[serde(default)]
    pub tokens: Vec<PeerTokenInfo>,
}

impl HubOverview {
    /// Requests still waiting for a reply.
    pub fn open_requests(&self) -> usize {
        self.requests
            .iter()
            .filter(|r| !r.status.is_final())
            .count()
    }

    /// Bot tokens claimed as running by more than one host (should not happen; the
    /// later host yields within a minute).
    pub fn bridge_conflicts(&self) -> Vec<&BridgeClaim> {
        self.bridges
            .iter()
            .filter(|c| {
                c.state == BridgeState::Running
                    && self.bridges.iter().any(|o| {
                        o.state == BridgeState::Running
                            && o.fingerprint == c.fingerprint
                            && o.host != c.host
                    })
            })
            .collect()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn hub_targets_need_a_bot_and_a_host() {
        assert_eq!(
            HubTarget::parse("@coder@mini"),
            Some(HubTarget {
                bot: "coder".to_owned(),
                host: "mini".to_owned()
            })
        );
        assert_eq!(
            HubTarget::parse("coder@build-01.tailnet:").map(|t| t.to_string()),
            Some("coder@build-01.tailnet".to_owned())
        );
        for raw in [
            "coder",
            "@coder",
            "coder@",
            "@mini",
            "a b@mini",
            "coder@mi ni",
            "",
        ] {
            assert_eq!(HubTarget::parse(raw), None, "{raw}");
        }
    }

    #[test]
    fn peer_scopes_parse_and_never_grant_shell() {
        assert_eq!(
            PeerScope::parse_list("message, read read").unwrap(),
            vec![PeerScope::Read, PeerScope::Message]
        );
        assert!(PeerScope::parse_list("").is_err());
        let err = PeerScope::parse_list("read,shell").unwrap_err();
        assert!(err.contains("never grantable"), "{err}");
        assert_eq!(
            serde_json::to_string(&PeerScope::Message).unwrap(),
            "\"message\""
        );
    }

    #[test]
    fn overview_counts_open_requests_and_bridge_conflicts() {
        let now = Utc::now();
        let claim = |host: &str, state| BridgeClaim {
            channel: ChannelKind::Telegram,
            fingerprint: "abcd".to_owned(),
            host: host.to_owned(),
            state,
            owner: None,
            since: now,
        };
        let request = |status| HubRequest {
            correlation_id: Uuid::new_v4(),
            host: "mini".to_owned(),
            bot: "coder".to_owned(),
            text: "hi".to_owned(),
            origin: None,
            status,
            reply: None,
            error: None,
            delivered: false,
            created_at: now,
            updated_at: now,
        };
        let mut overview = HubOverview {
            requests: vec![
                request(HubRequestStatus::Queued),
                request(HubRequestStatus::Running),
                request(HubRequestStatus::Done),
            ],
            bridges: vec![
                claim("a", BridgeState::Running),
                claim("b", BridgeState::Standby),
            ],
            ..HubOverview::default()
        };
        assert_eq!(overview.open_requests(), 2);
        assert!(overview.bridge_conflicts().is_empty());
        overview.bridges[1].state = BridgeState::Running;
        assert_eq!(overview.bridge_conflicts().len(), 2);
        assert_eq!(overview.requests[0].origin_label(), "inbox");
    }
}
