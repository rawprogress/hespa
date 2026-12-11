//! Assistant delivery: channel routes (`[[routes]]`), job delivery targets
//! (`deliver_to`), targeted channel messages and the `[jobs]` config section.

use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use uuid::Uuid;

use crate::ChannelKind;

/// Client capability: understands `channel_delivery` server frames (targeted job output
/// for one messaging channel). Channel bridges announce it; other clients never get them.
pub const FEATURE_CHANNEL_DELIVERY: &str = "channel_delivery";

/// Client capability: understands `turn_started` session events (which message started
/// each turn, with its origin). Channel bridges announce it to route replies per turn.
pub const FEATURE_TURN_STARTED: &str = "turn_started";

/// One `[[routes]]` entry: which bot (and optionally which session) answers a chat,
/// whether Inbox items are pushed there and whether the chat mirrors every reply.
///
/// ```toml
/// [[routes]]
/// channel = "telegram"
/// chat = "-1001234567890"
/// bot = "research"
/// session = "main"
/// inbox = true
/// mirror = false
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct ChannelRoute {
    pub channel: ChannelKind,
    /// Chat / channel id (Telegram chat id, Discord channel id, Slack channel id).
    /// TOML integers are accepted for Telegram ids.
    #[serde(deserialize_with = "string_or_int")]
    pub chat: String,
    /// Optional sender id: the route only applies to messages from this user.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "opt_string_or_int"
    )]
    pub user: Option<String>,
    /// Bot answering plain messages in this chat (an `@bot` prefix still wins).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot: Option<String>,
    /// Session the chat talks to: `main`, a thread title or a session id. Defaults to the
    /// chat's active thread, then the bot's Main session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// Push Inbox items to this chat. When any route of a channel sets it, Inbox pushes
    /// go only to those chats; otherwise they go to direct messages only.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub inbox: bool,
    /// Mirror every reply of the chat's session here, also for turns started from a local
    /// client (TUI, Web, CLI) or another chat. By default a reply goes only to where the
    /// message that started it came from.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mirror: bool,
    /// Group chats only: the bot reacts only to messages that mention it, reply to one of
    /// its messages or start with an `@bot` prefix (default `true`). `false` lets every
    /// (allowed) message in the chat reach the bot. Direct messages are never gated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub require_mention: Option<bool>,
}

impl ChannelRoute {
    fn matches_chat(&self, channel: ChannelKind, chat: &str) -> bool {
        self.channel == channel && self.chat.trim() == chat.trim()
    }

    /// Whether the route changes who answers (bot or session pin).
    pub fn routes_messages(&self) -> bool {
        self.bot.as_deref().is_some_and(|b| !b.trim().is_empty())
            || self
                .session
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
    }
}

/// The route deciding who answers a message from `user` in `chat`: a user-specific route
/// wins over a chat-wide one. Routes that only set `inbox` are ignored here.
pub fn resolve_route<'a>(
    routes: &'a [ChannelRoute],
    channel: ChannelKind,
    chat: &str,
    user: Option<&str>,
) -> Option<&'a ChannelRoute> {
    let candidates = || {
        routes
            .iter()
            .filter(move |r| r.matches_chat(channel, chat) && r.routes_messages())
    };
    let user_specific = user
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .and_then(|u| candidates().find(|r| r.user.as_deref().map(str::trim) == Some(u)));
    user_specific.or_else(|| candidates().find(|r| r.user.is_none()))
}

/// Chats of `channel` that explicitly opted into Inbox pushes (`inbox = true`), deduplicated
/// in config order.
pub fn inbox_route_chats(routes: &[ChannelRoute], channel: ChannelKind) -> Vec<String> {
    let mut chats: Vec<String> = Vec::new();
    for route in routes.iter().filter(|r| r.channel == channel && r.inbox) {
        let chat = route.chat.trim().to_owned();
        if !chat.is_empty() && !chats.contains(&chat) {
            chats.push(chat);
        }
    }
    chats
}

/// Whether a route opts `chat` of `channel` into mirroring every reply (`mirror = true`).
pub fn route_mirrors(routes: &[ChannelRoute], channel: ChannelKind, chat: &str) -> bool {
    routes
        .iter()
        .any(|r| r.mirror && r.matches_chat(channel, chat))
}

/// Whether a group-chat message from `user` in `chat` must mention the bot to reach it
/// (`require_mention`; a user-specific route wins over a chat-wide one). Defaults to `true`.
pub fn mention_required(
    routes: &[ChannelRoute],
    channel: ChannelKind,
    chat: &str,
    user: Option<&str>,
) -> bool {
    let candidates = || {
        routes
            .iter()
            .filter(move |r| r.matches_chat(channel, chat) && r.require_mention.is_some())
    };
    let user_specific = user
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .and_then(|u| candidates().find(|r| r.user.as_deref().map(str::trim) == Some(u)));
    user_specific
        .or_else(|| candidates().find(|r| r.user.is_none()))
        .and_then(|r| r.require_mention)
        .unwrap_or(true)
}

/// Routes that belong to `channel`.
pub fn routes_for(routes: &[ChannelRoute], channel: ChannelKind) -> Vec<ChannelRoute> {
    routes
        .iter()
        .filter(|r| r.channel == channel)
        .cloned()
        .collect()
}

/// Where a job's output goes (`deliver_to`). Written as a string: `inbox`, `ntfy`,
/// `telegram`, `telegram:<chat_id>`, `slack:<channel>`, `discord:<channel>`, `matrix:<room>`,
/// `signal:<number>`, `email:<address>`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts", as = "String")
)]
pub enum DeliveryTarget {
    /// The Hespa Inbox.
    Inbox,
    /// The configured `[notifications] ntfy_url`.
    Ntfy,
    /// A messaging channel. Without a chat id the bridge uses its Inbox targets
    /// (direct messages or chats routed with `inbox = true`).
    Channel {
        channel: ChannelKind,
        chat: Option<String>,
    },
}

impl DeliveryTarget {
    pub fn channel(channel: ChannelKind, chat: impl Into<String>) -> Self {
        Self::Channel {
            channel,
            chat: Some(chat.into()),
        }
    }

    pub const fn is_channel(&self) -> bool {
        matches!(self, Self::Channel { .. })
    }

    /// Parses a comma- or whitespace-separated list (`"inbox, telegram:123"`).
    pub fn parse_list(raw: &str) -> Result<Vec<Self>, String> {
        let mut out: Vec<Self> = Vec::new();
        for part in raw
            .split(|c: char| c == ',' || c.is_whitespace())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let target = part.parse::<Self>()?;
            if !out.contains(&target) {
                out.push(target);
            }
        }
        Ok(out)
    }

    /// Renders a list as `"inbox, telegram:123"`.
    pub fn join(targets: &[Self]) -> String {
        targets
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    }
}

impl fmt::Display for DeliveryTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Inbox => f.write_str("inbox"),
            Self::Ntfy => f.write_str("ntfy"),
            Self::Channel {
                channel,
                chat: Some(chat),
            } => write!(f, "{}:{chat}", channel.as_str()),
            Self::Channel {
                channel,
                chat: None,
            } => f.write_str(channel.as_str()),
        }
    }
}

impl FromStr for DeliveryTarget {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let trimmed = raw.trim();
        let (head, chat) = match trimmed.split_once(':') {
            Some((head, chat)) => (head.trim(), Some(chat.trim())),
            None => (trimmed, None),
        };
        match head.to_ascii_lowercase().as_str() {
            "inbox" if chat.is_none() => Ok(Self::Inbox),
            "ntfy" if chat.is_none() => Ok(Self::Ntfy),
            other => {
                let channel = ChannelKind::from_str_loose(other).ok_or_else(|| {
                    format!(
                        "unknown delivery target `{trimmed}` (use inbox, ntfy, telegram[:chat], \
                         discord[:channel], slack[:channel], matrix[:room], signal[:number] or \
                         email[:address])"
                    )
                })?;
                match chat {
                    Some("") => Err(format!("delivery target `{trimmed}` has an empty chat id")),
                    Some(chat) => Ok(Self::channel(channel, chat)),
                    None => Ok(Self::Channel {
                        channel,
                        chat: None,
                    }),
                }
            }
        }
    }
}

impl Serialize for DeliveryTarget {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for DeliveryTarget {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        raw.parse().map_err(serde::de::Error::custom)
    }
}

/// A chat of one channel that wrote to a session or got it by `/handoff`
/// (`ServerFrame::ChannelChats`). Stored by the daemon, so a bridge that starts after a
/// daemon restart still sends the session's replies to the chat.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct ChannelSessionChat {
    pub session_id: Uuid,
    pub bot_id: Uuid,
    pub chat: String,
    /// The session's newest event when the list was read: events after it are new.
    pub last_seq: i64,
    /// When the chat last wrote to the session (or got it by `/handoff`).
    pub updated_at: DateTime<Utc>,
}

/// Targeted job output for one messaging channel (`ServerFrame::ChannelDelivery`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct ChannelDelivery {
    pub id: Uuid,
    pub channel: ChannelKind,
    /// Target chat; `None` = the bridge's Inbox targets.
    #[serde(default)]
    pub chat: Option<String>,
    pub bot_id: Uuid,
    #[serde(default)]
    pub session_id: Option<Uuid>,
    pub title: String,
    pub text: String,
    pub created_at: DateTime<Utc>,
    /// Registered files to upload after the text (`channel_send`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<crate::DeliverableFile>,
}

/// What a direct channel send (`channel_send`, `send_to_channel`) did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct ChannelSendReport {
    /// The requested target (`telegram:42`).
    pub target: String,
    /// Chats it went to, as `channel:chat`.
    #[serde(default)]
    pub delivered_to: Vec<String>,
    /// Files attached to each message.
    #[serde(default)]
    pub files: usize,
    /// Why nothing was sent (bridge not connected, chat not allowlisted, …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl ChannelSendReport {
    /// One line for people and agents: `Sent to telegram:42 (1 file).` or the error.
    pub fn summary(&self) -> String {
        if let Some(err) = &self.error {
            return format!("Not sent to {}: {err}", self.target);
        }
        let files = match self.files {
            0 => String::new(),
            1 => " (1 file)".to_owned(),
            n => format!(" ({n} files)"),
        };
        format!("Sent to {}{files}.", self.delivered_to.join(", "))
    }
}

/// `[jobs]` section of `config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct JobsConfig {
    /// Archive the fresh thread of a job run that ended with `nothing_to_do` (default
    /// `true`), so a 30-minute heartbeat does not leave dozens of empty threads a day.
    #[serde(default = "crate::default_true")]
    pub archive_nothing_to_do: bool,
}

impl Default for JobsConfig {
    fn default() -> Self {
        Self {
            archive_nothing_to_do: true,
        }
    }
}

impl JobsConfig {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

fn string_or_int<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Raw {
        Str(String),
        Int(i64),
    }
    Ok(match Raw::deserialize(deserializer)? {
        Raw::Str(s) => s.trim().to_owned(),
        Raw::Int(i) => i.to_string(),
    })
}

fn opt_string_or_int<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    string_or_int(deserializer).map(|s| Some(s).filter(|s| !s.is_empty()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(chat: &str, user: Option<&str>, bot: Option<&str>, inbox: bool) -> ChannelRoute {
        ChannelRoute {
            channel: ChannelKind::Telegram,
            chat: chat.to_owned(),
            user: user.map(str::to_owned),
            bot: bot.map(str::to_owned),
            session: None,
            inbox,
            mirror: false,
            require_mention: None,
        }
    }

    #[test]
    fn mention_is_required_in_groups_unless_a_route_opts_out() {
        let mut routes = vec![route("-100", None, Some("ops"), false)];
        assert!(mention_required(
            &routes,
            ChannelKind::Telegram,
            "-100",
            None
        ));
        routes[0].require_mention = Some(false);
        assert!(!mention_required(
            &routes,
            ChannelKind::Telegram,
            "-100",
            Some("7")
        ));
        assert!(mention_required(
            &routes,
            ChannelKind::Telegram,
            "-200",
            None
        ));
        assert!(mention_required(&routes, ChannelKind::Slack, "-100", None));
        // A user-specific route wins over the chat-wide one.
        let mut alice = route("-100", Some("7"), None, false);
        alice.require_mention = Some(true);
        routes.push(alice);
        assert!(mention_required(
            &routes,
            ChannelKind::Telegram,
            "-100",
            Some("7")
        ));
        assert!(!mention_required(
            &routes,
            ChannelKind::Telegram,
            "-100",
            Some("8")
        ));
        // `require_mention` alone (no bot / session) is a valid route.
        let parsed: ChannelRoute =
            toml::from_str("channel = \"discord\"\nchat = \"42\"\nrequire_mention = false\n")
                .unwrap();
        assert!(!mention_required(
            &[parsed],
            ChannelKind::Discord,
            "42",
            None
        ));
    }

    #[test]
    fn delivery_targets_round_trip() {
        for raw in [
            "inbox",
            "ntfy",
            "telegram",
            "telegram:-1001234",
            "slack:C0123",
            "discord:42",
            "matrix:!room:example.org",
            "signal:+15550001",
            "email:alice@example.org",
            "email",
        ] {
            let parsed: DeliveryTarget = raw.parse().unwrap();
            assert_eq!(parsed.to_string(), raw);
            let json = serde_json::to_string(&parsed).unwrap();
            assert_eq!(json, format!("\"{raw}\""));
            let back: DeliveryTarget = serde_json::from_str(&json).unwrap();
            assert_eq!(back, parsed);
        }
        assert_eq!(
            "TG:5".parse::<DeliveryTarget>().unwrap(),
            DeliveryTarget::channel(ChannelKind::Telegram, "5")
        );
        assert!("pager:me".parse::<DeliveryTarget>().is_err());
        assert!("telegram:".parse::<DeliveryTarget>().is_err());
        assert!("inbox:x".parse::<DeliveryTarget>().is_err());
        let list = DeliveryTarget::parse_list("inbox, telegram:1 inbox,ntfy").unwrap();
        assert_eq!(
            list,
            vec![
                DeliveryTarget::Inbox,
                DeliveryTarget::channel(ChannelKind::Telegram, "1"),
                DeliveryTarget::Ntfy
            ]
        );
        assert_eq!(DeliveryTarget::join(&list), "inbox, telegram:1, ntfy");
    }

    #[test]
    fn user_specific_route_wins_and_inbox_only_routes_do_not_route() {
        let routes = vec![
            route("-100", None, Some("ops"), false),
            route("-100", Some("7"), Some("me"), false),
            route("55", None, None, true),
        ];
        let tg = ChannelKind::Telegram;
        assert_eq!(
            resolve_route(&routes, tg, "-100", Some("7")).and_then(|r| r.bot.as_deref()),
            Some("me")
        );
        assert_eq!(
            resolve_route(&routes, tg, "-100", Some("8")).and_then(|r| r.bot.as_deref()),
            Some("ops")
        );
        assert_eq!(
            resolve_route(&routes, tg, "-100", None).and_then(|r| r.bot.as_deref()),
            Some("ops")
        );
        assert!(resolve_route(&routes, tg, "55", None).is_none());
        assert!(resolve_route(&routes, ChannelKind::Slack, "-100", None).is_none());
        assert_eq!(inbox_route_chats(&routes, tg), vec!["55".to_owned()]);
        assert!(inbox_route_chats(&routes, ChannelKind::Discord).is_empty());
    }

    #[test]
    fn routes_parse_from_toml_with_integer_ids() {
        #[derive(Deserialize)]
        struct Doc {
            routes: Vec<ChannelRoute>,
        }
        let doc: Doc = toml::from_str(
            r#"
            [[routes]]
            channel = "telegram"
            chat = -1001234
            user = 42
            bot = "research"
            session = "main"

            [[routes]]
            channel = "slack"
            chat = "D0123"
            inbox = true
            "#,
        )
        .unwrap();
        assert_eq!(doc.routes[0].chat, "-1001234");
        assert_eq!(doc.routes[0].user.as_deref(), Some("42"));
        assert_eq!(doc.routes[0].session.as_deref(), Some("main"));
        assert!(!doc.routes[0].inbox);
        assert_eq!(doc.routes[1].channel, ChannelKind::Slack);
        assert!(doc.routes[1].inbox);
        assert!(doc.routes[1].bot.is_none());
    }
}
