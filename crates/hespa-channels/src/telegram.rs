//! Thin Telegram Long-Polling bridge for Hespa.
//!
//! Connects to the local Hespa daemon over WebSocket (`/ws`) speaking the exact
//! same `ClientFrame` / `ServerFrame` wire protocol as `hespa-tui`.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use hespa_proto::prompts::{PromptKind, describe_suggestions, parse_questions, plan_markdown};
use hespa_proto::{
    Attachment, Bot, ChannelDelivery, ChannelKind, ChannelRoute, ClientFrame, DeliverableFile,
    DeliverableKind, EngineAvailability, EventPayload, FEATURE_CHANNEL_DELIVERY,
    FEATURE_IDENTITY_LINKS, FEATURE_INTERACTIVE_PROMPTS, InboxMode, KanbanWorkspaceMode,
    PROTOCOL_VERSION, PermissionBehavior, PostfachItem, ServerFrame, Session, SessionEvent,
    SessionKind, TelegramConfig, UpdateBotSpec,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message;
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::common::{
    BotUpdateKind, ChatRouter, CollectDebouncer, MAX_INBOUND_ATTACHMENT_BYTES,
    MAX_RATE_LIMIT_ATTEMPTS, MEMORY_RECALL_LIMIT, MultipartBuilder, PAIRING_REQUEST_COOLDOWN,
    PENDING_WAITER_TTL, ParsedGoalCmd, ParsedKanbanCmd, ParsedLoopCmd, PlatformStatus, SAVE_USAGE,
    TELEGRAM_MAX_UPLOAD_BYTES, build_attachment_from_download, check_upload_size,
    clamp_retry_after_secs, connect_daemon_ws, export_mime_type, format_bot_updated,
    format_btw_reply, format_deliverable_fallback, format_export_caption,
    format_goal_status_changed, format_goal_updated, format_handoff_result, format_kanban_board,
    format_kanban_task_updated, format_loop_tick, format_loop_updated, format_pairing_reply,
    format_permission_prompt, format_recalled_memory, format_task_event, inbound_attachment_dest,
    now_epoch_secs, parse_effort_arg, parse_export_format_arg, parse_goal_arg, parse_kanban_arg,
    parse_loop_arg, parse_model_arg, parse_permission_mode_arg, pick_session, prune_waiter_map,
    prune_waiter_vec, resolve_daemon_auth_token, should_send_telegram_as_photo,
    spawn_status_reporter, transcribe_inbound_audio, truncate_chars,
};
use crate::continuity::{self, ChatContinuity};
use crate::interactive::{
    PromptAction, PromptBody, PromptButton, PromptTracker, PromptUpdate, TextStyle,
    always_allow_label, compose_message, decode_prompt_action, is_answer_candidate, plan_buttons,
    question_buttons, remote_decision_note, render_plan_text, render_question_text, withdrawn_note,
};
use crate::needs::{
    NEEDS_USAGE, NeedsTokens, ParsedNeedsCmd, decode_needs_button, format_needs_acted,
    format_needs_list, needs_buttons, parse_needs_arg,
};
use crate::outbound::{
    ChunkSendError, DeadLetter, OUTBOUND_RETRY_TICK, OutboundEntry, OutboundItem, OutboundQueue,
    RetryOutcome,
};
use crate::tg_format::{is_entity_parse_error, markdown_to_telegram_html};
use crate::voice_reply::{self, VoiceTurnBuffer};
use crate::{ChannelError, is_sender_authorized};

/// Telegram Bot API base URL.
const TELEGRAM_API_BASE: &str = "https://api.telegram.org";

/// Telegram long-polling server wait timeout in seconds.
pub const TELEGRAM_POLL_TIMEOUT_SECS: u64 = 25;

/// HTTP client timeout (larger than `TELEGRAM_POLL_TIMEOUT_SECS` to allow clean long-poll replies).
const HTTP_TIMEOUT_SECS: u64 = 40;

/// Safe per-message character limit below Telegram's hard 4,096-char ceiling.
pub const TELEGRAM_CHUNK_LIMIT: usize = 4_000;

/// Telegram's hard byte limit on `inline_keyboard` `callback_data`.
pub const TELEGRAM_CALLBACK_MAX_BYTES: usize = 64;

/// WebSocket heartbeat interval.
const WS_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);

/// Exponential backoff ladder for WebSocket reconnects (milliseconds).
const WS_BACKOFF_MS: &[u64] = &[500, 1_000, 2_000, 5_000, 10_000];

/// Exponential backoff ladder for transient Telegram polling errors (seconds).
const POLL_BACKOFF_SECS: &[u64] = &[1, 2, 5, 10, 30];

/// Maximum number of permission alias entries kept in memory.
const MAX_PERM_ALIASES: usize = 512;

/// Maximum number of seen permission IDs tracked to avoid duplicate inline prompts.
const MAX_SEEN_PERMISSIONS: usize = 1_024;

/// Maximum inline button label length used for prompt buttons (keeps keyboards readable).
pub const TELEGRAM_BUTTON_LABEL_MAX_CHARS: usize = 40;

/// Plan characters shown in a plan review message (head kept, rest truncated).
const TELEGRAM_PLAN_MAX_CHARS: usize = 3_000;

/// Budget for a freshly posted question prompt (leaves room for progress lines).
const TELEGRAM_PROMPT_BASE_MAX_CHARS: usize = 3_400;

// ============================================================================
// Pure Helpers (Auth, Routing, Chunking, Callback Data, Commands)
// ============================================================================

/// Returns `true` only when `chat_id` is explicitly present in `allowed_chat_ids`.
///
/// An empty allowlist rejects every sender so a fresh install is safe by default.
#[must_use]
pub fn is_chat_authorized(allowed_chat_ids: &[i64], chat_id: i64) -> bool {
    !allowed_chat_ids.is_empty() && allowed_chat_ids.contains(&chat_id)
}

/// Parses an optional `@botname` prefix from an incoming Telegram message.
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
/// cleaner readability in Telegram while remaining completely lossless
/// (`chunks.concat() == text`).
#[must_use]
pub fn split_telegram_message(text: &str, max_chars: usize) -> Vec<String> {
    crate::common::split_message(text, max_chars)
}

/// Outbound queue chunker: Telegram-sized chunks of `text`.
fn telegram_chunks(text: &str) -> Vec<String> {
    split_telegram_message(text, TELEGRAM_CHUNK_LIMIT)
}

/// Inline keyboard for prompt buttons: each group (question / plan) starts a new row, with
/// at most two buttons per row so longer labels stay readable on phones.
fn telegram_keyboard(groups: Vec<Vec<PromptButton>>) -> InlineKeyboardMarkup {
    let inline_keyboard = groups
        .iter()
        .flat_map(|group| group.chunks(2))
        .map(|row| {
            row.iter()
                .map(|b| InlineKeyboardButton {
                    text: b.label.clone(),
                    callback_data: b.data.clone(),
                })
                .collect()
        })
        .collect();
    InlineKeyboardMarkup { inline_keyboard }
}

/// Inline keyboard for the `/needs` list: one row per item (its one-tap actions).
fn needs_keyboard(groups: Vec<Vec<PromptButton>>) -> InlineKeyboardMarkup {
    InlineKeyboardMarkup {
        inline_keyboard: groups
            .into_iter()
            .map(|row| {
                row.into_iter()
                    .map(|b| InlineKeyboardButton {
                        text: b.label,
                        callback_data: b.data,
                    })
                    .collect()
            })
            .collect(),
    }
}

/// Interactive permission action encoded on Telegram inline buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermAction {
    Once,
    Always,
    Deny,
}

impl PermAction {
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
                reason: Some("Denied via Telegram".to_owned()),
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

/// Decoded permission callback payload from an inline keyboard button press.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermCallback {
    pub action: PermAction,
    pub session_id: Uuid,
    pub request_id: String,
}

/// Encodes an inline button callback payload as `perm:<action>:<sid>:<req_id>`.
///
/// Uses compact 32-char hex UUID (`session_id.simple()`) to conserve Telegram's
/// 64-byte `callback_data` budget.
#[must_use]
pub fn encode_perm_callback(action: PermAction, session_id: Uuid, request_id: &str) -> String {
    format!(
        "perm:{}:{}:{request_id}",
        action.as_str(),
        session_id.simple()
    )
}

/// Decodes a `perm:<action>:<sid>:<req_id>` callback payload.
///
/// Accepts both compact (32-char) and hyphenated (36-char) UUIDs for `<sid>`
/// and preserves any colons inside `<req_id>`.
#[must_use]
pub fn decode_perm_callback(data: &str) -> Option<PermCallback> {
    let mut parts = data.splitn(4, ':');
    let prefix = parts.next()?;
    if prefix != "perm" {
        return None;
    }
    let action = PermAction::parse_str(parts.next()?)?;
    let sid_str = parts.next()?;
    let request_id = parts.next()?;
    if request_id.is_empty() {
        return None;
    }
    let session_id = Uuid::parse_str(sid_str).ok()?;
    Some(PermCallback {
        action,
        session_id,
        request_id: request_id.to_owned(),
    })
}

/// Built-in Telegram slash commands handled directly by the bridge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TelegramCommand {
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
/// `/loop`, `/btw`, `/bg`, `/kanban`, `/save`, `/needs`, `/voice`, `/status`, `/help`, `/start`).
///
/// Handles Telegram's optional `@botusername` suffix (e.g. `/bots@hespa_bot`).
/// Returns `None` for normal text and unrecognized slash commands so engine
/// slash commands can pass through to the bot.
#[must_use]
pub fn parse_command(text: &str) -> Option<TelegramCommand> {
    let trimmed = text.trim();
    if !trimmed.starts_with('/') {
        return None;
    }

    let split_idx = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
    let raw_cmd = &trimmed[..split_idx];
    let cmd = raw_cmd.split('@').next().unwrap_or(raw_cmd);
    let arg = trimmed[split_idx..].trim();

    match cmd.to_ascii_lowercase().as_str() {
        "/bots" => Some(TelegramCommand::Bots),
        "/threads" => {
            let bot_name = if arg.is_empty() {
                None
            } else {
                Some(arg.trim_start_matches('@').to_owned())
            };
            Some(TelegramCommand::Threads { bot_name })
        }
        "/thread" => Some(TelegramCommand::Thread {
            title: arg.to_owned(),
        }),
        "/main" => Some(TelegramCommand::Main),
        "/stop" | "/cancel" => {
            let target_bot = if arg.is_empty() {
                None
            } else {
                Some(arg.trim_start_matches('@').to_owned())
            };
            Some(TelegramCommand::Stop { target_bot })
        }
        "/model" => Some(TelegramCommand::Model {
            arg: arg.to_owned(),
        }),
        "/effort" => Some(TelegramCommand::Effort {
            arg: arg.to_owned(),
        }),
        "/mode" => Some(TelegramCommand::Mode {
            arg: arg.to_owned(),
        }),
        "/memory" => Some(TelegramCommand::Memory {
            query: arg.to_owned(),
        }),
        "/goal" => Some(TelegramCommand::Goal {
            arg: arg.to_owned(),
        }),
        "/loop" => Some(TelegramCommand::Loop {
            arg: arg.to_owned(),
        }),
        "/btw" => Some(TelegramCommand::Btw {
            question: arg.to_owned(),
        }),
        "/bg" => Some(TelegramCommand::Bg {
            prompt: arg.to_owned(),
        }),
        "/kanban" => Some(TelegramCommand::Kanban {
            arg: arg.to_owned(),
        }),
        "/save" => Some(TelegramCommand::Save {
            arg: arg.to_owned(),
        }),
        "/needs" => Some(TelegramCommand::Needs {
            arg: arg.to_owned(),
        }),
        "/voice" => Some(TelegramCommand::Voice {
            arg: arg.to_owned(),
        }),
        "/status" => Some(TelegramCommand::Status),
        "/help" | "/start" => Some(TelegramCommand::Help),
        _ => None,
    }
}

/// Formats an inbox (`PostfachItem`) digest for Telegram push delivery.
#[must_use]
fn format_postfach_digest(
    item: &PostfachItem,
    bot_name: Option<&str>,
    priority: hespa_proto::NotifyPriority,
) -> String {
    let badge = match priority.channel_badge() {
        "" => String::new(),
        b => format!("{b} · "),
    };
    let header = match bot_name {
        Some(name) => format!("{badge}Inbox — @{name}"),
        None => format!("{badge}Inbox"),
    };
    let summary = item.summary.trim();
    if summary.is_empty() {
        format!("{header}\n{}", item.title)
    } else {
        format!("{header}\n{}\n\n{summary}", item.title)
    }
}

/// Formats targeted job output (`ChannelDelivery`) for Telegram (plain text; long
/// bodies are chunked by the sender).
#[must_use]
fn format_channel_delivery(delivery: &ChannelDelivery, bot_name: Option<&str>) -> String {
    let title = delivery.title.trim();
    let header = match (title.is_empty(), bot_name) {
        (false, Some(name)) => format!("{title} — @{name}"),
        (false, None) => title.to_owned(),
        (true, Some(name)) => format!("@{name}"),
        (true, None) => "Hespa".to_owned(),
    };
    let body = delivery.text.trim();
    if body.is_empty() {
        header
    } else {
        format!("{header}\n\n{body}")
    }
}
// ============================================================================
// Telegram Bot API Wire Types & HTTP Client
// ============================================================================

#[derive(Debug, Deserialize)]
struct TgResponseParameters {
    #[serde(default)]
    retry_after: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct TgApiResponse<T> {
    ok: bool,
    result: Option<T>,
    description: Option<String>,
    #[serde(default)]
    error_code: Option<u16>,
    #[serde(default)]
    parameters: Option<TgResponseParameters>,
}

#[derive(Debug, Clone, Deserialize)]
struct TgUpdate {
    update_id: i64,
    message: Option<TgMessage>,
    callback_query: Option<TgCallbackQuery>,
}

#[derive(Debug, Clone, Deserialize)]
struct TgMessage {
    #[serde(default)]
    message_id: Option<i64>,
    chat: TgChat,
    #[serde(default)]
    from: Option<TgUser>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    caption: Option<String>,
    #[serde(default)]
    photo: Option<Vec<TgPhotoSize>>,
    #[serde(default)]
    voice: Option<TgVoice>,
    #[serde(default)]
    document: Option<TgDocument>,
    #[serde(default)]
    audio: Option<TgAudio>,
    #[serde(default)]
    video: Option<TgVideo>,
    /// The message this one replies to (prompt answers use its id; its text is quoted).
    #[serde(default)]
    reply_to_message: Option<TgReplyRef>,
    #[serde(default)]
    location: Option<TgLocation>,
    #[serde(default)]
    venue: Option<TgVenue>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct TgReplyRef {
    message_id: i64,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    caption: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct TgLocation {
    latitude: f64,
    longitude: f64,
}

#[derive(Debug, Clone, Deserialize)]
struct TgVenue {
    location: TgLocation,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    address: Option<String>,
}

/// Longest quote of a replied-to message passed to the agent.
const MAX_REPLY_QUOTE_CHARS: usize = 400;

/// `> quoted` context for a reply to an earlier message (`None` without text).
fn reply_context(reply: Option<&TgReplyRef>) -> Option<String> {
    let quoted = reply?.text.as_deref().or(reply?.caption.as_deref())?.trim();
    if quoted.is_empty() {
        return None;
    }
    let mut short: String = quoted.chars().take(MAX_REPLY_QUOTE_CHARS).collect();
    if quoted.chars().count() > MAX_REPLY_QUOTE_CHARS {
        short.push('…');
    }
    Some(
        short
            .lines()
            .map(|l| format!("> {l}"))
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

/// Prefixes `text` with the quoted message it replies to.
fn with_reply_context(text: &str, reply: Option<&TgReplyRef>) -> String {
    match reply_context(reply) {
        Some(quote) => format!("In reply to:\n{quote}\n\n{text}"),
        None => text.to_owned(),
    }
}

/// A shared location or venue as text for the agent.
fn location_text(location: Option<&TgLocation>, venue: Option<&TgVenue>) -> Option<String> {
    let (loc, name) = match (venue, location) {
        (Some(v), _) => {
            let name = [v.title.as_deref(), v.address.as_deref()]
                .into_iter()
                .flatten()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(", ");
            (&v.location, Some(name).filter(|n| !n.is_empty()))
        }
        (None, Some(l)) => (l, None),
        (None, None) => return None,
    };
    let (lat, lon) = (loc.latitude, loc.longitude);
    let place = name.map(|n| format!("{n} ")).unwrap_or_default();
    Some(format!(
        "Shared location: {place}({lat:.6}, {lon:.6}) https://www.openstreetmap.org/?mlat={lat:.6}&mlon={lon:.6}#map=17/{lat:.6}/{lon:.6}"
    ))
}

#[derive(Debug, Clone, Deserialize)]
struct TgDocument {
    file_id: String,
    #[serde(default)]
    file_name: Option<String>,
    #[serde(default)]
    mime_type: Option<String>,
    #[serde(default)]
    file_size: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
struct TgAudio {
    file_id: String,
    #[serde(default)]
    file_name: Option<String>,
    #[serde(default)]
    mime_type: Option<String>,
    #[serde(default)]
    file_size: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
struct TgVideo {
    file_id: String,
    #[serde(default)]
    file_name: Option<String>,
    #[serde(default)]
    mime_type: Option<String>,
    #[serde(default)]
    file_size: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
struct TgChat {
    id: i64,
    #[serde(default, rename = "type")]
    chat_type: Option<String>,
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    first_name: Option<String>,
}

impl TgChat {
    fn is_private_dm(&self) -> bool {
        match self.chat_type.as_deref() {
            Some(kind) => kind.eq_ignore_ascii_case("private"),
            None => self.id > 0,
        }
    }

    fn display_name(&self) -> String {
        if let Some(u) = self.username.as_deref().filter(|s| !s.trim().is_empty()) {
            format!("@{u}")
        } else if let Some(f) = self.first_name.as_deref().filter(|s| !s.trim().is_empty()) {
            f.to_owned()
        } else {
            format!("telegram:{}", self.id)
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
struct TgUser {
    id: i64,
}

#[derive(Debug, Clone, Deserialize)]
struct TgPhotoSize {
    file_id: String,
    width: u32,
    height: u32,
    file_size: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
struct TgVoice {
    file_id: String,
    #[serde(default)]
    mime_type: Option<String>,
    #[serde(default)]
    file_size: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
struct TgCallbackQuery {
    id: String,
    from: TgUser,
    message: Option<TgMessage>,
    data: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct TgFile {
    file_path: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct InlineKeyboardButton {
    text: String,
    callback_data: String,
}

#[derive(Debug, Clone, Serialize)]
struct InlineKeyboardMarkup {
    inline_keyboard: Vec<Vec<InlineKeyboardButton>>,
}

#[derive(Clone)]
struct TelegramApi {
    client: reqwest::Client,
    token: String,
    base_url: String,
}

impl fmt::Debug for TelegramApi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TelegramApi")
            .field("base_url", &self.base_url)
            .field("token", &"[REDACTED]")
            .finish()
    }
}

impl TelegramApi {
    fn new(token: String) -> Result<Self, ChannelError> {
        Self::with_base_url(token, TELEGRAM_API_BASE.to_owned())
    }

    fn with_base_url(token: String, base_url: String) -> Result<Self, ChannelError> {
        let mut builder =
            reqwest::Client::builder().timeout(Duration::from_secs(HTTP_TIMEOUT_SECS));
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

    fn method_url(&self, method: &str) -> String {
        format!("{}/bot{}/{method}", self.base_url, self.token)
    }

    fn file_url(&self, file_path: &str) -> String {
        format!(
            "{}/file/bot{}/{}",
            self.base_url,
            self.token,
            file_path.trim_start_matches('/')
        )
    }

    async fn post_json_with_retry<T: for<'de> Deserialize<'de>>(
        &self,
        method: &str,
        body: &Value,
    ) -> Result<Option<T>, ChannelError> {
        for attempt in 0..MAX_RATE_LIMIT_ATTEMPTS {
            let resp = self
                .client
                .post(self.method_url(method))
                .json(body)
                .send()
                .await
                .map_err(|err| ChannelError::Http(err.without_url().to_string()))?;

            let status = resp.status();
            let header_retry = resp
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<f64>().ok());

            let parsed: TgApiResponse<T> = resp
                .json()
                .await
                .map_err(|err| ChannelError::Http(err.without_url().to_string()))?;

            if parsed.ok {
                return Ok(parsed.result);
            }

            let is_rate_limited =
                status == reqwest::StatusCode::TOO_MANY_REQUESTS || parsed.error_code == Some(429);
            let retry_after = parsed
                .parameters
                .as_ref()
                .and_then(|p| p.retry_after)
                .or(header_retry);
            if is_rate_limited && attempt + 1 >= MAX_RATE_LIMIT_ATTEMPTS {
                return Err(ChannelError::RateLimited {
                    service: "Telegram",
                    description: format!("{method} still rate-limited after retries"),
                    retry_after_secs: retry_after,
                });
            }
            if is_rate_limited {
                let wait = clamp_retry_after_secs(retry_after);
                warn!(
                    method,
                    attempt = attempt + 1,
                    wait_secs = wait.as_secs_f64(),
                    "Telegram API returned 429; retrying"
                );
                tokio::time::sleep(wait).await;
                continue;
            }

            return Err(ChannelError::TelegramApi {
                description: parsed
                    .description
                    .unwrap_or_else(|| format!("{method} failed")),
            });
        }

        Err(ChannelError::TelegramApi {
            description: format!("Telegram {method} rate-limit retry exhausted"),
        })
    }

    async fn get_updates(
        &self,
        offset: Option<i64>,
        timeout_secs: u64,
    ) -> Result<Vec<TgUpdate>, ChannelError> {
        let mut body = json!({
            "timeout": timeout_secs,
            "allowed_updates": ["message", "callback_query"],
        });
        if let Some(off) = offset
            && let Some(obj) = body.as_object_mut()
        {
            obj.insert("offset".to_owned(), json!(off));
        }

        Ok(self
            .post_json_with_retry::<Vec<TgUpdate>>("getUpdates", &body)
            .await?
            .unwrap_or_default())
    }

    async fn send_message(
        &self,
        chat_id: i64,
        text: &str,
        reply_markup: Option<&Value>,
    ) -> Result<Option<i64>, ChannelError> {
        self.send_chunks(chat_id, &telegram_chunks(text), reply_markup, None)
            .await
            .map_err(|e| e.error)
    }

    /// Sends pre-split chunks in order (markup on the last one, `quote` = the message id the
    /// first one replies to) and returns the last message id. On failure reports how many
    /// chunks were already delivered.
    async fn send_chunks(
        &self,
        chat_id: i64,
        chunks: &[String],
        reply_markup: Option<&Value>,
        mut quote: Option<i64>,
    ) -> Result<Option<i64>, ChunkSendError> {
        let last_idx = chunks.len().saturating_sub(1);
        let mut last_msg_id: Option<i64> = None;

        for (idx, chunk) in chunks.iter().enumerate() {
            let trimmed = chunk.trim();
            if trimmed.is_empty() {
                continue;
            }
            // Agent Markdown is rendered as Telegram HTML; if Telegram rejects the
            // entities, the chunk is resent as plain text.
            let mut body = json!({
                "chat_id": chat_id,
                "text": markdown_to_telegram_html(trimmed),
                "parse_mode": "HTML",
            });
            if let Some(message_id) = quote.take()
                && let Some(obj) = body.as_object_mut()
            {
                // A deleted original must not make the reply fail.
                obj.insert(
                    "reply_parameters".to_owned(),
                    json!({ "message_id": message_id, "allow_sending_without_reply": true }),
                );
            }
            if idx == last_idx
                && let Some(markup) = reply_markup
                && let Some(obj) = body.as_object_mut()
            {
                obj.insert("reply_markup".to_owned(), markup.clone());
            }

            let res: Option<Value> = match self.post_json_with_retry("sendMessage", &body).await {
                Err(ChannelError::TelegramApi { description })
                    if is_entity_parse_error(&description) =>
                {
                    warn!(chat_id, error = %description, "Telegram rejected HTML; resending as plain text");
                    if let Some(obj) = body.as_object_mut() {
                        obj.insert("text".to_owned(), json!(trimmed));
                        obj.remove("parse_mode");
                    }
                    self.post_json_with_retry("sendMessage", &body)
                        .await
                        .map_err(|error| ChunkSendError::new(idx, error))?
                }
                other => other.map_err(|error| ChunkSendError::new(idx, error))?,
            };
            if idx == last_idx {
                last_msg_id = res
                    .as_ref()
                    .and_then(|v| v.get("message_id"))
                    .and_then(Value::as_i64);
            }
        }

        Ok(last_msg_id)
    }

    async fn send_chat_action(&self, chat_id: i64, action: &str) -> Result<(), ChannelError> {
        let body = json!({
            "chat_id": chat_id,
            "action": action,
        });
        let _: Option<Value> = self.post_json_with_retry("sendChatAction", &body).await?;
        Ok(())
    }

    /// Replaces a message's text and inline keyboard (`None` removes every button).
    async fn edit_message_text(
        &self,
        chat_id: i64,
        message_id: i64,
        text: &str,
        reply_markup: Option<&Value>,
    ) -> Result<(), ChannelError> {
        let mut body = json!({
            "chat_id": chat_id,
            "message_id": message_id,
            "text": markdown_to_telegram_html(text),
            "parse_mode": "HTML",
            "reply_markup": reply_markup.cloned().unwrap_or_else(|| json!({ "inline_keyboard": [] })),
        });
        match self
            .post_json_with_retry::<Value>("editMessageText", &body)
            .await
        {
            Err(ChannelError::TelegramApi { description })
                if is_entity_parse_error(&description) =>
            {
                if let Some(obj) = body.as_object_mut() {
                    obj.insert("text".to_owned(), json!(text));
                    obj.remove("parse_mode");
                }
                let _: Option<Value> = self.post_json_with_retry("editMessageText", &body).await?;
            }
            other => {
                other?;
            }
        }
        Ok(())
    }

    async fn clear_reply_markup(&self, chat_id: i64, message_id: i64) -> Result<(), ChannelError> {
        let body = json!({
            "chat_id": chat_id,
            "message_id": message_id,
            "reply_markup": {
                "inline_keyboard": []
            }
        });
        let _: Option<Value> = self
            .post_json_with_retry("editMessageReplyMarkup", &body)
            .await?;
        Ok(())
    }

    async fn answer_callback_query(
        &self,
        callback_query_id: &str,
        text: Option<&str>,
    ) -> Result<(), ChannelError> {
        let mut body = json!({
            "callback_query_id": callback_query_id,
        });
        if let Some(msg) = text
            && let Some(obj) = body.as_object_mut()
        {
            obj.insert("text".to_owned(), json!(msg));
        }

        let _: Option<Value> = self
            .post_json_with_retry("answerCallbackQuery", &body)
            .await?;
        Ok(())
    }

    async fn download_file(
        &self,
        file_id: &str,
        dest_path: &Path,
    ) -> Result<(PathBuf, u64), ChannelError> {
        let file_info: Option<TgFile> = self
            .post_json_with_retry("getFile", &json!({ "file_id": file_id }))
            .await?;

        let file_path =
            file_info
                .and_then(|f| f.file_path)
                .ok_or_else(|| ChannelError::TelegramApi {
                    description: "getFile response missing file_path".to_owned(),
                })?;

        let bytes_resp = self
            .client
            .get(self.file_url(&file_path))
            .send()
            .await
            .map_err(|err| ChannelError::Http(err.without_url().to_string()))?;

        if !bytes_resp.status().is_success() {
            return Err(ChannelError::TelegramApi {
                description: format!("file download failed with HTTP {}", bytes_resp.status()),
            });
        }

        if let Some(len) = bytes_resp.content_length()
            && let Err(reason) = check_upload_size(len, MAX_INBOUND_ATTACHMENT_BYTES)
        {
            return Err(ChannelError::TelegramApi {
                description: reason,
            });
        }

        let bytes = bytes_resp
            .bytes()
            .await
            .map_err(|err| ChannelError::Http(err.without_url().to_string()))?;

        let size_bytes = bytes.len() as u64;
        if let Err(reason) = check_upload_size(size_bytes, MAX_INBOUND_ATTACHMENT_BYTES) {
            return Err(ChannelError::TelegramApi {
                description: reason,
            });
        }

        if let Some(parent) = dest_path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        tokio::fs::write(dest_path, &bytes).await?;

        Ok((dest_path.to_path_buf(), size_bytes))
    }

    async fn send_photo_bytes(
        &self,
        chat_id: i64,
        filename: &str,
        mime_type: &str,
        bytes: &[u8],
        caption: Option<&str>,
    ) -> Result<(), ChannelError> {
        self.send_multipart_file(
            "sendPhoto",
            "photo",
            chat_id,
            filename,
            mime_type,
            bytes,
            caption,
        )
        .await
    }

    async fn send_document_bytes(
        &self,
        chat_id: i64,
        filename: &str,
        mime_type: &str,
        bytes: &[u8],
        caption: Option<&str>,
    ) -> Result<(), ChannelError> {
        self.send_multipart_file(
            "sendDocument",
            "document",
            chat_id,
            filename,
            mime_type,
            bytes,
            caption,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn send_multipart_file(
        &self,
        method: &str,
        field_name: &str,
        chat_id: i64,
        filename: &str,
        mime_type: &str,
        bytes: &[u8],
        caption: Option<&str>,
    ) -> Result<(), ChannelError> {
        let mut mp = MultipartBuilder::new();
        mp.field("chat_id", &chat_id.to_string());
        if let Some(cap) = caption.map(str::trim).filter(|s| !s.is_empty()) {
            let safe_cap = truncate_chars(cap, 1_000);
            mp.field("caption", &safe_cap);
        }
        mp.file(field_name, filename, mime_type, bytes);
        let (content_type, body) = mp.finish();

        for attempt in 0..MAX_RATE_LIMIT_ATTEMPTS {
            let resp = self
                .client
                .post(self.method_url(method))
                .header(reqwest::header::CONTENT_TYPE, &content_type)
                .body(body.clone())
                .send()
                .await
                .map_err(|err| ChannelError::Http(err.without_url().to_string()))?;

            let status = resp.status();
            let header_retry = resp
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<f64>().ok());

            let parsed: TgApiResponse<Value> = resp
                .json()
                .await
                .map_err(|err| ChannelError::Http(err.without_url().to_string()))?;

            if parsed.ok {
                return Ok(());
            }

            let is_rate_limited =
                status == reqwest::StatusCode::TOO_MANY_REQUESTS || parsed.error_code == Some(429);
            let retry_after = parsed
                .parameters
                .as_ref()
                .and_then(|p| p.retry_after)
                .or(header_retry);
            if is_rate_limited && attempt + 1 >= MAX_RATE_LIMIT_ATTEMPTS {
                return Err(ChannelError::RateLimited {
                    service: "Telegram",
                    description: format!("{method} still rate-limited after retries"),
                    retry_after_secs: retry_after,
                });
            }
            if is_rate_limited {
                let wait = clamp_retry_after_secs(retry_after);
                warn!(
                    method,
                    attempt = attempt + 1,
                    wait_secs = wait.as_secs_f64(),
                    "Telegram multipart upload returned 429; retrying"
                );
                tokio::time::sleep(wait).await;
                continue;
            }

            return Err(ChannelError::TelegramApi {
                description: parsed
                    .description
                    .unwrap_or_else(|| format!("{method} failed")),
            });
        }

        Err(ChannelError::TelegramApi {
            description: format!("Telegram {method} rate-limit retry exhausted"),
        })
    }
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
enum TgOutbound {
    SendMessage {
        chat_id: i64,
        text: String,
        reply_markup: Option<InlineKeyboardMarkup>,
        perm_request_id: Option<String>,
        /// Message id the reply quotes (first delivery only; a retry is sent unquoted).
        quote: Option<i64>,
    },
    ClearReplyMarkup {
        chat_id: i64,
        message_id: i64,
    },
    /// Edits a prompt message: new text and keyboard (`None` removes every button).
    EditMessage {
        chat_id: i64,
        message_id: i64,
        text: String,
        reply_markup: Option<InlineKeyboardMarkup>,
    },
    SendTyping {
        chat_id: i64,
    },
    SendFile {
        chat_id: i64,
        filename: String,
        mime_type: String,
        bytes: Vec<u8>,
        caption: Option<String>,
        is_photo: bool,
    },
    SendDeliverables {
        chat_id: i64,
        files: Vec<DeliverableFile>,
    },
    /// Spoken reply: OGG/Opus goes out as a voice note, other audio as an audio file.
    SendVoice {
        chat_id: i64,
        filename: String,
        mime_type: String,
        bytes: Vec<u8>,
        is_opus: bool,
    },
    AnswerCallback {
        callback_query_id: String,
        text: Option<String>,
    },
    /// Inbox digest push (retried, but never reported back to the Inbox when undeliverable).
    InboxDigest {
        chat_id: i64,
        text: String,
    },
    /// The permission was resolved elsewhere: drop any queued retry of its prompt.
    DropPermissionPrompt {
        request_id: String,
    },
}

#[derive(Debug)]
enum BridgeInternal {
    DispatchMessage {
        chat_id: i64,
        target_bot: String,
        text: String,
        attachments: Vec<Attachment>,
    },
    ReplyNotice {
        chat_id: i64,
        text: String,
    },
    PermissionMessageSent {
        request_id: String,
        chat_id: i64,
        message_id: i64,
        prompt_text: String,
    },
    /// A queued outbound message exhausted its retry window.
    DeadLetter(Box<DeadLetter>),
}

#[derive(Debug, Clone)]
struct PendingDispatch {
    chat_id: i64,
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

/// Telegram Long-Polling bridge connected to a Hespa daemon over WebSocket.
pub struct TelegramBridge {
    ws_url: String,
    config: TelegramConfig,
    media_dir: PathBuf,
    collect_debounce_ms: u64,
    routes: Vec<ChannelRoute>,
    api: TelegramApi,
}

impl fmt::Debug for TelegramBridge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TelegramBridge")
            .field("ws_url", &self.ws_url)
            .field("config", &self.config)
            .field("media_dir", &self.media_dir)
            .field("collect_debounce_ms", &self.collect_debounce_ms)
            .field("routes", &self.routes)
            .field("api", &self.api)
            .finish()
    }
}

impl TelegramBridge {
    /// Creates a new `TelegramBridge`, loading the bot token exclusively from
    /// `std::env::var(&config.bot_token_env)`.
    pub fn new(
        ws_url: String,
        config: TelegramConfig,
        media_dir: PathBuf,
    ) -> Result<Self, ChannelError> {
        let token = std::env::var(&config.bot_token_env)
            .ok()
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
            .ok_or_else(|| ChannelError::MissingBotToken {
                env_var: config.bot_token_env.clone(),
            })?;

        let api = TelegramApi::new(token)?;
        Ok(Self {
            ws_url,
            config,
            media_dir,
            collect_debounce_ms: 0,
            routes: Vec::new(),
            api,
        })
    }

    /// Creates a new `TelegramBridge` using an already-resolved bot token (e.g. from `secret_cmd`).
    pub fn with_token(
        ws_url: String,
        config: TelegramConfig,
        media_dir: PathBuf,
        token: String,
    ) -> Result<Self, ChannelError> {
        let trimmed = token.trim().to_owned();
        if trimmed.is_empty() {
            return Err(ChannelError::MissingBotToken {
                env_var: config.bot_token_env.clone(),
            });
        }
        let api = TelegramApi::new(trimmed)?;
        Ok(Self {
            ws_url,
            config,
            media_dir,
            collect_debounce_ms: 0,
            routes: Vec::new(),
            api,
        })
    }

    /// Configures burst message coalescing (`collect_debounce_ms`).
    #[must_use]
    pub fn with_debounce(mut self, collect_debounce_ms: u64) -> Self {
        self.collect_debounce_ms = collect_debounce_ms;
        self
    }

    /// Configures `[[routes]]` (only Telegram routes are kept): per-chat default bot,
    /// session pin and Inbox push targets.
    #[must_use]
    pub fn with_routes(mut self, routes: Vec<ChannelRoute>) -> Self {
        self.routes = routes
            .into_iter()
            .filter(|r| r.channel == ChannelKind::Telegram)
            .collect();
        self
    }

    /// Runs the Telegram bridge indefinitely until interrupted or shutdown.
    pub async fn run(self) -> Result<(), ChannelError> {
        let (_shutdown_tx, shutdown_rx) = watch::channel(false);
        self.run_until(shutdown_rx).await
    }

    /// Runs the Telegram bridge until `shutdown_rx` transitions to `true`.
    pub async fn run_until(
        self,
        mut shutdown_rx: watch::Receiver<bool>,
    ) -> Result<(), ChannelError> {
        if self.config.allowed_chat_ids.is_empty() {
            warn!(
                "Telegram bridge started with empty allowed_chat_ids; all incoming chats will be rejected with a pairing hint until configured"
            );
        } else {
            info!(
                allowed_chats = self.config.allowed_chat_ids.len(),
                default_bot = %self.config.default_bot,
                push_postfach = self.config.push_postfach,
                "starting Telegram bridge"
            );
            if self.config.allowed_user_ids.is_empty()
                && self.config.allowed_chat_ids.iter().any(|id| *id < 0)
            {
                warn!(
                    "Telegram allowlist contains group chats but allowed_user_ids is empty: every group member can prompt bots and answer permission buttons; set `allowed_user_ids` under `[telegram]` to restrict"
                );
            }
        }

        let (ws_out_tx, ws_out_rx) = mpsc::channel::<ClientFrame>(128);
        let (ws_ev_tx, mut ws_ev_rx) = mpsc::channel::<WsBridgeEvent>(256);
        let (tg_in_tx, mut tg_in_rx) = mpsc::channel::<TgUpdate>(128);
        let (tg_out_tx, tg_out_rx) = mpsc::channel::<TgOutbound>(256);
        let (internal_tx, mut internal_rx) = mpsc::channel::<BridgeInternal>(64);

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
        let platform_status = PlatformStatus::new(ChannelKind::Telegram);
        let status_task = spawn_status_reporter(
            platform_status.clone(),
            ws_out_tx.clone(),
            shutdown_rx.clone(),
        );
        let poll_task = spawn_telegram_poller(
            self.api.clone(),
            tg_in_tx,
            shutdown_rx.clone(),
            platform_status.clone(),
        );
        let send_task = spawn_telegram_sender(
            self.api.clone(),
            data_dir,
            tg_out_rx,
            internal_tx.clone(),
            platform_status.clone(),
        );

        let mut state = BridgeState::new(
            self.config,
            self.media_dir,
            self.api,
            ws_out_tx,
            tg_out_tx,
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
                maybe_update = tg_in_rx.recv() => {
                    match maybe_update {
                        Some(update) => state.handle_telegram_update(update).await,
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
        poll_task.abort();
        status_task.abort();
        let _ = send_task.await;
        Ok(())
    }
}

type PendingBotUpdateWaiters = HashMap<Uuid, Vec<(Instant, (i64, BotUpdateKind))>>;

struct BridgeState {
    /// Platform status for the channel status view (`hespa channels`).
    platform_status: PlatformStatus,
    config: TelegramConfig,
    media_dir: PathBuf,
    /// Assistant text of running turns in chats with spoken replies on.
    voice_turns: VoiceTurnBuffer,
    /// Identity links and most-recent-surface delivery shared with the other bridges.
    continuity: ChatContinuity,
    api: TelegramApi,
    ws_out_tx: mpsc::Sender<ClientFrame>,
    tg_out_tx: mpsc::Sender<TgOutbound>,
    internal_tx: mpsc::Sender<BridgeInternal>,

    connected: bool,
    bots_loaded: bool,
    daemon_info: Option<DaemonInfo>,
    bots: Vec<Bot>,
    sessions_by_bot: HashMap<Uuid, Vec<Session>>,
    subscribed_sessions: HashSet<Uuid>,
    session_last_seq: HashMap<Uuid, i64>,
    session_origin_chat: HashMap<Uuid, i64>,
    chat_active_thread: HashMap<(i64, Uuid), Uuid>,
    sent_text_in_turn: HashSet<Uuid>,
    /// Session → `(chat_id, message_id)` the next assistant reply quotes.
    pending_quote: HashMap<Uuid, (i64, i64)>,
    /// Chat → id of its newest authorized inbound message.
    last_inbound_message: HashMap<i64, i64>,
    router: ChatRouter,

    pending_bot_dispatches: Vec<(Instant, PendingDispatch)>,
    pending_session_dispatches: HashMap<Uuid, Vec<(Instant, PendingDispatch)>>,
    pending_bots_cmd: Vec<(Instant, i64)>,
    pending_threads_cmd: HashMap<Uuid, Vec<(Instant, i64)>>,
    pending_thread_creates: HashMap<(Uuid, String), Vec<(Instant, i64)>>,
    pending_bot_updates: PendingBotUpdateWaiters,
    pending_memory_recalls: HashMap<String, Vec<(Instant, i64)>>,
    pending_goal_cmds: HashMap<Uuid, Vec<(Instant, i64)>>,
    pending_loop_cmds: HashMap<Uuid, Vec<(Instant, i64)>>,
    pending_btw_cmds: HashMap<Uuid, Vec<(Instant, i64)>>,
    pending_bg_starts: HashMap<Uuid, Vec<(Instant, i64)>>,
    pending_kanban_list: Vec<(Instant, i64)>,
    pending_kanban_create: Vec<(Instant, i64)>,
    pending_exports: HashMap<Uuid, Vec<(Instant, i64)>>,
    pending_needs_list: Vec<(Instant, i64)>,
    pending_needs_acts: HashMap<String, Vec<(Instant, i64)>>,
    needs_tokens: NeedsTokens,
    last_request_chat: Option<(Instant, i64)>,

    seen_permissions: HashSet<String>,
    perm_aliases: HashMap<String, (Uuid, String)>,
    /// `request_id -> (chat_id, message_id, prompt_text)` of prompts on screen.
    perm_messages: HashMap<String, (i64, i64, String)>,
    /// Prompts resolved while still queued or in flight, with the note to append once they
    /// land (`None` just removes the buttons).
    resolved_permissions: HashMap<String, Option<String>>,
    /// Interactive questions and plan reviews awaiting an answer.
    prompts: PromptTracker<i64>,

    debouncer: CollectDebouncer<i64>,
    pairing_requested_at: HashMap<i64, Instant>,
    pending_pairing_replies: HashSet<i64>,
}

impl BridgeState {
    fn new(
        config: TelegramConfig,
        media_dir: PathBuf,
        api: TelegramApi,
        ws_out_tx: mpsc::Sender<ClientFrame>,
        tg_out_tx: mpsc::Sender<TgOutbound>,
        internal_tx: mpsc::Sender<BridgeInternal>,
    ) -> Self {
        Self {
            platform_status: PlatformStatus::new(ChannelKind::Telegram),
            config,
            media_dir,
            voice_turns: VoiceTurnBuffer::default(),
            continuity: ChatContinuity::new(ChannelKind::Telegram),
            api,
            ws_out_tx,
            tg_out_tx,
            internal_tx,
            connected: false,
            bots_loaded: false,
            daemon_info: None,
            bots: Vec::new(),
            sessions_by_bot: HashMap::new(),
            subscribed_sessions: HashSet::new(),
            session_last_seq: HashMap::new(),
            session_origin_chat: HashMap::new(),
            chat_active_thread: HashMap::new(),
            sent_text_in_turn: HashSet::new(),
            pending_quote: HashMap::new(),
            last_inbound_message: HashMap::new(),
            router: ChatRouter::new(ChannelKind::Telegram, Vec::new()),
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
            last_request_chat: None,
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
        self.router = ChatRouter::new(ChannelKind::Telegram, routes);
        self
    }

    fn with_platform_status(mut self, status: PlatformStatus) -> Self {
        self.platform_status = status;
        self
    }

    /// Bot answering un-prefixed messages in `chat_id` (`[[routes]]`, else `default_bot`).
    fn default_bot_for(&self, chat_id: i64) -> String {
        self.router
            .default_bot(&chat_id.to_string(), &self.config.default_bot)
    }

    /// Session pin of the chat's route for `bot_name`, if any.
    fn session_pin_for(&self, chat_id: i64, bot_name: &str) -> Option<String> {
        self.router.session_pin(&chat_id.to_string(), bot_name)
    }

    /// Inbox push targets: chats routed with `inbox = true`, else private chats only.
    fn inbox_push_targets(&self) -> Vec<i64> {
        self.router
            .inbox_targets(&self.config.allowed_chat_ids)
            .unwrap_or_else(|| {
                self.config
                    .allowed_chat_ids
                    .iter()
                    .copied()
                    .filter(|id| *id > 0)
                    .collect()
            })
    }

    async fn send_inbox_digest(&self, chat_id: i64, text: String) {
        let _ = self
            .tg_out_tx
            .send(TgOutbound::InboxDigest { chat_id, text })
            .await;
    }

    /// Targeted job output: an explicit chat must be allowlisted (fail closed); no chat
    /// means the Inbox push targets.
    async fn handle_channel_delivery(&self, delivery: ChannelDelivery) {
        if delivery.channel != ChannelKind::Telegram {
            return;
        }
        let targets = match delivery.chat.as_deref().map(str::trim) {
            Some(raw) => match raw.parse::<i64>() {
                Ok(chat_id) if is_chat_authorized(&self.config.allowed_chat_ids, chat_id) => {
                    vec![chat_id]
                }
                _ => {
                    warn!(
                        delivery_id = %delivery.id,
                        chat = %raw,
                        "dropping Telegram delivery to a chat that is not in allowed_chat_ids"
                    );
                    return;
                }
            },
            None => self.inbox_push_targets(),
        };
        if targets.is_empty() {
            warn!(
                delivery_id = %delivery.id,
                "Telegram delivery has no target: no private chat in allowed_chat_ids and no route with inbox = true"
            );
            return;
        }
        let text = format_channel_delivery(&delivery, self.bot_name_by_id(delivery.bot_id));
        for chat_id in targets {
            self.send_inbox_digest(chat_id, text.clone()).await;
        }
    }

    async fn flush_debounced(&mut self, now: Instant) {
        let ready = self.debouncer.drain_ready(now);
        for (chat_id, text, attachments) in ready {
            self.dispatch_plain_text(chat_id, &text, attachments).await;
        }
    }

    async fn request_dm_pairing(&mut self, chat: &TgChat) {
        if !chat.is_private_dm() {
            return;
        }
        let now = Instant::now();
        if let Some(prev) = self.pairing_requested_at.get(&chat.id)
            && now.saturating_duration_since(*prev) < PAIRING_REQUEST_COOLDOWN
        {
            return;
        }
        self.pairing_requested_at.insert(chat.id, now);
        self.pending_pairing_replies.insert(chat.id);
        self.send_ws(ClientFrame::CreatePairingCode {
            channel: ChannelKind::Telegram,
            external_id: chat.id.to_string(),
            display_name: chat.display_name(),
        })
        .await;
    }

    async fn dispatch_plain_text(
        &mut self,
        chat_id: i64,
        text: &str,
        attachments: Vec<Attachment>,
    ) {
        let default_bot = self.default_bot_for(chat_id);
        let (target_bot, body) = parse_bot_routing(text, &default_bot);
        if body.is_empty() && attachments.is_empty() {
            self.reply(
                chat_id,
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
                        ChannelKind::Telegram,
                        &chat_id.to_string(),
                    ))
                    .await;
                    self.reply(chat_id, ack).await;
                }
                Err(msg) => self.reply(chat_id, msg).await,
            }
            return;
        }
        let target_bot_owned = target_bot.to_owned();
        let body_owned = body.to_owned();
        self.dispatch_to_bot(chat_id, &target_bot_owned, body_owned, attachments)
            .await;
    }

    fn note_request_chat(&mut self, chat_id: i64) {
        self.last_request_chat = Some((Instant::now(), chat_id));
    }

    /// Sends a Needs-You action for a local item; the result is replied to `chat_id`.
    async fn request_needs_act(
        &mut self,
        chat_id: i64,
        item_id: String,
        action: hespa_proto::NeedsYouAction,
    ) {
        self.note_request_chat(chat_id);
        self.pending_needs_acts
            .entry(item_id.clone())
            .or_default()
            .push((Instant::now(), chat_id));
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
            .last_request_chat
            .as_ref()
            .is_some_and(|(ts, _)| now.saturating_duration_since(*ts) > PENDING_WAITER_TTL)
        {
            self.last_request_chat = None;
        }
    }

    async fn send_ws(&self, frame: ClientFrame) {
        if self.ws_out_tx.send(frame).await.is_err() {
            warn!("failed to enqueue WebSocket frame; supervisor channel closed");
        }
    }

    async fn reply(&self, chat_id: i64, text: impl Into<String>) {
        let _ = self
            .tg_out_tx
            .send(TgOutbound::SendMessage {
                chat_id,
                text: text.into(),
                reply_markup: None,
                perm_request_id: None,
                quote: None,
            })
            .await;
    }

    /// Sends assistant output of `session_id`; the first reply of a turn quotes the user's
    /// message in groups, and in private chats when newer messages arrived meanwhile.
    async fn reply_for_session(&mut self, session_id: Uuid, chat_id: i64, text: String) {
        let quote = self
            .pending_quote
            .remove(&session_id)
            .filter(|(chat, _)| *chat == chat_id)
            .map(|(_, message_id)| message_id)
            .filter(|message_id| {
                // Telegram: private chats have positive ids, groups and channels negative.
                chat_id < 0 || self.last_inbound_message.get(&chat_id) != Some(message_id)
            });
        let _ = self
            .tg_out_tx
            .send(TgOutbound::SendMessage {
                chat_id,
                text,
                reply_markup: None,
                perm_request_id: None,
                quote,
            })
            .await;
    }

    async fn reply_with_markup(
        &self,
        chat_id: i64,
        text: impl Into<String>,
        markup: InlineKeyboardMarkup,
        perm_request_id: Option<String>,
    ) {
        let _ = self
            .tg_out_tx
            .send(TgOutbound::SendMessage {
                chat_id,
                text: text.into(),
                reply_markup: Some(markup),
                perm_request_id,
                quote: None,
            })
            .await;
    }

    async fn send_typing(&self, chat_id: i64) {
        let _ = self
            .tg_out_tx
            .send(TgOutbound::SendTyping { chat_id })
            .await;
    }

    async fn clear_reply_markup(&self, chat_id: i64, message_id: i64) {
        let _ = self
            .tg_out_tx
            .send(TgOutbound::ClearReplyMarkup {
                chat_id,
                message_id,
            })
            .await;
    }

    async fn edit_message(
        &self,
        chat_id: i64,
        message_id: i64,
        text: String,
        reply_markup: Option<InlineKeyboardMarkup>,
    ) {
        let _ = self
            .tg_out_tx
            .send(TgOutbound::EditMessage {
                chat_id,
                message_id,
                text,
                reply_markup,
            })
            .await;
    }

    async fn answer_callback(&self, callback_query_id: String, text: Option<String>) {
        let _ = self
            .tg_out_tx
            .send(TgOutbound::AnswerCallback {
                callback_query_id,
                text,
            })
            .await;
    }

    async fn send_file(
        &self,
        chat_id: i64,
        filename: String,
        mime_type: String,
        bytes: Vec<u8>,
        caption: Option<String>,
        is_photo: bool,
    ) {
        let _ = self
            .tg_out_tx
            .send(TgOutbound::SendFile {
                chat_id,
                filename,
                mime_type,
                bytes,
                caption,
                is_photo,
            })
            .await;
    }

    async fn send_deliverables(&self, chat_id: i64, files: Vec<DeliverableFile>) {
        if files.is_empty() {
            return;
        }
        let _ = self
            .tg_out_tx
            .send(TgOutbound::SendDeliverables { chat_id, files })
            .await;
    }

    fn data_dir(&self) -> PathBuf {
        self.media_dir
            .parent()
            .map_or_else(|| self.media_dir.clone(), Path::to_path_buf)
    }

    /// Thread selected for `bot_id` in `chat_id`: the linked identities' shared choice,
    /// else this chat's own.
    fn chat_thread(&self, chat_id: i64, bot_id: Uuid) -> Option<Uuid> {
        self.continuity.thread(
            &chat_id.to_string(),
            bot_id,
            self.chat_active_thread.get(&(chat_id, bot_id)).copied(),
        )
    }

    /// Selects a thread for `bot_id` in `chat_id` (`None` = back to main) and shares the
    /// choice with linked identities.
    fn set_chat_thread(&mut self, chat_id: i64, bot_id: Uuid, session: Option<Uuid>) {
        match session {
            Some(sid) => {
                self.chat_active_thread.insert((chat_id, bot_id), sid);
            }
            None => {
                self.chat_active_thread.remove(&(chat_id, bot_id));
            }
        }
        let main_id = self.main_session_id(bot_id);
        self.continuity
            .share_thread(&chat_id.to_string(), bot_id, session, main_id);
    }

    fn main_session_id(&self, bot_id: Uuid) -> Option<Uuid> {
        self.sessions_by_bot
            .get(&bot_id)
            .and_then(|list| list.iter().find(|s| s.kind == SessionKind::Main))
            .map(|s| s.id)
    }

    /// `/handoff` moved a session to `chat_id`: route the chat there and deliver replies.
    async fn retarget_chat(&mut self, chat_id: i64, bot_id: Uuid, session_id: Uuid) {
        if !self.check_authorized(chat_id) {
            return;
        }
        self.set_chat_thread(chat_id, bot_id, Some(session_id));
        self.session_origin_chat.insert(session_id, chat_id);
        self.continuity.note_sent(session_id, &chat_id.to_string());
        let fallback_seq = self
            .sessions_by_bot
            .get(&bot_id)
            .and_then(|list| list.iter().find(|s| s.id == session_id))
            .map_or(0, |s| s.last_seq);
        self.ensure_subscribed(session_id, fallback_seq).await;
    }

    fn voice_on(&self, chat_id: i64) -> bool {
        voice_reply::voice_enabled(
            &self.data_dir(),
            &voice_reply::chat_key("telegram", &chat_id.to_string()),
        )
    }

    /// Speaks a finished reply in the background and sends it as a voice note.
    fn spawn_voice_reply(&self, chat_id: i64, text: String) {
        let tx = self.tg_out_tx.clone();
        tokio::spawn(async move {
            let _ = tx.send(TgOutbound::SendTyping { chat_id }).await;
            let Some(audio) = voice_reply::speak_reply(&text).await else {
                return;
            };
            match tokio::fs::read(&audio.path).await {
                Ok(bytes) => {
                    let _ = tx
                        .send(TgOutbound::SendVoice {
                            chat_id,
                            filename: audio.file_name(),
                            mime_type: audio.mime.to_owned(),
                            bytes,
                            is_opus: audio.is_opus,
                        })
                        .await;
                }
                Err(err) => warn!(chat_id, error = %err, "could not read synthesized speech"),
            }
        });
    }

    fn resolve_active_session(
        &self,
        chat_id: i64,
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
        let pin = self.session_pin_for(chat_id, &bot.name);
        let active = pick_session(sessions, self.chat_thread(chat_id, bot.id), pin.as_deref())
            .cloned()
            .ok_or_else(|| format!("Bot @{} has no active session available.", bot.name))?;
        Ok((bot, active))
    }

    /// `/main`: back to the bot's Main session. A route session pin would otherwise win
    /// over a cleared selection, so the Main session is selected explicitly then.
    fn select_main_session(&mut self, chat_id: i64, bot: &Bot) {
        let main_id = self.session_pin_for(chat_id, &bot.name).and_then(|_| {
            self.sessions_by_bot
                .get(&bot.id)
                .and_then(|list| list.iter().find(|s| s.kind == SessionKind::Main))
                .map(|s| s.id)
        });
        self.set_chat_thread(chat_id, bot.id, main_id);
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

    fn check_authorized(&self, chat_id: i64) -> bool {
        if is_chat_authorized(&self.config.allowed_chat_ids, chat_id) {
            return true;
        }
        if self.config.allowed_chat_ids.is_empty() {
            warn!(
                chat_id,
                "Telegram pairing required: allowed_chat_ids is empty; add `allowed_chat_ids = [{chat_id}]` under `[telegram]` in ~/.config/hespa/config.toml"
            );
        } else {
            warn!(
                chat_id,
                "rejected Telegram update from unauthorized chat_id"
            );
        }
        false
    }

    /// Sender check inside an allowed chat: group chats honor `allowed_user_ids`.
    fn check_sender(&self, chat_id: i64, chat_type: Option<&str>, sender: Option<i64>) -> bool {
        let is_dm = chat_type.map_or(chat_id > 0, |t| t.eq_ignore_ascii_case("private"));
        if is_sender_authorized(&self.config.allowed_user_ids, is_dm, sender.as_ref()) {
            return true;
        }
        warn!(
            chat_id,
            sender = ?sender,
            "rejected Telegram update from a sender not in allowed_user_ids"
        );
        false
    }

    async fn handle_ws_event(&mut self, event: WsBridgeEvent) {
        match event {
            WsBridgeEvent::Connected => {
                info!("connected to Hespa daemon WebSocket");
                self.connected = true;
                self.platform_status.set_ws_connected(true);
                self.subscribed_sessions.clear();
                let to_resubscribe: Vec<(Uuid, i64)> = self
                    .session_origin_chat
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
                warn!("disconnected from Hespa daemon WebSocket; will reconnect");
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
                debug!(%daemon_version, %host_name, "received HelloAck from daemon");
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
                    for (_, chat_id) in waiters {
                        self.reply(chat_id, text.clone()).await;
                    }
                }

                if !self.pending_bot_dispatches.is_empty() {
                    let queued = std::mem::take(&mut self.pending_bot_dispatches);
                    for (_, item) in queued {
                        self.dispatch_to_bot(
                            item.chat_id,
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
                    for (_, (chat_id, kind)) in waiters {
                        self.reply(chat_id, format_bot_updated(&bot, kind)).await;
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
                    for (_, chat_id) in waiters {
                        let text = self.format_threads_list(chat_id, bot_id);
                        self.reply(chat_id, text).await;
                    }
                }

                if let Some(queued) = self.pending_session_dispatches.remove(&bot_id) {
                    for (_, item) in queued {
                        self.dispatch_to_bot(
                            item.chat_id,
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
                    for (_, chat_id) in waiters {
                        self.set_chat_thread(chat_id, session.bot_id, Some(session.id));
                        self.session_origin_chat.insert(session.id, chat_id);
                        self.ensure_subscribed(session.id, session.last_seq).await;
                        self.reply(
                            chat_id,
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
                let origin_chat = self.session_origin_chat.get(&session_id).copied();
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
                    if is_missed && let Some(chat_id) = origin_chat {
                        match ev.payload {
                            EventPayload::AssistantText { text, .. } => {
                                if !text.trim().is_empty() {
                                    self.reply(chat_id, text).await;
                                }
                            }
                            EventPayload::Deliverables { files } => {
                                self.send_deliverables(chat_id, files).await;
                            }
                            EventPayload::ToolImage {
                                file: Some(file), ..
                            } => {
                                self.send_deliverables(chat_id, vec![file]).await;
                            }
                            EventPayload::Error { message } => {
                                if !message.trim().is_empty() {
                                    self.reply(chat_id, format!("Error: {message}")).await;
                                }
                            }
                            EventPayload::GoalStatusChanged {
                                status,
                                turns_used,
                                max_turns,
                                detail,
                            } => {
                                self.reply(
                                    chat_id,
                                    format_goal_status_changed(
                                        status, turns_used, max_turns, &detail, false,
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
                                    chat_id,
                                    format_loop_tick(tick, max_ticks, &detail, false),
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
                if let Some(chat_id) = origin_chat {
                    for perm in pending_permissions {
                        self.forward_permission_request(
                            chat_id,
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
                    let rendered = format_recalled_memory(&query, &hits, false);
                    for (_, chat_id) in waiters {
                        self.reply(chat_id, rendered.clone()).await;
                    }
                }
            }
            ServerFrame::GoalUpdated { session_id, goal } => {
                if let Some(waiters) = self.pending_goal_cmds.remove(&session_id) {
                    let rendered = format_goal_updated(goal.as_ref(), false);
                    for (_, chat_id) in waiters {
                        self.reply(chat_id, rendered.clone()).await;
                    }
                }
            }
            ServerFrame::LoopUpdated {
                session_id,
                session_loop,
            } => {
                if let Some(waiters) = self.pending_loop_cmds.remove(&session_id) {
                    let rendered = format_loop_updated(session_loop.as_ref(), false);
                    for (_, chat_id) in waiters {
                        self.reply(chat_id, rendered.clone()).await;
                    }
                }
            }
            ServerFrame::NeedsYou { snapshot } => {
                if !self.pending_needs_list.is_empty() {
                    self.needs_tokens.remember(&snapshot.items);
                    let text = format_needs_list(&snapshot, false);
                    let groups = needs_buttons(&snapshot, TELEGRAM_BUTTON_LABEL_MAX_CHARS);
                    let waiters = std::mem::take(&mut self.pending_needs_list);
                    for (_, chat_id) in waiters {
                        if groups.is_empty() {
                            self.reply(chat_id, text.clone()).await;
                        } else {
                            self.reply_with_markup(
                                chat_id,
                                text.clone(),
                                needs_keyboard(groups.clone()),
                                None,
                            )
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
                    for (_, chat_id) in waiters {
                        self.reply(chat_id, text.clone()).await;
                    }
                }
            }
            ServerFrame::KanbanBoard { board, tasks } => {
                if !self.pending_kanban_list.is_empty() {
                    let rendered = format_kanban_board(&board, &tasks, &self.bots, false);
                    let waiters = std::mem::take(&mut self.pending_kanban_list);
                    for (_, chat_id) in waiters {
                        self.reply(chat_id, rendered.clone()).await;
                    }
                }
            }
            ServerFrame::KanbanTaskUpdated { task } => {
                if !self.pending_kanban_create.is_empty() {
                    let rendered = format_kanban_task_updated(&task, false);
                    let waiters = std::mem::take(&mut self.pending_kanban_create);
                    for (_, chat_id) in waiters {
                        self.reply(chat_id, rendered.clone()).await;
                    }
                }
            }
            ServerFrame::BtwReply {
                session_id,
                question,
                answer,
                error,
            } => {
                let rendered = format_btw_reply(&question, &answer, error.as_deref(), false);
                if let Some(waiters) = self.pending_btw_cmds.remove(&session_id) {
                    for (_, chat_id) in waiters {
                        self.reply(chat_id, rendered.clone()).await;
                    }
                } else if let Some(&chat_id) = self.session_origin_chat.get(&session_id) {
                    self.reply(chat_id, rendered).await;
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
                    for (_, chat_id) in waiters {
                        self.session_origin_chat.insert(session.id, chat_id);
                        self.ensure_subscribed(session.id, session.last_seq).await;
                        self.reply(
                            chat_id,
                            format!(
                                "Started background thread \"{}\" on @{bot_label}.",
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
                if let Some(&chat_id) = self.session_origin_chat.get(&session_id) {
                    self.reply(chat_id, format_handoff_result(target, ok, &detail))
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
                let targets: Vec<i64> = self
                    .pending_exports
                    .remove(&session_id)
                    .map(|v| v.into_iter().map(|(_, c)| c).collect())
                    .unwrap_or_else(|| {
                        self.session_origin_chat
                            .get(&session_id)
                            .copied()
                            .into_iter()
                            .collect()
                    });
                for chat_id in targets {
                    self.send_file(
                        chat_id,
                        filename.clone(),
                        mime.clone(),
                        bytes.clone(),
                        Some(caption.clone()),
                        false,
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
                    let bot_name = self.bot_name_by_id(item.bot_id);
                    let digest = format_postfach_digest(&item, bot_name, priority);
                    for chat_id in self.inbox_push_targets() {
                        self.send_inbox_digest(chat_id, digest.clone()).await;
                    }
                }
            }
            ServerFrame::ChannelDelivery { delivery } => {
                self.handle_channel_delivery(delivery).await;
            }
            ServerFrame::IdentityLinks { groups } => continuity::set_groups(&groups),
            ServerFrame::ChatRetargeted {
                channel: ChannelKind::Telegram,
                chat_id,
                bot_id,
                session_id,
            } => {
                if let Ok(chat_id) = chat_id.trim().parse::<i64>() {
                    self.retarget_chat(chat_id, bot_id, session_id).await;
                }
            }
            ServerFrame::PairingCodes { codes } => {
                for item in codes {
                    if item.channel != ChannelKind::Telegram {
                        continue;
                    }
                    if let Ok(chat_id) = item.external_id.trim().parse::<i64>()
                        && self.pending_pairing_replies.remove(&chat_id)
                    {
                        self.reply(
                            chat_id,
                            format_pairing_reply(ChannelKind::Telegram, &item.code),
                        )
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
                if approved
                    && channel == ChannelKind::Telegram
                    && let Ok(chat_id) = external_id.trim().parse::<i64>()
                {
                    self.pending_pairing_replies.remove(&chat_id);
                    self.pairing_requested_at.remove(&chat_id);
                    if !self.config.allowed_chat_ids.contains(&chat_id) {
                        self.config.allowed_chat_ids.push(chat_id);
                        info!(chat_id, "added paired Telegram chat_id to live allowlist");
                    }
                    self.reply(
                        chat_id,
                        "Pairing approved! You can now chat with Hespa bots.",
                    )
                    .await;
                }
            }
            ServerFrame::Error { code, message } => {
                warn!(%code, %message, "daemon returned error frame");
                if let Some((_, chat_id)) = self.last_request_chat.take() {
                    self.reply(chat_id, format!("Daemon error ({code}): {message}"))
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

        let Some(&chat_id) = self.session_origin_chat.get(&event.session_id) else {
            return;
        };
        // A linked identity (or another chat) wrote to this session more recently: its
        // replies go there.
        if !self
            .continuity
            .should_deliver(event.session_id, &chat_id.to_string())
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
                    if self.voice_on(chat_id) {
                        self.voice_turns.push(event.session_id, &text);
                    }
                    self.reply_for_session(event.session_id, chat_id, text)
                        .await;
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
                    chat_id,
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
                    self.reply(chat_id, format!("Error: {message}")).await;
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
                    self.reply_for_session(
                        event.session_id,
                        chat_id,
                        format!("Turn error: {text}"),
                    )
                    .await;
                } else if !is_error && let Some(text) = spoken {
                    self.spawn_voice_reply(chat_id, text);
                }
                self.pending_quote.remove(&event.session_id);
            }
            EventPayload::GoalStatusChanged {
                status,
                turns_used,
                max_turns,
                detail,
            } => {
                self.reply(
                    chat_id,
                    format_goal_status_changed(status, turns_used, max_turns, &detail, false),
                )
                .await;
            }
            EventPayload::LoopTick {
                tick,
                max_ticks,
                detail,
            } => {
                self.reply(chat_id, format_loop_tick(tick, max_ticks, &detail, false))
                    .await;
            }
            // Subagent steps and live task progress are never sent to the chat.
            EventPayload::SubagentActivity { .. } | EventPayload::TaskProgress { .. } => {}
            ref
            payload @ (EventPayload::TaskStarted { .. } | EventPayload::TaskFinished { .. }) => {
                if let Some(line) = format_task_event(payload, false) {
                    self.reply(chat_id, line).await;
                }
            }
            EventPayload::Deliverables { files } => {
                self.send_deliverables(chat_id, files).await;
            }
            // Main-thread tool images (screenshots, generated charts) go out as photos.
            EventPayload::ToolImage {
                file: Some(file), ..
            } => {
                self.send_deliverables(chat_id, vec![file]).await;
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn forward_permission_request(
        &mut self,
        chat_id: i64,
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

        match PromptKind::of(tool_name, input) {
            PromptKind::Question => {
                let questions = parse_questions(input);
                let base = compose_message(
                    &render_question_text(&questions, TextStyle::Plain),
                    None,
                    TELEGRAM_PROMPT_BASE_MAX_CHARS,
                );
                let answers = vec![None; questions.len()];
                let token = self.prompts.track(
                    session_id,
                    &request_id,
                    chat_id,
                    base.clone(),
                    PromptBody::Question {
                        questions: questions.clone(),
                        answers: answers.clone(),
                    },
                );
                let markup = telegram_keyboard(question_buttons(
                    &token,
                    &questions,
                    &answers,
                    TELEGRAM_BUTTON_LABEL_MAX_CHARS,
                ));
                self.reply_with_markup(chat_id, base, markup, Some(request_id))
                    .await;
            }
            PromptKind::Plan => {
                let base = render_plan_text(
                    plan_markdown(input),
                    TextStyle::Plain,
                    TELEGRAM_PLAN_MAX_CHARS,
                );
                let token = self.prompts.track(
                    session_id,
                    &request_id,
                    chat_id,
                    base.clone(),
                    PromptBody::Plan {
                        awaiting_feedback: false,
                    },
                );
                let markup = telegram_keyboard(vec![plan_buttons(&token)]);
                self.reply_with_markup(chat_id, base, markup, Some(request_id))
                    .await;
            }
            PromptKind::Permission => {
                let mut prompt = format_permission_prompt(tool_name, description, input, false);
                let always = describe_suggestions(suggestions).map(|desc| {
                    let (label, line) = always_allow_label(
                        &desc,
                        TELEGRAM_BUTTON_LABEL_MAX_CHARS,
                        TextStyle::Plain,
                    );
                    if let Some(line) = line {
                        prompt.push_str("\n\n");
                        prompt.push_str(&line);
                    }
                    label
                });
                let markup =
                    self.build_permission_keyboard(session_id, &request_id, always.as_deref());
                self.reply_with_markup(chat_id, prompt, markup, Some(request_id))
                    .await;
            }
        }
    }

    /// Inline keyboard for a regular permission prompt. "Always" is offered only when the
    /// engine suggested rules (`always_label`), on its own row so its description stays readable.
    fn build_permission_keyboard(
        &mut self,
        session_id: Uuid,
        request_id: &str,
        always_label: Option<&str>,
    ) -> InlineKeyboardMarkup {
        let longest = encode_perm_callback(PermAction::Always, session_id, request_id);
        let (once_data, always_data, deny_data) = if longest.len() <= TELEGRAM_CALLBACK_MAX_BYTES {
            (
                encode_perm_callback(PermAction::Once, session_id, request_id),
                longest,
                encode_perm_callback(PermAction::Deny, session_id, request_id),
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

        let mut inline_keyboard = vec![vec![
            InlineKeyboardButton {
                text: "Allow Once".to_owned(),
                callback_data: once_data,
            },
            InlineKeyboardButton {
                text: "Deny".to_owned(),
                callback_data: deny_data,
            },
        ]];
        if let Some(label) = always_label {
            inline_keyboard.push(vec![InlineKeyboardButton {
                text: label.to_owned(),
                callback_data: always_data,
            }]);
        }
        InlineKeyboardMarkup { inline_keyboard }
    }

    /// Clears a prompt resolved elsewhere (or withdrawn): edits its message with `note`
    /// (or only removes the buttons when `note` is `None`). A prompt still queued or in flight
    /// is dropped from the retry queue and cleared as soon as it lands.
    async fn close_prompt_message(&mut self, request_id: String, note: Option<String>) {
        if let Some((chat_id, message_id, text)) = self.perm_messages.remove(&request_id) {
            match note {
                Some(note) => {
                    self.edit_message(
                        chat_id,
                        message_id,
                        compose_message(&text, Some(&note), TELEGRAM_CHUNK_LIMIT),
                        None,
                    )
                    .await;
                }
                None => self.clear_reply_markup(chat_id, message_id).await,
            }
            return;
        }
        if self.resolved_permissions.len() >= MAX_SEEN_PERMISSIONS {
            self.resolved_permissions.clear();
        }
        match note {
            Some(note) => {
                self.resolved_permissions
                    .insert(request_id.clone(), Some(note));
            }
            None => {
                self.resolved_permissions
                    .entry(request_id.clone())
                    .or_insert(None);
            }
        }
        let _ = self
            .tg_out_tx
            .send(TgOutbound::DropPermissionPrompt { request_id })
            .await;
    }

    async fn on_permission_decision(&mut self, request_id: String, behavior: &PermissionBehavior) {
        let note = self
            .prompts
            .remove(&request_id)
            .map(|p| remote_decision_note(&p, behavior, TextStyle::Plain));
        self.close_prompt_message(request_id, note).await;
    }

    async fn on_permission_cancelled(&mut self, request_id: String, reason: &str) {
        self.prompts.remove(&request_id);
        self.close_prompt_message(request_id, Some(withdrawn_note(reason)))
            .await;
    }

    /// Button press on a question or plan prompt.
    async fn handle_prompt_callback(
        &mut self,
        callback_id: String,
        chat_id: i64,
        message_id: Option<i64>,
        token: &str,
        action: PromptAction,
    ) {
        let Some(request_id) = self.prompts.request_for_token(token) else {
            self.answer_callback(
                callback_id,
                Some("This prompt expired or was already answered.".to_owned()),
            )
            .await;
            if let Some(message_id) = message_id {
                self.clear_reply_markup(chat_id, message_id).await;
            }
            return;
        };
        if let Some(message_id) = message_id {
            self.remember_prompt_message(&request_id, chat_id, message_id);
        }
        let Some(update) = self
            .prompts
            .get_mut(&request_id)
            .map(|p| p.apply_action(action))
        else {
            return;
        };
        let toast = match &update {
            PromptUpdate::Answered(_) => "Answer sent.".to_owned(),
            PromptUpdate::Progress => "Saved. Answer the remaining questions.".to_owned(),
            PromptUpdate::PlanDecision(PermissionBehavior::AllowAlways) => {
                "Plan approved (auto-accept edits).".to_owned()
            }
            PromptUpdate::PlanDecision(PermissionBehavior::AllowOnce) => {
                "Plan approved (review edits manually).".to_owned()
            }
            PromptUpdate::PlanDecision(PermissionBehavior::Reject { .. }) => {
                "Keep planning.".to_owned()
            }
            PromptUpdate::AwaitingFeedback => "Send your feedback as your next message.".to_owned(),
            PromptUpdate::Invalid(hint) => hint.clone(),
        };
        self.answer_callback(callback_id, Some(toast)).await;
        self.apply_prompt_update(&request_id, chat_id, update, false)
            .await;
    }

    /// Records the on-screen message of a prompt (when the send confirmation was missed).
    fn remember_prompt_message(&mut self, request_id: &str, chat_id: i64, message_id: i64) {
        if self.perm_messages.contains_key(request_id) {
            return;
        }
        if let Some(prompt) = self.prompts.get(request_id) {
            let text = prompt.base_text.clone();
            self.perm_messages
                .insert(request_id.to_owned(), (chat_id, message_id, text));
        }
    }

    /// Sends the daemon frame for a completed prompt and refreshes its message. `from_text`
    /// adds a short confirmation reply (button presses get a callback toast instead).
    async fn apply_prompt_update(
        &mut self,
        request_id: &str,
        chat_id: i64,
        update: PromptUpdate,
        from_text: bool,
    ) {
        match update {
            PromptUpdate::Answered(ref answers) => {
                let Some(prompt) = self.prompts.remove(request_id) else {
                    return;
                };
                let note = prompt.outcome_note(&update, TextStyle::Plain);
                self.note_request_chat(chat_id);
                self.send_ws(ClientFrame::AnswerQuestion {
                    session_id: prompt.session_id,
                    request_id: request_id.to_owned(),
                    answers: answers.clone(),
                })
                .await;
                self.close_prompt_message(request_id.to_owned(), Some(note))
                    .await;
                if from_text {
                    self.reply(chat_id, "Answer sent.").await;
                }
            }
            PromptUpdate::PlanDecision(ref behavior) => {
                let Some(prompt) = self.prompts.remove(request_id) else {
                    return;
                };
                let note = prompt.outcome_note(&update, TextStyle::Plain);
                self.note_request_chat(chat_id);
                self.send_ws(ClientFrame::RespondPermission {
                    session_id: prompt.session_id,
                    request_id: request_id.to_owned(),
                    behavior: behavior.clone(),
                })
                .await;
                self.close_prompt_message(request_id.to_owned(), Some(note))
                    .await;
                if from_text {
                    self.reply(chat_id, "Feedback sent; the agent keeps planning.")
                        .await;
                }
            }
            PromptUpdate::Progress | PromptUpdate::AwaitingFeedback => {
                self.refresh_prompt_message(request_id).await;
                if from_text
                    && let Some(prompt) = self.prompts.get(request_id)
                    && let PromptBody::Question { questions, answers } = &prompt.body
                {
                    let waiting: Vec<String> = answers
                        .iter()
                        .enumerate()
                        .filter(|(_, a)| a.is_none())
                        .map(|(i, _)| (i + 1).to_string())
                        .collect();
                    self.reply(
                        chat_id,
                        format!(
                            "Saved. Still waiting for question {} of {}.",
                            waiting.join(", "),
                            questions.len()
                        ),
                    )
                    .await;
                }
            }
            PromptUpdate::Invalid(hint) => {
                if from_text {
                    self.reply(chat_id, hint).await;
                }
            }
        }
    }

    /// Re-renders an open prompt's message with its progress and remaining buttons.
    async fn refresh_prompt_message(&mut self, request_id: &str) {
        let Some(prompt) = self.prompts.get(request_id) else {
            return;
        };
        let Some((chat_id, message_id, _)) = self.perm_messages.get(request_id).cloned() else {
            return;
        };
        let status = prompt.status_text(TextStyle::Plain);
        let text = compose_message(&prompt.base_text, status.as_deref(), TELEGRAM_CHUNK_LIMIT);
        let markup = match &prompt.body {
            PromptBody::Question { questions, answers } => telegram_keyboard(question_buttons(
                &prompt.token,
                questions,
                answers,
                TELEGRAM_BUTTON_LABEL_MAX_CHARS,
            )),
            PromptBody::Plan { .. } => telegram_keyboard(vec![plan_buttons(&prompt.token)]),
        };
        self.edit_message(chat_id, message_id, text, Some(markup))
            .await;
    }

    /// Takes a plain text message as the answer of a pending question / plan feedback in
    /// this chat. Returns `false` (message is chat as usual) when nothing is pending here.
    async fn try_answer_prompt(&mut self, chat_id: i64, reply_to: Option<i64>, text: &str) -> bool {
        if self.prompts.len() == 0 || !is_answer_candidate(text) {
            return false;
        }
        let replied = reply_to.and_then(|mid| {
            self.perm_messages
                .iter()
                .find(|(_, (c, m, _))| *c == chat_id && *m == mid)
                .map(|(id, _)| id.clone())
        });
        let Some(request_id) = self.prompts.text_target(&chat_id, replied.as_deref()) else {
            return false;
        };
        let Some(update) = self
            .prompts
            .get_mut(&request_id)
            .map(|p| p.apply_text(text))
        else {
            return false;
        };
        self.apply_prompt_update(&request_id, chat_id, update, true)
            .await;
        true
    }

    fn resolve_perm_callback(&self, data: &str) -> Option<PermCallback> {
        if let Some(decoded) = decode_perm_callback(data) {
            return Some(decoded);
        }
        let mut parts = data.splitn(4, ':');
        if parts.next()? != "perm" {
            return None;
        }
        let action = PermAction::parse_str(parts.next()?)?;
        if parts.next()? != "ref" {
            return None;
        }
        let alias = parts.next()?;
        let (session_id, request_id) = self.perm_aliases.get(alias)?;
        Some(PermCallback {
            action,
            session_id: *session_id,
            request_id: request_id.clone(),
        })
    }

    async fn handle_telegram_update(&mut self, update: TgUpdate) {
        if let Some(cb) = update.callback_query {
            self.handle_callback_query(cb).await;
            return;
        }
        if let Some(msg) = update.message {
            self.handle_message(msg).await;
        }
    }

    async fn handle_callback_query(&mut self, cb: TgCallbackQuery) {
        let chat_id = cb.message.as_ref().map(|m| m.chat.id).unwrap_or(cb.from.id);

        if !self.check_authorized(chat_id) {
            return;
        }
        let chat_type = cb
            .message
            .as_ref()
            .and_then(|m| m.chat.chat_type.as_deref());
        if !self.check_sender(chat_id, chat_type, Some(cb.from.id)) {
            self.answer_callback(
                cb.id,
                Some("You are not allowed to answer this.".to_owned()),
            )
            .await;
            return;
        }

        let Some(raw_data) = cb.data.as_deref() else {
            self.answer_callback(cb.id, Some("Missing callback payload".to_owned()))
                .await;
            return;
        };

        let msg_id = cb.message.as_ref().and_then(|m| m.message_id);

        if let Some((token, action)) = decode_needs_button(raw_data) {
            let Some(item_id) = self.needs_tokens.item_id(token).map(str::to_owned) else {
                self.answer_callback(
                    cb.id,
                    Some("This list is outdated; send /needs again.".to_owned()),
                )
                .await;
                return;
            };
            let label = action.kind().label();
            self.request_needs_act(chat_id, item_id, action).await;
            self.answer_callback(cb.id, Some(format!("{label}…"))).await;
            return;
        }

        if let Some((token, action)) = decode_prompt_action(raw_data) {
            let token = token.to_owned();
            self.handle_prompt_callback(cb.id, chat_id, msg_id, &token, action)
                .await;
            return;
        }

        let Some(parsed) = self.resolve_perm_callback(raw_data) else {
            warn!(data = %raw_data, "invalid or expired Telegram permission callback");
            self.answer_callback(
                cb.id,
                Some("Permission request expired or invalid.".to_owned()),
            )
            .await;
            if let Some(message_id) = msg_id {
                self.clear_reply_markup(chat_id, message_id).await;
            }
            return;
        };

        self.perm_messages.remove(&parsed.request_id);
        self.send_ws(ClientFrame::RespondPermission {
            session_id: parsed.session_id,
            request_id: parsed.request_id,
            behavior: parsed.action.to_behavior(),
        })
        .await;

        self.answer_callback(cb.id, Some(parsed.action.label().to_owned()))
            .await;
        if let Some(message_id) = msg_id {
            self.clear_reply_markup(chat_id, message_id).await;
        }
    }

    async fn handle_message(&mut self, msg: TgMessage) {
        let chat_id = msg.chat.id;
        if !self.check_authorized(chat_id) {
            self.request_dm_pairing(&msg.chat).await;
            return;
        }
        if !self.check_sender(
            chat_id,
            msg.chat.chat_type.as_deref(),
            msg.from.as_ref().map(|u| u.id),
        ) {
            return;
        }
        let sender = msg.from.as_ref().map(|u| u.id.to_string());
        self.router
            .note_sender(&chat_id.to_string(), sender.as_deref());
        self.platform_status.note_inbound();
        if let Some(message_id) = msg.message_id {
            self.last_inbound_message.insert(chat_id, message_id);
        }

        // Photo message
        if let Some(photos) = msg.photo
            && !photos.is_empty()
        {
            self.handle_photo_message(chat_id, photos, msg.caption)
                .await;
            return;
        }

        // Voice message
        if let Some(voice) = msg.voice {
            self.handle_voice_message(chat_id, voice, msg.caption).await;
            return;
        }

        // Document attachment (PDF, Office docs, CSV, archives, code, uncompressed images, etc.)
        if let Some(doc) = msg.document {
            self.handle_media_message(
                chat_id,
                doc.file_id,
                doc.file_name,
                doc.mime_type,
                doc.file_size,
                "document.bin",
                "document",
                msg.caption,
            )
            .await;
            return;
        }

        // Audio attachment
        if let Some(audio) = msg.audio {
            self.handle_media_message(
                chat_id,
                audio.file_id,
                audio.file_name,
                audio.mime_type,
                audio.file_size,
                "audio.mp3",
                "audio",
                msg.caption,
            )
            .await;
            return;
        }

        // Video attachment
        if let Some(video) = msg.video {
            self.handle_media_message(
                chat_id,
                video.file_id,
                video.file_name,
                video.mime_type,
                video.file_size,
                "video.mp4",
                "video",
                msg.caption,
            )
            .await;
            return;
        }

        // Location / venue: forwarded as text.
        if let Some(loc_text) = location_text(msg.location.as_ref(), msg.venue.as_ref()) {
            let text = with_reply_context(&loc_text, msg.reply_to_message.as_ref());
            self.dispatch_plain_text(chat_id, &text, Vec::new()).await;
            return;
        }

        // Plain text message
        let Some(text) = msg.text else {
            return;
        };

        if let Some(cmd) = parse_command(&text) {
            if let Some((buffered, attachments)) = self.debouncer.flush_key(&chat_id) {
                self.dispatch_plain_text(chat_id, &buffered, attachments)
                    .await;
            }
            self.handle_command(chat_id, cmd).await;
            return;
        }

        let reply_to = msg.reply_to_message.as_ref().map(|r| r.message_id);
        if self.try_answer_prompt(chat_id, reply_to, &text).await {
            return;
        }
        // Replying to an earlier message quotes it, so the agent knows what is meant.
        let text = with_reply_context(&text, msg.reply_to_message.as_ref());

        if self.debouncer.is_enabled() {
            self.debouncer
                .push(chat_id, text, Vec::new(), Instant::now());
            return;
        }

        self.dispatch_plain_text(chat_id, &text, Vec::new()).await;
    }

    async fn handle_photo_message(
        &self,
        chat_id: i64,
        photos: Vec<TgPhotoSize>,
        caption: Option<String>,
    ) {
        let Some(largest) = photos.into_iter().max_by_key(|p| {
            p.file_size
                .unwrap_or_else(|| u64::from(p.width) * u64::from(p.height))
        }) else {
            return;
        };

        let api = self.api.clone();
        let media_dir = self.media_dir.clone();
        let default_bot = self.default_bot_for(chat_id);
        let internal_tx = self.internal_tx.clone();

        tokio::spawn(async move {
            let dest = media_dir.join(format!("tg-photo-{}.jpg", Uuid::new_v4()));
            match api.download_file(&largest.file_id, &dest).await {
                Ok((saved_path, size_bytes)) => {
                    let raw_caption = caption.as_deref().unwrap_or_default();
                    let (target_bot, routed_text) = parse_bot_routing(raw_caption, &default_bot);
                    let attachment =
                        build_attachment_from_download(&saved_path, size_bytes, Some("image/jpeg"));
                    let _ = internal_tx
                        .send(BridgeInternal::DispatchMessage {
                            chat_id,
                            target_bot: target_bot.to_owned(),
                            text: routed_text.to_owned(),
                            attachments: vec![attachment],
                        })
                        .await;
                }
                Err(err) => {
                    warn!(chat_id, error = %err, "failed to download Telegram photo");
                    let _ = internal_tx
                        .send(BridgeInternal::ReplyNotice {
                            chat_id,
                            text: format!("Failed to download photo: {err}"),
                        })
                        .await;
                }
            }
        });
    }

    /// Voice notes arrive as Opus in OGG; they go through the shared voice transcriber.
    async fn handle_voice_message(&self, chat_id: i64, voice: TgVoice, caption: Option<String>) {
        self.handle_media_message(
            chat_id,
            voice.file_id,
            None,
            Some(voice.mime_type.unwrap_or_else(|| "audio/ogg".to_owned())),
            voice.file_size,
            "voice.ogg",
            "voice message",
            caption,
        )
        .await;
    }

    #[allow(clippy::too_many_arguments)]
    async fn handle_media_message(
        &self,
        chat_id: i64,
        file_id: String,
        file_name: Option<String>,
        mime_type: Option<String>,
        file_size: Option<u64>,
        fallback_name: &'static str,
        kind_label: &'static str,
        caption: Option<String>,
    ) {
        if let Some(size) = file_size
            && let Err(reason) = check_upload_size(size, MAX_INBOUND_ATTACHMENT_BYTES)
        {
            self.reply(
                chat_id,
                format!("Skipping Telegram {kind_label} attachment: {reason}"),
            )
            .await;
            return;
        }

        let api = self.api.clone();
        let media_dir = self.media_dir.clone();
        let default_bot = self.default_bot_for(chat_id);
        let internal_tx = self.internal_tx.clone();

        tokio::spawn(async move {
            let dest =
                inbound_attachment_dest(&media_dir, "tg", file_name.as_deref(), fallback_name);
            match api.download_file(&file_id, &dest).await {
                Ok((saved_path, size_bytes)) => {
                    let attachment = build_attachment_from_download(
                        &saved_path,
                        size_bytes,
                        mime_type.as_deref(),
                    );
                    let voice = hespa_voice::shared();
                    let heard = transcribe_inbound_audio(
                        &voice,
                        caption.as_deref().unwrap_or_default(),
                        vec![attachment],
                    )
                    .await;
                    for text in heard.notices {
                        let _ = internal_tx
                            .send(BridgeInternal::ReplyNotice { chat_id, text })
                            .await;
                    }
                    if heard.text.is_empty() && heard.attachments.is_empty() {
                        return;
                    }
                    let (target_bot, routed_text) = parse_bot_routing(&heard.text, &default_bot);
                    let _ = internal_tx
                        .send(BridgeInternal::DispatchMessage {
                            chat_id,
                            target_bot: target_bot.to_owned(),
                            text: routed_text.to_owned(),
                            attachments: heard.attachments,
                        })
                        .await;
                }
                Err(err) => {
                    warn!(chat_id, kind = kind_label, error = %err, "failed to download Telegram attachment");
                    let _ = internal_tx
                        .send(BridgeInternal::ReplyNotice {
                            chat_id,
                            text: format!("Failed to download {kind_label}: {err}"),
                        })
                        .await;
                }
            }
        });
    }

    async fn handle_internal_event(&mut self, event: BridgeInternal) {
        match event {
            BridgeInternal::DispatchMessage {
                chat_id,
                target_bot,
                text,
                attachments,
            } => {
                self.dispatch_to_bot(chat_id, &target_bot, text, attachments)
                    .await;
            }
            BridgeInternal::ReplyNotice { chat_id, text } => {
                self.reply(chat_id, text).await;
            }
            BridgeInternal::PermissionMessageSent {
                request_id,
                chat_id,
                message_id,
                prompt_text,
            } => {
                if let Some(note) = self.resolved_permissions.remove(&request_id) {
                    match note {
                        Some(note) => {
                            self.edit_message(
                                chat_id,
                                message_id,
                                compose_message(&prompt_text, Some(&note), TELEGRAM_CHUNK_LIMIT),
                                None,
                            )
                            .await;
                        }
                        None => self.clear_reply_markup(chat_id, message_id).await,
                    }
                    return;
                }
                if self.perm_messages.len() >= MAX_SEEN_PERMISSIONS {
                    self.perm_messages.clear();
                }
                self.perm_messages
                    .insert(request_id.clone(), (chat_id, message_id, prompt_text));
                // Progress collected while the prompt was in flight.
                if self
                    .prompts
                    .get(&request_id)
                    .and_then(|p| p.status_text(TextStyle::Plain))
                    .is_some()
                {
                    self.refresh_prompt_message(&request_id).await;
                }
            }
            BridgeInternal::DeadLetter(dead) => {
                warn!(
                    chat_id = %dead.entry.target,
                    attempts = dead.entry.attempts,
                    reason = %dead.reason,
                    "Telegram message undeliverable; reporting to the Inbox"
                );
                let bot = dead.entry.target.trim().parse::<i64>().map_or_else(
                    |_| self.config.default_bot.clone(),
                    |c| self.default_bot_for(c),
                );
                if let Some(frame) = dead.inbox_report(ChannelKind::Telegram, Some(&bot)) {
                    self.send_ws(frame).await;
                }
            }
        }
    }

    async fn handle_command(&mut self, chat_id: i64, cmd: TelegramCommand) {
        self.prune_stale_waiters();
        let now = Instant::now();
        let default_bot = self.default_bot_for(chat_id);
        match cmd {
            TelegramCommand::Help => {
                self.reply(
                    chat_id,
                    format!(
                        "Hespa · default: @{}\n\n\
                         /bots · /threads [bot] · /thread <title> · /main · /stop [bot]\n\
                         /model <name|default> · /effort <level> · /mode <mode>\n\
                         /goal <text> | status|pause|resume|clear|gate add <cmd>|gate clear\n\
                         /loop [interval] <prompt> [--times N|--forever] | status|pause|resume|stop\n\
                         /btw <question> · /bg <prompt> · /save [md|json|html]\n\
                         /kanban [list|create <title>|dispatch]\n\
                         /needs [<action> <id>] · /memory <query> · /status\n\
                         /voice on|off|status (spoken replies)\n\n\
                         Prefix with @bot to target another bot.",
                        default_bot
                    ),
                )
                .await;
            }
            TelegramCommand::Status => {
                let text = self.format_status(chat_id);
                self.reply(chat_id, text).await;
            }
            TelegramCommand::Voice { arg } => {
                let key = voice_reply::chat_key("telegram", &chat_id.to_string());
                let text = voice_reply::handle_voice_command(&self.data_dir(), &key, &arg);
                self.reply(chat_id, text).await;
            }
            TelegramCommand::Bots => {
                if !self.connected {
                    self.reply(chat_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                self.note_request_chat(chat_id);
                self.pending_bots_cmd.push((now, chat_id));
                self.send_ws(ClientFrame::ListBots).await;
            }
            TelegramCommand::Threads { bot_name } => {
                if !self.connected {
                    self.reply(chat_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let target = bot_name.as_deref().unwrap_or(&default_bot);
                let Some(bot) = self.find_bot_by_name(target).cloned() else {
                    self.reply(chat_id, self.unknown_bot_hint(target)).await;
                    return;
                };
                self.note_request_chat(chat_id);
                self.pending_threads_cmd
                    .entry(bot.id)
                    .or_default()
                    .push((now, chat_id));
                self.send_ws(ClientFrame::ListSessions { bot_id: bot.id })
                    .await;
            }
            TelegramCommand::Thread { title } => {
                if !self.connected {
                    self.reply(chat_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (target_name, clean_title) = parse_bot_routing(&title, &default_bot);
                if clean_title.is_empty() {
                    self.reply(chat_id, "Usage: /thread <title>").await;
                    return;
                }
                let Some(bot) = self.find_bot_by_name(target_name).cloned() else {
                    self.reply(chat_id, self.unknown_bot_hint(target_name))
                        .await;
                    return;
                };
                let title_owned = clean_title.to_owned();
                self.note_request_chat(chat_id);
                self.pending_thread_creates
                    .entry((bot.id, title_owned.clone()))
                    .or_default()
                    .push((now, chat_id));
                self.send_ws(ClientFrame::CreateThread {
                    bot_id: bot.id,
                    title: title_owned,
                    worktree: false,
                    id: None,
                    untrusted: false,
                })
                .await;
            }
            TelegramCommand::Main => {
                if let Some(bot) = self.find_bot_by_name(&default_bot).cloned() {
                    self.select_main_session(chat_id, &bot);
                    self.reply(
                        chat_id,
                        format!("Switched back to main session for @{}.", bot.name),
                    )
                    .await;
                } else {
                    self.reply(chat_id, self.unknown_bot_hint(&default_bot))
                        .await;
                }
            }
            TelegramCommand::Stop { target_bot } => {
                if !self.connected {
                    self.reply(chat_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let target_name = target_bot.as_deref().unwrap_or(&default_bot);
                let (bot, session) = match self.resolve_active_session(chat_id, target_name) {
                    Ok(pair) => pair,
                    Err(hint) => {
                        self.reply(chat_id, hint).await;
                        return;
                    }
                };
                self.note_request_chat(chat_id);
                self.send_ws(ClientFrame::Interrupt {
                    session_id: session.id,
                })
                .await;
                self.reply(
                    chat_id,
                    format!("Interrupting active turn on @{}.", bot.name),
                )
                .await;
            }
            TelegramCommand::Model { arg } => {
                if !self.connected {
                    self.reply(chat_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (target_name, value) = parse_bot_routing(&arg, &default_bot);
                let Some(model_opt) = parse_model_arg(value) else {
                    self.reply(chat_id, "Usage: /model <name|default>").await;
                    return;
                };
                let Some(bot) = self.find_bot_by_name(target_name).cloned() else {
                    self.reply(chat_id, self.unknown_bot_hint(target_name))
                        .await;
                    return;
                };
                self.note_request_chat(chat_id);
                self.pending_bot_updates
                    .entry(bot.id)
                    .or_default()
                    .push((now, (chat_id, BotUpdateKind::Model)));
                self.send_ws(ClientFrame::UpdateBot {
                    bot_id: bot.id,
                    spec: UpdateBotSpec {
                        model: Some(model_opt),
                        ..UpdateBotSpec::default()
                    },
                })
                .await;
            }
            TelegramCommand::Effort { arg } => {
                if !self.connected {
                    self.reply(chat_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (target_name, value) = parse_bot_routing(&arg, &default_bot);
                let Some(effort) = parse_effort_arg(value) else {
                    self.reply(
                        chat_id,
                        "Usage: /effort <default|low|medium|high|xhigh|max>",
                    )
                    .await;
                    return;
                };
                let Some(bot) = self.find_bot_by_name(target_name).cloned() else {
                    self.reply(chat_id, self.unknown_bot_hint(target_name))
                        .await;
                    return;
                };
                self.note_request_chat(chat_id);
                self.pending_bot_updates
                    .entry(bot.id)
                    .or_default()
                    .push((now, (chat_id, BotUpdateKind::Effort)));
                self.send_ws(ClientFrame::UpdateBot {
                    bot_id: bot.id,
                    spec: UpdateBotSpec {
                        effort: Some(effort),
                        ..UpdateBotSpec::default()
                    },
                })
                .await;
            }
            TelegramCommand::Mode { arg } => {
                if !self.connected {
                    self.reply(chat_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (target_name, value) = parse_bot_routing(&arg, &default_bot);
                let Some(permissions) = parse_permission_mode_arg(value) else {
                    self.reply(chat_id, "Usage: /mode <bypass|acceptEdits|plan|manual>")
                        .await;
                    return;
                };
                let Some(bot) = self.find_bot_by_name(target_name).cloned() else {
                    self.reply(chat_id, self.unknown_bot_hint(target_name))
                        .await;
                    return;
                };
                self.note_request_chat(chat_id);
                self.pending_bot_updates
                    .entry(bot.id)
                    .or_default()
                    .push((now, (chat_id, BotUpdateKind::Mode)));
                self.send_ws(ClientFrame::UpdateBot {
                    bot_id: bot.id,
                    spec: UpdateBotSpec {
                        permissions: Some(permissions),
                        ..UpdateBotSpec::default()
                    },
                })
                .await;
            }
            TelegramCommand::Memory { query } => {
                if !self.connected {
                    self.reply(chat_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let trimmed = query.trim();
                if trimmed.is_empty() {
                    self.reply(chat_id, "Usage: /memory <query>").await;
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
                self.note_request_chat(chat_id);
                self.pending_memory_recalls
                    .entry(clean_query.clone())
                    .or_default()
                    .push((now, chat_id));
                self.send_ws(ClientFrame::RecallMemory {
                    query: clean_query,
                    bot_id,
                    as_of: None,
                    limit: MEMORY_RECALL_LIMIT,
                })
                .await;
            }
            TelegramCommand::Goal { arg } => {
                if !self.connected {
                    self.reply(chat_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (target_name, rest) = parse_bot_routing(&arg, &default_bot);
                let parsed = match parse_goal_arg(rest) {
                    Ok(cmd) => cmd,
                    Err(usage) => {
                        self.reply(chat_id, usage).await;
                        return;
                    }
                };
                let (_bot, session) = match self.resolve_active_session(chat_id, target_name) {
                    Ok(pair) => pair,
                    Err(hint) => {
                        self.reply(chat_id, hint).await;
                        return;
                    }
                };
                self.note_request_chat(chat_id);
                self.session_origin_chat.insert(session.id, chat_id);
                self.ensure_subscribed(session.id, session.last_seq).await;
                self.pending_goal_cmds
                    .entry(session.id)
                    .or_default()
                    .push((now, chat_id));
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
            TelegramCommand::Loop { arg } => {
                if !self.connected {
                    self.reply(chat_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (target_name, rest) = parse_bot_routing(&arg, &default_bot);
                let parsed = match parse_loop_arg(rest) {
                    Ok(cmd) => cmd,
                    Err(usage) => {
                        self.reply(chat_id, usage).await;
                        return;
                    }
                };
                let (_bot, session) = match self.resolve_active_session(chat_id, target_name) {
                    Ok(pair) => pair,
                    Err(hint) => {
                        self.reply(chat_id, hint).await;
                        return;
                    }
                };
                self.note_request_chat(chat_id);
                self.session_origin_chat.insert(session.id, chat_id);
                self.ensure_subscribed(session.id, session.last_seq).await;
                self.pending_loop_cmds
                    .entry(session.id)
                    .or_default()
                    .push((now, chat_id));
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
            TelegramCommand::Btw { question } => {
                if !self.connected {
                    self.reply(chat_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (target_name, clean_q) = parse_bot_routing(&question, &default_bot);
                if clean_q.is_empty() {
                    self.reply(chat_id, "Usage: /btw <question>").await;
                    return;
                }
                let clean_q_owned = clean_q.to_owned();
                let (_bot, session) = match self.resolve_active_session(chat_id, target_name) {
                    Ok(pair) => pair,
                    Err(hint) => {
                        self.reply(chat_id, hint).await;
                        return;
                    }
                };
                self.note_request_chat(chat_id);
                self.session_origin_chat.insert(session.id, chat_id);
                self.pending_btw_cmds
                    .entry(session.id)
                    .or_default()
                    .push((now, chat_id));
                self.send_ws(ClientFrame::AskBtw {
                    session_id: session.id,
                    question: clean_q_owned,
                })
                .await;
            }
            TelegramCommand::Bg { prompt } => {
                if !self.connected {
                    self.reply(chat_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (target_name, clean_prompt) = parse_bot_routing(&prompt, &default_bot);
                if clean_prompt.is_empty() {
                    self.reply(chat_id, "Usage: /bg <prompt>").await;
                    return;
                }
                let clean_prompt_owned = clean_prompt.to_owned();
                let Some(bot) = self.find_bot_by_name(target_name).cloned() else {
                    self.reply(chat_id, self.unknown_bot_hint(target_name))
                        .await;
                    return;
                };
                self.note_request_chat(chat_id);
                self.pending_bg_starts
                    .entry(bot.id)
                    .or_default()
                    .push((now, chat_id));
                self.send_ws(ClientFrame::RunBackground {
                    bot_id: bot.id,
                    prompt: clean_prompt_owned,
                    title: None,
                })
                .await;
            }
            TelegramCommand::Needs { arg } => {
                if !self.connected {
                    self.reply(chat_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                match parse_needs_arg(&arg) {
                    Ok(ParsedNeedsCmd::List) => {
                        self.note_request_chat(chat_id);
                        self.pending_needs_list.push((now, chat_id));
                        self.send_ws(ClientFrame::ListNeedsYou {
                            include_remote: false,
                        })
                        .await;
                    }
                    Ok(ParsedNeedsCmd::Act { query, action }) => {
                        match self.needs_tokens.resolve(&query) {
                            Ok(item_id) => self.request_needs_act(chat_id, item_id, action).await,
                            Err(err) => self.reply(chat_id, err).await,
                        }
                    }
                    Err(_) => self.reply(chat_id, NEEDS_USAGE).await,
                }
            }
            TelegramCommand::Kanban { arg } => {
                if !self.connected {
                    self.reply(chat_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let parsed = match parse_kanban_arg(&arg) {
                    Ok(cmd) => cmd,
                    Err(usage) => {
                        self.reply(chat_id, usage).await;
                        return;
                    }
                };
                self.note_request_chat(chat_id);
                match parsed {
                    ParsedKanbanCmd::List { board } => {
                        self.pending_kanban_list.push((now, chat_id));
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
                                    self.reply(chat_id, self.unknown_bot_hint(name)).await;
                                    return;
                                };
                                Some(bot.id)
                            }
                            None => None,
                        };
                        self.pending_kanban_create.push((now, chat_id));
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
                        self.pending_kanban_list.push((now, chat_id));
                        self.send_ws(ClientFrame::DispatchKanban { board }).await;
                    }
                }
            }
            TelegramCommand::Save { arg } => {
                if !self.connected {
                    self.reply(chat_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (target_name, fmt_arg) = parse_bot_routing(&arg, &default_bot);
                let Some(format) = parse_export_format_arg(fmt_arg) else {
                    self.reply(chat_id, SAVE_USAGE).await;
                    return;
                };
                let (_bot, session) = match self.resolve_active_session(chat_id, target_name) {
                    Ok(pair) => pair,
                    Err(hint) => {
                        self.reply(chat_id, hint).await;
                        return;
                    }
                };
                self.note_request_chat(chat_id);
                self.session_origin_chat.insert(session.id, chat_id);
                self.pending_exports
                    .entry(session.id)
                    .or_default()
                    .push((now, chat_id));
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
        chat_id: i64,
        target_bot: &str,
        text: String,
        attachments: Vec<Attachment>,
    ) {
        self.prune_stale_waiters();
        if !self.connected {
            self.reply(
                chat_id,
                "Hespa daemon is currently disconnected. Please retry once it reconnects.",
            )
            .await;
            return;
        }

        let now = Instant::now();
        if !self.bots_loaded {
            self.note_request_chat(chat_id);
            self.pending_bot_dispatches.push((
                now,
                PendingDispatch {
                    chat_id,
                    target_bot: target_bot.to_owned(),
                    text,
                    attachments,
                },
            ));
            self.send_ws(ClientFrame::ListBots).await;
            return;
        }

        let Some(bot) = self.find_bot_by_name(target_bot).cloned() else {
            self.reply(chat_id, self.unknown_bot_hint(target_bot)).await;
            return;
        };

        let Some(sessions) = self.sessions_by_bot.get(&bot.id) else {
            self.note_request_chat(chat_id);
            self.pending_session_dispatches
                .entry(bot.id)
                .or_default()
                .push((
                    now,
                    PendingDispatch {
                        chat_id,
                        target_bot: bot.name.clone(),
                        text,
                        attachments,
                    },
                ));
            self.send_ws(ClientFrame::ListSessions { bot_id: bot.id })
                .await;
            return;
        };

        let pin = self.session_pin_for(chat_id, &bot.name);
        let active_session =
            pick_session(sessions, self.chat_thread(chat_id, bot.id), pin.as_deref()).cloned();

        let Some(session) = active_session else {
            self.reply(
                chat_id,
                format!("Bot @{} has no active session available.", bot.name),
            )
            .await;
            return;
        };

        self.note_request_chat(chat_id);
        self.session_origin_chat.insert(session.id, chat_id);
        self.continuity.note_sent(session.id, &chat_id.to_string());
        // The turn's first reply quotes the message that started it (the newest one; for a
        // debounced burst, its last message).
        match self.last_inbound_message.get(&chat_id) {
            Some(&message_id) => {
                self.pending_quote.insert(session.id, (chat_id, message_id));
            }
            None => {
                self.pending_quote.remove(&session.id);
            }
        }
        self.ensure_subscribed(session.id, session.last_seq).await;
        self.sent_text_in_turn.remove(&session.id);
        self.send_typing(chat_id).await;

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
        let mut lines = vec![format!("Bots ({}):", self.bots.len())];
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
                "• @{} [{}{}]{}",
                bot.name,
                bot.engine.display_name(),
                model_tag,
                default_tag
            ));
        }
        lines.join("\n")
    }

    fn format_threads_list(&self, chat_id: i64, bot_id: Uuid) -> String {
        let bot_name = self
            .bot_name_by_id(bot_id)
            .unwrap_or(&self.config.default_bot);
        let active_id = self.chat_thread(chat_id, bot_id);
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
                "No threads yet for @{bot_name}. Use /thread <title> to open a new thread."
            );
        }

        let mut lines = vec![format!("Threads for @{bot_name} ({}):", threads.len())];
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
        lines.push("Use /thread <title> to open one, or /main to return to main chat.".to_owned());
        lines.join("\n")
    }

    fn format_status(&self, chat_id: i64) -> String {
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
        let default_bot = self.default_bot_for(chat_id);
        lines.push(format!(
            "Bots: {} (default: @{default_bot})",
            self.bots.len(),
        ));
        if let Some(bot) = self.find_bot_by_name(&default_bot)
            && let Some(active_sid) = self.chat_thread(chat_id, bot.id)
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
// Background Tasks (WS Supervisor, Telegram Poller, Outbound Sender)
// ============================================================================

fn ws_backoff_delay(attempt: u32) -> Duration {
    let idx = (attempt as usize).min(WS_BACKOFF_MS.len().saturating_sub(1));
    Duration::from_millis(WS_BACKOFF_MS[idx])
}

fn poll_backoff_delay(attempt: u32) -> Duration {
    let idx = (attempt as usize).min(POLL_BACKOFF_SECS.len().saturating_sub(1));
    Duration::from_secs(POLL_BACKOFF_SECS[idx])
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
                    client_name: "hespa-telegram".to_owned(),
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
                                        warn!(error = %err, "failed to decode ServerFrame");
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

fn spawn_telegram_poller(
    api: TelegramApi,
    tx: mpsc::Sender<TgUpdate>,
    mut shutdown_rx: watch::Receiver<bool>,
    status: PlatformStatus,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut offset: Option<i64> = None;
        let mut attempt: u32 = 0;

        loop {
            if *shutdown_rx.borrow() {
                break;
            }

            let poll_res = tokio::select! {
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                    continue;
                }
                res = api.get_updates(offset, TELEGRAM_POLL_TIMEOUT_SECS) => res,
            };

            match poll_res {
                Ok(updates) => {
                    attempt = 0;
                    status.connected();
                    for update in updates {
                        offset = Some(update.update_id.saturating_add(1));
                        if tx.send(update).await.is_err() {
                            return;
                        }
                    }
                }
                Err(err) => {
                    let delay = poll_backoff_delay(attempt);
                    attempt = attempt.saturating_add(1);
                    warn!(error = %err, ?delay, "Telegram getUpdates failed; backing off");
                    status.degraded(format!("getUpdates failed: {err}"));
                    if sleep_or_shutdown(delay, &mut shutdown_rx).await {
                        break;
                    }
                }
            }
        }
    })
}

/// Notifies the bridge once a permission prompt is on screen so its buttons can be cleared.
async fn notify_telegram_prompt_sent(
    internal_tx: &mpsc::Sender<BridgeInternal>,
    request_id: Option<String>,
    chat_id: i64,
    message_id: Option<i64>,
    prompt_text: Option<&String>,
) {
    if let (Some(request_id), Some(message_id)) = (request_id, message_id) {
        let _ = internal_tx
            .send(BridgeInternal::PermissionMessageSent {
                request_id,
                chat_id,
                message_id,
                prompt_text: prompt_text.map(|t| t.trim().to_owned()).unwrap_or_default(),
            })
            .await;
    }
}

/// First delivery attempt; on failure only the undelivered chunks are queued for retry.
async fn send_or_enqueue_telegram(
    api: &TelegramApi,
    queue: &mut OutboundQueue,
    internal_tx: &mpsc::Sender<BridgeInternal>,
    item: OutboundItem,
    quote: Option<i64>,
) {
    let Ok(chat_id) = item.target.parse::<i64>() else {
        return;
    };
    let chunks = telegram_chunks(&item.text);
    match api
        .send_chunks(chat_id, &chunks, item.markup.as_ref(), quote)
        .await
    {
        Ok(message_id) => {
            notify_telegram_prompt_sent(
                internal_tx,
                item.request_id,
                chat_id,
                message_id,
                chunks.last(),
            )
            .await;
        }
        Err(err) => {
            warn!(chat_id, error = %err, "failed to send Telegram message; enqueueing for retry");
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
async fn retry_due_telegram_entries(
    api: &TelegramApi,
    queue: &mut OutboundQueue,
    internal_tx: &mpsc::Sender<BridgeInternal>,
    now: i64,
) {
    for entry in queue.due_entries(now) {
        let Ok(chat_id) = entry.target.parse::<i64>() else {
            queue.mark_delivered(entry.id);
            continue;
        };
        match api
            .send_chunks(chat_id, &entry.pending_chunks, entry.markup.as_ref(), None)
            .await
        {
            Ok(message_id) => {
                queue.mark_delivered(entry.id);
                notify_telegram_prompt_sent(
                    internal_tx,
                    entry.request_id,
                    chat_id,
                    message_id,
                    entry.pending_chunks.last(),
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
                log_telegram_retry_failure(&entry, &err, &outcome);
                if let RetryOutcome::DeadLettered(dead) = outcome {
                    let _ = internal_tx.send(BridgeInternal::DeadLetter(dead)).await;
                }
            }
        }
    }
}

fn log_telegram_retry_failure(entry: &OutboundEntry, err: &ChunkSendError, outcome: &RetryOutcome) {
    match outcome {
        RetryOutcome::DeadLettered(_) => warn!(
            chat_id = %entry.target,
            attempts = entry.attempts + 1,
            error = %err,
            "Telegram outbound message undeliverable after retry window; moved to dead letters"
        ),
        _ => warn!(
            chat_id = %entry.target,
            attempts = entry.attempts + 1,
            error = %err,
            "Telegram queued outbound retry failed"
        ),
    }
}

fn spawn_telegram_sender(
    api: TelegramApi,
    data_dir: PathBuf,
    mut rx: mpsc::Receiver<TgOutbound>,
    internal_tx: mpsc::Sender<BridgeInternal>,
    status: PlatformStatus,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut outbound_queue = OutboundQueue::open(&data_dir, "telegram", telegram_chunks);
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
                    retry_due_telegram_entries(&api, &mut outbound_queue, &internal_tx, now_epoch_secs()).await;
                    status.set_outbound_pending(outbound_queue.len());
                    continue;
                }
            };
            match job {
                TgOutbound::SendMessage {
                    chat_id,
                    text,
                    reply_markup,
                    perm_request_id,
                    quote,
                } => {
                    let markup = reply_markup
                        .as_ref()
                        .and_then(|m| serde_json::to_value(m).ok());
                    let item = match (perm_request_id, markup) {
                        (Some(request_id), Some(markup)) => OutboundItem::permission_prompt(
                            chat_id.to_string(),
                            None,
                            text,
                            request_id,
                            markup,
                        ),
                        (_, markup) => OutboundItem {
                            markup,
                            ..OutboundItem::message(chat_id.to_string(), None, text)
                        },
                    };
                    send_or_enqueue_telegram(&api, &mut outbound_queue, &internal_tx, item, quote)
                        .await;
                    status.set_outbound_pending(outbound_queue.len());
                }
                TgOutbound::InboxDigest { chat_id, text } => {
                    let item = OutboundItem::inbox_digest(chat_id.to_string(), None, text);
                    send_or_enqueue_telegram(&api, &mut outbound_queue, &internal_tx, item, None)
                        .await;
                    status.set_outbound_pending(outbound_queue.len());
                }
                TgOutbound::DropPermissionPrompt { request_id } => {
                    let dropped = outbound_queue.drop_permission_prompt(&request_id);
                    if dropped > 0 {
                        debug!(%request_id, dropped, "dropped queued Telegram permission prompt resolved elsewhere");
                    }
                }
                TgOutbound::ClearReplyMarkup {
                    chat_id,
                    message_id,
                } => {
                    if let Err(err) = api.clear_reply_markup(chat_id, message_id).await {
                        debug!(
                            chat_id,
                            message_id,
                            error = %err,
                            "failed to clear Telegram inline keyboard markup"
                        );
                    }
                }
                TgOutbound::EditMessage {
                    chat_id,
                    message_id,
                    text,
                    reply_markup,
                } => {
                    let markup = reply_markup
                        .as_ref()
                        .and_then(|m| serde_json::to_value(m).ok());
                    if let Err(err) = api
                        .edit_message_text(chat_id, message_id, &text, markup.as_ref())
                        .await
                    {
                        debug!(
                            chat_id,
                            message_id,
                            error = %err,
                            "failed to edit Telegram prompt message"
                        );
                    }
                }
                TgOutbound::SendTyping { chat_id } => {
                    if let Err(err) = api.send_chat_action(chat_id, "typing").await {
                        debug!(chat_id, error = %err, "failed to send Telegram typing action");
                    }
                }
                TgOutbound::SendVoice {
                    chat_id,
                    filename,
                    mime_type,
                    bytes,
                    is_opus,
                } => {
                    let (method, field) = if is_opus {
                        ("sendVoice", "voice")
                    } else {
                        ("sendAudio", "audio")
                    };
                    if let Err(err) = api
                        .send_multipart_file(
                            method, field, chat_id, &filename, &mime_type, &bytes, None,
                        )
                        .await
                    {
                        warn!(chat_id, error = %err, "failed to send spoken reply");
                    }
                }
                TgOutbound::SendFile {
                    chat_id,
                    filename,
                    mime_type,
                    bytes,
                    caption,
                    is_photo,
                } => {
                    let size_bytes = bytes.len() as u64;
                    let size_check = check_upload_size(size_bytes, TELEGRAM_MAX_UPLOAD_BYTES);
                    let res = match size_check {
                        Ok(()) => {
                            if is_photo
                                && should_send_telegram_as_photo(&filename, &mime_type, size_bytes)
                            {
                                api.send_photo_bytes(
                                    chat_id,
                                    &filename,
                                    &mime_type,
                                    &bytes,
                                    caption.as_deref(),
                                )
                                .await
                            } else {
                                api.send_document_bytes(
                                    chat_id,
                                    &filename,
                                    &mime_type,
                                    &bytes,
                                    caption.as_deref(),
                                )
                                .await
                            }
                        }
                        Err(reason) => Err(ChannelError::TelegramApi {
                            description: reason,
                        }),
                    };
                    if let Err(err) = res {
                        warn!(chat_id, %filename, error = %err, "failed to upload Telegram file");
                        let fallback = format!("Failed to upload `{filename}`: {err}");
                        let _ = api.send_message(chat_id, &fallback, None).await;
                    }
                }
                TgOutbound::SendDeliverables { chat_id, files } => {
                    for file in files {
                        if let Err(reason) =
                            check_upload_size(file.size_bytes, TELEGRAM_MAX_UPLOAD_BYTES)
                        {
                            let _ = api
                                .send_message(
                                    chat_id,
                                    &format_deliverable_fallback(&file, &reason),
                                    None,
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
                                            chat_id,
                                            &format_deliverable_fallback(&file, &err.to_string()),
                                            None,
                                        )
                                        .await;
                                    continue;
                                }
                            };
                        let actual_size = bytes.len() as u64;
                        if let Err(reason) =
                            check_upload_size(actual_size, TELEGRAM_MAX_UPLOAD_BYTES)
                        {
                            let _ = api
                                .send_message(
                                    chat_id,
                                    &format_deliverable_fallback(&file, &reason),
                                    None,
                                )
                                .await;
                            continue;
                        }
                        let upload_res = if file.kind == DeliverableKind::Image
                            && should_send_telegram_as_photo(
                                &file.filename,
                                &file.mime_type,
                                actual_size,
                            ) {
                            api.send_photo_bytes(
                                chat_id,
                                &file.filename,
                                &file.mime_type,
                                &bytes,
                                Some(&file.filename),
                            )
                            .await
                        } else {
                            api.send_document_bytes(
                                chat_id,
                                &file.filename,
                                &file.mime_type,
                                &bytes,
                                Some(&file.filename),
                            )
                            .await
                        };
                        if let Err(err) = upload_res {
                            warn!(
                                chat_id,
                                filename = %file.filename,
                                error = %err,
                                "failed to upload Telegram deliverable; sending text fallback"
                            );
                            let _ = api
                                .send_message(
                                    chat_id,
                                    &format_deliverable_fallback(&file, &err.to_string()),
                                    None,
                                )
                                .await;
                        }
                    }
                }
                TgOutbound::AnswerCallback {
                    callback_query_id,
                    text,
                } => {
                    if let Err(err) = api
                        .answer_callback_query(&callback_query_id, text.as_deref())
                        .await
                    {
                        warn!(error = %err, "failed to answer Telegram callback_query");
                    }
                }
            }
        }
    })
}

// ============================================================================
// Unit Tests (Pure, Offline, Deterministic)
// ============================================================================

#[cfg(test)]
#[path = "telegram_tests.rs"]
mod tests;
