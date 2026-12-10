//! Thin Discord Gateway v10 + REST bridge for Hespa.
//!
//! Connects simultaneously to Discord Gateway v10 (`wss://gateway.discord.gg/?v=10&encoding=json`)
//! and the local Hespa daemon over WebSocket (`/ws`) speaking the exact same
//! `ClientFrame` / `ServerFrame` v5 wire protocol as `hespa-tui`.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use hespa_proto::prompts::{PromptKind, describe_suggestions, parse_questions, plan_markdown};
use hespa_proto::{
    Attachment, Bot, ChannelDelivery, ChannelKind, ChannelRoute, ClientFrame, DeliverableFile,
    DiscordConfig, EngineAvailability, EventPayload, FEATURE_CHANNEL_DELIVERY,
    FEATURE_IDENTITY_LINKS, FEATURE_INTERACTIVE_PROMPTS, InboxMode, KanbanWorkspaceMode,
    PROTOCOL_VERSION, PermissionBehavior, PostfachItem, ServerFrame, Session, SessionEvent,
    SessionKind, UpdateBotSpec,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message;
use tracing::{debug, error, info, warn};
use uuid::Uuid;

use crate::common::{
    BotUpdateKind, ChatRouter, CollectDebouncer, DISCORD_MAX_FILES_PER_MESSAGE,
    DISCORD_MAX_UPLOAD_BYTES, MAX_INBOUND_ATTACHMENT_BYTES, MAX_RATE_LIMIT_ATTEMPTS,
    MEMORY_RECALL_LIMIT, MultipartBuilder, PAIRING_REQUEST_COOLDOWN, PENDING_WAITER_TTL,
    ParsedGoalCmd, ParsedKanbanCmd, ParsedLoopCmd, PlatformStatus, SAVE_USAGE,
    build_attachment_from_download, check_upload_size, clamp_retry_after_secs, connect_daemon_ws,
    export_mime_type, format_bot_updated, format_btw_reply, format_deliverable_fallback,
    format_export_caption, format_goal_status_changed, format_goal_updated, format_handoff_result,
    format_kanban_board, format_kanban_task_updated, format_loop_tick, format_loop_updated,
    format_pairing_reply, format_permission_prompt, format_recalled_memory, format_task_event,
    inbound_attachment_dest, now_epoch_secs, parse_effort_arg, parse_export_format_arg,
    parse_goal_arg, parse_kanban_arg, parse_loop_arg, parse_model_arg, parse_permission_mode_arg,
    pick_session, prune_waiter_map, prune_waiter_vec, resolve_daemon_auth_token, sanitize_filename,
    spawn_status_reporter, transcribe_inbound_audio,
};
use crate::continuity::{self, ChatContinuity};
use crate::interactive::{
    ButtonStyle, PromptAction, PromptBody, PromptButton, PromptTracker, PromptUpdate, TextStyle,
    always_allow_label, compose_message, decode_prompt_action, is_answer_candidate,
    permission_decision_label, plan_buttons, question_buttons, remote_decision_note,
    render_plan_text, render_question_text, withdrawn_note,
};
use crate::needs::{
    NEEDS_USAGE, NeedsTokens, ParsedNeedsCmd, decode_needs_button, format_needs_acted,
    format_needs_list, needs_buttons, parse_needs_arg,
};
use crate::outbound::{
    ChunkSendError, DeadLetter, OUTBOUND_RETRY_TICK, OutboundEntry, OutboundItem, OutboundQueue,
    RetryOutcome,
};
use crate::voice_reply::{self, VoiceTurnBuffer};
use crate::{ChannelError, is_sender_authorized};

/// Discord Gateway v10 WebSocket endpoint.
pub const DISCORD_GATEWAY_URL: &str = "wss://gateway.discord.gg/?v=10&encoding=json";

/// Discord REST API v10 base URL.
const DISCORD_API_BASE: &str = "https://discord.com/api/v10";

/// Safe per-message character limit below Discord's hard 2,000-char ceiling.
pub const DISCORD_CHUNK_LIMIT: usize = 1_950;

/// Gateway intents: `GUILDS (1 << 0) | GUILD_MESSAGES (1 << 9) | DIRECT_MESSAGES (1 << 12) | MESSAGE_CONTENT (1 << 15)`.
pub const DISCORD_INTENTS: u64 = 37_377;

const OP_DISPATCH: u8 = 0;
const OP_HEARTBEAT: u8 = 1;
const OP_IDENTIFY: u8 = 2;
const OP_RESUME: u8 = 6;
const OP_RECONNECT: u8 = 7;
const OP_INVALID_SESSION: u8 = 9;
const OP_HELLO: u8 = 10;
const OP_HEARTBEAT_ACK: u8 = 11;

/// Discord custom_id max length (100 chars).
pub const DISCORD_CUSTOM_ID_MAX_CHARS: usize = 100;

/// Maximum number of permission alias entries kept in memory.
const MAX_PERM_ALIASES: usize = 512;

/// Maximum number of seen permission IDs tracked to avoid duplicate button prompts.
const MAX_SEEN_PERMISSIONS: usize = 1_024;

/// Discord button label max length (80 chars).
pub const DISCORD_BUTTON_LABEL_MAX_CHARS: usize = 80;

/// Discord limits a message to 5 action rows of 5 buttons each.
const DISCORD_MAX_ACTION_ROWS: usize = 5;
const DISCORD_MAX_BUTTONS_PER_ROW: usize = 5;

/// Plan characters shown in a plan review message (head kept, rest truncated).
const DISCORD_PLAN_MAX_CHARS: usize = 1_200;

/// Budget for a freshly posted question prompt (leaves room for progress lines).
const DISCORD_PROMPT_BASE_MAX_CHARS: usize = 1_500;

/// Discord Gateway close codes that are unrecoverable and MUST stop reconnect loops.
///
/// - 4004: Authentication failed (invalid bot token)
/// - 4010: Invalid shard
/// - 4011: Sharding required
/// - 4012: Invalid API version
/// - 4013: Invalid intent(s)
/// - 4014: Disallowed intent(s)
#[must_use]
pub const fn is_fatal_gateway_close_code(code: u16) -> bool {
    matches!(code, 4004 | 4010 | 4011 | 4012 | 4013 | 4014)
}

/// HTTP client timeout for Discord REST calls.
const HTTP_TIMEOUT_SECS: u64 = 30;

/// Upper bound for one `GET /channels/{id}` lookup deciding whether a channel is a DM.
const CHANNEL_TYPE_LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);

/// Discord channel types that are direct messages (DM, group DM).
const DISCORD_DM_CHANNEL_TYPES: [u64; 2] = [1, 3];

/// Local daemon WebSocket heartbeat interval.
const WS_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);

/// Exponential backoff ladder for local daemon WebSocket reconnects (milliseconds).
const WS_BACKOFF_MS: &[u64] = &[500, 1_000, 2_000, 5_000, 10_000];

/// Exponential backoff ladder for Discord Gateway reconnects (seconds).
const GATEWAY_BACKOFF_SECS: &[u64] = &[1, 2, 5, 10, 30];

// ============================================================================
// Secret Token Wrapper
// ============================================================================

/// In-memory Discord bot token wrapper that always redacts itself in `Debug`.
#[derive(Clone)]
struct BotToken(String);

impl BotToken {
    fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for BotToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

// ============================================================================
// Pure Helpers (Auth, Routing, Chunking, Commands, Gateway Parsing)
// ============================================================================

/// Returns `true` only when `channel_id` is explicitly present in `allowed_channel_ids`.
///
/// An empty allowlist rejects every incoming channel so a fresh install is safe
/// by default until paired.
#[must_use]
pub fn is_channel_authorized(allowed_channel_ids: &[String], channel_id: &str) -> bool {
    let trimmed = channel_id.trim();
    if trimmed.is_empty() || allowed_channel_ids.is_empty() {
        return false;
    }
    allowed_channel_ids
        .iter()
        .any(|allowed| allowed.trim() == trimmed)
}

/// Parses an optional `@botname` prefix from an incoming Discord message.
///
/// If the trimmed message begins with `@<name>`, returns `(<name>, <rest>)`;
/// otherwise routes the full trimmed message to `default_bot`.
#[must_use]
pub fn parse_bot_routing<'a>(text: &'a str, default_bot: &'a str) -> (&'a str, &'a str) {
    crate::common::parse_bot_routing(text, default_bot)
}

/// Splits `text` into UTF-8 safe chunks each containing at most `max_chars`
/// Unicode scalar values (defaulting to at least 1 if `max_chars == 0`).
///
/// Prefers breaking after a newline or space in the second half of a chunk for
/// cleaner readability in Discord while remaining completely lossless
/// (`chunks.concat() == text`).
#[must_use]
pub fn split_discord_message(text: &str, max_chars: usize) -> Vec<String> {
    crate::common::split_message(text, max_chars)
}

/// Outbound queue chunker: Discord-sized chunks of `text`.
fn discord_chunks(text: &str) -> Vec<String> {
    split_discord_message(text, DISCORD_CHUNK_LIMIT)
}

/// Built-in Discord slash-style commands handled directly by the bridge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscordCommand {
    Bots,
    Threads { bot_name: Option<String> },
    Thread { title: String },
    Main,
    Stop { target_bot: Option<String> },
    Model { arg: String },
    Effort { arg: String },
    Mode { arg: String },
    Memory { query: String },
    Goal { arg: String },
    Loop { arg: String },
    Btw { question: String },
    Bg { prompt: String },
    Kanban { arg: String },
    Save { arg: String },
    Needs { arg: String },
    Voice { arg: String },
    Status,
    Help,
}

/// Parses a built-in bridge command (`/bots`, `/threads`, `/thread <title>`,
/// `/main`, `/stop`, `/cancel`, `/model`, `/effort`, `/mode`, `/memory`, `/goal`,
/// `/loop`, `/btw`, `/bg`, `/kanban`, `/save`, `/needs`, `/voice`, `/status`, `/help`).
///
/// Returns `None` for normal text and unrecognized slash commands so engine
/// slash commands can pass through to the bot.
#[must_use]
pub fn parse_command(text: &str) -> Option<DiscordCommand> {
    let trimmed = text.trim();
    if !trimmed.starts_with('/') {
        return None;
    }

    let split_idx = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
    let cmd = &trimmed[..split_idx];
    let arg = trimmed[split_idx..].trim();

    match cmd.to_ascii_lowercase().as_str() {
        "/bots" => Some(DiscordCommand::Bots),
        "/threads" => {
            let bot_name = if arg.is_empty() {
                None
            } else {
                Some(arg.trim_start_matches('@').to_owned())
            };
            Some(DiscordCommand::Threads { bot_name })
        }
        "/thread" => Some(DiscordCommand::Thread {
            title: arg.to_owned(),
        }),
        "/main" => Some(DiscordCommand::Main),
        "/stop" | "/cancel" => {
            let target_bot = if arg.is_empty() {
                None
            } else {
                Some(arg.trim_start_matches('@').to_owned())
            };
            Some(DiscordCommand::Stop { target_bot })
        }
        "/model" => Some(DiscordCommand::Model {
            arg: arg.to_owned(),
        }),
        "/effort" => Some(DiscordCommand::Effort {
            arg: arg.to_owned(),
        }),
        "/mode" => Some(DiscordCommand::Mode {
            arg: arg.to_owned(),
        }),
        "/memory" => Some(DiscordCommand::Memory {
            query: arg.to_owned(),
        }),
        "/goal" => Some(DiscordCommand::Goal {
            arg: arg.to_owned(),
        }),
        "/loop" => Some(DiscordCommand::Loop {
            arg: arg.to_owned(),
        }),
        "/btw" => Some(DiscordCommand::Btw {
            question: arg.to_owned(),
        }),
        "/bg" => Some(DiscordCommand::Bg {
            prompt: arg.to_owned(),
        }),
        "/kanban" => Some(DiscordCommand::Kanban {
            arg: arg.to_owned(),
        }),
        "/save" => Some(DiscordCommand::Save {
            arg: arg.to_owned(),
        }),
        "/needs" => Some(DiscordCommand::Needs {
            arg: arg.to_owned(),
        }),
        "/voice" => Some(DiscordCommand::Voice {
            arg: arg.to_owned(),
        }),
        "/status" => Some(DiscordCommand::Status),
        "/help" => Some(DiscordCommand::Help),
        _ => None,
    }
}

/// Discord action rows for prompt buttons: each group (question / plan) starts a new row,
/// within Discord's limits of 5 rows with 5 buttons each (overflowing options stay
/// answerable by number in a text reply).
fn discord_components(groups: Vec<Vec<PromptButton>>) -> Value {
    let rows: Vec<Value> = groups
        .iter()
        .flat_map(|group| group.chunks(DISCORD_MAX_BUTTONS_PER_ROW))
        .take(DISCORD_MAX_ACTION_ROWS)
        .map(|row| {
            let buttons: Vec<Value> = row
                .iter()
                .map(|b| {
                    json!({
                        "type": 2,
                        "style": match b.style {
                            ButtonStyle::Primary => 1,
                            ButtonStyle::Secondary => 2,
                        },
                        "label": b.label,
                        "custom_id": b.data,
                    })
                })
                .collect();
            json!({ "type": 1, "components": buttons })
        })
        .collect();
    Value::Array(rows)
}

/// Current buttons of an open question / plan prompt.
fn prompt_components(prompt: &crate::interactive::PendingPrompt<String>) -> Value {
    match &prompt.body {
        PromptBody::Question { questions, answers } => discord_components(question_buttons(
            &prompt.token,
            questions,
            answers,
            DISCORD_BUTTON_LABEL_MAX_CHARS,
        )),
        PromptBody::Plan { .. } => discord_components(vec![plan_buttons(&prompt.token)]),
    }
}

/// Interaction to answer with an `UPDATE_MESSAGE` response.
#[derive(Debug)]
struct InteractionReply {
    id: String,
    token: String,
}

/// Interactive permission action encoded on Discord Message ActionRow buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscordPermAction {
    Once,
    Always,
    Deny,
}

impl DiscordPermAction {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Once => "once",
            Self::Always => "always",
            Self::Deny => "deny",
        }
    }

    #[must_use]
    pub fn parse_str(s: &str) -> Option<Self> {
        match s {
            "once" => Some(Self::Once),
            "always" => Some(Self::Always),
            "deny" => Some(Self::Deny),
            _ => None,
        }
    }

    #[must_use]
    pub fn to_behavior(self) -> PermissionBehavior {
        match self {
            Self::Once => PermissionBehavior::AllowOnce,
            Self::Always => PermissionBehavior::AllowAlways,
            Self::Deny => PermissionBehavior::Reject {
                reason: Some("Denied via Discord".to_owned()),
            },
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Once => "Allowed once",
            Self::Always => "Always allowed",
            Self::Deny => "Denied",
        }
    }
}

/// Decoded permission button custom_id payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscordPermCallback {
    pub action: DiscordPermAction,
    pub session_id: Uuid,
    pub request_id: String,
}

/// Encodes a Discord button `custom_id` as `perm:<action>:<sid>:<req_id>`.
#[must_use]
pub fn encode_perm_custom_id(
    action: DiscordPermAction,
    session_id: Uuid,
    request_id: &str,
) -> String {
    format!(
        "perm:{}:{}:{request_id}",
        action.as_str(),
        session_id.simple()
    )
}

/// Decodes a `perm:<action>:<sid>:<req_id>` custom_id payload.
#[must_use]
pub fn decode_perm_custom_id(data: &str) -> Option<DiscordPermCallback> {
    let mut parts = data.splitn(4, ':');
    if parts.next()? != "perm" {
        return None;
    }
    let action = DiscordPermAction::parse_str(parts.next()?)?;
    let sid_str = parts.next()?;
    let request_id = parts.next()?;
    if request_id.is_empty() {
        return None;
    }
    let session_id = Uuid::parse_str(sid_str).ok()?;
    Some(DiscordPermCallback {
        action,
        session_id,
        request_id: request_id.to_owned(),
    })
}

/// Formats an inbox (`PostfachItem`) digest for Discord push delivery.
#[must_use]
pub fn format_postfach_digest(
    item: &PostfachItem,
    bot_name: Option<&str>,
    priority: hespa_proto::NotifyPriority,
) -> String {
    let badge = match priority.channel_badge() {
        "" => String::new(),
        b => format!("{b} · "),
    };
    let header = match bot_name {
        Some(name) => format!("**{badge}Inbox — @{name}**"),
        None => format!("**{badge}Inbox**"),
    };
    let summary = item.summary.trim();
    if summary.is_empty() {
        format!("{header}\n{}", item.title)
    } else {
        format!("{header}\n**{}**\n{summary}", item.title)
    }
}

/// Formats targeted job output (`ChannelDelivery`) for Discord (Markdown; long bodies are
/// chunked by the sender).
#[must_use]
pub fn format_channel_delivery(delivery: &ChannelDelivery, bot_name: Option<&str>) -> String {
    let title = delivery.title.trim();
    let header = match (title.is_empty(), bot_name) {
        (false, Some(name)) => format!("**{title}** — @{name}"),
        (false, None) => format!("**{title}**"),
        (true, Some(name)) => format!("**@{name}**"),
        (true, None) => "**Hespa**".to_owned(),
    };
    let body = delivery.text.trim();
    if body.is_empty() {
        header
    } else {
        format!("{header}\n{body}")
    }
}

// ============================================================================
// Discord Gateway v10 Wire Types
// ============================================================================

/// Outer Discord Gateway v10 envelope.
#[derive(Debug, Clone, Deserialize)]
pub struct GatewayPayload {
    pub op: u8,
    #[serde(default)]
    pub d: Option<Value>,
    #[serde(default)]
    pub s: Option<u64>,
    #[serde(default)]
    pub t: Option<String>,
}

/// Payload inside Gateway `op: 10` (Hello).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GatewayHello {
    pub heartbeat_interval: u64,
}

/// Minimal user info returned in Gateway `READY`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DiscordUser {
    pub id: String,
    #[serde(default)]
    pub username: Option<String>,
}

/// Payload inside Gateway `READY` dispatch.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GatewayReady {
    pub user: DiscordUser,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub resume_gateway_url: Option<String>,
}

/// Component data inside a Discord `INTERACTION_CREATE` event (`type: 3`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DiscordInteractionData {
    #[serde(default)]
    pub custom_id: Option<String>,
    #[serde(default)]
    pub component_type: Option<u8>,
}

/// Minimal message metadata attached to a component interaction.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DiscordInteractionMessage {
    pub id: String,
    #[serde(default)]
    pub content: Option<String>,
}

/// Incoming Discord `INTERACTION_CREATE` dispatch payload.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DiscordInteractionCreate {
    pub id: String,
    pub token: String,
    #[serde(rename = "type")]
    pub kind: u8,
    #[serde(default)]
    pub channel_id: Option<String>,
    /// Present for interactions inside a server; absent in DMs.
    #[serde(default)]
    pub guild_id: Option<String>,
    /// Invoking member (server interactions).
    #[serde(default)]
    pub member: Option<DiscordInteractionMember>,
    /// Invoking user (DM interactions).
    #[serde(default)]
    pub user: Option<DiscordAuthor>,
    #[serde(default)]
    pub data: Option<DiscordInteractionData>,
    #[serde(default)]
    pub message: Option<DiscordInteractionMessage>,
}

/// Guild member wrapper attached to server interactions.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DiscordInteractionMember {
    #[serde(default)]
    pub user: Option<DiscordAuthor>,
}

impl DiscordInteractionCreate {
    /// The invoking user's ID (`member.user.id` in servers, `user.id` in DMs).
    #[must_use]
    pub fn invoker_id(&self) -> Option<&String> {
        self.member
            .as_ref()
            .and_then(|m| m.user.as_ref())
            .or(self.user.as_ref())
            .map(|u| &u.id)
    }
}

/// Inbound event delivered from the Discord Gateway actor to the bridge state loop.
#[derive(Debug)]
enum DiscordGatewayEvent {
    Message(DiscordMessageCreate),
    Interaction(DiscordInteractionCreate),
}

/// Author metadata inside a Discord `MESSAGE_CREATE` event.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DiscordAuthor {
    pub id: String,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub bot: Option<bool>,
}

/// File or media attachment included in a Discord `MESSAGE_CREATE` dispatch.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DiscordAttachment {
    pub id: String,
    pub filename: String,
    pub url: String,
    #[serde(default)]
    pub content_type: Option<String>,
    #[serde(default)]
    pub size: u64,
}

/// Incoming Discord `MESSAGE_CREATE` dispatch payload.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DiscordMessageCreate {
    pub id: String,
    pub channel_id: String,
    #[serde(default)]
    pub guild_id: Option<String>,
    pub author: DiscordAuthor,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub attachments: Vec<DiscordAttachment>,
    /// Set when the message replies to another message.
    #[serde(default)]
    pub message_reference: Option<DiscordMessageReference>,
}

/// Reference to the message a Discord message replies to.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DiscordMessageReference {
    #[serde(default)]
    pub message_id: Option<String>,
}

/// Parses a raw Discord Gateway JSON frame and returns `Some(msg)` if it is a
/// non-bot, non-self `MESSAGE_CREATE` dispatch event.
#[must_use]
pub fn parse_gateway_message_create(
    raw: &str,
    self_user_id: Option<&str>,
) -> Option<DiscordMessageCreate> {
    let payload: GatewayPayload = serde_json::from_str(raw).ok()?;
    if payload.op != OP_DISPATCH || payload.t.as_deref() != Some("MESSAGE_CREATE") {
        return None;
    }
    let data = payload.d?;
    let msg: DiscordMessageCreate = serde_json::from_value(data).ok()?;
    if should_ignore_message(&msg, self_user_id) {
        return None;
    }
    Some(msg)
}

/// Returns `true` for bot-authored or self-authored Discord messages.
#[must_use]
pub fn should_ignore_message(msg: &DiscordMessageCreate, self_user_id: Option<&str>) -> bool {
    if msg.author.bot == Some(true) {
        return true;
    }
    self_user_id.is_some_and(|sid| sid == msg.author.id)
}

/// Builds a Discord Gateway `op: 1` (Heartbeat) JSON payload.
#[must_use]
pub fn build_heartbeat_payload(last_seq: Option<u64>) -> Value {
    json!({
        "op": OP_HEARTBEAT,
        "d": last_seq,
    })
}

/// Builds a Discord Gateway `op: 6` (Resume) JSON payload.
#[must_use]
pub fn build_resume_payload(token: &str, session_id: &str, seq: u64) -> Value {
    json!({
        "op": OP_RESUME,
        "d": {
            "token": token,
            "session_id": session_id,
            "seq": seq,
        }
    })
}

/// Ensures a Discord resume gateway URL carries the `v=10&encoding=json` query string.
#[must_use]
pub fn normalize_gateway_url(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.contains('?') {
        trimmed.to_owned()
    } else {
        format!("{trimmed}/?v=10&encoding=json")
    }
}

/// Parses a raw Discord Gateway JSON frame and returns `Some(interaction)` if it
/// is a Message Component (`type: 3`) `INTERACTION_CREATE` dispatch event.
#[must_use]
pub fn parse_gateway_interaction_create(raw: &str) -> Option<DiscordInteractionCreate> {
    let payload: GatewayPayload = serde_json::from_str(raw).ok()?;
    if payload.op != OP_DISPATCH || payload.t.as_deref() != Some("INTERACTION_CREATE") {
        return None;
    }
    let data = payload.d?;
    let interaction: DiscordInteractionCreate = serde_json::from_value(data).ok()?;
    if interaction.kind != 3 {
        return None;
    }
    Some(interaction)
}

/// Builds a Discord Gateway `op: 2` (Identify) JSON payload.
fn build_identify_payload(token: &BotToken) -> Value {
    json!({
        "op": OP_IDENTIFY,
        "d": {
            "token": token.as_str(),
            "intents": DISCORD_INTENTS,
            "properties": {
                "os": std::env::consts::OS,
                "browser": "hespa",
                "device": "hespa",
            }
        }
    })
}

// ============================================================================
// Discord REST API v10 Client
// ============================================================================

#[derive(Debug, Deserialize)]
struct DiscordRateLimitBody {
    #[serde(default)]
    retry_after: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct DiscordApiErrorBody {
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    code: Option<i64>,
}

#[derive(Clone)]
struct DiscordApi {
    client: reqwest::Client,
    token: BotToken,
    base_url: String,
}

impl fmt::Debug for DiscordApi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DiscordApi")
            .field("base_url", &self.base_url)
            .field("token", &self.token)
            .finish()
    }
}

impl DiscordApi {
    fn new(token: BotToken) -> Result<Self, ChannelError> {
        Self::with_base_url(token, DISCORD_API_BASE.to_owned())
    }

    fn with_base_url(token: BotToken, base_url: String) -> Result<Self, ChannelError> {
        let user_agent = format!(
            "DiscordBot (https://github.com/rawprogress/hespa, {})",
            env!("CARGO_PKG_VERSION")
        );
        let mut builder = reqwest::Client::builder()
            .timeout(Duration::from_secs(HTTP_TIMEOUT_SECS))
            .user_agent(user_agent);
        if base_url.starts_with("http://127.0.0.1") || base_url.starts_with("http://localhost") {
            builder = builder.no_proxy();
        }
        let client = builder
            .build()
            .map_err(|err| ChannelError::Http(err.without_url().to_string()))?;

        Ok(Self {
            client,
            token,
            base_url: base_url.trim_end_matches('/').to_owned(),
        })
    }

    fn channel_messages_url(&self, channel_id: &str) -> String {
        format!("{}/channels/{channel_id}/messages", self.base_url)
    }

    /// Channel type via `GET /channels/{id}` (1 = DM, 3 = group DM, others = guild).
    async fn channel_type(&self, channel_id: &str) -> Result<u64, ChannelError> {
        if channel_id.is_empty() || !channel_id.chars().all(|c| c.is_ascii_digit()) {
            return Err(ChannelError::DiscordApi {
                description: format!("invalid channel id `{channel_id}`"),
            });
        }
        let url = format!("{}/channels/{channel_id}", self.base_url);
        let resp = self
            .client
            .get(&url)
            .header(
                reqwest::header::AUTHORIZATION,
                format!("Bot {}", self.token.as_str()),
            )
            .send()
            .await
            .map_err(|err| ChannelError::Http(err.without_url().to_string()))?;
        let status = resp.status();
        if !status.is_success() {
            return Err(ChannelError::DiscordApi {
                description: Self::format_error_response(status, resp).await,
            });
        }
        let body: Value = resp
            .json()
            .await
            .map_err(|err| ChannelError::Http(err.without_url().to_string()))?;
        body.get("type")
            .and_then(Value::as_u64)
            .ok_or_else(|| ChannelError::DiscordApi {
                description: "channel response has no `type`".to_owned(),
            })
    }

    fn channel_typing_url(&self, channel_id: &str) -> String {
        format!("{}/channels/{channel_id}/typing", self.base_url)
    }

    fn interaction_callback_url(&self, interaction_id: &str, interaction_token: &str) -> String {
        format!(
            "{}/interactions/{interaction_id}/{interaction_token}/callback",
            self.base_url
        )
    }

    async fn extract_retry_after(resp: reqwest::Response) -> Duration {
        clamp_retry_after_secs(Self::extract_retry_after_raw(resp).await)
    }

    /// Unclamped `retry_after` hint (body first, then header) in seconds.
    async fn extract_retry_after_raw(resp: reqwest::Response) -> Option<f64> {
        let header_secs = resp
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<f64>().ok());
        let body_secs = resp
            .json::<DiscordRateLimitBody>()
            .await
            .ok()
            .and_then(|r| r.retry_after);
        body_secs.or(header_secs)
    }

    async fn format_error_response(status: reqwest::StatusCode, resp: reqwest::Response) -> String {
        resp.json::<DiscordApiErrorBody>()
            .await
            .ok()
            .and_then(|e| match (e.code, e.message) {
                (Some(code), Some(msg)) => Some(format!("HTTP {status} (code {code}): {msg}")),
                (None, Some(msg)) => Some(format!("HTTP {status}: {msg}")),
                _ => None,
            })
            .unwrap_or_else(|| format!("HTTP {status}"))
    }

    async fn send_message(&self, channel_id: &str, text: &str) -> Result<(), ChannelError> {
        self.send_chunks(channel_id, &discord_chunks(text), None)
            .await
            .map(|_| ())
            .map_err(|e| e.error)
    }

    /// Sends pre-split chunks in order (components on the last one) and returns the last
    /// message id. On failure reports how many chunks were already delivered.
    async fn send_chunks(
        &self,
        channel_id: &str,
        chunks: &[String],
        components: Option<&Value>,
    ) -> Result<Option<String>, ChunkSendError> {
        let url = self.channel_messages_url(channel_id);
        let auth_header = format!("Bot {}", self.token.as_str());
        let last_idx = chunks.len().saturating_sub(1);
        let mut last_msg_id: Option<String> = None;

        for (idx, chunk) in chunks.iter().enumerate() {
            let trimmed = chunk.trim();
            if trimmed.is_empty() {
                continue;
            }
            let body = match components {
                Some(components) if idx == last_idx => json!({
                    "content": trimmed,
                    "components": components,
                }),
                _ => json!({ "content": trimmed }),
            };
            let parsed = self
                .post_json_with_retry(&url, Some(&auth_header), &body, "send_message")
                .await
                .map_err(|error| ChunkSendError::new(idx, error))?;
            if idx == last_idx {
                last_msg_id = parsed
                    .as_ref()
                    .and_then(|v| v.get("id"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
            }
        }

        Ok(last_msg_id)
    }

    /// Edits a message's content (when given) and replaces its components.
    async fn edit_message(
        &self,
        channel_id: &str,
        message_id: &str,
        content: Option<&str>,
        components: &Value,
    ) -> Result<(), ChannelError> {
        let url = format!(
            "{}/channels/{channel_id}/messages/{message_id}",
            self.base_url
        );
        let auth_header = format!("Bot {}", self.token.as_str());
        let mut obj = serde_json::Map::new();
        obj.insert("components".to_owned(), components.clone());
        if let Some(text) = content {
            obj.insert("content".to_owned(), json!(text));
        }
        let body = Value::Object(obj);

        for attempt in 0..MAX_RATE_LIMIT_ATTEMPTS {
            let resp = self
                .client
                .patch(&url)
                .header(reqwest::header::AUTHORIZATION, &auth_header)
                .json(&body)
                .send()
                .await
                .map_err(|err| ChannelError::Http(err.without_url().to_string()))?;

            let status = resp.status();
            if status.is_success() {
                return Ok(());
            }

            if status == reqwest::StatusCode::TOO_MANY_REQUESTS
                && attempt + 1 < MAX_RATE_LIMIT_ATTEMPTS
            {
                let wait = Self::extract_retry_after(resp).await;
                warn!(
                    wait_secs = wait.as_secs_f64(),
                    attempt = attempt + 1,
                    "Discord rate-limited message edit; retrying"
                );
                tokio::time::sleep(wait).await;
                continue;
            }

            let err_detail = Self::format_error_response(status, resp).await;
            return Err(ChannelError::DiscordApi {
                description: err_detail,
            });
        }

        Err(ChannelError::DiscordApi {
            description: "Discord message edit rate-limit retry exhausted".to_owned(),
        })
    }

    async fn respond_interaction_update(
        &self,
        interaction_id: &str,
        interaction_token: &str,
        content: &str,
        components: Option<&Value>,
    ) -> Result<(), ChannelError> {
        let url = self.interaction_callback_url(interaction_id, interaction_token);
        let body = json!({
            "type": 7,
            "data": {
                "content": content,
                "components": components.cloned().unwrap_or_else(|| json!([]))
            }
        });
        let _ = self
            .post_json_with_retry(&url, None, &body, "interaction_update")
            .await?;
        Ok(())
    }

    async fn respond_interaction_ephemeral(
        &self,
        interaction_id: &str,
        interaction_token: &str,
        content: &str,
    ) -> Result<(), ChannelError> {
        let url = self.interaction_callback_url(interaction_id, interaction_token);
        let body = json!({
            "type": 4,
            "data": {
                "content": content,
                "flags": 64
            }
        });
        let _ = self
            .post_json_with_retry(&url, None, &body, "interaction_ephemeral")
            .await?;
        Ok(())
    }

    async fn send_typing(&self, channel_id: &str) -> Result<(), ChannelError> {
        let url = self.channel_typing_url(channel_id);
        let auth_header = format!("Bot {}", self.token.as_str());
        for attempt in 0..MAX_RATE_LIMIT_ATTEMPTS {
            let resp = self
                .client
                .post(&url)
                .header(reqwest::header::AUTHORIZATION, &auth_header)
                .send()
                .await
                .map_err(|err| ChannelError::Http(err.without_url().to_string()))?;

            let status = resp.status();
            if status.is_success() {
                return Ok(());
            }
            if status == reqwest::StatusCode::TOO_MANY_REQUESTS
                && attempt + 1 < MAX_RATE_LIMIT_ATTEMPTS
            {
                let wait = Self::extract_retry_after(resp).await;
                tokio::time::sleep(wait).await;
                continue;
            }
            let err_detail = Self::format_error_response(status, resp).await;
            return Err(ChannelError::DiscordApi {
                description: err_detail,
            });
        }
        Ok(())
    }

    async fn post_json_with_retry(
        &self,
        url: &str,
        auth_header: Option<&str>,
        body: &Value,
        op_label: &str,
    ) -> Result<Option<Value>, ChannelError> {
        for attempt in 0..MAX_RATE_LIMIT_ATTEMPTS {
            let mut req = self.client.post(url).json(body);
            if let Some(auth) = auth_header {
                req = req.header(reqwest::header::AUTHORIZATION, auth);
            }
            let resp = req
                .send()
                .await
                .map_err(|err| ChannelError::Http(err.without_url().to_string()))?;

            let status = resp.status();
            if status.is_success() {
                let parsed = resp.json::<Value>().await.ok();
                return Ok(parsed);
            }

            if status == reqwest::StatusCode::TOO_MANY_REQUESTS
                && attempt + 1 >= MAX_RATE_LIMIT_ATTEMPTS
            {
                return Err(ChannelError::RateLimited {
                    service: "Discord",
                    description: format!("{op_label} still rate-limited after retries"),
                    retry_after_secs: Self::extract_retry_after_raw(resp).await,
                });
            }
            if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                let wait = Self::extract_retry_after(resp).await;
                warn!(
                    op = op_label,
                    attempt = attempt + 1,
                    wait_secs = wait.as_secs_f64(),
                    "Discord rate-limited request; retrying"
                );
                tokio::time::sleep(wait).await;
                continue;
            }

            let err_detail = Self::format_error_response(status, resp).await;
            return Err(ChannelError::DiscordApi {
                description: err_detail,
            });
        }

        Err(ChannelError::DiscordApi {
            description: format!("Discord {op_label} rate-limit retry exhausted"),
        })
    }

    async fn send_message_with_files(
        &self,
        channel_id: &str,
        content: Option<&str>,
        files: &[(String, String, Vec<u8>)],
    ) -> Result<(), ChannelError> {
        if files.is_empty() {
            if let Some(text) = content {
                return self.send_message(channel_id, text).await;
            }
            return Ok(());
        }

        let (content_type, body) = build_discord_multipart_payload(content, files);
        let url = self.channel_messages_url(channel_id);
        let auth_header = format!("Bot {}", self.token.as_str());

        for attempt in 0..MAX_RATE_LIMIT_ATTEMPTS {
            let resp = self
                .client
                .post(&url)
                .header(reqwest::header::AUTHORIZATION, &auth_header)
                .header(reqwest::header::CONTENT_TYPE, &content_type)
                .body(body.clone())
                .send()
                .await
                .map_err(|err| ChannelError::Http(err.without_url().to_string()))?;

            let status = resp.status();
            if status.is_success() {
                return Ok(());
            }

            if status == reqwest::StatusCode::TOO_MANY_REQUESTS
                && attempt + 1 < MAX_RATE_LIMIT_ATTEMPTS
            {
                let wait = Self::extract_retry_after(resp).await;
                warn!(
                    attempt = attempt + 1,
                    wait_secs = wait.as_secs_f64(),
                    "Discord rate-limited multipart upload; retrying"
                );
                tokio::time::sleep(wait).await;
                continue;
            }

            let err_detail = Self::format_error_response(status, resp).await;
            return Err(ChannelError::DiscordApi {
                description: err_detail,
            });
        }

        Err(ChannelError::DiscordApi {
            description: "Discord multipart upload rate-limit retry exhausted".to_owned(),
        })
    }

    async fn download_attachment(
        &self,
        url: &str,
        dest_path: &Path,
        max_bytes: u64,
    ) -> Result<(PathBuf, u64), ChannelError> {
        if !url.starts_with("https://") {
            return Err(ChannelError::DiscordApi {
                description: "refusing non-HTTPS attachment URL".to_owned(),
            });
        }

        let resp = self
            .client
            .get(url)
            .send()
            .await
            .map_err(|err| ChannelError::Http(err.without_url().to_string()))?;

        if !resp.status().is_success() {
            return Err(ChannelError::DiscordApi {
                description: format!("attachment download failed with HTTP {}", resp.status()),
            });
        }

        if let Some(len) = resp.content_length()
            && let Err(reason) = check_upload_size(len, max_bytes)
        {
            return Err(ChannelError::DiscordApi {
                description: reason,
            });
        }

        let bytes = resp
            .bytes()
            .await
            .map_err(|err| ChannelError::Http(err.without_url().to_string()))?;

        let size_bytes = bytes.len() as u64;
        if let Err(reason) = check_upload_size(size_bytes, max_bytes) {
            return Err(ChannelError::DiscordApi {
                description: reason,
            });
        }

        if let Some(parent) = dest_path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        tokio::fs::write(dest_path, &bytes).await?;

        Ok((dest_path.to_path_buf(), size_bytes))
    }
}

/// Builds a Discord API v10 `multipart/form-data` payload with `payload_json` and `files[n]`.
pub(crate) fn build_discord_multipart_payload(
    content: Option<&str>,
    files: &[(String, String, Vec<u8>)],
) -> (String, Vec<u8>) {
    let attachments: Vec<Value> = files
        .iter()
        .enumerate()
        .map(|(idx, (filename, _, _))| {
            json!({
                "id": idx,
                "filename": sanitize_filename(filename),
            })
        })
        .collect();

    let mut payload_obj = serde_json::Map::new();
    if let Some(text) = content.map(str::trim).filter(|s| !s.is_empty()) {
        payload_obj.insert("content".to_owned(), json!(text));
    }
    payload_obj.insert("attachments".to_owned(), Value::Array(attachments));
    let payload_json = Value::Object(payload_obj).to_string();

    let mut mp = MultipartBuilder::new();
    mp.field("payload_json", &payload_json);
    for (idx, (filename, mime_type, bytes)) in files.iter().enumerate() {
        let field_name = format!("files[{idx}]");
        mp.file(&field_name, filename, mime_type, bytes);
    }
    mp.finish()
}

// ============================================================================
// Bridge Runtime Actors & State
// ============================================================================

#[derive(Debug)]
enum WsBridgeEvent {
    Connected,
    Disconnected,
    Frame(Box<ServerFrame>),
}

#[derive(Debug)]
enum DiscordOutbound {
    Message {
        channel_id: String,
        text: String,
    },
    /// A message with buttons that are not tied to one permission prompt (`/needs`).
    MessageWithComponents {
        channel_id: String,
        text: String,
        components: Value,
    },
    PermissionPrompt {
        channel_id: String,
        request_id: String,
        text: String,
        components: Value,
    },
    ClearPermissionButtons {
        channel_id: String,
        message_id: String,
        content: Option<String>,
    },
    /// Updates the message a button belongs to; `components: None` removes every button.
    InteractionUpdate {
        interaction_id: String,
        interaction_token: String,
        content: String,
        components: Option<Value>,
    },
    /// Edits a prompt message outside an interaction (text-reply progress).
    EditMessage {
        channel_id: String,
        message_id: String,
        content: String,
        components: Value,
    },
    InteractionEphemeral {
        interaction_id: String,
        interaction_token: String,
        content: String,
    },
    Typing {
        channel_id: String,
    },
    File {
        channel_id: String,
        filename: String,
        mime_type: String,
        bytes: Vec<u8>,
        content: Option<String>,
    },
    Deliverables {
        channel_id: String,
        files: Vec<DeliverableFile>,
    },
    /// Inbox digest push (retried, but never reported back to the Inbox when undeliverable).
    InboxDigest {
        channel_id: String,
        text: String,
    },
    /// The permission was resolved elsewhere: drop any queued retry of its prompt.
    DropPermissionPrompt {
        request_id: String,
    },
}

#[derive(Debug)]
enum DiscordInternal {
    DispatchMessage {
        channel_id: String,
        target_bot: String,
        text: String,
        attachments: Vec<Attachment>,
    },
    ReplyNotice {
        channel_id: String,
        text: String,
    },
    PermissionMessageSent {
        request_id: String,
        channel_id: String,
        message_id: String,
        prompt_text: String,
    },
    /// A queued outbound message exhausted its retry window.
    DeadLetter(Box<DeadLetter>),
}

#[derive(Debug, Clone)]
struct PendingDispatch {
    channel_id: String,
    target_bot: String,
    text: String,
    attachments: Vec<Attachment>,
}

#[derive(Debug, Clone)]
struct DaemonInfo {
    daemon_version: String,
    host_name: String,
    claude_version: Option<String>,
    engines: Vec<EngineAvailability>,
    active_goals_count: usize,
    active_loops_count: usize,
    kanban_open_count: usize,
    hooks_count: usize,
}

/// Discord Gateway v10 + REST bridge connected to a Hespa daemon over WebSocket.
pub struct DiscordBridge {
    ws_url: String,
    gateway_url: String,
    config: DiscordConfig,
    media_dir: PathBuf,
    collect_debounce_ms: u64,
    routes: Vec<ChannelRoute>,
    token: BotToken,
    api: DiscordApi,
}

impl fmt::Debug for DiscordBridge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DiscordBridge")
            .field("ws_url", &self.ws_url)
            .field("gateway_url", &self.gateway_url)
            .field("config", &self.config)
            .field("media_dir", &self.media_dir)
            .field("collect_debounce_ms", &self.collect_debounce_ms)
            .field("routes", &self.routes)
            .field("token", &self.token)
            .field("api", &self.api)
            .finish()
    }
}

impl DiscordBridge {
    /// Creates a new `DiscordBridge`, loading the bot token exclusively from
    /// `std::env::var(&config.bot_token_env)`.
    pub fn new(ws_url: String, config: DiscordConfig) -> Result<Self, ChannelError> {
        let media_dir = std::env::temp_dir().join("hespa-discord-attachments");
        Self::with_media_dir(ws_url, config, media_dir)
    }

    /// Creates a new `DiscordBridge` storing inbound attachments under `media_dir`
    /// (typically `<data_dir>/media`).
    pub fn with_media_dir(
        ws_url: String,
        config: DiscordConfig,
        media_dir: PathBuf,
    ) -> Result<Self, ChannelError> {
        let raw_token = std::env::var(&config.bot_token_env)
            .ok()
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
            .ok_or_else(|| ChannelError::MissingBotToken {
                env_var: config.bot_token_env.clone(),
            })?;

        Self::from_token(ws_url, config, BotToken(raw_token), media_dir)
    }

    /// Creates a new `DiscordBridge` using an already-resolved bot token (e.g. from `secret_cmd`).
    pub fn with_token(
        ws_url: String,
        config: DiscordConfig,
        media_dir: PathBuf,
        token: String,
    ) -> Result<Self, ChannelError> {
        let trimmed = token.trim().to_owned();
        if trimmed.is_empty() {
            return Err(ChannelError::MissingBotToken {
                env_var: config.bot_token_env.clone(),
            });
        }
        Self::from_token(ws_url, config, BotToken(trimmed), media_dir)
    }

    fn from_token(
        ws_url: String,
        config: DiscordConfig,
        token: BotToken,
        media_dir: PathBuf,
    ) -> Result<Self, ChannelError> {
        let api = DiscordApi::new(token.clone())?;
        Ok(Self {
            ws_url,
            gateway_url: DISCORD_GATEWAY_URL.to_owned(),
            config,
            media_dir,
            collect_debounce_ms: 0,
            routes: Vec::new(),
            token,
            api,
        })
    }

    /// Configures burst message coalescing (`collect_debounce_ms`).
    #[must_use]
    pub fn with_debounce(mut self, collect_debounce_ms: u64) -> Self {
        self.collect_debounce_ms = collect_debounce_ms;
        self
    }

    /// Configures `[[routes]]` (only Discord routes are kept): per-channel default bot,
    /// session pin and Inbox push targets.
    #[must_use]
    pub fn with_routes(mut self, routes: Vec<ChannelRoute>) -> Self {
        self.routes = routes
            .into_iter()
            .filter(|r| r.channel == ChannelKind::Discord)
            .collect();
        self
    }

    /// Runs the Discord bridge indefinitely until interrupted or shutdown.
    pub async fn run(self) -> Result<(), ChannelError> {
        let (_shutdown_tx, shutdown_rx) = watch::channel(false);
        self.run_until(shutdown_rx).await
    }

    /// Runs the Discord bridge until `shutdown_rx` transitions to `true`.
    pub async fn run_until(
        self,
        mut shutdown_rx: watch::Receiver<bool>,
    ) -> Result<(), ChannelError> {
        if self.config.allowed_channel_ids.is_empty() {
            warn!(
                "Discord bridge started with empty allowed_channel_ids; all incoming channels will be rejected with a pairing hint until configured"
            );
        } else {
            info!(
                allowed_channels = self.config.allowed_channel_ids.len(),
                default_bot = %self.config.default_bot,
                push_postfach = self.config.push_postfach,
                "starting Discord bridge"
            );
            if self.config.allowed_user_ids.is_empty() {
                warn!(
                    "Discord allowed_user_ids is empty: every member of an allowed server channel can prompt bots and answer permission buttons; set `allowed_user_ids` under `[discord]` to restrict"
                );
            }
        }

        let (ws_out_tx, ws_out_rx) = mpsc::channel::<ClientFrame>(128);
        let (ws_ev_tx, mut ws_ev_rx) = mpsc::channel::<WsBridgeEvent>(256);
        let (discord_in_tx, mut discord_in_rx) = mpsc::channel::<DiscordGatewayEvent>(128);
        let (discord_out_tx, discord_out_rx) = mpsc::channel::<DiscordOutbound>(256);
        let (internal_tx, mut internal_rx) = mpsc::channel::<DiscordInternal>(64);

        let auth_token = resolve_daemon_auth_token(self.media_dir.parent());
        let data_dir = self
            .media_dir
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| self.media_dir.clone());
        let ws_task = spawn_ws_supervisor(
            self.ws_url.clone(),
            auth_token,
            ws_out_rx,
            ws_ev_tx,
            shutdown_rx.clone(),
        );
        let platform_status = PlatformStatus::new(ChannelKind::Discord);
        let status_task = spawn_status_reporter(
            platform_status.clone(),
            ws_out_tx.clone(),
            shutdown_rx.clone(),
        );
        let gateway_task = spawn_discord_gateway(
            self.gateway_url.clone(),
            self.token.clone(),
            discord_in_tx,
            shutdown_rx.clone(),
            platform_status.clone(),
        );
        let send_task = spawn_discord_sender(
            self.api.clone(),
            data_dir,
            discord_out_rx,
            internal_tx.clone(),
            platform_status.clone(),
        );

        let mut state = DiscordBridgeState::new(
            self.config,
            self.media_dir,
            self.api,
            ws_out_tx,
            discord_out_tx,
            internal_tx,
        )
        .with_debounce(self.collect_debounce_ms)
        .with_routes(self.routes)
        .with_platform_status(platform_status);

        loop {
            let debounce_sleep = async {
                if let Some(deadline) = state.debouncer.next_deadline() {
                    tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await;
                } else {
                    std::future::pending::<()>().await;
                }
            };
            tokio::select! {
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                }
                () = debounce_sleep => {
                    state.flush_debounced(Instant::now()).await;
                }
                maybe_ws = ws_ev_rx.recv() => {
                    match maybe_ws {
                        Some(ev) => state.handle_ws_event(ev).await,
                        None => break,
                    }
                }
                maybe_ev = discord_in_rx.recv() => {
                    match maybe_ev {
                        Some(DiscordGatewayEvent::Message(msg)) => {
                            state.handle_discord_message(msg).await;
                        }
                        Some(DiscordGatewayEvent::Interaction(interaction)) => {
                            state.handle_interaction(interaction).await;
                        }
                        None => break,
                    }
                }
                maybe_internal = internal_rx.recv() => {
                    if let Some(ev) = maybe_internal {
                        state.handle_internal_event(ev).await;
                    }
                }
            }
        }

        drop(state);
        ws_task.abort();
        gateway_task.abort();
        status_task.abort();
        let _ = send_task.await;
        Ok(())
    }
}

type PendingBotUpdateWaiters = HashMap<Uuid, Vec<(Instant, (String, BotUpdateKind))>>;

struct DiscordBridgeState {
    /// Platform status for the channel status view (`hespa channels`).
    platform_status: PlatformStatus,
    config: DiscordConfig,
    media_dir: PathBuf,
    /// Assistant text of running turns in channels with spoken replies on.
    voice_turns: VoiceTurnBuffer,
    /// Identity links and most-recent-surface delivery shared with the other bridges.
    continuity: ChatContinuity,
    api: DiscordApi,
    ws_out_tx: mpsc::Sender<ClientFrame>,
    discord_out_tx: mpsc::Sender<DiscordOutbound>,
    internal_tx: mpsc::Sender<DiscordInternal>,

    connected: bool,
    bots_loaded: bool,
    daemon_info: Option<DaemonInfo>,
    bots: Vec<Bot>,
    sessions_by_bot: HashMap<Uuid, Vec<Session>>,
    subscribed_sessions: HashSet<Uuid>,
    session_last_seq: HashMap<Uuid, i64>,
    session_origin_channel: HashMap<Uuid, String>,
    channel_active_thread: HashMap<(String, Uuid), Uuid>,
    sent_text_in_turn: HashSet<Uuid>,
    router: ChatRouter,
    /// Allowlisted channel id -> is a DM. Learned from inbound messages (`guild_id`
    /// absent), DM pairing, or a cached `GET /channels/{id}` lookup.
    channel_is_dm: HashMap<String, bool>,

    pending_bot_dispatches: Vec<(Instant, PendingDispatch)>,
    pending_session_dispatches: HashMap<Uuid, Vec<(Instant, PendingDispatch)>>,
    pending_bots_cmd: Vec<(Instant, String)>,
    pending_threads_cmd: HashMap<Uuid, Vec<(Instant, String)>>,
    pending_thread_creates: HashMap<(Uuid, String), Vec<(Instant, String)>>,
    pending_bot_updates: PendingBotUpdateWaiters,
    pending_memory_recalls: HashMap<String, Vec<(Instant, String)>>,
    pending_goal_cmds: HashMap<Uuid, Vec<(Instant, String)>>,
    pending_loop_cmds: HashMap<Uuid, Vec<(Instant, String)>>,
    pending_btw_cmds: HashMap<Uuid, Vec<(Instant, String)>>,
    pending_bg_starts: HashMap<Uuid, Vec<(Instant, String)>>,
    pending_kanban_list: Vec<(Instant, String)>,
    pending_kanban_create: Vec<(Instant, String)>,
    pending_exports: HashMap<Uuid, Vec<(Instant, String)>>,
    pending_needs_list: Vec<(Instant, String)>,
    pending_needs_acts: HashMap<String, Vec<(Instant, String)>>,
    needs_tokens: NeedsTokens,
    last_request_channel: Option<(Instant, String)>,

    seen_permissions: HashSet<String>,
    perm_aliases: HashMap<String, (Uuid, String)>,
    /// `request_id -> (channel_id, message_id, prompt_text)` of prompts on screen.
    perm_messages: HashMap<String, (String, String, String)>,
    /// Notes (decision / withdrawn) of prompts resolved while queued or in flight.
    resolved_permissions: HashMap<String, String>,
    /// Interactive questions and plan reviews awaiting an answer.
    prompts: PromptTracker<String>,

    debouncer: CollectDebouncer<String>,
    pairing_requested_at: HashMap<String, Instant>,
    pending_pairing_replies: HashSet<String>,
}

impl DiscordBridgeState {
    fn new(
        config: DiscordConfig,
        media_dir: PathBuf,
        api: DiscordApi,
        ws_out_tx: mpsc::Sender<ClientFrame>,
        discord_out_tx: mpsc::Sender<DiscordOutbound>,
        internal_tx: mpsc::Sender<DiscordInternal>,
    ) -> Self {
        Self {
            platform_status: PlatformStatus::new(ChannelKind::Discord),
            config,
            media_dir,
            voice_turns: VoiceTurnBuffer::default(),
            continuity: ChatContinuity::new(ChannelKind::Discord),
            api,
            ws_out_tx,
            discord_out_tx,
            internal_tx,
            connected: false,
            bots_loaded: false,
            daemon_info: None,
            bots: Vec::new(),
            sessions_by_bot: HashMap::new(),
            subscribed_sessions: HashSet::new(),
            session_last_seq: HashMap::new(),
            session_origin_channel: HashMap::new(),
            channel_active_thread: HashMap::new(),
            sent_text_in_turn: HashSet::new(),
            router: ChatRouter::new(ChannelKind::Discord, Vec::new()),
            channel_is_dm: HashMap::new(),
            pending_bot_dispatches: Vec::new(),
            pending_session_dispatches: HashMap::new(),
            pending_bots_cmd: Vec::new(),
            pending_threads_cmd: HashMap::new(),
            pending_thread_creates: HashMap::new(),
            pending_bot_updates: HashMap::new(),
            pending_memory_recalls: HashMap::new(),
            pending_goal_cmds: HashMap::new(),
            pending_loop_cmds: HashMap::new(),
            pending_btw_cmds: HashMap::new(),
            pending_bg_starts: HashMap::new(),
            pending_kanban_list: Vec::new(),
            pending_kanban_create: Vec::new(),
            pending_exports: HashMap::new(),
            pending_needs_list: Vec::new(),
            pending_needs_acts: HashMap::new(),
            needs_tokens: NeedsTokens::default(),
            last_request_channel: None,
            seen_permissions: HashSet::new(),
            perm_aliases: HashMap::new(),
            perm_messages: HashMap::new(),
            resolved_permissions: HashMap::new(),
            prompts: PromptTracker::default(),
            debouncer: CollectDebouncer::new(0),
            pairing_requested_at: HashMap::new(),
            pending_pairing_replies: HashSet::new(),
        }
    }

    fn with_debounce(mut self, debounce_ms: u64) -> Self {
        self.debouncer = CollectDebouncer::new(debounce_ms);
        self
    }

    fn with_routes(mut self, routes: Vec<ChannelRoute>) -> Self {
        self.router = ChatRouter::new(ChannelKind::Discord, routes);
        self
    }

    fn with_platform_status(mut self, status: PlatformStatus) -> Self {
        self.platform_status = status;
        self
    }

    /// Bot answering un-prefixed messages in `channel_id` (`[[routes]]`, else `default_bot`).
    fn default_bot_for(&self, channel_id: &str) -> String {
        self.router
            .default_bot(channel_id.trim(), &self.config.default_bot)
    }

    /// Session pin of the channel's route for `bot_name`, if any.
    fn session_pin_for(&self, channel_id: &str, bot_name: &str) -> Option<String> {
        self.router.session_pin(channel_id.trim(), bot_name)
    }

    /// Whether an allowlisted channel is a DM: cached, else resolved once via the REST API.
    /// Lookup failures count as "not a DM" (fail closed) and are retried on the next push,
    /// except API refusals (unknown channel, missing access), which are cached.
    async fn is_dm_channel(&mut self, channel_id: &str) -> bool {
        if let Some(known) = self.channel_is_dm.get(channel_id) {
            return *known;
        }
        match tokio::time::timeout(
            CHANNEL_TYPE_LOOKUP_TIMEOUT,
            self.api.channel_type(channel_id),
        )
        .await
        {
            Ok(Ok(kind)) => {
                let is_dm = DISCORD_DM_CHANNEL_TYPES.contains(&kind);
                self.channel_is_dm.insert(channel_id.to_owned(), is_dm);
                is_dm
            }
            Ok(Err(err @ ChannelError::DiscordApi { .. })) => {
                warn!(%channel_id, error = %err, "Discord channel type lookup refused; not pushing Inbox items there");
                self.channel_is_dm.insert(channel_id.to_owned(), false);
                false
            }
            Ok(Err(err)) => {
                warn!(%channel_id, error = %err, "Discord channel type lookup failed; skipping this Inbox push target");
                false
            }
            Err(_) => {
                warn!(%channel_id, "Discord channel type lookup timed out; skipping this Inbox push target");
                false
            }
        }
    }

    /// Inbox push targets: channels routed with `inbox = true`, else allowlisted DMs only.
    async fn inbox_push_targets(&mut self) -> Vec<String> {
        if let Some(routed) = self.router.inbox_targets(&self.config.allowed_channel_ids) {
            return routed.into_iter().map(|c| c.trim().to_owned()).collect();
        }
        let candidates: Vec<String> = self
            .config
            .allowed_channel_ids
            .iter()
            .map(|c| c.trim().to_owned())
            .filter(|c| !c.is_empty())
            .collect();
        let mut targets = Vec::new();
        for channel_id in candidates {
            if self.is_dm_channel(&channel_id).await && !targets.contains(&channel_id) {
                targets.push(channel_id);
            }
        }
        targets
    }

    async fn send_inbox_digest(&self, channel_id: String, text: String) {
        let _ = self
            .discord_out_tx
            .send(DiscordOutbound::InboxDigest { channel_id, text })
            .await;
    }

    /// Targeted job output: an explicit channel must be allowlisted (fail closed); no
    /// channel means the Inbox push targets.
    async fn handle_channel_delivery(&mut self, delivery: ChannelDelivery) {
        if delivery.channel != ChannelKind::Discord {
            return;
        }
        let targets = match delivery.chat.as_deref().map(str::trim) {
            Some(raw) if is_channel_authorized(&self.config.allowed_channel_ids, raw) => {
                vec![raw.to_owned()]
            }
            Some(raw) => {
                warn!(
                    delivery_id = %delivery.id,
                    channel_id = %raw,
                    "dropping Discord delivery to a channel that is not in allowed_channel_ids"
                );
                return;
            }
            None => self.inbox_push_targets().await,
        };
        if targets.is_empty() {
            warn!(
                delivery_id = %delivery.id,
                "Discord delivery has no target: no DM channel in allowed_channel_ids and no route with inbox = true"
            );
            return;
        }
        let text = format_channel_delivery(&delivery, self.bot_name_by_id(delivery.bot_id));
        for channel_id in targets {
            self.send_inbox_digest(channel_id, text.clone()).await;
        }
    }

    async fn flush_debounced(&mut self, now: Instant) {
        let ready = self.debouncer.drain_ready(now);
        for (channel_id, text, attachments) in ready {
            self.dispatch_plain_text(&channel_id, &text, attachments)
                .await;
        }
    }

    async fn request_dm_pairing(&mut self, msg: &DiscordMessageCreate) {
        if msg.guild_id.is_some() {
            return;
        }
        let now = Instant::now();
        if let Some(prev) = self.pairing_requested_at.get(&msg.channel_id)
            && now.saturating_duration_since(*prev) < PAIRING_REQUEST_COOLDOWN
        {
            return;
        }
        self.pairing_requested_at
            .insert(msg.channel_id.clone(), now);
        self.pending_pairing_replies.insert(msg.channel_id.clone());
        let display_name = msg
            .author
            .username
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|u| format!("@{u}"))
            .unwrap_or_else(|| format!("discord:{}", msg.author.id));
        self.send_ws(ClientFrame::CreatePairingCode {
            channel: ChannelKind::Discord,
            external_id: msg.channel_id.clone(),
            display_name,
        })
        .await;
    }

    async fn dispatch_plain_text(
        &mut self,
        channel_id: &str,
        text: &str,
        attachments: Vec<Attachment>,
    ) {
        let default_bot = self.default_bot_for(channel_id);
        let (target_bot, body) = parse_bot_routing(text, &default_bot);
        if body.is_empty() && attachments.is_empty() {
            self.reply(
                channel_id,
                format!("Please include a message after @{target_bot}."),
            )
            .await;
            return;
        }
        if let Some(target) = crate::common::hub_target(target_bot) {
            match crate::common::hub_ack(&target, !attachments.is_empty()) {
                Ok(ack) => {
                    self.send_ws(crate::common::hub_send_frame(
                        &target,
                        body,
                        ChannelKind::Discord,
                        channel_id,
                    ))
                    .await;
                    self.reply(channel_id, ack).await;
                }
                Err(msg) => self.reply(channel_id, msg).await,
            }
            return;
        }
        let target_bot_owned = target_bot.to_owned();
        let body_owned = body.to_owned();
        self.dispatch_to_bot(channel_id, &target_bot_owned, body_owned, attachments)
            .await;
    }

    fn note_request_channel(&mut self, channel_id: &str) {
        self.last_request_channel = Some((Instant::now(), channel_id.to_owned()));
    }

    /// Sends a Needs-You action for a local item; the result is replied to `channel_id`.
    async fn request_needs_act(
        &mut self,
        channel_id: &str,
        item_id: String,
        action: hespa_proto::NeedsYouAction,
    ) {
        self.note_request_channel(channel_id);
        self.pending_needs_acts
            .entry(item_id.clone())
            .or_default()
            .push((Instant::now(), channel_id.to_owned()));
        self.send_ws(ClientFrame::NeedsYouAct {
            item_id,
            host: None,
            action,
        })
        .await;
    }

    fn prune_stale_waiters(&mut self) {
        let now = Instant::now();
        prune_waiter_vec(&mut self.pending_bot_dispatches, now);
        prune_waiter_map(&mut self.pending_session_dispatches, now);
        prune_waiter_vec(&mut self.pending_bots_cmd, now);
        prune_waiter_map(&mut self.pending_threads_cmd, now);
        prune_waiter_map(&mut self.pending_thread_creates, now);
        prune_waiter_map(&mut self.pending_bot_updates, now);
        prune_waiter_map(&mut self.pending_memory_recalls, now);
        prune_waiter_map(&mut self.pending_goal_cmds, now);
        prune_waiter_map(&mut self.pending_loop_cmds, now);
        prune_waiter_map(&mut self.pending_btw_cmds, now);
        prune_waiter_map(&mut self.pending_bg_starts, now);
        prune_waiter_vec(&mut self.pending_kanban_list, now);
        prune_waiter_vec(&mut self.pending_kanban_create, now);
        prune_waiter_map(&mut self.pending_exports, now);
        prune_waiter_vec(&mut self.pending_needs_list, now);
        prune_waiter_map(&mut self.pending_needs_acts, now);
        if self
            .last_request_channel
            .as_ref()
            .is_some_and(|(ts, _)| now.saturating_duration_since(*ts) > PENDING_WAITER_TTL)
        {
            self.last_request_channel = None;
        }
    }

    async fn send_typing(&self, channel_id: &str) {
        let _ = self
            .discord_out_tx
            .send(DiscordOutbound::Typing {
                channel_id: channel_id.to_owned(),
            })
            .await;
    }

    async fn send_ws(&self, frame: ClientFrame) {
        if self.ws_out_tx.send(frame).await.is_err() {
            warn!("failed to enqueue WebSocket frame; supervisor channel closed");
        }
    }

    async fn reply(&self, channel_id: &str, text: impl Into<String>) {
        let _ = self
            .discord_out_tx
            .send(DiscordOutbound::Message {
                channel_id: channel_id.to_owned(),
                text: text.into(),
            })
            .await;
    }

    fn data_dir(&self) -> PathBuf {
        self.media_dir
            .parent()
            .map_or_else(|| self.media_dir.clone(), Path::to_path_buf)
    }

    /// Thread selected for `bot_id` in `channel_id`: the linked identities' shared choice,
    /// else this channel's own.
    fn chat_thread(&self, channel_id: &str, bot_id: Uuid) -> Option<Uuid> {
        self.continuity.thread(
            channel_id,
            bot_id,
            self.channel_active_thread
                .get(&(channel_id.to_owned(), bot_id))
                .copied(),
        )
    }

    /// Selects a thread for `bot_id` in `channel_id` (`None` = back to main) and shares
    /// the choice with linked identities.
    fn set_chat_thread(&mut self, channel_id: &str, bot_id: Uuid, session: Option<Uuid>) {
        let key = (channel_id.to_owned(), bot_id);
        match session {
            Some(sid) => {
                self.channel_active_thread.insert(key, sid);
            }
            None => {
                self.channel_active_thread.remove(&key);
            }
        }
        let main_id = self
            .sessions_by_bot
            .get(&bot_id)
            .and_then(|list| list.iter().find(|s| s.kind == SessionKind::Main))
            .map(|s| s.id);
        self.continuity
            .share_thread(channel_id, bot_id, session, main_id);
    }

    /// `/handoff` moved a session to `channel_id`: route the channel there and deliver
    /// replies.
    async fn retarget_chat(&mut self, channel_id: &str, bot_id: Uuid, session_id: Uuid) {
        if !self.check_authorized(channel_id) {
            return;
        }
        self.set_chat_thread(channel_id, bot_id, Some(session_id));
        self.session_origin_channel
            .insert(session_id, channel_id.to_owned());
        self.continuity.note_sent(session_id, channel_id);
        let fallback_seq = self
            .sessions_by_bot
            .get(&bot_id)
            .and_then(|list| list.iter().find(|s| s.id == session_id))
            .map_or(0, |s| s.last_seq);
        self.ensure_subscribed(session_id, fallback_seq).await;
    }

    fn voice_on(&self, channel_id: &str) -> bool {
        voice_reply::voice_enabled(
            &self.data_dir(),
            &voice_reply::chat_key("discord", channel_id),
        )
    }

    /// Speaks a finished reply in the background and uploads it as an audio file.
    fn spawn_voice_reply(&self, channel_id: &str, text: String) {
        let tx = self.discord_out_tx.clone();
        let channel_id = channel_id.to_owned();
        tokio::spawn(async move {
            let Some(audio) = voice_reply::speak_reply(&text).await else {
                return;
            };
            match tokio::fs::read(&audio.path).await {
                Ok(bytes) => {
                    let _ = tx
                        .send(DiscordOutbound::File {
                            channel_id,
                            filename: audio.file_name(),
                            mime_type: audio.mime.to_owned(),
                            bytes,
                            content: None,
                        })
                        .await;
                }
                Err(err) => warn!(error = %err, "could not read synthesized speech"),
            }
        });
    }

    async fn send_file(
        &self,
        channel_id: &str,
        filename: String,
        mime_type: String,
        bytes: Vec<u8>,
        content: Option<String>,
    ) {
        let _ = self
            .discord_out_tx
            .send(DiscordOutbound::File {
                channel_id: channel_id.to_owned(),
                filename,
                mime_type,
                bytes,
                content,
            })
            .await;
    }

    async fn send_deliverables(&self, channel_id: &str, files: Vec<DeliverableFile>) {
        if files.is_empty() {
            return;
        }
        let _ = self
            .discord_out_tx
            .send(DiscordOutbound::Deliverables {
                channel_id: channel_id.to_owned(),
                files,
            })
            .await;
    }

    fn resolve_active_session(
        &self,
        channel_id: &str,
        target_bot: &str,
    ) -> Result<(Bot, Session), String> {
        let bot = self
            .find_bot_by_name(target_bot)
            .cloned()
            .ok_or_else(|| self.unknown_bot_hint(target_bot))?;
        let sessions = self
            .sessions_by_bot
            .get(&bot.id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let pin = self.session_pin_for(channel_id, &bot.name);
        let active = pick_session(
            sessions,
            self.chat_thread(channel_id, bot.id),
            pin.as_deref(),
        )
        .cloned()
        .ok_or_else(|| format!("Bot @{} has no active session available.", bot.name))?;
        Ok((bot, active))
    }

    /// `/main`: back to the bot's Main session. A route session pin would otherwise win
    /// over a cleared selection, so the Main session is selected explicitly then.
    fn select_main_session(&mut self, channel_id: &str, bot: &Bot) {
        let main_id = self.session_pin_for(channel_id, &bot.name).and_then(|_| {
            self.sessions_by_bot
                .get(&bot.id)
                .and_then(|list| list.iter().find(|s| s.kind == SessionKind::Main))
                .map(|s| s.id)
        });
        self.set_chat_thread(channel_id, bot.id, main_id);
    }

    fn find_bot_by_name(&self, name: &str) -> Option<&Bot> {
        self.bots.iter().find(|b| b.name.eq_ignore_ascii_case(name))
    }

    fn bot_name_by_id(&self, bot_id: Uuid) -> Option<&str> {
        self.bots
            .iter()
            .find(|b| b.id == bot_id)
            .map(|b| b.name.as_str())
    }

    fn check_authorized(&self, channel_id: &str) -> bool {
        if is_channel_authorized(&self.config.allowed_channel_ids, channel_id) {
            return true;
        }
        if self.config.allowed_channel_ids.is_empty() {
            warn!(
                channel_id = %channel_id,
                "Discord pairing required: allowed_channel_ids is empty; add `allowed_channel_ids = [\"{channel_id}\"]` under `[discord]` in ~/.config/hespa/config.toml"
            );
        } else {
            warn!(
                channel_id = %channel_id,
                "rejected Discord message from unauthorized channel_id"
            );
        }
        false
    }

    async fn handle_ws_event(&mut self, event: WsBridgeEvent) {
        match event {
            WsBridgeEvent::Connected => {
                info!("Discord bridge connected to Hespa daemon WebSocket");
                self.connected = true;
                self.platform_status.set_ws_connected(true);
                self.subscribed_sessions.clear();
                let to_resubscribe: Vec<(Uuid, i64)> = self
                    .session_origin_channel
                    .keys()
                    .map(|&sid| {
                        let after_seq = self.session_last_seq.get(&sid).copied().unwrap_or(0);
                        (sid, after_seq)
                    })
                    .collect();
                for (session_id, after_seq) in to_resubscribe {
                    self.subscribed_sessions.insert(session_id);
                    self.send_ws(ClientFrame::Subscribe {
                        session_id,
                        after_seq,
                    })
                    .await;
                }
            }
            WsBridgeEvent::Disconnected => {
                warn!("Discord bridge disconnected from Hespa daemon WebSocket; will reconnect");
                self.connected = false;
                self.platform_status.set_ws_connected(false);
                self.subscribed_sessions.clear();
            }
            WsBridgeEvent::Frame(frame) => self.handle_server_frame(*frame).await,
        }
    }

    async fn handle_server_frame(&mut self, frame: ServerFrame) {
        self.prune_stale_waiters();
        match frame {
            ServerFrame::HelloAck {
                daemon_version,
                claude_version,
                host_name,
                engines,
                active_goals,
                active_loops,
                kanban_open_count,
                hooks_count,
                ..
            } => {
                debug!(%daemon_version, %host_name, "Discord bridge received HelloAck from daemon");
                self.daemon_info = Some(DaemonInfo {
                    daemon_version,
                    host_name,
                    claude_version,
                    engines,
                    active_goals_count: active_goals.len(),
                    active_loops_count: active_loops.len(),
                    kanban_open_count,
                    hooks_count,
                });
            }
            ServerFrame::Bots { bots } => {
                self.bots = bots;
                self.bots_loaded = true;

                let bot_ids: Vec<Uuid> = self.bots.iter().map(|b| b.id).collect();
                for bot_id in bot_ids {
                    if !self.sessions_by_bot.contains_key(&bot_id) {
                        self.send_ws(ClientFrame::ListSessions { bot_id }).await;
                    }
                }

                if !self.pending_bots_cmd.is_empty() {
                    let text = self.format_bots_list();
                    let waiters = std::mem::take(&mut self.pending_bots_cmd);
                    for (_, channel_id) in waiters {
                        self.reply(&channel_id, text.clone()).await;
                    }
                }

                if !self.pending_bot_dispatches.is_empty() {
                    let queued = std::mem::take(&mut self.pending_bot_dispatches);
                    for (_, item) in queued {
                        self.dispatch_to_bot(
                            &item.channel_id,
                            &item.target_bot,
                            item.text,
                            item.attachments,
                        )
                        .await;
                    }
                }
            }
            ServerFrame::BotCreated { bot, main_session } => {
                self.bots.retain(|b| b.id != bot.id);
                let bot_id = bot.id;
                self.bots.push(bot);
                self.sessions_by_bot.insert(bot_id, vec![main_session]);
            }
            ServerFrame::BotUpdated { bot } => {
                let bot_id = bot.id;
                if let Some(existing) = self.bots.iter_mut().find(|b| b.id == bot_id) {
                    *existing = bot.clone();
                } else {
                    self.bots.push(bot.clone());
                }
                if let Some(waiters) = self.pending_bot_updates.remove(&bot_id) {
                    for (_, (channel_id, kind)) in waiters {
                        self.reply(&channel_id, format_bot_updated(&bot, kind))
                            .await;
                    }
                }
            }
            ServerFrame::BotDeleted { bot_id } => {
                self.bots.retain(|b| b.id != bot_id);
                self.sessions_by_bot.remove(&bot_id);
            }
            ServerFrame::Sessions { bot_id, sessions } => {
                for session in &sessions {
                    self.session_last_seq
                        .entry(session.id)
                        .and_modify(|s| *s = (*s).max(session.last_seq))
                        .or_insert(session.last_seq);
                }
                self.sessions_by_bot.insert(bot_id, sessions);

                if let Some(waiters) = self.pending_threads_cmd.remove(&bot_id) {
                    for (_, channel_id) in waiters {
                        let text = self.format_threads_list(&channel_id, bot_id);
                        self.reply(&channel_id, text).await;
                    }
                }

                if let Some(queued) = self.pending_session_dispatches.remove(&bot_id) {
                    for (_, item) in queued {
                        self.dispatch_to_bot(
                            &item.channel_id,
                            &item.target_bot,
                            item.text,
                            item.attachments,
                        )
                        .await;
                    }
                }
            }
            ServerFrame::SessionUpdated { session } => {
                self.session_last_seq
                    .entry(session.id)
                    .and_modify(|s| *s = (*s).max(session.last_seq))
                    .or_insert(session.last_seq);

                let entry = self.sessions_by_bot.entry(session.bot_id).or_default();
                if let Some(existing) = entry.iter_mut().find(|s| s.id == session.id) {
                    *existing = session.clone();
                } else {
                    entry.push(session.clone());
                }

                if session.kind == SessionKind::Thread
                    && let Some(waiters) = self
                        .pending_thread_creates
                        .remove(&(session.bot_id, session.title.clone()))
                {
                    let bot_label = self
                        .bot_name_by_id(session.bot_id)
                        .unwrap_or(&self.config.default_bot)
                        .to_owned();
                    for (_, channel_id) in waiters {
                        self.set_chat_thread(&channel_id, session.bot_id, Some(session.id));
                        self.session_origin_channel
                            .insert(session.id, channel_id.clone());
                        self.ensure_subscribed(session.id, session.last_seq).await;
                        self.reply(
                            &channel_id,
                            format!(
                                "Opened thread \"{}\" on @{bot_label}. Messages will route here until /main.",
                                session.title
                            ),
                        )
                        .await;
                    }
                }
            }
            ServerFrame::Replay {
                session_id,
                events,
                pending_permissions,
            } => {
                let prev_seq = self.session_last_seq.get(&session_id).copied().unwrap_or(0);
                let origin_channel = self.session_origin_channel.get(&session_id).cloned();
                let pending_ids: Vec<&str> = pending_permissions
                    .iter()
                    .map(|p| p.request_id.as_str())
                    .collect();
                for stale in self.prompts.stale_for_session(session_id, &pending_ids) {
                    self.on_permission_cancelled(stale, "no longer pending")
                        .await;
                }

                for ev in events {
                    let is_missed = ev.seq > prev_seq;
                    if ev.seq > 0 {
                        self.session_last_seq
                            .entry(session_id)
                            .and_modify(|s| *s = (*s).max(ev.seq))
                            .or_insert(ev.seq);
                    }
                    if is_missed && let Some(ref channel_id) = origin_channel {
                        match ev.payload {
                            EventPayload::AssistantText { text, .. } => {
                                if !text.trim().is_empty() {
                                    self.reply(channel_id, text).await;
                                }
                            }
                            EventPayload::Deliverables { files } => {
                                self.send_deliverables(channel_id, files).await;
                            }
                            EventPayload::ToolImage {
                                file: Some(file), ..
                            } => {
                                self.send_deliverables(channel_id, vec![file]).await;
                            }
                            EventPayload::Error { message } => {
                                if !message.trim().is_empty() {
                                    self.reply(channel_id, format!("Error: {message}")).await;
                                }
                            }
                            EventPayload::GoalStatusChanged {
                                status,
                                turns_used,
                                max_turns,
                                detail,
                            } => {
                                self.reply(
                                    channel_id,
                                    format_goal_status_changed(
                                        status, turns_used, max_turns, &detail, true,
                                    ),
                                )
                                .await;
                            }
                            EventPayload::LoopTick {
                                tick,
                                max_ticks,
                                detail,
                            } => {
                                self.reply(
                                    channel_id,
                                    format_loop_tick(tick, max_ticks, &detail, true),
                                )
                                .await;
                            }
                            EventPayload::PermissionDecision {
                                request_id,
                                behavior,
                            } => {
                                self.on_permission_decision(request_id, &behavior).await;
                            }
                            EventPayload::PermissionCancelled { request_id, reason } => {
                                self.on_permission_cancelled(request_id, &reason).await;
                            }
                            _ => {}
                        }
                    }
                }

                if let Some(channel_id) = origin_channel {
                    for perm in pending_permissions {
                        self.forward_permission_request(
                            &channel_id,
                            session_id,
                            perm.request_id,
                            &perm.tool_name,
                            perm.description.as_deref(),
                            &perm.input,
                            &perm.suggestions,
                        )
                        .await;
                    }
                }
            }
            ServerFrame::Event { event } => self.handle_session_event(event).await,
            ServerFrame::MemoryRecalled { query, hits } => {
                if let Some(waiters) = self.pending_memory_recalls.remove(&query) {
                    let rendered = format_recalled_memory(&query, &hits, true);
                    for (_, channel_id) in waiters {
                        self.reply(&channel_id, rendered.clone()).await;
                    }
                }
            }
            ServerFrame::GoalUpdated { session_id, goal } => {
                if let Some(waiters) = self.pending_goal_cmds.remove(&session_id) {
                    let rendered = format_goal_updated(goal.as_ref(), true);
                    for (_, channel_id) in waiters {
                        self.reply(&channel_id, rendered.clone()).await;
                    }
                }
            }
            ServerFrame::LoopUpdated {
                session_id,
                session_loop,
            } => {
                if let Some(waiters) = self.pending_loop_cmds.remove(&session_id) {
                    let rendered = format_loop_updated(session_loop.as_ref(), true);
                    for (_, channel_id) in waiters {
                        self.reply(&channel_id, rendered.clone()).await;
                    }
                }
            }
            ServerFrame::NeedsYou { snapshot } => {
                if !self.pending_needs_list.is_empty() {
                    self.needs_tokens.remember(&snapshot.items);
                    let text = format_needs_list(&snapshot, true);
                    let groups = needs_buttons(&snapshot, DISCORD_BUTTON_LABEL_MAX_CHARS);
                    let waiters = std::mem::take(&mut self.pending_needs_list);
                    for (_, channel_id) in waiters {
                        if groups.is_empty() {
                            self.reply(&channel_id, text.clone()).await;
                        } else {
                            let _ = self
                                .discord_out_tx
                                .send(DiscordOutbound::MessageWithComponents {
                                    channel_id,
                                    text: text.clone(),
                                    components: discord_components(groups.clone()),
                                })
                                .await;
                        }
                    }
                }
            }
            ServerFrame::NeedsYouActed {
                item_id, detail, ..
            } => {
                if let Some(waiters) = self.pending_needs_acts.remove(&item_id) {
                    let text = format_needs_acted(&item_id, &detail);
                    for (_, channel_id) in waiters {
                        self.reply(&channel_id, text.clone()).await;
                    }
                }
            }
            ServerFrame::KanbanBoard { board, tasks } => {
                if !self.pending_kanban_list.is_empty() {
                    let rendered = format_kanban_board(&board, &tasks, &self.bots, true);
                    let waiters = std::mem::take(&mut self.pending_kanban_list);
                    for (_, channel_id) in waiters {
                        self.reply(&channel_id, rendered.clone()).await;
                    }
                }
            }
            ServerFrame::KanbanTaskUpdated { task } => {
                if !self.pending_kanban_create.is_empty() {
                    let rendered = format_kanban_task_updated(&task, true);
                    let waiters = std::mem::take(&mut self.pending_kanban_create);
                    for (_, channel_id) in waiters {
                        self.reply(&channel_id, rendered.clone()).await;
                    }
                }
            }
            ServerFrame::BtwReply {
                session_id,
                question,
                answer,
                error,
            } => {
                let rendered = format_btw_reply(&question, &answer, error.as_deref(), true);
                if let Some(waiters) = self.pending_btw_cmds.remove(&session_id) {
                    for (_, channel_id) in waiters {
                        self.reply(&channel_id, rendered.clone()).await;
                    }
                } else if let Some(channel_id) =
                    self.session_origin_channel.get(&session_id).cloned()
                {
                    self.reply(&channel_id, rendered).await;
                }
            }
            ServerFrame::BackgroundStarted { session } => {
                self.session_last_seq
                    .entry(session.id)
                    .and_modify(|s| *s = (*s).max(session.last_seq))
                    .or_insert(session.last_seq);
                let entry = self.sessions_by_bot.entry(session.bot_id).or_default();
                if let Some(existing) = entry.iter_mut().find(|s| s.id == session.id) {
                    *existing = session.clone();
                } else {
                    entry.push(session.clone());
                }

                if let Some(waiters) = self.pending_bg_starts.remove(&session.bot_id) {
                    let bot_label = self
                        .bot_name_by_id(session.bot_id)
                        .unwrap_or(&self.config.default_bot)
                        .to_owned();
                    for (_, channel_id) in waiters {
                        self.session_origin_channel
                            .insert(session.id, channel_id.clone());
                        self.ensure_subscribed(session.id, session.last_seq).await;
                        self.reply(
                            &channel_id,
                            format!(
                                "Started background thread **{}** on `@{bot_label}`.",
                                session.title
                            ),
                        )
                        .await;
                    }
                }
            }
            ServerFrame::HandoffResult {
                session_id,
                target,
                ok,
                detail,
            } => {
                if let Some(channel_id) = self.session_origin_channel.get(&session_id).cloned() {
                    self.reply(&channel_id, format_handoff_result(target, ok, &detail))
                        .await;
                }
            }
            ServerFrame::SessionExported {
                session_id,
                format,
                filename,
                content,
                redacted_count,
            } => {
                let caption = format_export_caption(format, redacted_count);
                let mime = export_mime_type(format).to_owned();
                let bytes = content.into_bytes();
                let targets: Vec<String> = self
                    .pending_exports
                    .remove(&session_id)
                    .map(|v| v.into_iter().map(|(_, ch)| ch).collect())
                    .unwrap_or_else(|| {
                        self.session_origin_channel
                            .get(&session_id)
                            .cloned()
                            .into_iter()
                            .collect()
                    });
                for channel_id in targets {
                    self.send_file(
                        &channel_id,
                        filename.clone(),
                        mime.clone(),
                        bytes.clone(),
                        Some(caption.clone()),
                    )
                    .await;
                }
            }
            ServerFrame::PostfachAdded {
                item,
                push,
                priority,
            } => {
                if push && self.config.push_postfach {
                    let digest =
                        format_postfach_digest(&item, self.bot_name_by_id(item.bot_id), priority);
                    for channel_id in self.inbox_push_targets().await {
                        self.send_inbox_digest(channel_id, digest.clone()).await;
                    }
                }
            }
            ServerFrame::IdentityLinks { groups } => continuity::set_groups(&groups),
            ServerFrame::ChatRetargeted {
                channel: ChannelKind::Discord,
                chat_id,
                bot_id,
                session_id,
            } => {
                self.retarget_chat(chat_id.trim(), bot_id, session_id).await;
            }
            ServerFrame::ChannelDelivery { delivery } => {
                self.handle_channel_delivery(delivery).await;
            }
            ServerFrame::PairingCodes { codes } => {
                for item in codes {
                    if item.channel != ChannelKind::Discord {
                        continue;
                    }
                    let ext = item.external_id.trim().to_owned();
                    if self.pending_pairing_replies.remove(&ext) {
                        self.reply(&ext, format_pairing_reply(ChannelKind::Discord, &item.code))
                            .await;
                    }
                }
            }
            ServerFrame::PairingResolved {
                approved,
                channel,
                external_id,
                ..
            } => {
                if approved && channel == ChannelKind::Discord {
                    let ext = external_id.trim().to_owned();
                    self.pending_pairing_replies.remove(&ext);
                    self.pairing_requested_at.remove(&ext);
                    if !ext.is_empty()
                        && !self
                            .config
                            .allowed_channel_ids
                            .iter()
                            .any(|c| c.trim() == ext)
                    {
                        self.config.allowed_channel_ids.push(ext.clone());
                        info!(channel_id = %ext, "added paired Discord channel_id to live allowlist");
                    }
                    // Pairing is only offered in DMs.
                    if !ext.is_empty() {
                        self.channel_is_dm.insert(ext.clone(), true);
                    }
                    self.reply(&ext, "Pairing approved! You can now chat with Hespa bots.")
                        .await;
                }
            }
            ServerFrame::Error { code, message } => {
                warn!(%code, %message, "daemon returned error frame to Discord bridge");
                if let Some((_, channel_id)) = self.last_request_channel.take() {
                    self.reply(&channel_id, format!("Daemon error ({code}): {message}"))
                        .await;
                }
            }
            _ => {}
        }
    }

    async fn handle_session_event(&mut self, event: SessionEvent) {
        if event.seq > 0 {
            self.session_last_seq
                .entry(event.session_id)
                .and_modify(|s| *s = (*s).max(event.seq))
                .or_insert(event.seq);
        }

        let Some(channel_id) = self.session_origin_channel.get(&event.session_id).cloned() else {
            return;
        };
        // A linked identity (or another chat) wrote to this session more recently: its
        // replies go there.
        if !self
            .continuity
            .should_deliver(event.session_id, &channel_id)
        {
            return;
        }

        match event.payload {
            EventPayload::UserMessage { .. } => {
                self.sent_text_in_turn.remove(&event.session_id);
                self.voice_turns.clear(event.session_id);
            }
            EventPayload::AssistantText { text, .. } => {
                if !text.trim().is_empty() {
                    self.sent_text_in_turn.insert(event.session_id);
                    if self.voice_on(&channel_id) {
                        self.voice_turns.push(event.session_id, &text);
                    }
                    self.reply(&channel_id, text).await;
                }
            }
            EventPayload::PermissionRequest {
                request_id,
                tool_name,
                description,
                input,
                suggestions,
                ..
            } => {
                self.forward_permission_request(
                    &channel_id,
                    event.session_id,
                    request_id,
                    &tool_name,
                    description.as_deref(),
                    &input,
                    &suggestions,
                )
                .await;
            }
            EventPayload::PermissionDecision {
                request_id,
                behavior,
            } => {
                self.on_permission_decision(request_id, &behavior).await;
            }
            EventPayload::PermissionCancelled { request_id, reason } => {
                self.on_permission_cancelled(request_id, &reason).await;
            }
            EventPayload::Error { message } => {
                if !message.trim().is_empty() {
                    self.reply(&channel_id, format!("Error: {message}")).await;
                }
            }
            EventPayload::TurnComplete {
                is_error,
                result_text,
                ..
            } => {
                let already_sent = self.sent_text_in_turn.remove(&event.session_id);
                let spoken = self.voice_turns.take(event.session_id);
                if is_error
                    && !already_sent
                    && let Some(text) = result_text.filter(|t| !t.trim().is_empty())
                {
                    self.reply(&channel_id, format!("Turn error: {text}")).await;
                } else if !is_error && let Some(text) = spoken {
                    self.spawn_voice_reply(&channel_id, text);
                }
            }
            EventPayload::GoalStatusChanged {
                status,
                turns_used,
                max_turns,
                detail,
            } => {
                self.reply(
                    &channel_id,
                    format_goal_status_changed(status, turns_used, max_turns, &detail, true),
                )
                .await;
            }
            EventPayload::LoopTick {
                tick,
                max_ticks,
                detail,
            } => {
                self.reply(
                    &channel_id,
                    format_loop_tick(tick, max_ticks, &detail, true),
                )
                .await;
            }
            // Subagent steps and live task progress are never sent to the chat.
            EventPayload::SubagentActivity { .. } | EventPayload::TaskProgress { .. } => {}
            ref
            payload @ (EventPayload::TaskStarted { .. } | EventPayload::TaskFinished { .. }) => {
                if let Some(line) = format_task_event(payload, true) {
                    self.reply(&channel_id, line).await;
                }
            }
            EventPayload::Deliverables { files } => {
                self.send_deliverables(&channel_id, files).await;
            }
            // Main-thread tool images (screenshots, generated charts) go out as attachments.
            EventPayload::ToolImage {
                file: Some(file), ..
            } => {
                self.send_deliverables(&channel_id, vec![file]).await;
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn forward_permission_request(
        &mut self,
        channel_id: &str,
        session_id: Uuid,
        request_id: String,
        tool_name: &str,
        description: Option<&str>,
        input: &Value,
        suggestions: &[Value],
    ) {
        if self.seen_permissions.len() >= MAX_SEEN_PERMISSIONS {
            self.seen_permissions.clear();
        }
        if !self.seen_permissions.insert(request_id.clone()) {
            return;
        }

        let (text, components) = match PromptKind::of(tool_name, input) {
            PromptKind::Question => {
                let questions = parse_questions(input);
                let base = compose_message(
                    &render_question_text(&questions, TextStyle::Discord),
                    None,
                    DISCORD_PROMPT_BASE_MAX_CHARS,
                );
                let answers = vec![None; questions.len()];
                let token = self.prompts.track(
                    session_id,
                    &request_id,
                    channel_id.to_owned(),
                    base.clone(),
                    PromptBody::Question {
                        questions: questions.clone(),
                        answers: answers.clone(),
                    },
                );
                let components = discord_components(question_buttons(
                    &token,
                    &questions,
                    &answers,
                    DISCORD_BUTTON_LABEL_MAX_CHARS,
                ));
                (base, components)
            }
            PromptKind::Plan => {
                let base = render_plan_text(
                    plan_markdown(input),
                    TextStyle::Discord,
                    DISCORD_PLAN_MAX_CHARS,
                );
                let token = self.prompts.track(
                    session_id,
                    &request_id,
                    channel_id.to_owned(),
                    base.clone(),
                    PromptBody::Plan {
                        awaiting_feedback: false,
                    },
                );
                (base, discord_components(vec![plan_buttons(&token)]))
            }
            PromptKind::Permission => {
                let mut prompt = format_permission_prompt(tool_name, description, input, true);
                let always = describe_suggestions(suggestions).map(|desc| {
                    let (label, line) = always_allow_label(
                        &desc,
                        DISCORD_BUTTON_LABEL_MAX_CHARS,
                        TextStyle::Discord,
                    );
                    if let Some(line) = line {
                        prompt.push_str("\n\n");
                        prompt.push_str(&line);
                    }
                    label
                });
                let components =
                    self.build_permission_components(session_id, &request_id, always.as_deref());
                (prompt, components)
            }
        };
        let _ = self
            .discord_out_tx
            .send(DiscordOutbound::PermissionPrompt {
                channel_id: channel_id.to_owned(),
                request_id,
                text,
                components,
            })
            .await;
    }

    /// Buttons for a regular permission prompt. "Always" is offered only when the engine
    /// suggested rules (`always_label` describes them).
    fn build_permission_components(
        &mut self,
        session_id: Uuid,
        request_id: &str,
        always_label: Option<&str>,
    ) -> Value {
        let longest = encode_perm_custom_id(DiscordPermAction::Always, session_id, request_id);
        let (once_id, always_id, deny_id) = if longest.len() <= DISCORD_CUSTOM_ID_MAX_CHARS {
            (
                encode_perm_custom_id(DiscordPermAction::Once, session_id, request_id),
                longest,
                encode_perm_custom_id(DiscordPermAction::Deny, session_id, request_id),
            )
        } else {
            if self.perm_aliases.len() >= MAX_PERM_ALIASES {
                self.perm_aliases.clear();
            }
            let alias: String = Uuid::new_v4()
                .simple()
                .to_string()
                .chars()
                .take(12)
                .collect();
            self.perm_aliases
                .insert(alias.clone(), (session_id, request_id.to_owned()));
            (
                format!("perm:once:ref:{alias}"),
                format!("perm:always:ref:{alias}"),
                format!("perm:deny:ref:{alias}"),
            )
        };

        let mut buttons = vec![json!({
            "type": 2,
            "style": 3,
            "label": "Allow",
            "custom_id": once_id
        })];
        if let Some(label) = always_label {
            buttons.push(json!({
                "type": 2,
                "style": 1,
                "label": label,
                "custom_id": always_id
            }));
        }
        buttons.push(json!({
            "type": 2,
            "style": 4,
            "label": "Deny",
            "custom_id": deny_id
        }));
        json!([{ "type": 1, "components": buttons }])
    }

    /// Clears a prompt resolved elsewhere (or withdrawn): edits its message with `note` and
    /// removes the buttons. A prompt still queued or in flight is dropped from the retry
    /// queue and cleared as soon as it lands.
    async fn close_prompt_message(&mut self, request_id: String, note: String) {
        if let Some((channel_id, message_id, text)) = self.perm_messages.remove(&request_id) {
            let _ = self
                .discord_out_tx
                .send(DiscordOutbound::ClearPermissionButtons {
                    channel_id,
                    message_id,
                    content: Some(compose_message(&text, Some(&note), DISCORD_CHUNK_LIMIT)),
                })
                .await;
            return;
        }
        if self.resolved_permissions.len() >= MAX_SEEN_PERMISSIONS {
            self.resolved_permissions.clear();
        }
        self.resolved_permissions.insert(request_id.clone(), note);
        let _ = self
            .discord_out_tx
            .send(DiscordOutbound::DropPermissionPrompt { request_id })
            .await;
    }

    async fn on_permission_decision(&mut self, request_id: String, behavior: &PermissionBehavior) {
        let note = match self.prompts.remove(&request_id) {
            Some(prompt) => remote_decision_note(&prompt, behavior, TextStyle::Discord),
            None => format!("**Decision:** {}", permission_decision_label(behavior)),
        };
        if self.resolved_permissions.contains_key(&request_id)
            && !self.perm_messages.contains_key(&request_id)
        {
            // Answered from this channel while the prompt was in flight: keep that note.
            return;
        }
        self.close_prompt_message(request_id, note).await;
    }

    async fn on_permission_cancelled(&mut self, request_id: String, reason: &str) {
        self.prompts.remove(&request_id);
        self.close_prompt_message(request_id, withdrawn_note(reason))
            .await;
    }

    /// Button press on a question or plan prompt.
    async fn handle_prompt_interaction(
        &mut self,
        interaction: DiscordInteractionCreate,
        channel_id: String,
        token: &str,
        action: PromptAction,
    ) {
        let Some(request_id) = self.prompts.request_for_token(token) else {
            let _ = self
                .discord_out_tx
                .send(DiscordOutbound::InteractionEphemeral {
                    interaction_id: interaction.id,
                    interaction_token: interaction.token,
                    content: "This prompt expired or was already answered.".to_owned(),
                })
                .await;
            return;
        };
        if let Some(message) = interaction.message.as_ref()
            && !self.perm_messages.contains_key(&request_id)
            && let Some(prompt) = self.prompts.get(&request_id)
        {
            self.perm_messages.insert(
                request_id.clone(),
                (
                    channel_id.clone(),
                    message.id.clone(),
                    prompt.base_text.clone(),
                ),
            );
        }
        let Some(update) = self
            .prompts
            .get_mut(&request_id)
            .map(|p| p.apply_action(action))
        else {
            return;
        };
        if let PromptUpdate::Invalid(hint) = update {
            let _ = self
                .discord_out_tx
                .send(DiscordOutbound::InteractionEphemeral {
                    interaction_id: interaction.id,
                    interaction_token: interaction.token,
                    content: hint,
                })
                .await;
            return;
        }
        let respond = InteractionReply {
            id: interaction.id,
            token: interaction.token,
        };
        self.apply_prompt_update(&request_id, &channel_id, update, Some(respond))
            .await;
    }

    /// Sends the daemon frame for a completed prompt and refreshes its message: through the
    /// interaction response for button presses, or by editing the message (plus a short
    /// confirmation reply) for text replies.
    async fn apply_prompt_update(
        &mut self,
        request_id: &str,
        channel_id: &str,
        update: PromptUpdate,
        interaction: Option<InteractionReply>,
    ) {
        let from_text = interaction.is_none();
        let frame = match &update {
            PromptUpdate::Answered(answers) => {
                let Some(prompt) = self.prompts.get(request_id) else {
                    return;
                };
                Some(ClientFrame::AnswerQuestion {
                    session_id: prompt.session_id,
                    request_id: request_id.to_owned(),
                    answers: answers.clone(),
                })
            }
            PromptUpdate::PlanDecision(behavior) => {
                let Some(prompt) = self.prompts.get(request_id) else {
                    return;
                };
                Some(ClientFrame::RespondPermission {
                    session_id: prompt.session_id,
                    request_id: request_id.to_owned(),
                    behavior: behavior.clone(),
                })
            }
            PromptUpdate::Progress | PromptUpdate::AwaitingFeedback => None,
            PromptUpdate::Invalid(hint) => {
                if from_text {
                    self.reply(channel_id, hint.clone()).await;
                }
                return;
            }
        };

        if let Some(frame) = frame {
            let Some(prompt) = self.prompts.remove(request_id) else {
                return;
            };
            let note = prompt.outcome_note(&update, TextStyle::Discord);
            self.note_request_channel(channel_id);
            self.send_ws(frame).await;
            match interaction {
                Some(reply) => {
                    let base = self
                        .perm_messages
                        .remove(request_id)
                        .map_or(prompt.base_text, |(_, _, text)| text);
                    self.mark_resolved_locally(request_id);
                    let _ = self
                        .discord_out_tx
                        .send(DiscordOutbound::InteractionUpdate {
                            interaction_id: reply.id,
                            interaction_token: reply.token,
                            content: compose_message(&base, Some(&note), DISCORD_CHUNK_LIMIT),
                            components: None,
                        })
                        .await;
                }
                None => {
                    self.close_prompt_message(request_id.to_owned(), note).await;
                    self.mark_resolved_locally(request_id);
                    let text = match update {
                        PromptUpdate::PlanDecision(PermissionBehavior::Reject { .. }) => {
                            "Feedback sent; the agent keeps planning."
                        }
                        PromptUpdate::PlanDecision(_) => "Plan decision sent.",
                        _ => "Answer sent.",
                    };
                    self.reply(channel_id, text).await;
                }
            }
            return;
        }

        // Still open: re-render progress and remaining buttons.
        let Some(prompt) = self.prompts.get(request_id) else {
            return;
        };
        let status = prompt.status_text(TextStyle::Discord);
        let content = compose_message(&prompt.base_text, status.as_deref(), DISCORD_CHUNK_LIMIT);
        let components = prompt_components(prompt);
        let waiting = match &prompt.body {
            PromptBody::Question { questions, answers } => {
                let open: Vec<String> = answers
                    .iter()
                    .enumerate()
                    .filter(|(_, a)| a.is_none())
                    .map(|(i, _)| (i + 1).to_string())
                    .collect();
                Some(format!(
                    "Saved. Still waiting for question {} of {}.",
                    open.join(", "),
                    questions.len()
                ))
            }
            PromptBody::Plan { .. } => None,
        };
        match interaction {
            Some(reply) => {
                let _ = self
                    .discord_out_tx
                    .send(DiscordOutbound::InteractionUpdate {
                        interaction_id: reply.id,
                        interaction_token: reply.token,
                        content,
                        components: Some(components),
                    })
                    .await;
            }
            None => {
                if let Some((msg_channel, message_id, _)) = self.perm_messages.get(request_id) {
                    let _ = self
                        .discord_out_tx
                        .send(DiscordOutbound::EditMessage {
                            channel_id: msg_channel.clone(),
                            message_id: message_id.clone(),
                            content,
                            components,
                        })
                        .await;
                }
                if let Some(waiting) = waiting {
                    self.reply(channel_id, waiting).await;
                }
            }
        }
    }

    /// A prompt answered from this channel: a late `PermissionDecision` must not overwrite
    /// the answer note (and a still in-flight prompt is cleared when it lands).
    fn mark_resolved_locally(&mut self, request_id: &str) {
        if self.resolved_permissions.len() >= MAX_SEEN_PERMISSIONS {
            self.resolved_permissions.clear();
        }
        self.resolved_permissions
            .entry(request_id.to_owned())
            .or_insert_with(|| "**Answered.**".to_owned());
    }

    /// Takes a plain text message as the answer of a pending question / plan feedback in
    /// this channel. Returns `false` (message is chat as usual) when nothing is pending here.
    async fn try_answer_prompt(
        &mut self,
        channel_id: &str,
        reply_to: Option<&str>,
        text: &str,
    ) -> bool {
        if self.prompts.len() == 0 || !is_answer_candidate(text) {
            return false;
        }
        let replied = reply_to.and_then(|mid| {
            self.perm_messages
                .iter()
                .find(|(_, (c, m, _))| c == channel_id && m == mid)
                .map(|(id, _)| id.clone())
        });
        let chat = channel_id.to_owned();
        let Some(request_id) = self.prompts.text_target(&chat, replied.as_deref()) else {
            return false;
        };
        let Some(update) = self
            .prompts
            .get_mut(&request_id)
            .map(|p| p.apply_text(text))
        else {
            return false;
        };
        self.apply_prompt_update(&request_id, channel_id, update, None)
            .await;
        true
    }

    fn resolve_perm_custom_id(&self, data: &str) -> Option<DiscordPermCallback> {
        if let Some(decoded) = decode_perm_custom_id(data) {
            return Some(decoded);
        }
        let mut parts = data.splitn(4, ':');
        if parts.next()? != "perm" {
            return None;
        }
        let action = DiscordPermAction::parse_str(parts.next()?)?;
        if parts.next()? != "ref" {
            return None;
        }
        let alias = parts.next()?;
        let (session_id, request_id) = self.perm_aliases.get(alias)?;
        Some(DiscordPermCallback {
            action,
            session_id: *session_id,
            request_id: request_id.clone(),
        })
    }

    async fn handle_interaction(&mut self, interaction: DiscordInteractionCreate) {
        if interaction.kind != 3 {
            return;
        }
        let Some(ref channel_id) = interaction.channel_id else {
            return;
        };
        if !self.check_authorized(channel_id) {
            return;
        }
        if !is_sender_authorized(
            &self.config.allowed_user_ids,
            interaction.guild_id.is_none(),
            interaction.invoker_id(),
        ) {
            warn!(channel_id = %channel_id, "rejected Discord interaction from a user not in allowed_user_ids");
            return;
        }
        self.channel_is_dm
            .insert(channel_id.trim().to_owned(), interaction.guild_id.is_none());
        let Some(custom_id) = interaction
            .data
            .as_ref()
            .and_then(|d| d.custom_id.as_deref())
        else {
            return;
        };

        if let Some((token, action)) = decode_needs_button(custom_id) {
            let content = match self.needs_tokens.item_id(token).map(str::to_owned) {
                Some(item_id) => {
                    let label = action.kind().label();
                    let channel_id = channel_id.clone();
                    self.request_needs_act(&channel_id, item_id, action).await;
                    format!("{label}…")
                }
                None => "This list is outdated; send `/needs` again.".to_owned(),
            };
            let _ = self
                .discord_out_tx
                .send(DiscordOutbound::InteractionEphemeral {
                    interaction_id: interaction.id,
                    interaction_token: interaction.token,
                    content,
                })
                .await;
            return;
        }

        if let Some((token, action)) = decode_prompt_action(custom_id) {
            let token = token.to_owned();
            let channel_id = channel_id.clone();
            self.handle_prompt_interaction(interaction, channel_id, &token, action)
                .await;
            return;
        }

        let Some(parsed) = self.resolve_perm_custom_id(custom_id) else {
            warn!(
                custom_id,
                "invalid or expired Discord permission interaction"
            );
            let _ = self
                .discord_out_tx
                .send(DiscordOutbound::InteractionEphemeral {
                    interaction_id: interaction.id,
                    interaction_token: interaction.token,
                    content: "Permission request expired or invalid.".to_owned(),
                })
                .await;
            return;
        };

        self.perm_messages.remove(&parsed.request_id);
        self.send_ws(ClientFrame::RespondPermission {
            session_id: parsed.session_id,
            request_id: parsed.request_id,
            behavior: parsed.action.to_behavior(),
        })
        .await;

        let base_content = interaction
            .message
            .as_ref()
            .and_then(|m| m.content.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Permission request");
        let updated_content = format!("{base_content}\n\n**Decision:** {}", parsed.action.label());

        let _ = self
            .discord_out_tx
            .send(DiscordOutbound::InteractionUpdate {
                interaction_id: interaction.id,
                interaction_token: interaction.token,
                content: updated_content,
                components: None,
            })
            .await;
    }

    async fn handle_discord_message(&mut self, msg: DiscordMessageCreate) {
        if msg.author.bot == Some(true) {
            return;
        }
        if !self.check_authorized(&msg.channel_id) {
            self.request_dm_pairing(&msg).await;
            return;
        }
        if !is_sender_authorized(
            &self.config.allowed_user_ids,
            msg.guild_id.is_none(),
            Some(&msg.author.id),
        ) {
            warn!(channel_id = %msg.channel_id, "rejected Discord message from a user not in allowed_user_ids");
            return;
        }
        self.channel_is_dm
            .insert(msg.channel_id.trim().to_owned(), msg.guild_id.is_none());
        self.router
            .note_sender(msg.channel_id.trim(), Some(&msg.author.id));
        self.platform_status.note_inbound();
        if msg.guild_id.is_none() {
            self.continuity
                .note_dm_user(msg.channel_id.trim(), &msg.author.id);
        }

        let trimmed = msg.content.trim();

        // Download and forward ALL incoming Discord attachments (images, PDFs, Office docs, audio, video, archives, text).
        if !msg.attachments.is_empty() {
            self.handle_discord_attachments(&msg.channel_id, trimmed, msg.attachments)
                .await;
            return;
        }

        if trimmed.is_empty() {
            return;
        }

        if let Some(cmd) = parse_command(trimmed) {
            if let Some((buffered, attachments)) = self.debouncer.flush_key(&msg.channel_id) {
                self.dispatch_plain_text(&msg.channel_id, &buffered, attachments)
                    .await;
            }
            self.handle_command(&msg.channel_id, cmd).await;
            return;
        }

        let reply_to = msg
            .message_reference
            .as_ref()
            .and_then(|r| r.message_id.as_deref());
        if self
            .try_answer_prompt(&msg.channel_id, reply_to, trimmed)
            .await
        {
            return;
        }

        if self.debouncer.is_enabled() {
            self.debouncer.push(
                msg.channel_id.clone(),
                trimmed.to_owned(),
                Vec::new(),
                Instant::now(),
            );
            return;
        }

        self.dispatch_plain_text(&msg.channel_id, trimmed, Vec::new())
            .await;
    }

    async fn handle_discord_attachments(
        &self,
        channel_id: &str,
        content: &str,
        attachments: Vec<DiscordAttachment>,
    ) {
        let default_bot = self.default_bot_for(channel_id);
        let (target_bot, routed_text) = parse_bot_routing(content, &default_bot);
        let target_bot_owned = target_bot.to_owned();
        let text_owned = routed_text.to_owned();
        let channel_owned = channel_id.to_owned();
        let api = self.api.clone();
        let media_dir = self.media_dir.clone();
        let internal_tx = self.internal_tx.clone();

        tokio::spawn(async move {
            let mut downloaded: Vec<Attachment> = Vec::new();
            let mut warnings: Vec<String> = Vec::new();

            for item in attachments {
                if let Err(reason) = check_upload_size(item.size, MAX_INBOUND_ATTACHMENT_BYTES) {
                    warnings.push(format!("Skipped `{}`: {reason}", item.filename));
                    continue;
                }
                let dest = inbound_attachment_dest(
                    &media_dir,
                    "dc",
                    Some(&item.filename),
                    "attachment.bin",
                );
                match api
                    .download_attachment(&item.url, &dest, MAX_INBOUND_ATTACHMENT_BYTES)
                    .await
                {
                    Ok((saved_path, size_bytes)) => {
                        downloaded.push(build_attachment_from_download(
                            &saved_path,
                            size_bytes,
                            item.content_type.as_deref(),
                        ));
                    }
                    Err(err) => {
                        warn!(
                            channel_id = %channel_owned,
                            filename = %item.filename,
                            error = %err,
                            "failed to download Discord attachment"
                        );
                        warnings.push(format!("Failed to download `{}`: {err}", item.filename));
                    }
                }
            }

            // Voice messages and audio attachments are transcribed (shared voice module).
            let voice = hespa_voice::shared();
            let heard = transcribe_inbound_audio(&voice, &text_owned, downloaded).await;
            warnings.extend(heard.notices);

            if !warnings.is_empty() {
                let _ = internal_tx
                    .send(DiscordInternal::ReplyNotice {
                        channel_id: channel_owned.clone(),
                        text: warnings.join("\n"),
                    })
                    .await;
            }

            if !heard.attachments.is_empty() || !heard.text.is_empty() {
                let _ = internal_tx
                    .send(DiscordInternal::DispatchMessage {
                        channel_id: channel_owned,
                        target_bot: target_bot_owned,
                        text: heard.text,
                        attachments: heard.attachments,
                    })
                    .await;
            }
        });
    }

    async fn handle_internal_event(&mut self, event: DiscordInternal) {
        match event {
            DiscordInternal::DispatchMessage {
                channel_id,
                target_bot,
                text,
                attachments,
            } => {
                self.dispatch_to_bot(&channel_id, &target_bot, text, attachments)
                    .await;
            }
            DiscordInternal::ReplyNotice { channel_id, text } => {
                self.reply(&channel_id, text).await;
            }
            DiscordInternal::PermissionMessageSent {
                request_id,
                channel_id,
                message_id,
                prompt_text,
            } => {
                if let Some(note) = self.resolved_permissions.remove(&request_id) {
                    let _ = self
                        .discord_out_tx
                        .send(DiscordOutbound::ClearPermissionButtons {
                            channel_id,
                            message_id,
                            content: Some(compose_message(
                                &prompt_text,
                                Some(&note),
                                DISCORD_CHUNK_LIMIT,
                            )),
                        })
                        .await;
                    return;
                }
                if self.perm_messages.len() >= MAX_SEEN_PERMISSIONS {
                    self.perm_messages.clear();
                }
                self.perm_messages
                    .insert(request_id, (channel_id, message_id, prompt_text));
            }
            DiscordInternal::DeadLetter(dead) => {
                warn!(
                    channel_id = %dead.entry.target,
                    attempts = dead.entry.attempts,
                    reason = %dead.reason,
                    "Discord message undeliverable; reporting to the Inbox"
                );
                let bot = self.default_bot_for(&dead.entry.target);
                if let Some(frame) = dead.inbox_report(ChannelKind::Discord, Some(&bot)) {
                    self.send_ws(frame).await;
                }
            }
        }
    }

    async fn handle_command(&mut self, channel_id: &str, cmd: DiscordCommand) {
        self.prune_stale_waiters();
        let now = Instant::now();
        let default_bot = self.default_bot_for(channel_id);
        match cmd {
            DiscordCommand::Help => {
                self.reply(
                    channel_id,
                    format!(
                        "**Hespa** · default: `@{}`\n\n\
                         `/bots` · `/threads [bot]` · `/thread <title>` · `/main` · `/stop [bot]`\n\
                         `/model <name|default>` · `/effort <level>` · `/mode <mode>`\n\
                         `/goal <text>` | `status|pause|resume|clear|gate add <cmd>|gate clear`\n\
                         `/loop [interval] <prompt> [--times N|--forever]` | `status|pause|resume|stop`\n\
                         `/btw <question>` · `/bg <prompt>` · `/save [md|json|html]`\n\
                         `/kanban [list|create <title>|dispatch]`\n\
                         `/needs [<action> <id>]` · `/memory <query>` · `/status`\n\
                         `/voice on|off|status` (spoken replies)\n\n\
                         Prefix with `@bot` to target another bot.",
                        default_bot
                    ),
                )
                .await;
            }
            DiscordCommand::Status => {
                let text = self.format_status(channel_id);
                self.reply(channel_id, text).await;
            }
            DiscordCommand::Voice { arg } => {
                let key = voice_reply::chat_key("discord", channel_id);
                let text = voice_reply::handle_voice_command(&self.data_dir(), &key, &arg);
                self.reply(channel_id, text).await;
            }
            DiscordCommand::Bots => {
                if !self.connected {
                    self.reply(channel_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                self.note_request_channel(channel_id);
                self.pending_bots_cmd.push((now, channel_id.to_owned()));
                self.send_ws(ClientFrame::ListBots).await;
            }
            DiscordCommand::Threads { bot_name } => {
                if !self.connected {
                    self.reply(channel_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let target = bot_name.as_deref().unwrap_or(&default_bot);
                let Some(bot) = self.find_bot_by_name(target).cloned() else {
                    self.reply(channel_id, self.unknown_bot_hint(target)).await;
                    return;
                };
                self.note_request_channel(channel_id);
                self.pending_threads_cmd
                    .entry(bot.id)
                    .or_default()
                    .push((now, channel_id.to_owned()));
                self.send_ws(ClientFrame::ListSessions { bot_id: bot.id })
                    .await;
            }
            DiscordCommand::Thread { title } => {
                if !self.connected {
                    self.reply(channel_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (target_name, clean_title) = parse_bot_routing(&title, &default_bot);
                if clean_title.is_empty() {
                    self.reply(channel_id, "Usage: /thread <title>").await;
                    return;
                }
                let Some(bot) = self.find_bot_by_name(target_name).cloned() else {
                    self.reply(channel_id, self.unknown_bot_hint(target_name))
                        .await;
                    return;
                };
                let title_owned = clean_title.to_owned();
                self.note_request_channel(channel_id);
                self.pending_thread_creates
                    .entry((bot.id, title_owned.clone()))
                    .or_default()
                    .push((now, channel_id.to_owned()));
                self.send_ws(ClientFrame::CreateThread {
                    bot_id: bot.id,
                    title: title_owned,
                    worktree: false,
                    id: None,
                    untrusted: false,
                })
                .await;
            }
            DiscordCommand::Main => {
                if let Some(bot) = self.find_bot_by_name(&default_bot).cloned() {
                    self.select_main_session(channel_id, &bot);
                    self.reply(
                        channel_id,
                        format!("Switched back to main session for @{}.", bot.name),
                    )
                    .await;
                } else {
                    self.reply(channel_id, self.unknown_bot_hint(&default_bot))
                        .await;
                }
            }
            DiscordCommand::Stop { target_bot } => {
                if !self.connected {
                    self.reply(channel_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let target_name = target_bot.as_deref().unwrap_or(&default_bot);
                let (bot, session) = match self.resolve_active_session(channel_id, target_name) {
                    Ok(pair) => pair,
                    Err(hint) => {
                        self.reply(channel_id, hint).await;
                        return;
                    }
                };
                self.note_request_channel(channel_id);
                self.send_ws(ClientFrame::Interrupt {
                    session_id: session.id,
                })
                .await;
                self.reply(
                    channel_id,
                    format!("Interrupting active turn on @{}.", bot.name),
                )
                .await;
            }
            DiscordCommand::Model { arg } => {
                if !self.connected {
                    self.reply(channel_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (target_name, value) = parse_bot_routing(&arg, &default_bot);
                let Some(model_opt) = parse_model_arg(value) else {
                    self.reply(channel_id, "Usage: /model <name|default>").await;
                    return;
                };
                let Some(bot) = self.find_bot_by_name(target_name).cloned() else {
                    self.reply(channel_id, self.unknown_bot_hint(target_name))
                        .await;
                    return;
                };
                self.note_request_channel(channel_id);
                self.pending_bot_updates
                    .entry(bot.id)
                    .or_default()
                    .push((now, (channel_id.to_owned(), BotUpdateKind::Model)));
                self.send_ws(ClientFrame::UpdateBot {
                    bot_id: bot.id,
                    spec: UpdateBotSpec {
                        model: Some(model_opt),
                        ..UpdateBotSpec::default()
                    },
                })
                .await;
            }
            DiscordCommand::Effort { arg } => {
                if !self.connected {
                    self.reply(channel_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (target_name, value) = parse_bot_routing(&arg, &default_bot);
                let Some(effort) = parse_effort_arg(value) else {
                    self.reply(
                        channel_id,
                        "Usage: /effort <default|low|medium|high|xhigh|max>",
                    )
                    .await;
                    return;
                };
                let Some(bot) = self.find_bot_by_name(target_name).cloned() else {
                    self.reply(channel_id, self.unknown_bot_hint(target_name))
                        .await;
                    return;
                };
                self.note_request_channel(channel_id);
                self.pending_bot_updates
                    .entry(bot.id)
                    .or_default()
                    .push((now, (channel_id.to_owned(), BotUpdateKind::Effort)));
                self.send_ws(ClientFrame::UpdateBot {
                    bot_id: bot.id,
                    spec: UpdateBotSpec {
                        effort: Some(effort),
                        ..UpdateBotSpec::default()
                    },
                })
                .await;
            }
            DiscordCommand::Mode { arg } => {
                if !self.connected {
                    self.reply(channel_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (target_name, value) = parse_bot_routing(&arg, &default_bot);
                let Some(permissions) = parse_permission_mode_arg(value) else {
                    self.reply(channel_id, "Usage: /mode <bypass|acceptEdits|plan|manual>")
                        .await;
                    return;
                };
                let Some(bot) = self.find_bot_by_name(target_name).cloned() else {
                    self.reply(channel_id, self.unknown_bot_hint(target_name))
                        .await;
                    return;
                };
                self.note_request_channel(channel_id);
                self.pending_bot_updates
                    .entry(bot.id)
                    .or_default()
                    .push((now, (channel_id.to_owned(), BotUpdateKind::Mode)));
                self.send_ws(ClientFrame::UpdateBot {
                    bot_id: bot.id,
                    spec: UpdateBotSpec {
                        permissions: Some(permissions),
                        ..UpdateBotSpec::default()
                    },
                })
                .await;
            }
            DiscordCommand::Memory { query } => {
                if !self.connected {
                    self.reply(channel_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let trimmed = query.trim();
                if trimmed.is_empty() {
                    self.reply(channel_id, "Usage: /memory <query>").await;
                    return;
                }
                let (bot_id, clean_query) = if trimmed.starts_with('@') {
                    let (maybe_bot, rest) = parse_bot_routing(trimmed, &default_bot);
                    if !rest.is_empty()
                        && let Some(bot) = self.find_bot_by_name(maybe_bot)
                    {
                        (Some(bot.id), rest.to_owned())
                    } else {
                        (None, trimmed.to_owned())
                    }
                } else {
                    (None, trimmed.to_owned())
                };
                self.note_request_channel(channel_id);
                self.pending_memory_recalls
                    .entry(clean_query.clone())
                    .or_default()
                    .push((now, channel_id.to_owned()));
                self.send_ws(ClientFrame::RecallMemory {
                    query: clean_query,
                    bot_id,
                    as_of: None,
                    limit: MEMORY_RECALL_LIMIT,
                })
                .await;
            }
            DiscordCommand::Goal { arg } => {
                if !self.connected {
                    self.reply(channel_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (target_name, rest) = parse_bot_routing(&arg, &default_bot);
                let parsed = match parse_goal_arg(rest) {
                    Ok(cmd) => cmd,
                    Err(usage) => {
                        self.reply(channel_id, usage).await;
                        return;
                    }
                };
                let (_bot, session) = match self.resolve_active_session(channel_id, target_name) {
                    Ok(pair) => pair,
                    Err(hint) => {
                        self.reply(channel_id, hint).await;
                        return;
                    }
                };
                self.note_request_channel(channel_id);
                self.session_origin_channel
                    .insert(session.id, channel_id.to_owned());
                self.ensure_subscribed(session.id, session.last_seq).await;
                self.pending_goal_cmds
                    .entry(session.id)
                    .or_default()
                    .push((now, channel_id.to_owned()));
                match parsed {
                    ParsedGoalCmd::Action(action) => {
                        self.send_ws(ClientFrame::GoalAction {
                            session_id: session.id,
                            action,
                        })
                        .await;
                    }
                    ParsedGoalCmd::Set {
                        objective,
                        contract,
                        max_turns,
                    } => {
                        self.send_ws(ClientFrame::SetGoal {
                            session_id: session.id,
                            objective,
                            contract,
                            subgoals: Vec::new(),
                            quality_gates: Vec::new(),
                            max_turns,
                        })
                        .await;
                    }
                }
            }
            DiscordCommand::Loop { arg } => {
                if !self.connected {
                    self.reply(channel_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (target_name, rest) = parse_bot_routing(&arg, &default_bot);
                let parsed = match parse_loop_arg(rest) {
                    Ok(cmd) => cmd,
                    Err(usage) => {
                        self.reply(channel_id, usage).await;
                        return;
                    }
                };
                let (_bot, session) = match self.resolve_active_session(channel_id, target_name) {
                    Ok(pair) => pair,
                    Err(hint) => {
                        self.reply(channel_id, hint).await;
                        return;
                    }
                };
                self.note_request_channel(channel_id);
                self.session_origin_channel
                    .insert(session.id, channel_id.to_owned());
                self.ensure_subscribed(session.id, session.last_seq).await;
                self.pending_loop_cmds
                    .entry(session.id)
                    .or_default()
                    .push((now, channel_id.to_owned()));
                match parsed {
                    ParsedLoopCmd::Action(action) => {
                        self.send_ws(ClientFrame::LoopAction {
                            session_id: session.id,
                            action,
                        })
                        .await;
                    }
                    ParsedLoopCmd::Set {
                        prompt,
                        interval_secs,
                        max_ticks,
                    } => {
                        self.send_ws(ClientFrame::SetLoop {
                            session_id: session.id,
                            prompt,
                            interval_secs,
                            max_ticks,
                        })
                        .await;
                    }
                }
            }
            DiscordCommand::Btw { question } => {
                if !self.connected {
                    self.reply(channel_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (target_name, clean_q) = parse_bot_routing(&question, &default_bot);
                if clean_q.is_empty() {
                    self.reply(channel_id, "Usage: /btw <question>").await;
                    return;
                }
                let clean_q_owned = clean_q.to_owned();
                let (_bot, session) = match self.resolve_active_session(channel_id, target_name) {
                    Ok(pair) => pair,
                    Err(hint) => {
                        self.reply(channel_id, hint).await;
                        return;
                    }
                };
                self.note_request_channel(channel_id);
                self.session_origin_channel
                    .insert(session.id, channel_id.to_owned());
                self.pending_btw_cmds
                    .entry(session.id)
                    .or_default()
                    .push((now, channel_id.to_owned()));
                self.send_ws(ClientFrame::AskBtw {
                    session_id: session.id,
                    question: clean_q_owned,
                })
                .await;
            }
            DiscordCommand::Bg { prompt } => {
                if !self.connected {
                    self.reply(channel_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (target_name, clean_prompt) = parse_bot_routing(&prompt, &default_bot);
                if clean_prompt.is_empty() {
                    self.reply(channel_id, "Usage: /bg <prompt>").await;
                    return;
                }
                let clean_prompt_owned = clean_prompt.to_owned();
                let Some(bot) = self.find_bot_by_name(target_name).cloned() else {
                    self.reply(channel_id, self.unknown_bot_hint(target_name))
                        .await;
                    return;
                };
                self.note_request_channel(channel_id);
                self.pending_bg_starts
                    .entry(bot.id)
                    .or_default()
                    .push((now, channel_id.to_owned()));
                self.send_ws(ClientFrame::RunBackground {
                    bot_id: bot.id,
                    prompt: clean_prompt_owned,
                    title: None,
                })
                .await;
            }
            DiscordCommand::Needs { arg } => {
                if !self.connected {
                    self.reply(channel_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                match parse_needs_arg(&arg) {
                    Ok(ParsedNeedsCmd::List) => {
                        self.note_request_channel(channel_id);
                        self.pending_needs_list.push((now, channel_id.to_owned()));
                        self.send_ws(ClientFrame::ListNeedsYou {
                            include_remote: false,
                        })
                        .await;
                    }
                    Ok(ParsedNeedsCmd::Act { query, action }) => {
                        match self.needs_tokens.resolve(&query) {
                            Ok(item_id) => {
                                self.request_needs_act(channel_id, item_id, action).await;
                            }
                            Err(err) => self.reply(channel_id, err).await,
                        }
                    }
                    Err(_) => self.reply(channel_id, NEEDS_USAGE).await,
                }
            }
            DiscordCommand::Kanban { arg } => {
                if !self.connected {
                    self.reply(channel_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let parsed = match parse_kanban_arg(&arg) {
                    Ok(cmd) => cmd,
                    Err(usage) => {
                        self.reply(channel_id, usage).await;
                        return;
                    }
                };
                self.note_request_channel(channel_id);
                match parsed {
                    ParsedKanbanCmd::List { board } => {
                        self.pending_kanban_list.push((now, channel_id.to_owned()));
                        self.send_ws(ClientFrame::ListKanban { board }).await;
                    }
                    ParsedKanbanCmd::Create {
                        target_bot,
                        title,
                        body,
                    } => {
                        let assignee_bot_id = match target_bot {
                            Some(ref name) => {
                                let Some(bot) = self.find_bot_by_name(name) else {
                                    self.reply(channel_id, self.unknown_bot_hint(name)).await;
                                    return;
                                };
                                Some(bot.id)
                            }
                            None => None,
                        };
                        self.pending_kanban_create
                            .push((now, channel_id.to_owned()));
                        self.send_ws(ClientFrame::CreateKanbanTask {
                            board: None,
                            title,
                            body,
                            assignee_bot_id,
                            reviewer_bot_id: None,
                            workspace_mode: KanbanWorkspaceMode::BotCwd,
                            parent_ids: Vec::new(),
                            goal_mode: false,
                            quality_gate_cmd: None,
                        })
                        .await;
                    }
                    ParsedKanbanCmd::Dispatch { board } => {
                        self.pending_kanban_list.push((now, channel_id.to_owned()));
                        self.send_ws(ClientFrame::DispatchKanban { board }).await;
                    }
                }
            }
            DiscordCommand::Save { arg } => {
                if !self.connected {
                    self.reply(channel_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (target_name, fmt_arg) = parse_bot_routing(&arg, &default_bot);
                let Some(format) = parse_export_format_arg(fmt_arg) else {
                    self.reply(channel_id, SAVE_USAGE).await;
                    return;
                };
                let (_bot, session) = match self.resolve_active_session(channel_id, target_name) {
                    Ok(pair) => pair,
                    Err(hint) => {
                        self.reply(channel_id, hint).await;
                        return;
                    }
                };
                self.note_request_channel(channel_id);
                self.session_origin_channel
                    .insert(session.id, channel_id.to_owned());
                self.pending_exports
                    .entry(session.id)
                    .or_default()
                    .push((now, channel_id.to_owned()));
                self.send_ws(ClientFrame::ExportSession {
                    session_id: session.id,
                    format,
                    redact_secrets: true,
                })
                .await;
            }
        }
    }

    async fn dispatch_to_bot(
        &mut self,
        channel_id: &str,
        target_bot: &str,
        text: String,
        attachments: Vec<Attachment>,
    ) {
        self.prune_stale_waiters();
        if !self.connected {
            self.reply(
                channel_id,
                "Hespa daemon is currently disconnected. Please retry once it reconnects.",
            )
            .await;
            return;
        }

        let now = Instant::now();
        if !self.bots_loaded {
            self.note_request_channel(channel_id);
            self.pending_bot_dispatches.push((
                now,
                PendingDispatch {
                    channel_id: channel_id.to_owned(),
                    target_bot: target_bot.to_owned(),
                    text,
                    attachments,
                },
            ));
            self.send_ws(ClientFrame::ListBots).await;
            return;
        }

        let Some(bot) = self.find_bot_by_name(target_bot).cloned() else {
            self.reply(channel_id, self.unknown_bot_hint(target_bot))
                .await;
            return;
        };

        let Some(sessions) = self.sessions_by_bot.get(&bot.id) else {
            self.note_request_channel(channel_id);
            self.pending_session_dispatches
                .entry(bot.id)
                .or_default()
                .push((
                    now,
                    PendingDispatch {
                        channel_id: channel_id.to_owned(),
                        target_bot: bot.name.clone(),
                        text,
                        attachments,
                    },
                ));
            self.send_ws(ClientFrame::ListSessions { bot_id: bot.id })
                .await;
            return;
        };

        let pin = self.session_pin_for(channel_id, &bot.name);
        let active_session = pick_session(
            sessions,
            self.chat_thread(channel_id, bot.id),
            pin.as_deref(),
        )
        .cloned();

        let Some(session) = active_session else {
            self.reply(
                channel_id,
                format!("Bot @{} has no active session available.", bot.name),
            )
            .await;
            return;
        };

        self.note_request_channel(channel_id);
        self.session_origin_channel
            .insert(session.id, channel_id.to_owned());
        self.continuity.note_sent(session.id, channel_id);
        self.ensure_subscribed(session.id, session.last_seq).await;
        self.sent_text_in_turn.remove(&session.id);
        self.send_typing(channel_id).await;

        self.send_ws(ClientFrame::SendMessage {
            session_id: session.id,
            delivery_id: Uuid::new_v4(),
            text,
            mode: InboxMode::Queue,
            attachments,
            untrusted: false,
        })
        .await;
    }

    async fn ensure_subscribed(&mut self, session_id: Uuid, fallback_seq: i64) {
        if self.subscribed_sessions.insert(session_id) {
            let after_seq = self
                .session_last_seq
                .get(&session_id)
                .copied()
                .unwrap_or(fallback_seq);
            self.send_ws(ClientFrame::Subscribe {
                session_id,
                after_seq,
            })
            .await;
        }
    }

    fn unknown_bot_hint(&self, name: &str) -> String {
        if self.bots.is_empty() {
            format!("Bot @{name} not found (no bots configured on daemon).")
        } else {
            let names: Vec<&str> = self.bots.iter().map(|b| b.name.as_str()).collect();
            format!(
                "Bot @{name} not found. Available bots: {}",
                names.join(", ")
            )
        }
    }

    fn format_bots_list(&self) -> String {
        if self.bots.is_empty() {
            return "No bots configured on the Hespa daemon.".to_owned();
        }
        let mut lines = vec![format!("**Bots ({}):**", self.bots.len())];
        for bot in &self.bots {
            let default_tag = if bot.name.eq_ignore_ascii_case(&self.config.default_bot) {
                " (default)"
            } else {
                ""
            };
            let model_tag = bot
                .model
                .as_deref()
                .map(|m| format!(" · {m}"))
                .unwrap_or_default();
            lines.push(format!(
                "• `@{} [{}{}]`{}",
                bot.name,
                bot.engine.display_name(),
                model_tag,
                default_tag
            ));
        }
        lines.join("\n")
    }

    fn format_threads_list(&self, channel_id: &str, bot_id: Uuid) -> String {
        let bot_name = self
            .bot_name_by_id(bot_id)
            .unwrap_or(&self.config.default_bot);
        let active_id = self.chat_thread(channel_id, bot_id);
        let sessions = self
            .sessions_by_bot
            .get(&bot_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);

        let threads: Vec<&Session> = sessions
            .iter()
            .filter(|s| s.kind == SessionKind::Thread)
            .collect();

        if threads.is_empty() {
            return format!(
                "No threads yet for @{bot_name}. Use `/thread <title>` to open a new thread."
            );
        }

        let mut lines = vec![format!("**Threads for @{bot_name} ({}):**", threads.len())];
        for thread in threads {
            let marker = if active_id == Some(thread.id) {
                " [active]"
            } else {
                ""
            };
            lines.push(format!(
                "• {}{} ({})",
                thread.title,
                marker,
                thread.status.as_str()
            ));
        }
        lines.push(
            "Use `/thread <title>` to open one, or `/main` to return to main chat.".to_owned(),
        );
        lines.join("\n")
    }

    fn format_status(&self, channel_id: &str) -> String {
        let conn = if self.connected {
            "connected"
        } else {
            "disconnected (reconnecting)"
        };
        let mut lines = vec![format!("Daemon: {conn}")];
        if let Some(info) = &self.daemon_info {
            lines.push(format!(
                "Host: {} (v{})",
                info.host_name, info.daemon_version
            ));
            if let Some(cv) = &info.claude_version {
                lines.push(format!("Claude CLI: {cv}"));
            }
            if !info.engines.is_empty() {
                let summary: Vec<String> = info
                    .engines
                    .iter()
                    .map(|e| {
                        let state = if e.available { "ok" } else { "missing" };
                        format!("{}: {state}", e.engine.display_name())
                    })
                    .collect();
                lines.push(format!("Engines: {}", summary.join(", ")));
            }
            if info.active_goals_count > 0
                || info.active_loops_count > 0
                || info.kanban_open_count > 0
                || info.hooks_count > 0
            {
                lines.push(format!(
                    "v5: {} goals · {} loops · {} kanban open · {} hooks",
                    info.active_goals_count,
                    info.active_loops_count,
                    info.kanban_open_count,
                    info.hooks_count
                ));
            }
        }
        let default_bot = self.default_bot_for(channel_id);
        lines.push(format!(
            "Bots: {} (default: @{default_bot})",
            self.bots.len(),
        ));
        if let Some(bot) = self.find_bot_by_name(&default_bot)
            && let Some(active_sid) = self.chat_thread(channel_id, bot.id)
            && let Some(title) = self
                .sessions_by_bot
                .get(&bot.id)
                .and_then(|list| list.iter().find(|s| s.id == active_sid))
                .map(|s| s.title.as_str())
        {
            lines.push(format!("Active thread: {title}"));
        }
        lines.join("\n")
    }
}

// ============================================================================
// Background Tasks (Local Daemon WS Supervisor, Discord Gateway v10, Sender)
// ============================================================================

fn ws_backoff_delay(attempt: u32) -> Duration {
    let idx = (attempt as usize).min(WS_BACKOFF_MS.len().saturating_sub(1));
    Duration::from_millis(WS_BACKOFF_MS[idx])
}

fn gateway_backoff_delay(attempt: u32) -> Duration {
    let idx = (attempt as usize).min(GATEWAY_BACKOFF_SECS.len().saturating_sub(1));
    Duration::from_secs(GATEWAY_BACKOFF_SECS[idx])
}

async fn sleep_or_shutdown(delay: Duration, shutdown_rx: &mut watch::Receiver<bool>) -> bool {
    tokio::select! {
        () = tokio::time::sleep(delay) => false,
        changed = shutdown_rx.changed() => changed.is_err() || *shutdown_rx.borrow(),
    }
}

fn spawn_ws_supervisor(
    ws_url: String,
    auth_token: Option<String>,
    mut out_rx: mpsc::Receiver<ClientFrame>,
    ev_tx: mpsc::Sender<WsBridgeEvent>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut attempt: u32 = 0;

        loop {
            if *shutdown_rx.borrow() {
                break;
            }

            let connect_res = tokio::select! {
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                    continue;
                }
                res = connect_daemon_ws(&ws_url, auth_token.as_deref()) => res,
            };

            let Ok((ws, _)) = connect_res else {
                let delay = ws_backoff_delay(attempt);
                attempt = attempt.saturating_add(1);
                debug!(?delay, "daemon WebSocket connect failed; backing off");
                if sleep_or_shutdown(delay, &mut shutdown_rx).await {
                    break;
                }
                continue;
            };

            attempt = 0;
            let (mut ws_tx, mut ws_rx) = ws.split();

            let bootstrap = [
                ClientFrame::Hello {
                    protocol_version: PROTOCOL_VERSION,
                    client_name: "hespa-discord".to_owned(),
                    client_version: env!("CARGO_PKG_VERSION").to_owned(),
                    features: vec![
                        FEATURE_INTERACTIVE_PROMPTS.to_owned(),
                        FEATURE_CHANNEL_DELIVERY.to_owned(),
                        FEATURE_IDENTITY_LINKS.to_owned(),
                    ],
                },
                ClientFrame::ListBots,
            ];

            let mut bootstrap_ok = true;
            for frame in bootstrap {
                if let Ok(json) = serde_json::to_string(&frame)
                    && ws_tx.send(Message::Text(json.into())).await.is_err()
                {
                    bootstrap_ok = false;
                    break;
                }
            }

            if !bootstrap_ok {
                let delay = ws_backoff_delay(attempt);
                attempt = attempt.saturating_add(1);
                if sleep_or_shutdown(delay, &mut shutdown_rx).await {
                    break;
                }
                continue;
            }

            if ev_tx.send(WsBridgeEvent::Connected).await.is_err() {
                break;
            }

            let mut ping_ticker = tokio::time::interval(WS_HEARTBEAT_INTERVAL);
            ping_ticker.tick().await;

            loop {
                tokio::select! {
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            let _ = ws_tx.send(Message::Close(None)).await;
                            return;
                        }
                    }
                    _ = ping_ticker.tick() => {
                        if let Ok(json) = serde_json::to_string(&ClientFrame::Ping)
                            && ws_tx.send(Message::Text(json.into())).await.is_err()
                        {
                            break;
                        }
                    }
                    maybe_out = out_rx.recv() => {
                        match maybe_out {
                            Some(frame) => {
                                if let Ok(json) = serde_json::to_string(&frame)
                                    && ws_tx.send(Message::Text(json.into())).await.is_err()
                                {
                                    break;
                                }
                            }
                            None => {
                                let _ = ws_tx.send(Message::Close(None)).await;
                                return;
                            }
                        }
                    }
                    maybe_in = ws_rx.next() => {
                        match maybe_in {
                            Some(Ok(Message::Text(raw))) => {
                                match serde_json::from_str::<ServerFrame>(raw.as_str()) {
                                    Ok(frame) => {
                                        if ev_tx.send(WsBridgeEvent::Frame(Box::new(frame))).await.is_err() {
                                            return;
                                        }
                                    }
                                    Err(err) => {
                                        warn!(error = %err, "Discord bridge failed to decode ServerFrame");
                                    }
                                }
                            }
                            Some(Ok(Message::Ping(payload))) => {
                                if ws_tx.send(Message::Pong(payload)).await.is_err() {
                                    break;
                                }
                            }
                            Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                            _ => {}
                        }
                    }
                }
            }

            if ev_tx.send(WsBridgeEvent::Disconnected).await.is_err() {
                break;
            }

            let delay = ws_backoff_delay(attempt);
            attempt = attempt.saturating_add(1);
            if sleep_or_shutdown(delay, &mut shutdown_rx).await {
                break;
            }
        }
    })
}

/// Outgoing commands sent from the heartbeat task to the Gateway WebSocket writer.
#[derive(Debug)]
enum GatewayOut {
    Heartbeat(Value),
    ZombieReconnect,
}

fn spawn_gateway_heartbeat_task(
    interval_ms: u64,
    seq_rx: watch::Receiver<Option<u64>>,
    ack_flag: Arc<AtomicBool>,
    out_tx: mpsc::Sender<GatewayOut>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let interval = Duration::from_millis(interval_ms.max(1_000));
        // Initial short jitter before first heartbeat per Discord Gateway v10 guidance.
        let initial_wait = (interval / 4).min(Duration::from_secs(5));
        tokio::time::sleep(initial_wait).await;

        let mut ticker = tokio::time::interval(interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        loop {
            ticker.tick().await;
            if !ack_flag.swap(false, Ordering::SeqCst) {
                warn!("Discord Gateway missed Heartbeat ACK; triggering reconnect");
                let _ = out_tx.send(GatewayOut::ZombieReconnect).await;
                break;
            }
            let seq = *seq_rx.borrow();
            let payload = build_heartbeat_payload(seq);
            if out_tx.send(GatewayOut::Heartbeat(payload)).await.is_err() {
                break;
            }
        }
    })
}

fn spawn_discord_gateway(
    gateway_url: String,
    token: BotToken,
    event_tx: mpsc::Sender<DiscordGatewayEvent>,
    mut shutdown_rx: watch::Receiver<bool>,
    status: PlatformStatus,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut attempt: u32 = 0;
        let mut self_user_id: Option<String> = None;
        let mut session_id: Option<String> = None;
        let mut resume_gateway_url: Option<String> = None;
        let mut last_seq: Option<u64> = None;
        let mut should_resume = false;

        loop {
            if *shutdown_rx.borrow() {
                break;
            }

            let can_resume = should_resume && session_id.is_some() && last_seq.is_some();
            let connect_url = if can_resume {
                resume_gateway_url
                    .as_deref()
                    .map(normalize_gateway_url)
                    .unwrap_or_else(|| gateway_url.clone())
            } else {
                gateway_url.clone()
            };

            let connect_res = tokio::select! {
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                    continue;
                }
                res = tokio_tungstenite::connect_async(&connect_url) => res,
            };

            let (ws, _) = match connect_res {
                Ok(pair) => pair,
                Err(err) => {
                    let delay = gateway_backoff_delay(attempt);
                    attempt = attempt.saturating_add(1);
                    warn!(error = %err, ?delay, "Discord Gateway connect failed; backing off");
                    status.degraded(format!("Gateway connect failed: {err}"));
                    if sleep_or_shutdown(delay, &mut shutdown_rx).await {
                        break;
                    }
                    continue;
                }
            };

            info!(resuming = can_resume, "connected to Discord Gateway v10");
            attempt = 0;

            let (mut gw_tx, mut gw_rx) = ws.split();
            let (seq_tx, seq_rx) = watch::channel::<Option<u64>>(last_seq);
            let (hb_out_tx, mut hb_out_rx) = mpsc::channel::<GatewayOut>(16);
            let ack_flag = Arc::new(AtomicBool::new(true));
            let mut heartbeat_task: Option<tokio::task::JoinHandle<()>> = None;
            let mut fatal_close = false;
            let mut next_resume = false;

            loop {
                tokio::select! {
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            if let Some(task) = heartbeat_task.take() {
                                task.abort();
                            }
                            let _ = gw_tx.send(Message::Close(None)).await;
                            return;
                        }
                    }
                    maybe_hb = hb_out_rx.recv() => {
                        match maybe_hb {
                            Some(GatewayOut::Heartbeat(payload)) => {
                                if let Ok(raw) = serde_json::to_string(&payload)
                                    && gw_tx.send(Message::Text(raw.into())).await.is_err()
                                {
                                    next_resume = true;
                                    break;
                                }
                            }
                            Some(GatewayOut::ZombieReconnect) | None => {
                                next_resume = true;
                                break;
                            }
                        }
                    }
                    maybe_frame = gw_rx.next() => {
                        match maybe_frame {
                            Some(Ok(Message::Text(raw))) => {
                                let payload: GatewayPayload = match serde_json::from_str(raw.as_str()) {
                                    Ok(p) => p,
                                    Err(err) => {
                                        warn!(error = %err, "failed to decode Discord Gateway payload");
                                        continue;
                                    }
                                };

                                if let Some(s) = payload.s {
                                    last_seq = Some(s);
                                    let _ = seq_tx.send(Some(s));
                                }

                                match payload.op {
                                    OP_HELLO => {
                                        let Some(hello) = payload
                                            .d
                                            .and_then(|d| serde_json::from_value::<GatewayHello>(d).ok())
                                        else {
                                            warn!("Discord Gateway HELLO missing heartbeat_interval");
                                            break;
                                        };
                                        debug!(
                                            heartbeat_interval_ms = hello.heartbeat_interval,
                                            "received Discord Gateway HELLO"
                                        );
                                        if let Some(old_task) = heartbeat_task.take() {
                                            old_task.abort();
                                        }
                                        ack_flag.store(true, Ordering::SeqCst);
                                        heartbeat_task = Some(spawn_gateway_heartbeat_task(
                                            hello.heartbeat_interval,
                                            seq_rx.clone(),
                                            Arc::clone(&ack_flag),
                                            hb_out_tx.clone(),
                                        ));

                                        let auth_frame = if can_resume
                                            && let (Some(sid), Some(seq)) = (session_id.as_deref(), last_seq)
                                        {
                                            info!(seq, "sending Discord Gateway RESUME (op 6)");
                                            build_resume_payload(token.as_str(), sid, seq)
                                        } else {
                                            build_identify_payload(&token)
                                        };
                                        if let Ok(auth_raw) = serde_json::to_string(&auth_frame)
                                            && gw_tx.send(Message::Text(auth_raw.into())).await.is_err()
                                        {
                                            next_resume = true;
                                            break;
                                        }
                                    }
                                    OP_HEARTBEAT => {
                                        let hb = build_heartbeat_payload(*seq_rx.borrow());
                                        if let Ok(hb_raw) = serde_json::to_string(&hb)
                                            && gw_tx.send(Message::Text(hb_raw.into())).await.is_err()
                                        {
                                            next_resume = true;
                                            break;
                                        }
                                    }
                                    OP_HEARTBEAT_ACK => {
                                        ack_flag.store(true, Ordering::SeqCst);
                                    }
                                    OP_RECONNECT => {
                                        info!("Discord Gateway requested reconnect (op 7); will RESUME");
                                        next_resume = true;
                                        break;
                                    }
                                    OP_INVALID_SESSION => {
                                        let resumable = payload
                                            .d
                                            .as_ref()
                                            .and_then(Value::as_bool)
                                            .unwrap_or(false);
                                        if resumable {
                                            warn!("Discord Gateway invalid session (op 9, resumable); attempting RESUME");
                                            next_resume = true;
                                        } else {
                                            warn!("Discord Gateway invalid session (op 9, non-resumable); clearing session state");
                                            session_id = None;
                                            resume_gateway_url = None;
                                            last_seq = None;
                                            next_resume = false;
                                        }
                                        break;
                                    }
                                    OP_DISPATCH => {
                                        match payload.t.as_deref() {
                                            Some("READY") => {
                                                if let Some(ready) = payload
                                                    .d
                                                    .and_then(|d| serde_json::from_value::<GatewayReady>(d).ok())
                                                {
                                                    info!(
                                                        bot_user_id = %ready.user.id,
                                                        username = ready.user.username.as_deref().unwrap_or("unknown"),
                                                        "Discord Gateway READY"
                                                    );
                                                    status.set_account(
                                                        ready
                                                            .user
                                                            .username
                                                            .clone()
                                                            .unwrap_or_else(|| ready.user.id.clone()),
                                                    );
                                                    status.connected();
                                                    self_user_id = Some(ready.user.id);
                                                    if ready.session_id.is_some() {
                                                        session_id = ready.session_id;
                                                    }
                                                    if ready.resume_gateway_url.is_some() {
                                                        resume_gateway_url = ready.resume_gateway_url;
                                                    }
                                                }
                                            }
                                            Some("RESUMED") => {
                                                info!("Discord Gateway session RESUMED");
                                                status.connected();
                                            }
                                            Some("MESSAGE_CREATE") => {
                                                if let Some(data) = payload.d
                                                    && let Ok(msg) = serde_json::from_value::<DiscordMessageCreate>(data)
                                                    && !should_ignore_message(&msg, self_user_id.as_deref())
                                                    && event_tx.send(DiscordGatewayEvent::Message(msg)).await.is_err()
                                                {
                                                    if let Some(task) = heartbeat_task.take() {
                                                        task.abort();
                                                    }
                                                    return;
                                                }
                                            }
                                            Some("INTERACTION_CREATE") => {
                                                if let Some(data) = payload.d
                                                    && let Ok(interaction) = serde_json::from_value::<DiscordInteractionCreate>(data)
                                                    && interaction.kind == 3
                                                    && event_tx.send(DiscordGatewayEvent::Interaction(interaction)).await.is_err()
                                                {
                                                    if let Some(task) = heartbeat_task.take() {
                                                        task.abort();
                                                    }
                                                    return;
                                                }
                                            }
                                            _ => {}
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            Some(Ok(Message::Ping(data))) => {
                                if gw_tx.send(Message::Pong(data)).await.is_err() {
                                    next_resume = true;
                                    break;
                                }
                            }
                            Some(Ok(Message::Close(frame))) => {
                                let close_code: Option<u16> =
                                    frame.as_ref().map(|f| u16::from(f.code));
                                if let Some(code) = close_code
                                    && is_fatal_gateway_close_code(code)
                                {
                                    error!(
                                        code,
                                        reason = frame.as_ref().map(|f| f.reason.as_str()).unwrap_or(""),
                                        "Discord Gateway closed with fatal code; stopping bridge reconnect loop (check bot token and MESSAGE_CONTENT intent)"
                                    );
                                    status.failed(format!(
                                        "Gateway closed with fatal code {code}: check the bot token and the MESSAGE_CONTENT intent"
                                    ));
                                    fatal_close = true;
                                    break;
                                }
                                warn!(?frame, "Discord Gateway closed connection; will reconnect");
                                status.degraded("Gateway closed the connection; reconnecting");
                                next_resume = true;
                                break;
                            }
                            Some(Err(err)) => {
                                warn!(error = %err, "Discord Gateway stream error; will reconnect");
                                status.degraded(format!("Gateway stream error: {err}; reconnecting"));
                                next_resume = true;
                                break;
                            }
                            None => {
                                warn!("Discord Gateway stream ended; will reconnect");
                                status.degraded("Gateway stream ended; reconnecting");
                                next_resume = true;
                                break;
                            }
                            _ => {}
                        }
                    }
                }
            }

            if let Some(task) = heartbeat_task.take() {
                task.abort();
            }

            if fatal_close {
                return;
            }

            should_resume = next_resume && session_id.is_some() && last_seq.is_some();

            let delay = gateway_backoff_delay(attempt);
            attempt = attempt.saturating_add(1);
            if sleep_or_shutdown(delay, &mut shutdown_rx).await {
                break;
            }
        }
    })
}

/// Notifies the bridge once a permission prompt is on screen so its buttons can be cleared.
async fn notify_discord_prompt_sent(
    internal_tx: &mpsc::Sender<DiscordInternal>,
    request_id: Option<String>,
    channel_id: String,
    message_id: Option<String>,
    prompt_text: String,
) {
    if let (Some(request_id), Some(message_id)) = (request_id, message_id) {
        let _ = internal_tx
            .send(DiscordInternal::PermissionMessageSent {
                request_id,
                channel_id,
                message_id,
                prompt_text,
            })
            .await;
    }
}

/// First delivery attempt; on failure only the undelivered chunks are queued for retry.
async fn send_or_enqueue_discord(
    api: &DiscordApi,
    queue: &mut OutboundQueue,
    internal_tx: &mpsc::Sender<DiscordInternal>,
    item: OutboundItem,
) {
    let chunks = discord_chunks(&item.text);
    match api
        .send_chunks(&item.target, &chunks, item.markup.as_ref())
        .await
    {
        Ok(message_id) => {
            notify_discord_prompt_sent(
                internal_tx,
                item.request_id,
                item.target,
                message_id,
                item.text,
            )
            .await;
        }
        Err(err) => {
            warn!(
                channel_id = %item.target,
                error = %err,
                "failed to send Discord message; enqueueing for retry"
            );
            let remaining = chunks.get(err.delivered..).unwrap_or_default().to_vec();
            queue.enqueue(
                item.with_pending_chunks(remaining),
                now_epoch_secs(),
                err.retry_after(),
                &err.error.to_string(),
            );
        }
    }
}

/// Retries every due queue entry, sending only its still-pending chunks.
async fn retry_due_discord_entries(
    api: &DiscordApi,
    queue: &mut OutboundQueue,
    internal_tx: &mpsc::Sender<DiscordInternal>,
    now: i64,
) {
    for entry in queue.due_entries(now) {
        match api
            .send_chunks(&entry.target, &entry.pending_chunks, entry.markup.as_ref())
            .await
        {
            Ok(message_id) => {
                queue.mark_delivered(entry.id);
                notify_discord_prompt_sent(
                    internal_tx,
                    entry.request_id,
                    entry.target,
                    message_id,
                    entry.text,
                )
                .await;
            }
            Err(err) => {
                let outcome = queue.mark_failed(
                    entry.id,
                    now,
                    err.delivered,
                    err.retry_after(),
                    &err.error.to_string(),
                );
                log_discord_retry_failure(&entry, &err, &outcome);
                if let RetryOutcome::DeadLettered(dead) = outcome {
                    let _ = internal_tx.send(DiscordInternal::DeadLetter(dead)).await;
                }
            }
        }
    }
}

fn log_discord_retry_failure(entry: &OutboundEntry, err: &ChunkSendError, outcome: &RetryOutcome) {
    match outcome {
        RetryOutcome::DeadLettered(_) => warn!(
            channel_id = %entry.target,
            attempts = entry.attempts + 1,
            error = %err,
            "Discord outbound message undeliverable after retry window; moved to dead letters"
        ),
        _ => warn!(
            channel_id = %entry.target,
            attempts = entry.attempts + 1,
            error = %err,
            "Discord queued outbound retry failed"
        ),
    }
}

fn spawn_discord_sender(
    api: DiscordApi,
    data_dir: PathBuf,
    mut rx: mpsc::Receiver<DiscordOutbound>,
    internal_tx: mpsc::Sender<DiscordInternal>,
    status: PlatformStatus,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut outbound_queue = OutboundQueue::open(&data_dir, "discord", discord_chunks);
        status.set_outbound_pending(outbound_queue.len());
        let mut retry_ticker = tokio::time::interval(OUTBOUND_RETRY_TICK);
        retry_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        loop {
            let job = tokio::select! {
                maybe_job = rx.recv() => match maybe_job {
                    Some(j) => j,
                    None => break,
                },
                _ = retry_ticker.tick() => {
                    retry_due_discord_entries(&api, &mut outbound_queue, &internal_tx, now_epoch_secs()).await;
                    status.set_outbound_pending(outbound_queue.len());
                    continue;
                }
            };
            match job {
                DiscordOutbound::Message { channel_id, text } => {
                    let item = OutboundItem::message(channel_id, None, text);
                    send_or_enqueue_discord(&api, &mut outbound_queue, &internal_tx, item).await;
                    status.set_outbound_pending(outbound_queue.len());
                }
                DiscordOutbound::MessageWithComponents {
                    channel_id,
                    text,
                    components,
                } => {
                    let item = OutboundItem {
                        markup: Some(components),
                        ..OutboundItem::message(channel_id, None, text)
                    };
                    send_or_enqueue_discord(&api, &mut outbound_queue, &internal_tx, item).await;
                    status.set_outbound_pending(outbound_queue.len());
                }
                DiscordOutbound::InboxDigest { channel_id, text } => {
                    let item = OutboundItem::inbox_digest(channel_id, None, text);
                    send_or_enqueue_discord(&api, &mut outbound_queue, &internal_tx, item).await;
                    status.set_outbound_pending(outbound_queue.len());
                }
                DiscordOutbound::PermissionPrompt {
                    channel_id,
                    request_id,
                    text,
                    components,
                } => {
                    let item = OutboundItem::permission_prompt(
                        channel_id, None, text, request_id, components,
                    );
                    send_or_enqueue_discord(&api, &mut outbound_queue, &internal_tx, item).await;
                    status.set_outbound_pending(outbound_queue.len());
                }
                DiscordOutbound::DropPermissionPrompt { request_id } => {
                    let dropped = outbound_queue.drop_permission_prompt(&request_id);
                    if dropped > 0 {
                        debug!(%request_id, dropped, "dropped queued Discord permission prompt resolved elsewhere");
                    }
                }
                DiscordOutbound::ClearPermissionButtons {
                    channel_id,
                    message_id,
                    content,
                } => {
                    if let Err(err) = api
                        .edit_message(&channel_id, &message_id, content.as_deref(), &json!([]))
                        .await
                    {
                        debug!(
                            channel_id = %channel_id,
                            message_id = %message_id,
                            error = %err,
                            "failed to clear Discord permission buttons"
                        );
                    }
                }
                DiscordOutbound::EditMessage {
                    channel_id,
                    message_id,
                    content,
                    components,
                } => {
                    if let Err(err) = api
                        .edit_message(&channel_id, &message_id, Some(&content), &components)
                        .await
                    {
                        debug!(
                            channel_id = %channel_id,
                            message_id = %message_id,
                            error = %err,
                            "failed to edit Discord prompt message"
                        );
                    }
                }
                DiscordOutbound::InteractionUpdate {
                    interaction_id,
                    interaction_token,
                    content,
                    components,
                } => {
                    if let Err(err) = api
                        .respond_interaction_update(
                            &interaction_id,
                            &interaction_token,
                            &content,
                            components.as_ref(),
                        )
                        .await
                    {
                        warn!(
                            interaction_id = %interaction_id,
                            error = %err,
                            "failed to respond to Discord permission interaction"
                        );
                    }
                }
                DiscordOutbound::InteractionEphemeral {
                    interaction_id,
                    interaction_token,
                    content,
                } => {
                    if let Err(err) = api
                        .respond_interaction_ephemeral(
                            &interaction_id,
                            &interaction_token,
                            &content,
                        )
                        .await
                    {
                        warn!(
                            interaction_id = %interaction_id,
                            error = %err,
                            "failed to send Discord ephemeral interaction response"
                        );
                    }
                }
                DiscordOutbound::Typing { channel_id } => {
                    if let Err(err) = api.send_typing(&channel_id).await {
                        debug!(
                            channel_id = %channel_id,
                            error = %err,
                            "failed to trigger Discord typing indicator"
                        );
                    }
                }
                DiscordOutbound::File {
                    channel_id,
                    filename,
                    mime_type,
                    bytes,
                    content,
                } => {
                    let size_check =
                        check_upload_size(bytes.len() as u64, DISCORD_MAX_UPLOAD_BYTES);
                    let res = match size_check {
                        Ok(()) => {
                            let batch = vec![(filename.clone(), mime_type, bytes)];
                            api.send_message_with_files(&channel_id, content.as_deref(), &batch)
                                .await
                        }
                        Err(reason) => Err(ChannelError::DiscordApi {
                            description: reason,
                        }),
                    };
                    if let Err(err) = res {
                        warn!(%channel_id, %filename, error = %err, "failed to upload Discord file");
                        let fallback = format!("Failed to upload `{filename}`: {err}");
                        let _ = api.send_message(&channel_id, &fallback).await;
                    }
                }
                DiscordOutbound::Deliverables { channel_id, files } => {
                    let mut batch: Vec<(String, String, Vec<u8>)> = Vec::new();
                    let mut batch_files: Vec<DeliverableFile> = Vec::new();
                    let mut batch_bytes: u64 = 0;

                    for file in files {
                        if let Err(reason) =
                            check_upload_size(file.size_bytes, DISCORD_MAX_UPLOAD_BYTES)
                        {
                            let _ = api
                                .send_message(
                                    &channel_id,
                                    &format_deliverable_fallback(&file, &reason),
                                )
                                .await;
                            continue;
                        }
                        let bytes =
                            match crate::common::read_registered_deliverable(&file.path).await {
                                Ok(b) => b,
                                Err(err) => {
                                    let _ = api
                                        .send_message(
                                            &channel_id,
                                            &format_deliverable_fallback(&file, &err.to_string()),
                                        )
                                        .await;
                                    continue;
                                }
                            };
                        let actual_size = bytes.len() as u64;
                        if let Err(reason) =
                            check_upload_size(actual_size, DISCORD_MAX_UPLOAD_BYTES)
                        {
                            let _ = api
                                .send_message(
                                    &channel_id,
                                    &format_deliverable_fallback(&file, &reason),
                                )
                                .await;
                            continue;
                        }

                        // Flush current batch if adding this file exceeds Discord's 25 MB / 10-file cap.
                        if !batch.is_empty()
                            && (batch.len() >= DISCORD_MAX_FILES_PER_MESSAGE
                                || batch_bytes.saturating_add(actual_size)
                                    > DISCORD_MAX_UPLOAD_BYTES)
                        {
                            flush_discord_deliverable_batch(
                                &api,
                                &channel_id,
                                &batch,
                                &batch_files,
                            )
                            .await;
                            batch.clear();
                            batch_files.clear();
                            batch_bytes = 0;
                        }

                        batch_bytes = batch_bytes.saturating_add(actual_size);
                        batch.push((file.filename.clone(), file.mime_type.clone(), bytes));
                        batch_files.push(file);
                    }

                    if !batch.is_empty() {
                        flush_discord_deliverable_batch(&api, &channel_id, &batch, &batch_files)
                            .await;
                    }
                }
            }
        }
    })
}

async fn flush_discord_deliverable_batch(
    api: &DiscordApi,
    channel_id: &str,
    batch: &[(String, String, Vec<u8>)],
    files: &[DeliverableFile],
) {
    if let Err(err) = api.send_message_with_files(channel_id, None, batch).await {
        warn!(
            %channel_id,
            count = batch.len(),
            error = %err,
            "failed to upload Discord deliverables; sending text fallback"
        );
        let fallback = files
            .iter()
            .map(|f| format_deliverable_fallback(f, &err.to_string()))
            .collect::<Vec<_>>()
            .join("\n");
        let _ = api.send_message(channel_id, &fallback).await;
    }
}

// ============================================================================
// Unit Tests (Pure, Offline, Deterministic)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunk_splitting_respects_1950_char_limit_and_utf8_boundaries() {
        assert!(split_discord_message("", DISCORD_CHUNK_LIMIT).is_empty());

        let short = "Hello Discord 🦀";
        assert_eq!(
            split_discord_message(short, DISCORD_CHUNK_LIMIT),
            vec![short.to_owned()]
        );

        // Multi-byte UTF-8 emojis (4 bytes each, 1 char each): 4,500 chars -> 3 chunks (1950, 1950, 600).
        let emoji_wall: String = std::iter::repeat_n('🦀', 4_500).collect();
        let chunks = split_discord_message(&emoji_wall, DISCORD_CHUNK_LIMIT);
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[0].chars().count(), 1_950);
        assert_eq!(chunks[1].chars().count(), 1_950);
        assert_eq!(chunks[2].chars().count(), 600);
        assert_eq!(chunks.concat(), emoji_wall);

        // Prefers newline boundary in the second half of the chunk without losing content.
        let line = "äöüß-discord-line\n";
        let repeated = line.repeat(180); // 18 chars * 180 = 3,240 chars
        let nl_chunks = split_discord_message(&repeated, DISCORD_CHUNK_LIMIT);
        assert_eq!(nl_chunks.len(), 2);
        assert!(nl_chunks[0].ends_with('\n'));
        assert!(nl_chunks[0].chars().count() <= DISCORD_CHUNK_LIMIT);
        assert!(nl_chunks[1].chars().count() <= DISCORD_CHUNK_LIMIT);
        assert_eq!(nl_chunks.concat(), repeated);
    }

    #[test]
    fn channel_allowlist_strictly_filters_channels() {
        // Empty allowlist denies every channel (safe pairing default).
        assert!(!is_channel_authorized(&[], "123456789012345678"));
        assert!(!is_channel_authorized(&[], ""));

        let allowlist = vec![
            "111111111111111111".to_owned(),
            " 222222222222222222 ".to_owned(),
        ];
        assert!(is_channel_authorized(&allowlist, "111111111111111111"));
        assert!(is_channel_authorized(&allowlist, "222222222222222222"));
        assert!(!is_channel_authorized(&allowlist, "333333333333333333"));
        assert!(!is_channel_authorized(&allowlist, ""));
        assert!(!is_channel_authorized(&allowlist, "   "));
    }

    #[test]
    fn gateway_message_create_parsing_ignores_bots_and_routes_at_mentions() {
        // Human message with @bot routing.
        let human_frame = json!({
            "op": 0,
            "s": 42,
            "t": "MESSAGE_CREATE",
            "d": {
                "id": "9990001",
                "channel_id": "111111111111111111",
                "guild_id": "777777777777777777",
                "author": {
                    "id": "555555555555555555",
                    "username": "alice",
                    "bot": false
                },
                "content": "@coder: inspect the latest failure"
            }
        })
        .to_string();

        let parsed = parse_gateway_message_create(&human_frame, Some("888888888888888888"));
        let msg = parsed.expect("human MESSAGE_CREATE should parse");
        assert_eq!(msg.channel_id, "111111111111111111");
        assert_eq!(msg.author.id, "555555555555555555");
        assert_eq!(
            parse_bot_routing(&msg.content, "hespa"),
            ("coder", "inspect the latest failure")
        );

        // Plain message falls back to default_bot.
        assert_eq!(
            parse_bot_routing("summarize today's PRs", "hespa"),
            ("hespa", "summarize today's PRs")
        );

        // Bot-authored message is ignored.
        let bot_frame = json!({
            "op": 0,
            "s": 43,
            "t": "MESSAGE_CREATE",
            "d": {
                "id": "9990002",
                "channel_id": "111111111111111111",
                "author": {
                    "id": "666666666666666666",
                    "username": "other-bot",
                    "bot": true
                },
                "content": "@coder infinite loop attempt"
            }
        })
        .to_string();
        assert!(parse_gateway_message_create(&bot_frame, Some("888888888888888888")).is_none());

        // Self-authored message is ignored even if `bot` field is omitted.
        let self_frame = json!({
            "op": 0,
            "s": 44,
            "t": "MESSAGE_CREATE",
            "d": {
                "id": "9990003",
                "channel_id": "111111111111111111",
                "author": {
                    "id": "888888888888888888",
                    "username": "hespa-bot"
                },
                "content": "my own echo"
            }
        })
        .to_string();
        assert!(parse_gateway_message_create(&self_frame, Some("888888888888888888")).is_none());

        // Non-MESSAGE_CREATE events return None.
        let hello_frame = json!({
            "op": 10,
            "d": { "heartbeat_interval": 41250 }
        })
        .to_string();
        assert!(parse_gateway_message_create(&hello_frame, None).is_none());
    }

    #[test]
    fn command_parser_handles_bots_thread_and_passthrough() {
        assert_eq!(parse_command("/bots"), Some(DiscordCommand::Bots));
        assert_eq!(
            parse_command("/thread Investigate flaky gateway"),
            Some(DiscordCommand::Thread {
                title: "Investigate flaky gateway".to_owned()
            })
        );
        assert_eq!(
            parse_command("/threads @coder"),
            Some(DiscordCommand::Threads {
                bot_name: Some("coder".to_owned())
            })
        );
        assert_eq!(parse_command("/main"), Some(DiscordCommand::Main));
        assert_eq!(parse_command("/status"), Some(DiscordCommand::Status));
        assert_eq!(parse_command("/help"), Some(DiscordCommand::Help));
        assert_eq!(
            parse_command("/model opus"),
            Some(DiscordCommand::Model {
                arg: "opus".to_owned()
            })
        );
        assert_eq!(
            parse_command("/effort high"),
            Some(DiscordCommand::Effort {
                arg: "high".to_owned()
            })
        );
        assert_eq!(
            parse_command("/mode plan"),
            Some(DiscordCommand::Mode {
                arg: "plan".to_owned()
            })
        );
        assert_eq!(
            parse_command("/memory deploy checklist"),
            Some(DiscordCommand::Memory {
                query: "deploy checklist".to_owned()
            })
        );
        assert_eq!(
            parse_command("/goal Ship v0.4 verify: cargo test"),
            Some(DiscordCommand::Goal {
                arg: "Ship v0.4 verify: cargo test".to_owned()
            })
        );
        assert_eq!(
            parse_command("/loop 10m poll status --forever"),
            Some(DiscordCommand::Loop {
                arg: "10m poll status --forever".to_owned()
            })
        );
        assert_eq!(
            parse_command("/btw quick check"),
            Some(DiscordCommand::Btw {
                question: "quick check".to_owned()
            })
        );
        assert_eq!(
            parse_command("/bg index repo"),
            Some(DiscordCommand::Bg {
                prompt: "index repo".to_owned()
            })
        );
        assert_eq!(
            parse_command("/kanban dispatch"),
            Some(DiscordCommand::Kanban {
                arg: "dispatch".to_owned()
            })
        );
        assert_eq!(
            parse_command("/save md"),
            Some(DiscordCommand::Save {
                arg: "md".to_owned()
            })
        );
        assert_eq!(parse_command("/compact"), None);
        assert_eq!(parse_command("hello"), None);
    }

    #[test]
    fn gateway_intents_and_heartbeat_payload_match_v10_spec() {
        const GUILDS: u64 = 1 << 0;
        const GUILD_MESSAGES: u64 = 1 << 9;
        const DIRECT_MESSAGES: u64 = 1 << 12;
        const MESSAGE_CONTENT: u64 = 1 << 15;
        assert_eq!(
            DISCORD_INTENTS,
            GUILDS | GUILD_MESSAGES | DIRECT_MESSAGES | MESSAGE_CONTENT
        );
        assert_eq!(DISCORD_INTENTS, 37_377);

        assert_eq!(
            build_heartbeat_payload(None),
            json!({ "op": 1, "d": Value::Null })
        );
        assert_eq!(
            build_heartbeat_payload(Some(128)),
            json!({ "op": 1, "d": 128 })
        );
    }

    #[test]
    fn debug_output_redacts_discord_bot_token() {
        let secret = "MTIzNDU2Nzg5MDEyMzQ1Njc4.SECRET_DISCORD_TOKEN_VALUE";
        let cfg = DiscordConfig {
            bot_token_env: "HESPA_DISCORD_TOKEN".to_owned(),
            allowed_channel_ids: vec!["111111111111111111".to_owned()],
            allowed_user_ids: Vec::new(),
            default_bot: "hespa".to_owned(),
            push_postfach: true,
        };
        let bridge = DiscordBridge::from_token(
            "ws://127.0.0.1:7420/ws".to_owned(),
            cfg,
            BotToken(secret.to_owned()),
            PathBuf::from("/tmp/hespa-discord-test-media"),
        )
        .expect("DiscordBridge::from_token should succeed in test");

        let rendered_bridge = format!("{bridge:?}");
        assert!(!rendered_bridge.contains("SECRET_DISCORD_TOKEN_VALUE"));
        assert!(!rendered_bridge.contains(secret));
        assert!(rendered_bridge.contains("REDACTED"));

        let rendered_api = format!("{:?}", bridge.api);
        assert!(!rendered_api.contains("SECRET_DISCORD_TOKEN_VALUE"));
        assert!(rendered_api.contains("REDACTED"));
    }

    #[test]
    fn bridge_requires_non_empty_env_token() {
        let cfg = DiscordConfig {
            bot_token_env: "HESPA_TEST_NONEXISTENT_DISCORD_TOKEN_XYZ".to_owned(),
            allowed_channel_ids: vec!["111111111111111111".to_owned()],
            allowed_user_ids: Vec::new(),
            default_bot: "hespa".to_owned(),
            push_postfach: true,
        };
        let err = DiscordBridge::new("ws://127.0.0.1:7420/ws".to_owned(), cfg);
        assert!(matches!(
            err,
            Err(ChannelError::MissingBotToken { env_var })
                if env_var == "HESPA_TEST_NONEXISTENT_DISCORD_TOKEN_XYZ"
        ));
    }

    fn test_discord_state(
        cfg: DiscordConfig,
        ws_out_tx: mpsc::Sender<ClientFrame>,
        discord_out_tx: mpsc::Sender<DiscordOutbound>,
    ) -> (DiscordBridgeState, mpsc::Receiver<DiscordInternal>) {
        let api = DiscordApi::new(BotToken("TEST_DISCORD_TOKEN".to_owned()))
            .expect("DiscordApi should construct in test");
        let (internal_tx, internal_rx) = mpsc::channel(16);
        let state = DiscordBridgeState::new(
            cfg,
            PathBuf::from("/tmp/hespa-discord-test-media"),
            api,
            ws_out_tx,
            discord_out_tx,
            internal_tx,
        );
        (state, internal_rx)
    }

    #[tokio::test]
    async fn postfach_added_pushes_digest_to_dm_channels_only() {
        let (ws_out_tx, _ws_out_rx) = mpsc::channel(8);
        let (discord_out_tx, mut discord_out_rx) = mpsc::channel(8);
        let cfg = DiscordConfig {
            bot_token_env: "DISCORD_TOKEN".to_owned(),
            allowed_channel_ids: vec![
                "111111111111111111".to_owned(),
                "222222222222222222".to_owned(),
            ],
            allowed_user_ids: Vec::new(),
            default_bot: "hespa".to_owned(),
            push_postfach: true,
        };
        let (mut state, _internal_rx) = test_discord_state(cfg, ws_out_tx, discord_out_tx);
        // Channel kinds already known (inbound messages / earlier lookups): no REST call.
        state
            .channel_is_dm
            .insert("111111111111111111".to_owned(), false);
        state
            .channel_is_dm
            .insert("222222222222222222".to_owned(), true);
        let item: PostfachItem = serde_json::from_value(json!({
            "id": Uuid::new_v4(),
            "bot_id": Uuid::new_v4(),
            "session_id": null,
            "title": "Nightly build green",
            "summary": "All 48 checks passed.",
            "read": false,
            "created_at": "2026-12-06T00:00:00Z"
        }))
        .expect("PostfachItem JSON should deserialize");

        state
            .handle_server_frame(ServerFrame::PostfachAdded {
                item,
                push: true,
                priority: hespa_proto::NotifyPriority::Default,
            })
            .await;

        let sent = discord_out_rx
            .try_recv()
            .expect("expected Postfach digest message");
        let DiscordOutbound::InboxDigest { channel_id, text } = sent else {
            panic!("expected InboxDigest outbound");
        };
        assert_eq!(channel_id, "222222222222222222");
        assert!(text.contains("Nightly build green"));
        assert!(text.contains("All 48 checks passed."));
        assert!(discord_out_rx.try_recv().is_err());
    }

    #[test]
    fn postfach_digest_badges_high_and_urgent_priority() {
        let item: PostfachItem = serde_json::from_value(json!({
            "id": Uuid::new_v4(),
            "bot_id": Uuid::new_v4(),
            "session_id": null,
            "title": "Deploy failed",
            "summary": "",
            "read": false,
            "created_at": "2026-12-06T00:00:00Z"
        }))
        .expect("PostfachItem JSON should deserialize");
        let normal = format_postfach_digest(&item, None, hespa_proto::NotifyPriority::Default);
        assert!(normal.starts_with("**Inbox**"));
        let urgent =
            format_postfach_digest(&item, Some("ops"), hespa_proto::NotifyPriority::Urgent);
        assert!(urgent.starts_with("**🚨 Urgent · Inbox — @ops**"));
        let high = format_postfach_digest(&item, None, hespa_proto::NotifyPriority::High);
        assert!(high.starts_with("**❗ High · Inbox**"));
    }

    #[tokio::test]
    async fn message_routing_commands_and_assistant_reply_end_to_end() {
        let (ws_out_tx, mut ws_out_rx) = mpsc::channel(16);
        let (discord_out_tx, mut discord_out_rx) = mpsc::channel(16);
        let cfg = DiscordConfig {
            bot_token_env: "DISCORD_TOKEN".to_owned(),
            allowed_channel_ids: vec!["111111111111111111".to_owned()],
            allowed_user_ids: Vec::new(),
            default_bot: "hespa".to_owned(),
            push_postfach: false,
        };
        let (mut state, _internal_rx) = test_discord_state(cfg, ws_out_tx, discord_out_tx);
        state.handle_ws_event(WsBridgeEvent::Connected).await;

        let bot_id = Uuid::new_v4();
        let main_session_id = Uuid::new_v4();
        let bot: Bot = serde_json::from_value(json!({
            "id": bot_id,
            "name": "coder",
            "engine": "claude_code",
            "model": null,
            "auth_mode": { "kind": "subscription" },
            "workspace_path": "/tmp/ws",
            "persona": "",
            "permissions": "bypassPermissions",
            "created_at": "2026-12-06T00:00:00Z"
        }))
        .expect("Bot JSON should deserialize");
        let main_session: Session = serde_json::from_value(json!({
            "id": main_session_id,
            "bot_id": bot_id,
            "kind": "main",
            "engine_session_id": Uuid::new_v4(),
            "title": "Main",
            "status": "idle",
            "parent_id": null,
            "worktree_path": null,
            "unread_count": 0,
            "last_seq": 0,
            "created_at": "2026-12-06T00:00:00Z",
            "updated_at": "2026-12-06T00:00:00Z"
        }))
        .expect("Session JSON should deserialize");

        state
            .handle_server_frame(ServerFrame::BotCreated { bot, main_session })
            .await;
        state.bots_loaded = true;

        // Unauthorized guild channel is rejected silently.
        state
            .handle_discord_message(DiscordMessageCreate {
                id: "m0".to_owned(),
                channel_id: "999999999999999999".to_owned(),
                guild_id: Some("guild-unauth".to_owned()),
                author: DiscordAuthor {
                    id: "u1".to_owned(),
                    username: Some("stranger".to_owned()),
                    bot: Some(false),
                },
                content: "@coder hello".to_owned(),
                message_reference: None,
                attachments: Vec::new(),
            })
            .await;
        assert!(ws_out_rx.try_recv().is_err());
        assert!(discord_out_rx.try_recv().is_err());

        // Authorized channel sends `@coder run tests` -> subscribes & dispatches SendMessage.
        state
            .handle_discord_message(DiscordMessageCreate {
                id: "m1".to_owned(),
                channel_id: "111111111111111111".to_owned(),
                guild_id: None,
                author: DiscordAuthor {
                    id: "u2".to_owned(),
                    username: Some("alice".to_owned()),
                    bot: Some(false),
                },
                content: "@coder run tests".to_owned(),
                message_reference: None,
                attachments: Vec::new(),
            })
            .await;

        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::Subscribe { session_id, .. }) if session_id == main_session_id
        ));
        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::SendMessage { session_id, text, .. })
                if session_id == main_session_id && text == "run tests"
        ));
        assert!(matches!(
            discord_out_rx.try_recv().ok(),
            Some(DiscordOutbound::Typing { ref channel_id }) if channel_id == "111111111111111111"
        ));

        // AssistantText reply routes back to originating Discord channel.
        let event: SessionEvent = serde_json::from_value(json!({
            "seq": 1,
            "session_id": main_session_id,
            "ts": "2026-12-06T00:00:01Z",
            "payload": {
                "kind": "assistant_text",
                "text": "All unit tests pass!"
            }
        }))
        .expect("SessionEvent JSON should deserialize");
        state
            .handle_server_frame(ServerFrame::Event { event })
            .await;

        let reply = discord_out_rx
            .try_recv()
            .expect("expected AssistantText reply");
        let DiscordOutbound::Message { channel_id, text } = reply else {
            panic!("expected SendMessage outbound");
        };
        assert_eq!(channel_id, "111111111111111111");
        assert_eq!(text, "All unit tests pass!");

        // `/thread @coder Sprint review` emits CreateThread.
        state
            .handle_discord_message(DiscordMessageCreate {
                id: "m2".to_owned(),
                channel_id: "111111111111111111".to_owned(),
                guild_id: None,
                author: DiscordAuthor {
                    id: "u2".to_owned(),
                    username: Some("alice".to_owned()),
                    bot: Some(false),
                },
                content: "/thread @coder Sprint review".to_owned(),
                message_reference: None,
                attachments: Vec::new(),
            })
            .await;
        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::CreateThread { bot_id: bid, title, worktree: false, .. })
                if bid == bot_id && title == "Sprint review"
        ));

        // `/bots` emits ListBots.
        state
            .handle_discord_message(DiscordMessageCreate {
                id: "m3".to_owned(),
                channel_id: "111111111111111111".to_owned(),
                guild_id: None,
                author: DiscordAuthor {
                    id: "u2".to_owned(),
                    username: Some("alice".to_owned()),
                    bot: Some(false),
                },
                content: "/bots".to_owned(),
                message_reference: None,
                attachments: Vec::new(),
            })
            .await;
        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::ListBots)
        ));

        // push_postfach == false suppresses PostfachAdded delivery.
        let item: PostfachItem = serde_json::from_value(json!({
            "id": Uuid::new_v4(),
            "bot_id": bot_id,
            "session_id": null,
            "title": "Silent item",
            "summary": "Should not push",
            "read": false,
            "created_at": "2026-12-06T00:00:02Z"
        }))
        .expect("PostfachItem JSON should deserialize");
        state
            .handle_server_frame(ServerFrame::PostfachAdded {
                item,
                push: true,
                priority: hespa_proto::NotifyPriority::Default,
            })
            .await;
        assert!(discord_out_rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn new_chat_commands_update_bot_recall_memory_and_enforce_allowlist() {
        use hespa_proto::{PermissionMode, ReasoningEffort, RecalledFact};

        let (ws_out_tx, mut ws_out_rx) = mpsc::channel(16);
        let (discord_out_tx, mut discord_out_rx) = mpsc::channel(16);
        let cfg = DiscordConfig {
            bot_token_env: "DISCORD_TOKEN".to_owned(),
            allowed_channel_ids: vec!["111111111111111111".to_owned()],
            allowed_user_ids: Vec::new(),
            default_bot: "coder".to_owned(),
            push_postfach: false,
        };
        let (mut state, _internal_rx) = test_discord_state(cfg, ws_out_tx, discord_out_tx);
        state.handle_ws_event(WsBridgeEvent::Connected).await;

        let bot_id = Uuid::new_v4();
        let main_session_id = Uuid::new_v4();
        let bot: Bot = serde_json::from_value(json!({
            "id": bot_id,
            "name": "coder",
            "engine": "claude_code",
            "model": null,
            "effort": "default",
            "auth_mode": { "kind": "subscription" },
            "workspace_path": "/tmp/ws",
            "persona": "",
            "permissions": "manual",
            "created_at": "2026-12-06T00:00:00Z"
        }))
        .expect("Bot JSON should deserialize");
        let main_session: Session = serde_json::from_value(json!({
            "id": main_session_id,
            "bot_id": bot_id,
            "kind": "main",
            "engine_session_id": Uuid::new_v4(),
            "title": "Main",
            "status": "idle",
            "parent_id": null,
            "worktree_path": null,
            "unread_count": 0,
            "last_seq": 0,
            "created_at": "2026-12-06T00:00:00Z",
            "updated_at": "2026-12-06T00:00:00Z"
        }))
        .expect("Session JSON should deserialize");
        state
            .handle_server_frame(ServerFrame::BotCreated {
                bot: bot.clone(),
                main_session,
            })
            .await;
        state.bots_loaded = true;

        let mk_msg = |channel_id: &str, content: &str| DiscordMessageCreate {
            id: Uuid::new_v4().to_string(),
            channel_id: channel_id.to_owned(),
            guild_id: Some("guild-1".to_owned()),
            author: DiscordAuthor {
                id: "u2".to_owned(),
                username: Some("alice".to_owned()),
                bot: Some(false),
            },
            content: content.to_owned(),
            message_reference: None,
            attachments: Vec::new(),
        };

        // Unauthorized channel cannot run new commands.
        state
            .handle_discord_message(mk_msg("999999999999999999", "/model opus"))
            .await;
        state
            .handle_discord_message(mk_msg("999999999999999999", "/effort high"))
            .await;
        state
            .handle_discord_message(mk_msg("999999999999999999", "/mode bypass"))
            .await;
        state
            .handle_discord_message(mk_msg("999999999999999999", "/memory secrets"))
            .await;
        assert!(ws_out_rx.try_recv().is_err());
        assert!(discord_out_rx.try_recv().is_err());

        // `/model sonnet` -> UpdateBot { model: Some(Some("sonnet")) } + BotUpdated confirmation.
        state
            .handle_discord_message(mk_msg("111111111111111111", "/model sonnet"))
            .await;
        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::UpdateBot { bot_id: bid, spec })
                if bid == bot_id && spec.model == Some(Some("sonnet".to_owned()))
        ));
        let mut updated = bot.clone();
        updated.model = Some("sonnet".to_owned());
        state
            .handle_server_frame(ServerFrame::BotUpdated { bot: updated })
            .await;
        let confirm = discord_out_rx
            .try_recv()
            .expect("expected model confirmation");
        assert!(matches!(
            confirm,
            DiscordOutbound::Message { ref text, .. }
                if text.contains("@coder") && text.contains("sonnet")
        ));

        // `/model default` -> clears model override.
        state
            .handle_discord_message(mk_msg("111111111111111111", "/model default"))
            .await;
        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::UpdateBot { bot_id: bid, spec })
                if bid == bot_id && spec.model == Some(None)
        ));

        // `/effort max` -> UpdateBot { effort: Some(ReasoningEffort::Max) }.
        state
            .handle_discord_message(mk_msg("111111111111111111", "/effort max"))
            .await;
        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::UpdateBot { bot_id: bid, spec })
                if bid == bot_id && spec.effort == Some(ReasoningEffort::Max)
        ));

        // `/mode bypass` -> UpdateBot { permissions: Some(PermissionMode::BypassPermissions) }.
        state
            .handle_discord_message(mk_msg("111111111111111111", "/mode bypass"))
            .await;
        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::UpdateBot { bot_id: bid, spec })
                if bid == bot_id && spec.permissions == Some(PermissionMode::BypassPermissions)
        ));

        // Invalid mode returns crisp usage hint without sending a WS frame.
        state
            .handle_discord_message(mk_msg("111111111111111111", "/mode invalid"))
            .await;
        assert!(ws_out_rx.try_recv().is_err());
        let usage = discord_out_rx.try_recv().expect("expected usage hint");
        assert!(matches!(
            usage,
            DiscordOutbound::Message { ref text, .. } if text.contains("Usage: /mode")
        ));

        // `/memory @coder release` scopes RecallMemory to bot_id and formats active facts cleanly.
        state
            .handle_discord_message(mk_msg("111111111111111111", "/memory @coder release"))
            .await;
        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::RecallMemory { query, bot_id: Some(bid), as_of: None, .. })
                if query == "release" && bid == bot_id
        ));

        let hit: RecalledFact = serde_json::from_value(json!({
            "fact": {
                "id": Uuid::new_v4(),
                "bot_id": bot_id,
                "subject": "hespa",
                "predicate": "version",
                "object": "0.3.0",
                "valid_from": "2026-12-06T00:00:00Z",
                "valid_until": null,
                "observed_at": "2026-12-06T00:00:00Z",
                "source_session_id": null,
                "source_seq": null,
                "epistemic": "confirmed",
                "base_salience": 1.0,
                "access_count": 2,
                "superseded_by": null,
                "invalidation_reason": null
            },
            "score": 0.95,
            "activation": 1.4,
            "hop_distance": 0
        }))
        .expect("RecalledFact JSON should deserialize");
        state
            .handle_server_frame(ServerFrame::MemoryRecalled {
                query: "release".to_owned(),
                hits: vec![hit],
            })
            .await;
        let mem_reply = discord_out_rx
            .try_recv()
            .expect("expected memory recall reply");
        assert!(matches!(
            mem_reply,
            DiscordOutbound::Message { ref text, .. }
                if text.contains("hespa") && text.contains("0.3.0") && text.contains("confirmed")
        ));

        // `/help` lists the new commands concisely.
        state
            .handle_discord_message(mk_msg("111111111111111111", "/help"))
            .await;
        let help = discord_out_rx.try_recv().expect("expected help reply");
        assert!(matches!(
            help,
            DiscordOutbound::Message { ref text, .. }
                if text.contains("/model")
                    && text.contains("/effort")
                    && text.contains("/mode")
                    && text.contains("/memory")
                    && text.contains("/goal")
                    && text.contains("/loop")
                    && text.contains("/btw")
                    && text.contains("/bg")
                    && text.contains("/kanban")
                    && text.contains("/save")
                    && !text.contains("Alt+")
        ));
    }

    #[test]
    fn discord_multipart_payload_encodes_payload_json_and_indexed_files() {
        let files = vec![
            (
                "summary.md".to_owned(),
                "text/markdown".to_owned(),
                b"# Report".to_vec(),
            ),
            (
                "data.json".to_owned(),
                "application/json".to_owned(),
                b"{}".to_vec(),
            ),
        ];
        let (ct, body) = build_discord_multipart_payload(Some("Attached exports"), &files);
        assert!(ct.starts_with("multipart/form-data; boundary="));
        let rendered = String::from_utf8(body).expect("multipart payload should be UTF-8");
        assert!(rendered.contains("name=\"payload_json\""));
        assert!(rendered.contains("Attached exports"));
        assert!(rendered.contains("name=\"files[0]\"; filename=\"summary.md\""));
        assert!(rendered.contains("name=\"files[1]\"; filename=\"data.json\""));
    }

    #[tokio::test]
    async fn v5_power_commands_deliverables_and_save_upload_work_end_to_end() {
        use hespa_proto::{
            DeliverableKind, ExportFormat, GoalActionKind, HandoffTarget, KanbanTask,
            LoopActionKind, SessionGoal, SessionLoop,
        };

        let (ws_out_tx, mut ws_out_rx) = mpsc::channel(32);
        let (discord_out_tx, mut discord_out_rx) = mpsc::channel(32);
        let cfg = DiscordConfig {
            bot_token_env: "DISCORD_TOKEN".to_owned(),
            allowed_channel_ids: vec!["111111111111111111".to_owned()],
            allowed_user_ids: Vec::new(),
            default_bot: "coder".to_owned(),
            push_postfach: false,
        };
        let (mut state, _internal_rx) = test_discord_state(cfg, ws_out_tx, discord_out_tx);
        state.handle_ws_event(WsBridgeEvent::Connected).await;

        let bot_id = Uuid::new_v4();
        let main_session_id = Uuid::new_v4();
        let bot: Bot = serde_json::from_value(json!({
            "id": bot_id,
            "name": "coder",
            "engine": "claude_code",
            "model": null,
            "effort": "default",
            "auth_mode": { "kind": "subscription" },
            "workspace_path": "/tmp/ws",
            "persona": "",
            "permissions": "manual",
            "created_at": "2026-12-06T00:00:00Z"
        }))
        .expect("Bot JSON should deserialize");
        let main_session: Session = serde_json::from_value(json!({
            "id": main_session_id,
            "bot_id": bot_id,
            "kind": "main",
            "engine_session_id": Uuid::new_v4(),
            "title": "Main",
            "status": "idle",
            "parent_id": null,
            "worktree_path": null,
            "unread_count": 0,
            "last_seq": 0,
            "created_at": "2026-12-06T00:00:00Z",
            "updated_at": "2026-12-06T00:00:00Z"
        }))
        .expect("Session JSON should deserialize");
        state
            .handle_server_frame(ServerFrame::BotCreated { bot, main_session })
            .await;
        state.bots_loaded = true;

        let mk_msg = |content: &str| DiscordMessageCreate {
            id: Uuid::new_v4().to_string(),
            channel_id: "111111111111111111".to_owned(),
            guild_id: None,
            author: DiscordAuthor {
                id: "u2".to_owned(),
                username: Some("alice".to_owned()),
                bot: Some(false),
            },
            content: content.to_owned(),
            message_reference: None,
            attachments: Vec::new(),
        };

        // 1. `/goal` with inline contract clauses.
        state
            .handle_discord_message(mk_msg(
                "/goal Harden auth constraints: no unsafe boundaries: keep proto",
            ))
            .await;
        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::Subscribe { session_id, .. }) if session_id == main_session_id
        ));
        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::SetGoal { session_id, objective, contract, .. })
                if session_id == main_session_id
                    && objective == "Harden auth"
                    && contract.constraints.as_deref() == Some("no unsafe")
                    && contract.boundaries.as_deref() == Some("keep proto")
        ));
        let goal: SessionGoal = serde_json::from_value(json!({
            "id": Uuid::new_v4(),
            "session_id": main_session_id,
            "objective": "Harden auth",
            "contract": { "constraints": "no unsafe", "boundaries": "keep proto" },
            "subgoals": [],
            "quality_gates": [],
            "max_turns": 20,
            "turns_used": 0,
            "status": "active",
            "last_gate_summary": null,
            "created_at": "2026-12-06T00:00:00Z",
            "updated_at": "2026-12-06T00:00:00Z"
        }))
        .expect("SessionGoal should deserialize");
        state
            .handle_server_frame(ServerFrame::GoalUpdated {
                session_id: main_session_id,
                goal: Some(goal),
            })
            .await;
        assert!(matches!(
            discord_out_rx.try_recv().ok(),
            Some(DiscordOutbound::Message { ref text, .. })
                if text.contains("**Goal [active]**") && text.contains("Harden auth")
        ));

        state
            .handle_discord_message(mk_msg("/goal gate clear"))
            .await;
        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::GoalAction { session_id, action: GoalActionKind::ClearGates })
                if session_id == main_session_id
        ));

        // 2. `/loop` + `/loop pause`.
        state
            .handle_discord_message(mk_msg("/loop Watch deploy --forever"))
            .await;
        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::SetLoop { session_id, prompt, interval_secs: None, max_ticks: 0 })
                if session_id == main_session_id && prompt == "Watch deploy"
        ));
        let lp: SessionLoop = serde_json::from_value(json!({
            "id": Uuid::new_v4(),
            "session_id": main_session_id,
            "prompt": "Watch deploy",
            "interval_secs": null,
            "current_delay_secs": 60,
            "max_ticks": 0,
            "ticks_fired": 1,
            "next_run_at": "2026-12-06T00:01:00Z",
            "status": "active",
            "last_reply_hash": null,
            "created_at": "2026-12-06T00:00:00Z",
            "updated_at": "2026-12-06T00:00:00Z"
        }))
        .expect("SessionLoop should deserialize");
        state
            .handle_server_frame(ServerFrame::LoopUpdated {
                session_id: main_session_id,
                session_loop: Some(lp),
            })
            .await;
        assert!(matches!(
            discord_out_rx.try_recv().ok(),
            Some(DiscordOutbound::Message { ref text, .. })
                if text.contains("**Loop [active]**") && text.contains("self-paced")
        ));

        state.handle_discord_message(mk_msg("/loop pause")).await;
        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::LoopAction { session_id, action: LoopActionKind::Pause })
                if session_id == main_session_id
        ));

        // 3. `/btw` + `/bg` + `/kanban` + `/save`.
        state
            .handle_discord_message(mk_msg("/btw Summarize diff"))
            .await;
        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::AskBtw { session_id, question })
                if session_id == main_session_id && question == "Summarize diff"
        ));
        state
            .handle_server_frame(ServerFrame::BtwReply {
                session_id: main_session_id,
                question: "Summarize diff".to_owned(),
                answer: "Two files changed.".to_owned(),
                error: None,
            })
            .await;
        assert!(matches!(
            discord_out_rx.try_recv().ok(),
            Some(DiscordOutbound::Message { ref text, .. })
                if text.contains("**BTW:**") && text.contains("Two files changed.")
        ));

        state
            .handle_discord_message(mk_msg("/bg Run nightly suite"))
            .await;
        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::RunBackground { bot_id: bid, prompt, .. })
                if bid == bot_id && prompt == "Run nightly suite"
        ));

        state
            .handle_discord_message(mk_msg("/kanban create Ship deliverables"))
            .await;
        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::CreateKanbanTask { title, .. }) if title == "Ship deliverables"
        ));
        let task: KanbanTask = serde_json::from_value(json!({
            "id": Uuid::new_v4(),
            "board": "default",
            "title": "Ship deliverables",
            "body": "",
            "status": "ready",
            "assignee_bot_id": null,
            "workspace_mode": { "kind": "bot_cwd" },
            "worktree_path": null,
            "session_id": null,
            "goal_mode": false,
            "quality_gate_cmd": null,
            "parent_ids": [],
            "artifacts": [],
            "retries": 0,
            "max_retries": 2,
            "last_error": null,
            "created_at": "2026-12-06T00:00:00Z",
            "updated_at": "2026-12-06T00:00:00Z"
        }))
        .expect("KanbanTask should deserialize");
        state
            .handle_server_frame(ServerFrame::KanbanTaskUpdated { task })
            .await;
        assert!(matches!(
            discord_out_rx.try_recv().ok(),
            Some(DiscordOutbound::Message { ref text, .. })
                if text.contains("Ship deliverables") && text.contains("ready")
        ));

        state.handle_discord_message(mk_msg("/save html")).await;
        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::ExportSession {
                session_id,
                format: ExportFormat::Html,
                redact_secrets: true,
            }) if session_id == main_session_id
        ));
        state
            .handle_server_frame(ServerFrame::SessionExported {
                session_id: main_session_id,
                format: ExportFormat::Html,
                filename: "chat.html".to_owned(),
                content: "<html>ok</html>".to_owned(),
                redacted_count: 1,
            })
            .await;
        assert!(matches!(
            discord_out_rx.try_recv().ok(),
            Some(DiscordOutbound::File {
                ref filename,
                ref mime_type,
                ref bytes,
                content: Some(ref cap),
                ..
            }) if filename == "chat.html"
                && mime_type.starts_with("text/html")
                && bytes == b"<html>ok</html>"
                && cap.contains("1 secret redacted")
        ));

        // Deliverables event enqueues multipart upload batch.
        let deliv_ev: SessionEvent = serde_json::from_value(json!({
            "seq": 20,
            "session_id": main_session_id,
            "ts": "2026-12-06T00:02:00Z",
            "payload": {
                "kind": "deliverables",
                "files": [{
                    "id": "d2",
                    "path": "/tmp/report.pdf",
                    "filename": "report.pdf",
                    "kind": "document",
                    "mime_type": "application/pdf",
                    "size_bytes": 2048
                }]
            }
        }))
        .expect("Deliverables event should deserialize");
        state
            .handle_server_frame(ServerFrame::Event { event: deliv_ev })
            .await;
        assert!(matches!(
            discord_out_rx.try_recv().ok(),
            Some(DiscordOutbound::Deliverables { ref files, .. })
                if files.len() == 1 && files[0].kind == DeliverableKind::Document
        ));

        state
            .handle_server_frame(ServerFrame::HandoffResult {
                session_id: main_session_id,
                target: HandoffTarget::Discord,
                ok: true,
                detail: "posted".to_owned(),
            })
            .await;
        assert!(matches!(
            discord_out_rx.try_recv().ok(),
            Some(DiscordOutbound::Message { ref text, .. })
                if text.contains("Handoff to discord succeeded")
        ));
    }

    #[tokio::test]
    async fn inbound_discord_attachments_parse_enforce_size_cap_and_dispatch() {
        // 1. Gateway MESSAGE_CREATE with PDF + image attachments and empty content parses cleanly.
        let frame = json!({
            "op": 0,
            "s": 77,
            "t": "MESSAGE_CREATE",
            "d": {
                "id": "999111",
                "channel_id": "111111111111111111",
                "author": { "id": "555", "username": "alice", "bot": false },
                "content": "",
                "attachments": [
                    {
                        "id": "att_1",
                        "filename": "design.pdf",
                        "url": "https://cdn.discordapp.com/attachments/1/2/design.pdf",
                        "content_type": "application/pdf",
                        "size": 24576
                    },
                    {
                        "id": "att_2",
                        "filename": "notes.csv",
                        "url": "https://cdn.discordapp.com/attachments/1/2/notes.csv",
                        "content_type": "text/csv",
                        "size": 512
                    }
                ]
            }
        })
        .to_string();

        let msg = parse_gateway_message_create(&frame, Some("888"))
            .expect("MESSAGE_CREATE with attachments should parse");
        assert!(msg.content.is_empty());
        assert_eq!(msg.attachments.len(), 2);
        assert_eq!(msg.attachments[0].filename, "design.pdf");
        assert_eq!(msg.attachments[1].filename, "notes.csv");

        // 2. Oversized attachment (> 50 MiB) produces a skip notice without downloading.
        let (ws_out_tx, mut ws_out_rx) = mpsc::channel(16);
        let (discord_out_tx, mut discord_out_rx) = mpsc::channel(16);
        let cfg = DiscordConfig {
            bot_token_env: "DISCORD_TOKEN".to_owned(),
            allowed_channel_ids: vec!["111111111111111111".to_owned()],
            allowed_user_ids: Vec::new(),
            default_bot: "coder".to_owned(),
            push_postfach: false,
        };
        let (mut state, mut internal_rx) = test_discord_state(cfg, ws_out_tx, discord_out_tx);
        state.handle_ws_event(WsBridgeEvent::Connected).await;

        let bot_id = Uuid::new_v4();
        let main_session_id = Uuid::new_v4();
        let bot: Bot = serde_json::from_value(json!({
            "id": bot_id,
            "name": "coder",
            "engine": "claude_code",
            "model": null,
            "effort": "default",
            "auth_mode": { "kind": "subscription" },
            "workspace_path": "/tmp/ws",
            "persona": "",
            "permissions": "manual",
            "created_at": "2026-12-06T00:00:00Z"
        }))
        .expect("Bot JSON should deserialize");
        let main_session: Session = serde_json::from_value(json!({
            "id": main_session_id,
            "bot_id": bot_id,
            "kind": "main",
            "engine_session_id": Uuid::new_v4(),
            "title": "Main",
            "status": "idle",
            "parent_id": null,
            "worktree_path": null,
            "unread_count": 0,
            "last_seq": 0,
            "created_at": "2026-12-06T00:00:00Z",
            "updated_at": "2026-12-06T00:00:00Z"
        }))
        .expect("Session JSON should deserialize");
        state
            .handle_server_frame(ServerFrame::BotCreated { bot, main_session })
            .await;
        state.bots_loaded = true;

        state
            .handle_discord_message(DiscordMessageCreate {
                id: "m_huge".to_owned(),
                channel_id: "111111111111111111".to_owned(),
                guild_id: None,
                author: DiscordAuthor {
                    id: "u2".to_owned(),
                    username: Some("alice".to_owned()),
                    bot: Some(false),
                },
                content: String::new(),
                message_reference: None,
                attachments: vec![DiscordAttachment {
                    id: "att_big".to_owned(),
                    filename: "video.mp4".to_owned(),
                    url: "https://cdn.discordapp.com/attachments/1/2/video.mp4".to_owned(),
                    content_type: Some("video/mp4".to_owned()),
                    size: 60 * 1024 * 1024,
                }],
            })
            .await;

        let notice = tokio::time::timeout(Duration::from_secs(2), internal_rx.recv())
            .await
            .ok()
            .flatten()
            .expect("expected ReplyNotice for oversized attachment");
        state.handle_internal_event(notice).await;
        assert!(matches!(
            discord_out_rx.try_recv().ok(),
            Some(DiscordOutbound::Message { ref text, .. })
                if text.contains("Skipped `video.mp4`")
        ));

        // 3. Dispatched Attachment::File + Attachment::Image with empty text forwards via SendMessage.
        let pdf_att = Attachment::from_path("/tmp/dc-1/design.pdf", 24576);
        let img_att = Attachment::from_path("/tmp/dc-2/shot.png", 1024);
        state
            .handle_internal_event(DiscordInternal::DispatchMessage {
                channel_id: "111111111111111111".to_owned(),
                target_bot: "coder".to_owned(),
                text: String::new(),
                attachments: vec![pdf_att.clone(), img_att.clone()],
            })
            .await;
        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::Subscribe { session_id, .. }) if session_id == main_session_id
        ));
        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::SendMessage { session_id, text, attachments, .. })
                if session_id == main_session_id
                    && text.is_empty()
                    && attachments == vec![pdf_att, img_att]
        ));
    }

    #[tokio::test]
    async fn discord_interactive_permissions_and_interaction_create_roundtrip() {
        let (ws_out_tx, mut ws_out_rx) = mpsc::channel(16);
        let (discord_out_tx, mut discord_out_rx) = mpsc::channel(16);
        let cfg = DiscordConfig {
            bot_token_env: "DISCORD_TOKEN".to_owned(),
            allowed_channel_ids: vec!["111111111111111111".to_owned()],
            allowed_user_ids: Vec::new(),
            default_bot: "coder".to_owned(),
            push_postfach: false,
        };
        let (mut state, _internal_rx) = test_discord_state(cfg, ws_out_tx, discord_out_tx);
        state.handle_ws_event(WsBridgeEvent::Connected).await;

        let session_id = Uuid::new_v4();
        state
            .session_origin_channel
            .insert(session_id, "111111111111111111".to_owned());

        // PermissionRequest emits Discord ActionRow Buttons.
        let event: SessionEvent = serde_json::from_value(json!({
            "seq": 2,
            "session_id": session_id,
            "ts": "2026-12-06T00:00:02Z",
            "payload": {
                "kind": "permission_request",
                "request_id": "req-42",
                "tool_use_id": "tu-1",
                "tool_name": "Bash",
                "description": "Run cargo test",
                "input": { "command": "cargo test" },
                "suggestions": [{
                    "type": "addRules",
                    "rules": [{ "toolName": "Bash", "ruleContent": "cargo test:*" }],
                    "behavior": "allow",
                    "destination": "localSettings"
                }]
            }
        }))
        .expect("PermissionRequest should deserialize");
        state
            .handle_server_frame(ServerFrame::Event { event })
            .await;

        let out = discord_out_rx
            .try_recv()
            .expect("expected PermissionPrompt outbound");
        let DiscordOutbound::PermissionPrompt {
            channel_id,
            text,
            components,
            ..
        } = out
        else {
            panic!("expected PermissionPrompt");
        };
        assert_eq!(channel_id, "111111111111111111");
        assert!(text.contains("Bash"));
        let buttons = components[0]["components"]
            .as_array()
            .expect("ActionRow should contain buttons");
        assert_eq!(buttons.len(), 3);
        assert_eq!(buttons[1]["label"], "Always allow Bash(cargo test:*)");
        let allow_custom_id = buttons[0]["custom_id"]
            .as_str()
            .expect("Allow button custom_id")
            .to_owned();

        // INTERACTION_CREATE (type 3) sends RespondPermission and updates message removing buttons.
        let raw_interaction = json!({
            "op": 0,
            "s": 9,
            "t": "INTERACTION_CREATE",
            "d": {
                "id": "int-1",
                "token": "tok-1",
                "type": 3,
                "channel_id": "111111111111111111",
                "data": {
                    "custom_id": allow_custom_id,
                    "component_type": 2
                },
                "message": {
                    "id": "msg-1",
                    "content": text
                }
            }
        })
        .to_string();
        let interaction = parse_gateway_interaction_create(&raw_interaction)
            .expect("INTERACTION_CREATE should parse");
        state.handle_interaction(interaction).await;

        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::RespondPermission {
                session_id: sid,
                ref request_id,
                behavior: PermissionBehavior::AllowOnce
            }) if sid == session_id && request_id == "req-42"
        ));
        assert!(matches!(
            discord_out_rx.try_recv().ok(),
            Some(DiscordOutbound::InteractionUpdate {
                ref interaction_id,
                ref content,
                ..
            }) if interaction_id == "int-1" && content.contains("Allowed once")
        ));
    }

    #[test]
    fn discord_gateway_resume_payload_and_fatal_close_codes() {
        let resume = build_resume_payload("tok_secret", "sess_abc", 77);
        assert_eq!(resume["op"], 6);
        assert_eq!(resume["d"]["token"], "tok_secret");
        assert_eq!(resume["d"]["session_id"], "sess_abc");
        assert_eq!(resume["d"]["seq"], 77);

        assert_eq!(
            normalize_gateway_url("wss://gateway-us-east1-b.discord.gg"),
            "wss://gateway-us-east1-b.discord.gg/?v=10&encoding=json"
        );
        assert_eq!(
            normalize_gateway_url("wss://gateway.discord.gg/?v=10&encoding=json"),
            "wss://gateway.discord.gg/?v=10&encoding=json"
        );

        for fatal in [4004, 4010, 4011, 4012, 4013, 4014] {
            assert!(
                is_fatal_gateway_close_code(fatal),
                "expected {fatal} to be fatal"
            );
        }
        for transient in [1000, 1001, 1006, 4000, 4007, 4009] {
            assert!(
                !is_fatal_gateway_close_code(transient),
                "expected {transient} to be non-fatal"
            );
        }
    }

    #[tokio::test]
    async fn discord_replay_delivers_missed_replies_and_stop_and_errors() {
        let (ws_out_tx, mut ws_out_rx) = mpsc::channel(16);
        let (discord_out_tx, mut discord_out_rx) = mpsc::channel(16);
        let cfg = DiscordConfig {
            bot_token_env: "DISCORD_TOKEN".to_owned(),
            allowed_channel_ids: vec!["111111111111111111".to_owned()],
            allowed_user_ids: Vec::new(),
            default_bot: "coder".to_owned(),
            push_postfach: false,
        };
        let (mut state, _internal_rx) = test_discord_state(cfg, ws_out_tx, discord_out_tx);
        state.handle_ws_event(WsBridgeEvent::Connected).await;

        let bot_id = Uuid::new_v4();
        let sid = Uuid::new_v4();
        let bot: Bot = serde_json::from_value(json!({
            "id": bot_id,
            "name": "coder",
            "engine": "claude_code",
            "model": null,
            "effort": "default",
            "auth_mode": { "kind": "subscription" },
            "workspace_path": "/tmp/ws",
            "persona": "",
            "permissions": "manual",
            "created_at": "2026-12-06T00:00:00Z"
        }))
        .expect("Bot JSON");
        let main_session: Session = serde_json::from_value(json!({
            "id": sid,
            "bot_id": bot_id,
            "kind": "main",
            "engine_session_id": Uuid::new_v4(),
            "title": "Main",
            "status": "running",
            "parent_id": null,
            "worktree_path": null,
            "unread_count": 0,
            "last_seq": 2,
            "created_at": "2026-12-06T00:00:00Z",
            "updated_at": "2026-12-06T00:00:00Z"
        }))
        .expect("Session JSON");
        state
            .handle_server_frame(ServerFrame::BotCreated { bot, main_session })
            .await;
        state.bots_loaded = true;
        state
            .session_origin_channel
            .insert(sid, "111111111111111111".to_owned());
        state.session_last_seq.insert(sid, 2);

        // Replay with seq 2 (already seen) and seq 3 (missed AssistantText) -> only seq 3 delivered.
        let old_ev: SessionEvent = serde_json::from_value(json!({
            "seq": 2,
            "session_id": sid,
            "ts": "2026-12-06T00:00:01Z",
            "payload": { "kind": "assistant_text", "text": "old message" }
        }))
        .expect("old event");
        let missed_ev: SessionEvent = serde_json::from_value(json!({
            "seq": 3,
            "session_id": sid,
            "ts": "2026-12-06T00:00:02Z",
            "payload": { "kind": "assistant_text", "text": "missed reply during reconnect" }
        }))
        .expect("missed event");
        state
            .handle_server_frame(ServerFrame::Replay {
                session_id: sid,
                events: vec![old_ev, missed_ev],
                pending_permissions: Vec::new(),
            })
            .await;

        assert!(matches!(
            discord_out_rx.try_recv().ok(),
            Some(DiscordOutbound::Message { ref text, .. })
                if text == "missed reply during reconnect"
        ));
        assert!(discord_out_rx.try_recv().is_err());

        // `/stop` sends Interrupt.
        assert_eq!(
            parse_command("/stop"),
            Some(DiscordCommand::Stop { target_bot: None })
        );
        assert_eq!(
            parse_command("/cancel @coder"),
            Some(DiscordCommand::Stop {
                target_bot: Some("coder".to_owned())
            })
        );
        state
            .handle_command(
                "111111111111111111",
                DiscordCommand::Stop { target_bot: None },
            )
            .await;
        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::Interrupt { session_id }) if session_id == sid
        ));
        let _ = discord_out_rx.try_recv();

        // ServerFrame::Error surfaces back to last requesting channel.
        state
            .handle_server_frame(ServerFrame::Error {
                code: "not_found".to_owned(),
                message: "Session disappeared".to_owned(),
            })
            .await;
        assert!(matches!(
            discord_out_rx.try_recv().ok(),
            Some(DiscordOutbound::Message { ref text, .. })
                if text.contains("not_found") && text.contains("Session disappeared")
        ));
    }

    #[tokio::test]
    async fn discord_api_retries_http_429_multiple_times() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock discord server");
        let addr = listener.local_addr().expect("local addr");

        let server = tokio::spawn(async move {
            for attempt in 0..3usize {
                let (mut sock, _) = listener.accept().await.expect("accept");
                let mut buf = [0u8; 4096];
                let _ = sock.read(&mut buf).await;
                let (status_line, body) = if attempt < 2 {
                    ("HTTP/1.1 429 Too Many Requests", r#"{"retry_after":0.05}"#)
                } else {
                    ("HTTP/1.1 200 OK", r#"{"id":"msg_1"}"#)
                };
                let resp = format!(
                    "{status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                sock.write_all(resp.as_bytes()).await.expect("write");
            }
        });

        let api =
            DiscordApi::with_base_url(BotToken("test-token".to_owned()), format!("http://{addr}"))
                .expect("api");
        api.send_message("111", "hello after rate limits")
            .await
            .expect("should succeed on 3rd attempt");
        server.await.expect("server task");
    }

    #[tokio::test]
    async fn discord_dm_pairing_stays_fail_closed_until_approved_and_adds_live_allowlist() {
        let cfg = DiscordConfig {
            bot_token_env: "HESPA_DC_TEST".to_owned(),
            allowed_channel_ids: vec![],
            allowed_user_ids: Vec::new(),
            default_bot: "coder".to_owned(),
            push_postfach: false,
        };
        let (ws_out_tx, mut ws_out_rx) = mpsc::channel(16);
        let (discord_out_tx, mut discord_out_rx) = mpsc::channel(16);
        let (internal_tx, _internal_rx) = mpsc::channel(16);
        let api = DiscordApi::new(BotToken("test-token".to_owned())).expect("api");
        let mut state = DiscordBridgeState::new(
            cfg,
            PathBuf::from("/tmp/hespa-dc-test"),
            api,
            ws_out_tx,
            discord_out_tx,
            internal_tx,
        );
        state.connected = true;

        let bot_id = Uuid::new_v4();
        let sid = Uuid::new_v4();
        let bot: Bot = serde_json::from_value(json!({
            "id": bot_id,
            "name": "coder",
            "engine": "claude_code",
            "model": null,
            "effort": "default",
            "auth_mode": { "kind": "subscription" },
            "workspace_path": "/tmp/ws",
            "persona": "",
            "permissions": "manual",
            "created_at": "2026-12-06T00:00:00Z"
        }))
        .expect("bot json");
        let main_session: Session = serde_json::from_value(json!({
            "id": sid,
            "bot_id": bot_id,
            "kind": "main",
            "engine_session_id": Uuid::new_v4(),
            "title": "Main",
            "status": "idle",
            "parent_id": null,
            "worktree_path": null,
            "unread_count": 0,
            "last_seq": 0,
            "created_at": "2026-12-06T00:00:00Z",
            "updated_at": "2026-12-06T00:00:00Z"
        }))
        .expect("session json");
        state
            .handle_server_frame(ServerFrame::BotCreated { bot, main_session })
            .await;
        state.bots_loaded = true;

        let dm = DiscordMessageCreate {
            id: "m-dm-1".to_owned(),
            channel_id: "DM_999".to_owned(),
            guild_id: None,
            author: DiscordAuthor {
                id: "u99".to_owned(),
                username: Some("bob".to_owned()),
                bot: Some(false),
            },
            content: "check status".to_owned(),
            message_reference: None,
            attachments: Vec::new(),
        };

        state.handle_discord_message(dm.clone()).await;
        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::CreatePairingCode {
                channel: ChannelKind::Discord,
                ref external_id,
                ref display_name,
            }) if external_id == "DM_999" && display_name == "@bob"
        ));
        assert!(ws_out_rx.try_recv().is_err());

        let code_entry: hespa_proto::ChannelPairingCode = serde_json::from_value(json!({
            "code": "DC778899",
            "channel": "discord",
            "external_id": "DM_999",
            "display_name": "@bob",
            "created_at": "2026-12-06T00:00:00Z",
            "expires_at": "2026-12-06T01:00:00Z"
        }))
        .expect("pairing code json");
        state
            .handle_server_frame(ServerFrame::PairingCodes {
                codes: vec![code_entry],
            })
            .await;
        assert!(matches!(
            discord_out_rx.try_recv().ok(),
            Some(DiscordOutbound::Message { ref channel_id, ref text })
                if channel_id == "DM_999" && text.contains("hespa pairing approve discord DC778899")
        ));

        state
            .handle_server_frame(ServerFrame::PairingResolved {
                code: "DC778899".to_owned(),
                approved: true,
                channel: ChannelKind::Discord,
                external_id: "DM_999".to_owned(),
                persisted: true,
                persist_error: None,
            })
            .await;
        assert!(
            state
                .config
                .allowed_channel_ids
                .iter()
                .any(|c| c == "DM_999")
        );
        let _ = discord_out_rx.try_recv();

        state.handle_discord_message(dm).await;
        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::Subscribe { session_id, .. }) if session_id == sid
        ));
        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::SendMessage { session_id, ref text, .. })
                if session_id == sid && text == "check status"
        ));
    }

    #[tokio::test]
    async fn discord_sends_task_lines_but_never_subagent_steps() {
        let (ws_out_tx, _ws_out_rx) = mpsc::channel(16);
        let (discord_out_tx, mut discord_out_rx) = mpsc::channel(16);
        let cfg = DiscordConfig {
            bot_token_env: "DISCORD_TOKEN".to_owned(),
            allowed_channel_ids: vec!["111111111111111111".to_owned()],
            allowed_user_ids: Vec::new(),
            default_bot: "coder".to_owned(),
            push_postfach: false,
        };
        let (mut state, _internal_rx) = test_discord_state(cfg, ws_out_tx, discord_out_tx);
        let sid = Uuid::new_v4();
        state
            .session_origin_channel
            .insert(sid, "111111111111111111".to_owned());

        for event in crate::common::subagent_task_test_events(sid) {
            state
                .handle_server_frame(ServerFrame::Event { event })
                .await;
        }
        let mut sent = Vec::new();
        while let Ok(out) = discord_out_rx.try_recv() {
            match out {
                DiscordOutbound::Message { channel_id, text } => {
                    assert_eq!(channel_id, "111111111111111111");
                    sent.push(text);
                }
                other => panic!("unexpected outbound {other:?}"),
            }
        }
        assert_eq!(sent, crate::common::SUBAGENT_TASK_TEST_LINES);
    }

    fn perm_events(sid: Uuid) -> (SessionEvent, SessionEvent) {
        let request: SessionEvent = serde_json::from_value(json!({
            "seq": 6,
            "session_id": sid,
            "ts": "2026-12-06T00:00:02Z",
            "payload": {
                "kind": "permission_request",
                "request_id": "req-5",
                "tool_use_id": null,
                "tool_name": "Bash",
                "description": "run tests",
                "input": {"command": "cargo test"}
            }
        }))
        .expect("event");
        let decision: SessionEvent = serde_json::from_value(json!({
            "seq": 7,
            "session_id": sid,
            "ts": "2026-12-06T00:00:03Z",
            "payload": {
                "kind": "permission_decision",
                "request_id": "req-5",
                "behavior": {"kind": "reject", "reason": null}
            }
        }))
        .expect("event");
        (request, decision)
    }

    fn dead_letter_for(target: &str) -> Box<DeadLetter> {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut queue =
            OutboundQueue::with_path(tmp.path().join("q.jsonl"), 1, |t| vec![t.to_owned()]);
        let id = queue
            .enqueue(
                OutboundItem::message(target, None, "nightly report"),
                0,
                None,
                "HTTP 502",
            )
            .expect("queued");
        match queue.mark_failed(id, 10, 0, None, "HTTP 502") {
            RetryOutcome::DeadLettered(dead) => dead,
            other => panic!("expected dead letter, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn discord_bridge_drops_resolved_prompts_and_surfaces_dead_letters() {
        let cfg = DiscordConfig {
            bot_token_env: "DISCORD_TOKEN".to_owned(),
            allowed_channel_ids: vec!["111".to_owned()],
            allowed_user_ids: Vec::new(),
            default_bot: "coder".to_owned(),
            push_postfach: false,
        };
        let (ws_out_tx, mut ws_out_rx) = mpsc::channel(16);
        let (discord_out_tx, mut discord_out_rx) = mpsc::channel(16);
        let (internal_tx, _internal_rx) = mpsc::channel(16);
        let api = DiscordApi::new(BotToken("test-token".to_owned())).expect("api");
        let mut state = DiscordBridgeState::new(
            cfg,
            PathBuf::from("/tmp/hespa-dc-test"),
            api,
            ws_out_tx,
            discord_out_tx,
            internal_tx,
        );
        let sid = Uuid::new_v4();
        state.session_origin_channel.insert(sid, "111".to_owned());
        let (request, decision) = perm_events(sid);

        state
            .handle_server_frame(ServerFrame::Event { event: request })
            .await;
        assert!(matches!(
            discord_out_rx.try_recv().ok(),
            Some(DiscordOutbound::PermissionPrompt { ref request_id, .. }) if request_id == "req-5"
        ));
        state
            .handle_server_frame(ServerFrame::Event { event: decision })
            .await;
        assert!(matches!(
            discord_out_rx.try_recv().ok(),
            Some(DiscordOutbound::DropPermissionPrompt { ref request_id }) if request_id == "req-5"
        ));
        state
            .handle_internal_event(DiscordInternal::PermissionMessageSent {
                request_id: "req-5".to_owned(),
                channel_id: "111".to_owned(),
                message_id: "m1".to_owned(),
                prompt_text: "Allow Bash?".to_owned(),
            })
            .await;
        assert!(matches!(
            discord_out_rx.try_recv().ok(),
            Some(DiscordOutbound::ClearPermissionButtons { ref message_id, content: Some(ref c), .. })
                if message_id == "m1" && c.contains("Denied")
        ));

        state
            .handle_internal_event(DiscordInternal::DeadLetter(dead_letter_for("111")))
            .await;
        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::ReportOutboundDeadLetter { channel: ChannelKind::Discord, ref target, ref bot, .. })
                if target == "111" && bot.as_deref() == Some("coder")
        ));
    }

    fn dc_prompt_state() -> (
        DiscordBridgeState,
        mpsc::Receiver<ClientFrame>,
        mpsc::Receiver<DiscordOutbound>,
        Uuid,
    ) {
        let cfg = DiscordConfig {
            bot_token_env: "HESPA_DC_TEST".to_owned(),
            allowed_channel_ids: vec!["111".to_owned(), "222".to_owned()],
            allowed_user_ids: vec!["u-ok".to_owned()],
            default_bot: "coder".to_owned(),
            push_postfach: false,
        };
        let (ws_out_tx, ws_out_rx) = mpsc::channel(64);
        let (discord_out_tx, discord_out_rx) = mpsc::channel(64);
        let (internal_tx, _internal_rx) = mpsc::channel(64);
        let api = DiscordApi::new(BotToken("test-token".to_owned())).expect("api");
        let mut state = DiscordBridgeState::new(
            cfg,
            PathBuf::from("/tmp/hespa-dc-test"),
            api,
            ws_out_tx,
            discord_out_tx,
            internal_tx,
        );
        let sid = Uuid::new_v4();
        state.session_origin_channel.insert(sid, "111".to_owned());
        (state, ws_out_rx, discord_out_rx, sid)
    }

    fn dc_msg(
        channel_id: &str,
        user: &str,
        content: &str,
        reply_to: Option<&str>,
    ) -> DiscordMessageCreate {
        DiscordMessageCreate {
            id: format!("m-{content}"),
            channel_id: channel_id.to_owned(),
            guild_id: Some("guild".to_owned()),
            author: DiscordAuthor {
                id: user.to_owned(),
                username: None,
                bot: Some(false),
            },
            content: content.to_owned(),
            message_reference: reply_to.map(|id| DiscordMessageReference {
                message_id: Some(id.to_owned()),
            }),
            attachments: Vec::new(),
        }
    }

    fn dc_press(user: &str, custom_id: &str, message_id: &str) -> DiscordInteractionCreate {
        DiscordInteractionCreate {
            id: format!("int-{custom_id}"),
            token: "tok".to_owned(),
            kind: 3,
            channel_id: Some("111".to_owned()),
            guild_id: Some("guild".to_owned()),
            member: Some(DiscordInteractionMember {
                user: Some(DiscordAuthor {
                    id: user.to_owned(),
                    username: None,
                    bot: Some(false),
                }),
            }),
            user: None,
            data: Some(DiscordInteractionData {
                custom_id: Some(custom_id.to_owned()),
                component_type: Some(2),
            }),
            message: Some(DiscordInteractionMessage {
                id: message_id.to_owned(),
                content: None,
            }),
        }
    }

    /// Sends a prompt event and confirms its delivery; returns the text and components.
    async fn dc_post_prompt(
        state: &mut DiscordBridgeState,
        out_rx: &mut mpsc::Receiver<DiscordOutbound>,
        event: SessionEvent,
        message_id: &str,
    ) -> (String, Value) {
        state
            .handle_server_frame(ServerFrame::Event { event })
            .await;
        let Some(DiscordOutbound::PermissionPrompt {
            channel_id,
            request_id,
            text,
            components,
        }) = out_rx.try_recv().ok()
        else {
            panic!("expected a prompt with components");
        };
        assert_eq!(channel_id, "111");
        state
            .handle_internal_event(DiscordInternal::PermissionMessageSent {
                request_id,
                channel_id,
                message_id: message_id.to_owned(),
                prompt_text: text.clone(),
            })
            .await;
        (text, components)
    }

    fn custom_ids(components: &Value) -> Vec<String> {
        components
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|row| row["components"].as_array().cloned().unwrap_or_default())
            .filter_map(|b| b["custom_id"].as_str().map(str::to_owned))
            .collect()
    }

    #[tokio::test]
    async fn discord_questions_buttons_text_and_sender_allowlist() {
        use crate::interactive::fixtures;
        let (mut state, mut ws_out_rx, mut out_rx, sid) = dc_prompt_state();

        let (text, components) = dc_post_prompt(
            &mut state,
            &mut out_rx,
            fixtures::ask_event(sid, 1, "req-q"),
            "msg-q",
        )
        .await;
        assert!(text.starts_with("**The agent has questions**"));
        assert!(text.contains("```\n1: 2\n2: 1,3"));
        let ids = custom_ids(&components);
        assert_eq!(ids.len(), 2);
        assert!(
            ids.iter()
                .all(|id| id.len() <= DISCORD_CUSTOM_ID_MAX_CHARS && id.starts_with("hq:"))
        );
        assert_eq!(components[0]["components"][0]["label"], "Q1: Red");

        // A member outside allowed_user_ids can neither press nor answer by text.
        state
            .handle_interaction(dc_press("u-bad", &ids[0], "msg-q"))
            .await;
        state
            .handle_discord_message(dc_msg("111", "u-bad", "1: 1", None))
            .await;
        assert!(out_rx.try_recv().is_err());
        assert!(ws_out_rx.try_recv().is_err());

        // Another channel's chat is not swallowed.
        assert!(!state.try_answer_prompt("222", None, "hello").await);

        // Button for question 1 -> interaction update with progress, no daemon frame.
        state
            .handle_interaction(dc_press("u-ok", &ids[0], "msg-q"))
            .await;
        assert!(matches!(
            out_rx.try_recv().ok(),
            Some(DiscordOutbound::InteractionUpdate { ref content, components: Some(ref c), .. })
                if content.contains("1. Color: Red") && c.as_array().is_some_and(Vec::is_empty)
        ));
        assert!(ws_out_rx.try_recv().is_err());

        // Text reply (Discord reply to the prompt) finishes it.
        state
            .handle_discord_message(dc_msg("111", "u-ok", "2: Ham, Olives", Some("msg-q")))
            .await;
        let Some(ClientFrame::AnswerQuestion {
            answers,
            request_id,
            ..
        }) = ws_out_rx.try_recv().ok()
        else {
            panic!("expected AnswerQuestion");
        };
        assert_eq!(request_id, "req-q");
        assert_eq!(answers["Which color?"], "Red");
        assert_eq!(answers["Which toppings?"], "Ham, Olives");
        assert!(matches!(
            out_rx.try_recv().ok(),
            Some(DiscordOutbound::ClearPermissionButtons { ref message_id, content: Some(ref c), .. })
                if message_id == "msg-q" && c.contains("**Answered:**")
        ));
        assert!(matches!(
            out_rx.try_recv().ok(),
            Some(DiscordOutbound::Message { ref text, .. }) if text == "Answer sent."
        ));
        // The daemon's decision for it does not touch the message again.
        state
            .handle_server_frame(ServerFrame::Event {
                event: fixtures::decision_event(sid, 2, "req-q"),
            })
            .await;
        assert!(out_rx.try_recv().is_err());
        assert!(!state.try_answer_prompt("111", None, "thanks").await);
    }

    #[tokio::test]
    async fn discord_plan_review_cancel_and_always() {
        use crate::interactive::fixtures;
        let (mut state, mut ws_out_rx, mut out_rx, sid) = dc_prompt_state();

        let (_, components) = dc_post_prompt(
            &mut state,
            &mut out_rx,
            fixtures::plan_event(sid, 1, "req-p"),
            "msg-p",
        )
        .await;
        let labels: Vec<&str> = components[0]["components"]
            .as_array()
            .expect("buttons")
            .iter()
            .filter_map(|b| b["label"].as_str())
            .collect();
        assert_eq!(
            labels,
            [
                "Approve & auto-accept edits",
                "Approve, review edits manually",
                "Keep planning"
            ]
        );
        let ids = custom_ids(&components);
        state
            .handle_interaction(dc_press("u-ok", &ids[2], "msg-p"))
            .await;
        assert!(matches!(
            out_rx.try_recv().ok(),
            Some(DiscordOutbound::InteractionUpdate { ref content, components: Some(_), .. })
                if content.contains("**Keep planning:**")
        ));
        state
            .handle_discord_message(dc_msg("111", "u-ok", "Split step 2", None))
            .await;
        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::RespondPermission { ref request_id, behavior: PermissionBehavior::Reject { reason: Some(ref r) }, .. })
                if request_id == "req-p" && r == "Split step 2"
        ));
        while out_rx.try_recv().is_ok() {}

        // Approve, review manually -> AllowOnce, buttons removed in the interaction update.
        let (_, components) = dc_post_prompt(
            &mut state,
            &mut out_rx,
            fixtures::plan_event(sid, 2, "req-p2"),
            "msg-p2",
        )
        .await;
        let ids = custom_ids(&components);
        state
            .handle_interaction(dc_press("u-ok", &ids[1], "msg-p2"))
            .await;
        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::RespondPermission {
                behavior: PermissionBehavior::AllowOnce,
                ..
            })
        ));
        assert!(matches!(
            out_rx.try_recv().ok(),
            Some(DiscordOutbound::InteractionUpdate { ref content, components: None, .. })
                if content.contains("edits are reviewed manually")
        ));

        // Withdrawn: message edited with a note, buttons removed.
        let _ = dc_post_prompt(
            &mut state,
            &mut out_rx,
            fixtures::ask_event(sid, 3, "req-c"),
            "msg-c",
        )
        .await;
        state
            .handle_server_frame(ServerFrame::Event {
                event: fixtures::cancelled_event(sid, 4, "req-c"),
            })
            .await;
        assert!(matches!(
            out_rx.try_recv().ok(),
            Some(DiscordOutbound::ClearPermissionButtons { ref message_id, content: Some(ref c), .. })
                if message_id == "msg-c" && c.ends_with("Withdrawn (interrupted).")
        ));
        assert!(!state.try_answer_prompt("111", None, "1: 1").await);

        // Always only with suggestions.
        let (_, components) = dc_post_prompt(
            &mut state,
            &mut out_rx,
            fixtures::bash_event(sid, 5, "req-a", false),
            "msg-a",
        )
        .await;
        assert_eq!(custom_ids(&components).len(), 2);
        let (_, components) = dc_post_prompt(
            &mut state,
            &mut out_rx,
            fixtures::bash_event(sid, 6, "req-b", true),
            "msg-b",
        )
        .await;
        assert_eq!(
            components[0]["components"][1]["label"],
            "Always allow Bash(npm test:*)"
        );
        state
            .handle_server_frame(ServerFrame::Event {
                event: fixtures::decision_event(sid, 7, "req-b"),
            })
            .await;
        assert!(matches!(
            out_rx.try_recv().ok(),
            Some(DiscordOutbound::ClearPermissionButtons { ref message_id, content: Some(ref c), .. })
                if message_id == "msg-b" && c.ends_with("**Decision:** Allowed once")
        ));
    }

    #[tokio::test]
    async fn discord_needs_lists_with_buttons_and_acts() {
        use hespa_proto::NeedsYouAction;

        assert_eq!(
            parse_command("/needs ack inbox:3333"),
            Some(DiscordCommand::Needs {
                arg: "ack inbox:3333".to_owned()
            })
        );
        let (mut state, mut ws_out_rx, mut out_rx, _sid) = dc_prompt_state();
        state.connected = true;
        state
            .handle_discord_message(dc_msg("111", "u-ok", "/needs", None))
            .await;
        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::ListNeedsYou {
                include_remote: false
            })
        ));
        let snapshot = crate::needs::sample_needs_snapshot();
        state
            .handle_server_frame(ServerFrame::NeedsYou {
                snapshot: snapshot.clone(),
            })
            .await;
        let Some(DiscordOutbound::MessageWithComponents {
            channel_id,
            text,
            components,
        }) = out_rx.try_recv().ok()
        else {
            panic!("expected the /needs list with buttons");
        };
        assert_eq!(channel_id, "111");
        assert!(text.contains("`perm:11111111`"));
        let ids = custom_ids(&components);
        assert_eq!(ids.len(), 5);
        assert!(
            ids.iter()
                .all(|id| id.len() <= DISCORD_CUSTOM_ID_MAX_CHARS && id.starts_with("ny:"))
        );
        assert_eq!(components[0]["components"][0]["label"], "1 Allow");

        // A member outside allowed_user_ids cannot press.
        state
            .handle_interaction(dc_press("u-bad", &ids[0], "msg-n"))
            .await;
        assert!(ws_out_rx.try_recv().is_err());

        state
            .handle_interaction(dc_press("u-ok", &ids[0], "msg-n"))
            .await;
        let perm_id = snapshot.items[0].id.clone();
        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::NeedsYouAct { ref item_id, action: NeedsYouAction::Allow, .. })
                if *item_id == perm_id
        ));
        assert!(matches!(
            out_rx.try_recv().ok(),
            Some(DiscordOutbound::InteractionEphemeral { ref content, .. }) if content.starts_with("Allow")
        ));
        state
            .handle_server_frame(ServerFrame::NeedsYouActed {
                item_id: perm_id,
                host: None,
                detail: "Allowed.".to_owned(),
            })
            .await;
        assert!(matches!(
            out_rx.try_recv().ok(),
            Some(DiscordOutbound::Message { ref channel_id, ref text })
                if channel_id == "111" && text.ends_with("Allowed.")
        ));

        state
            .handle_discord_message(dc_msg("111", "u-ok", "/needs bogus", None))
            .await;
        assert!(matches!(
            out_rx.try_recv().ok(),
            Some(DiscordOutbound::Message { ref text, .. }) if text.starts_with("Usage: /needs")
        ));
    }

    fn dc_route_state(
        allowed: &[&str],
        push_postfach: bool,
    ) -> (
        DiscordBridgeState,
        mpsc::Receiver<ClientFrame>,
        mpsc::Receiver<DiscordOutbound>,
    ) {
        let (ws_out_tx, ws_out_rx) = mpsc::channel(64);
        let (discord_out_tx, discord_out_rx) = mpsc::channel(64);
        let cfg = DiscordConfig {
            bot_token_env: "DISCORD_TOKEN".to_owned(),
            allowed_channel_ids: allowed.iter().map(|c| (*c).to_owned()).collect(),
            allowed_user_ids: Vec::new(),
            default_bot: "coder".to_owned(),
            push_postfach,
        };
        let (state, _internal_rx) = test_discord_state(cfg, ws_out_tx, discord_out_tx);
        (state, ws_out_rx, discord_out_rx)
    }

    fn dc_text(
        channel_id: &str,
        guild: Option<&str>,
        author: &str,
        text: &str,
    ) -> DiscordMessageCreate {
        DiscordMessageCreate {
            id: format!("m-{author}"),
            channel_id: channel_id.to_owned(),
            guild_id: guild.map(str::to_owned),
            author: DiscordAuthor {
                id: author.to_owned(),
                username: Some(author.to_owned()),
                bot: Some(false),
            },
            content: text.to_owned(),
            message_reference: None,
            attachments: Vec::new(),
        }
    }

    fn dc_next_sent_session(ws_out_rx: &mut mpsc::Receiver<ClientFrame>) -> Option<Uuid> {
        while let Ok(frame) = ws_out_rx.try_recv() {
            if let ClientFrame::SendMessage { session_id, .. } = frame {
                return Some(session_id);
            }
        }
        None
    }

    fn dc_digests(discord_out_rx: &mut mpsc::Receiver<DiscordOutbound>) -> Vec<(String, String)> {
        let mut out = Vec::new();
        while let Ok(item) = discord_out_rx.try_recv() {
            if let DiscordOutbound::InboxDigest { channel_id, text } = item {
                out.push((channel_id, text));
            }
        }
        out
    }

    #[tokio::test]
    async fn discord_routes_pick_bot_per_channel_user_and_pin_sessions() {
        use crate::common::route_fixtures::{bot, route, session};
        let dc = ChannelKind::Discord;
        let (state, mut ws_out_rx, _out_rx) = dc_route_state(&["100", "200"], false);
        let mut state = state.with_routes(vec![
            route(
                dc,
                "100",
                None,
                Some("research"),
                Some("weekly report"),
                false,
            ),
            route(dc, "100", Some("u7"), Some("ops"), Some("main"), false),
        ]);
        state.connected = true;
        let mut mains = HashMap::new();
        let mut weekly_id = Uuid::nil();
        for name in ["coder", "research", "ops"] {
            let b = bot(name);
            let main = session(b.id, "main", "Main");
            mains.insert(name, main.id);
            let mut sessions = vec![main.clone()];
            if name == "research" {
                let weekly = session(b.id, "thread", "Weekly Report");
                weekly_id = weekly.id;
                sessions.insert(0, weekly);
            }
            let bot_id = b.id;
            state
                .handle_server_frame(ServerFrame::BotCreated {
                    bot: b,
                    main_session: main,
                })
                .await;
            state
                .handle_server_frame(ServerFrame::Sessions { bot_id, sessions })
                .await;
        }
        state.bots_loaded = true;
        while ws_out_rx.try_recv().is_ok() {}

        state
            .handle_discord_message(dc_text("100", Some("g1"), "u8", "status?"))
            .await;
        assert_eq!(dc_next_sent_session(&mut ws_out_rx), Some(weekly_id));
        state
            .handle_discord_message(dc_text("100", Some("g1"), "u7", "deploy"))
            .await;
        assert_eq!(dc_next_sent_session(&mut ws_out_rx), Some(mains["ops"]));
        state
            .handle_discord_message(dc_text("100", Some("g1"), "u8", "@coder hi"))
            .await;
        assert_eq!(dc_next_sent_session(&mut ws_out_rx), Some(mains["coder"]));
        state
            .handle_discord_message(dc_text("200", None, "u8", "hello"))
            .await;
        assert_eq!(dc_next_sent_session(&mut ws_out_rx), Some(mains["coder"]));
        state
            .handle_discord_message(dc_text("100", Some("g1"), "u8", "/main"))
            .await;
        state
            .handle_discord_message(dc_text("100", Some("g1"), "u8", "back to main"))
            .await;
        assert_eq!(
            dc_next_sent_session(&mut ws_out_rx),
            Some(mains["research"])
        );
        // Inbound messages teach the bridge which channels are DMs.
        assert_eq!(state.channel_is_dm.get("100"), Some(&false));
        assert_eq!(state.channel_is_dm.get("200"), Some(&true));
    }

    #[tokio::test]
    async fn discord_channel_delivery_is_fail_closed_and_inbox_push_respects_routes() {
        use crate::common::route_fixtures::{delivery, postfach_item, route};
        let dc = ChannelKind::Discord;
        let (mut state, _ws_out_rx, mut out_rx) = dc_route_state(&["100", "200", "300"], false);
        state.channel_is_dm.insert("100".to_owned(), false);
        state.channel_is_dm.insert("200".to_owned(), true);
        state.channel_is_dm.insert("300".to_owned(), true);
        let bot_id = Uuid::new_v4();

        // Allowlisted channel: delivered even with push_postfach = false.
        state
            .handle_server_frame(ServerFrame::ChannelDelivery {
                delivery: delivery(dc, Some("100"), bot_id),
            })
            .await;
        let sent = dc_digests(&mut out_rx);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, "100");
        assert!(sent[0].1.contains("**Morning briefing**"));
        assert!(sent[0].1.contains("3 PRs need review."));

        // Not allowlisted or another channel kind: dropped.
        state
            .handle_server_frame(ServerFrame::ChannelDelivery {
                delivery: delivery(dc, Some("999"), bot_id),
            })
            .await;
        state
            .handle_server_frame(ServerFrame::ChannelDelivery {
                delivery: delivery(ChannelKind::Telegram, Some("100"), bot_id),
            })
            .await;
        assert!(dc_digests(&mut out_rx).is_empty());

        // No channel: the Inbox targets (DMs).
        state
            .handle_server_frame(ServerFrame::ChannelDelivery {
                delivery: delivery(dc, None, bot_id),
            })
            .await;
        let targets: Vec<String> = dc_digests(&mut out_rx)
            .into_iter()
            .map(|(c, _)| c)
            .collect();
        assert_eq!(targets, vec!["200".to_owned(), "300".to_owned()]);

        // Inbox pushes: none when push_postfach = false or push = false.
        state
            .handle_server_frame(ServerFrame::PostfachAdded {
                item: postfach_item(bot_id),
                push: true,
                priority: hespa_proto::NotifyPriority::Default,
            })
            .await;
        state.config.push_postfach = true;
        state
            .handle_server_frame(ServerFrame::PostfachAdded {
                item: postfach_item(bot_id),
                push: false,
                priority: hespa_proto::NotifyPriority::Default,
            })
            .await;
        assert!(dc_digests(&mut out_rx).is_empty());

        // `inbox = true` routes replace the DM default.
        let mut state = state.with_routes(vec![route(dc, "100", None, None, None, true)]);
        state
            .handle_server_frame(ServerFrame::PostfachAdded {
                item: postfach_item(bot_id),
                push: true,
                priority: hespa_proto::NotifyPriority::Default,
            })
            .await;
        let targets: Vec<String> = dc_digests(&mut out_rx)
            .into_iter()
            .map(|(c, _)| c)
            .collect();
        assert_eq!(targets, vec!["100".to_owned()]);
    }

    #[tokio::test]
    async fn discord_resolves_unknown_channel_types_via_rest_and_caches_them() {
        use crate::common::route_fixtures::postfach_item;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock discord server");
        let addr = listener.local_addr().expect("local addr");
        let requests = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen = Arc::clone(&requests);
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).to_string();
                let path = head
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or_default()
                    .to_owned();
                seen.lock().expect("lock").push(path.clone());
                let (status, body) = match path.as_str() {
                    "/channels/100" => ("200 OK", r#"{"id":"100","type":0}"#),
                    "/channels/200" => ("200 OK", r#"{"id":"200","type":1}"#),
                    "/channels/300" => ("200 OK", r#"{"id":"300","type":3}"#),
                    _ => (
                        "404 Not Found",
                        r#"{"message":"Unknown Channel","code":10003}"#,
                    ),
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let (ws_out_tx, _ws_out_rx) = mpsc::channel(8);
        let (discord_out_tx, mut out_rx) = mpsc::channel(16);
        let (internal_tx, _internal_rx) = mpsc::channel(16);
        let cfg = DiscordConfig {
            bot_token_env: "DISCORD_TOKEN".to_owned(),
            allowed_channel_ids: vec![
                "100".to_owned(),
                "200".to_owned(),
                "300".to_owned(),
                "404".to_owned(),
            ],
            allowed_user_ids: Vec::new(),
            default_bot: "coder".to_owned(),
            push_postfach: true,
        };
        let api =
            DiscordApi::with_base_url(BotToken("test-token".to_owned()), format!("http://{addr}"))
                .expect("api");
        let mut state = DiscordBridgeState::new(
            cfg,
            PathBuf::from("/tmp/hespa-dc-test"),
            api,
            ws_out_tx,
            discord_out_tx,
            internal_tx,
        );

        let bot_id = Uuid::new_v4();
        for _ in 0..2 {
            state
                .handle_server_frame(ServerFrame::PostfachAdded {
                    item: postfach_item(bot_id),
                    push: true,
                    priority: hespa_proto::NotifyPriority::Default,
                })
                .await;
            let targets: Vec<String> = dc_digests(&mut out_rx)
                .into_iter()
                .map(|(c, _)| c)
                .collect();
            assert_eq!(targets, vec!["200".to_owned(), "300".to_owned()]);
        }
        // Each channel was looked up once; the second push used the cache (refusals included).
        let mut paths = requests.lock().expect("lock").clone();
        paths.sort();
        assert_eq!(
            paths,
            vec![
                "/channels/100",
                "/channels/200",
                "/channels/300",
                "/channels/404"
            ]
        );
        assert_eq!(state.channel_is_dm.get("404"), Some(&false));
        server.abort();
    }
}
