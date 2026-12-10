//! First-class Slack Socket Mode + Web API bridge for Hespa.
//!
//! Connects simultaneously to Slack Socket Mode (`apps.connections.open` using
//! `app_token_env` `xapp-...`) and the local Hespa daemon over WebSocket (`/ws`)
//! speaking the exact same `ClientFrame` / `ServerFrame` v5 wire protocol as
//! `hespa-tui`, `TelegramBridge`, and `DiscordBridge`.
//!
//! Features:
//! - Socket Mode WebSocket envelope acks (`{"envelope_id": "..."}`) and automatic reconnect
//! - `events_api` `message` & `app_mention` routing with thread replies (`thread_ts`)
//! - Interactive Block Kit permission buttons (`block_actions` -> `RespondPermission` + `chat.update` clearing buttons)
//! - Strict `allowed_channel_ids` allowlist + fail-closed DM pairing UX
//! - Full Hespa slash commands (`/bots`, `/threads`, `/thread`, `/main`, `/stop`, `/model`,
//!   `/effort`, `/mode`, `/memory`, `/goal`, `/loop`, `/btw`, `/bg`, `/kanban`, `/save`, `/needs`, `/status`, `/help`)
//! - HTTP 429 `Retry-After` retry loop, durable disk-backed `OutboundQueue`, `CollectDebouncer`,
//!   deliverable uploads, `ServerFrame::Replay` missed-reply delivery, and Bearer daemon WS auth.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use hespa_proto::prompts::{PromptKind, describe_suggestions, parse_questions, plan_markdown};
use hespa_proto::{
    Attachment, Bot, ChannelDelivery, ChannelKind, ChannelRoute, ClientFrame, DeliverableFile,
    EngineAvailability, EventPayload, FEATURE_CHANNEL_DELIVERY, FEATURE_IDENTITY_LINKS,
    FEATURE_INTERACTIVE_PROMPTS, InboxMode, KanbanWorkspaceMode, PROTOCOL_VERSION,
    PermissionBehavior, PostfachItem, ServerFrame, Session, SessionEvent, SessionKind, SlackConfig,
    UpdateBotSpec,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message;
use tracing::{debug, error, info, warn};
use uuid::Uuid;

use crate::common::{
    BotUpdateKind, ChatRouter, CollectDebouncer, MAX_INBOUND_ATTACHMENT_BYTES,
    MAX_RATE_LIMIT_ATTEMPTS, MEMORY_RECALL_LIMIT, PAIRING_REQUEST_COOLDOWN, PENDING_WAITER_TTL,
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
    ButtonStyle, PendingPrompt, PromptAction, PromptBody, PromptButton, PromptTracker,
    PromptUpdate, TextStyle, always_allow_label, compose_message, decode_prompt_action,
    is_answer_candidate, permission_decision_label, plan_buttons, question_buttons,
    remote_decision_note, render_plan_text, render_question_text, withdrawn_note,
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

/// Slack Web API base URL.
const SLACK_API_BASE: &str = "https://slack.com/api";

/// Safe per-message character limit below Slack's ~4,000-char block/section guidance.
pub const SLACK_CHUNK_LIMIT: usize = 3_800;

/// Maximum upload size for Slack deliverables (20 MiB).
pub const SLACK_MAX_UPLOAD_BYTES: u64 = 20 * 1024 * 1024;

/// HTTP client timeout for Slack Web API calls.
const HTTP_TIMEOUT_SECS: u64 = 30;

/// Local daemon WebSocket heartbeat interval.
const WS_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);

/// Exponential backoff ladder for local daemon WebSocket reconnects (milliseconds).
const WS_BACKOFF_MS: &[u64] = &[500, 1_000, 2_000, 5_000, 10_000];

/// Exponential backoff ladder for Slack Socket Mode reconnects (seconds).
const SOCKET_BACKOFF_SECS: &[u64] = &[1, 2, 5, 10, 30];

/// Maximum number of seen permission IDs tracked to avoid duplicate Block Kit prompts.
const MAX_SEEN_PERMISSIONS: usize = 1_024;

/// Block Kit button text max length (75 chars).
pub const SLACK_BUTTON_LABEL_MAX_CHARS: usize = 75;

/// Safe Block Kit `section` text length (hard limit 3,000 chars).
const SLACK_SECTION_MAX_CHARS: usize = 2_900;

/// Block Kit limits: 25 elements per `actions` block, 50 blocks per message.
const SLACK_MAX_ACTION_ELEMENTS: usize = 25;
const SLACK_MAX_BLOCKS: usize = 50;

/// Plan characters shown in a plan review message (head kept, rest truncated).
const SLACK_PLAN_MAX_CHARS: usize = 2_400;

/// Budget for a freshly posted question prompt (leaves room for progress lines).
const SLACK_PROMPT_BASE_MAX_CHARS: usize = 2_500;

// ============================================================================
// Secret Token Wrapper
// ============================================================================

/// In-memory Slack token wrapper (`xoxb-...` or `xapp-...`) that always redacts in `Debug`.
#[derive(Clone)]
struct SlackToken(String);

impl SlackToken {
    fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SlackToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

// ============================================================================
// Pure Helpers (Auth, Mention Stripping, Routing, Chunking, Commands, Block Kit)
// ============================================================================

/// Returns `true` only when `channel_id` is explicitly present in `allowed_channel_ids`.
///
/// An empty allowlist rejects every incoming channel (fail-closed until paired).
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

/// Strips leading Slack `<@U...>` / `<@W...>` user mentions from `app_mention` messages
/// so `@bot` routing and `/commands` work cleanly when the Slack app is mentioned.
#[must_use]
pub fn strip_slack_mentions(text: &str) -> &str {
    let mut rest = text.trim();
    while let Some(after_open) = rest.strip_prefix("<@") {
        let Some(close_idx) = after_open.find('>') else {
            break;
        };
        let inner = &after_open[..close_idx];
        if inner.is_empty()
            || !inner
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '|' || c == '-')
        {
            break;
        }
        rest = after_open[close_idx + 1..].trim_start_matches([':', ',', ' ', '\t']);
    }
    rest
}

/// Parses an optional `@botname` prefix from an incoming Slack message (after stripping
/// Slack `<@U...>` mentions).
#[must_use]
pub fn parse_bot_routing<'a>(text: &'a str, default_bot: &'a str) -> (&'a str, &'a str) {
    crate::common::parse_bot_routing(strip_slack_mentions(text), default_bot)
}

/// Splits `text` into UTF-8 safe chunks preserving fenced code blocks across boundaries.
#[must_use]
pub fn split_slack_message(text: &str, max_chars: usize) -> Vec<String> {
    crate::common::split_message(text, max_chars)
}

/// Outbound queue chunker: Slack-sized chunks of `text`.
fn slack_chunks(text: &str) -> Vec<String> {
    split_slack_message(text, SLACK_CHUNK_LIMIT)
}

/// Interactive permission action encoded in Slack Block Kit button `value`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlackPermAction {
    Once,
    Always,
    Deny,
}

impl SlackPermAction {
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
                reason: Some("Denied via Slack".to_owned()),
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

/// Decoded permission button payload from a Slack `block_actions` interaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlackPermPayload {
    pub action: SlackPermAction,
    pub session_id: Uuid,
    pub request_id: String,
}

/// Encodes a Slack Block Kit button value as `perm:<action>:<sid>:<req_id>`.
#[must_use]
pub fn encode_perm_value(action: SlackPermAction, session_id: Uuid, request_id: &str) -> String {
    format!(
        "perm:{}:{}:{request_id}",
        action.as_str(),
        session_id.simple()
    )
}

/// Decodes a Slack Block Kit button value `perm:<action>:<sid>:<req_id>`.
#[must_use]
pub fn decode_perm_value(value: &str) -> Option<SlackPermPayload> {
    let mut parts = value.splitn(4, ':');
    if parts.next()? != "perm" {
        return None;
    }
    let action = SlackPermAction::parse_str(parts.next()?)?;
    let sid = Uuid::parse_str(parts.next()?).ok()?;
    let request_id = parts.next()?;
    if request_id.is_empty() {
        return None;
    }
    Some(SlackPermPayload {
        action,
        session_id: sid,
        request_id: request_id.to_owned(),
    })
}

/// Builds Slack Block Kit blocks for an interactive permission prompt (section + buttons).
///
/// The "Always" button is offered only when the engine suggested rules; `always_label`
/// carries its (description-bearing) label.
#[must_use]
pub fn build_permission_blocks(
    prompt_text: &str,
    session_id: Uuid,
    request_id: &str,
    always_label: Option<&str>,
) -> Value {
    let section_text = crate::common::truncate_chars(prompt_text, SLACK_SECTION_MAX_CHARS);
    let mut elements = vec![json!({
        "type": "button",
        "text": { "type": "plain_text", "text": "Allow Once" },
        "style": "primary",
        "action_id": "hespa_perm_once",
        "value": encode_perm_value(SlackPermAction::Once, session_id, request_id)
    })];
    if let Some(label) = always_label {
        elements.push(json!({
            "type": "button",
            "text": { "type": "plain_text", "text": label },
            "action_id": "hespa_perm_always",
            "value": encode_perm_value(SlackPermAction::Always, session_id, request_id)
        }));
    }
    elements.push(json!({
        "type": "button",
        "text": { "type": "plain_text", "text": "Deny" },
        "style": "danger",
        "action_id": "hespa_perm_deny",
        "value": encode_perm_value(SlackPermAction::Deny, session_id, request_id)
    }));
    json!([
        {
            "type": "section",
            "text": {
                "type": "mrkdwn",
                "text": section_text
            }
        },
        {
            "type": "actions",
            "block_id": format!("hespa_perm_{}", session_id.simple()),
            "elements": elements
        }
    ])
}

/// Builds Block Kit blocks for a question / plan prompt: the text section plus one `actions`
/// block per button group (question / plan), within Slack's element and block limits.
#[must_use]
fn build_prompt_blocks(text: &str, token: &str, groups: &[Vec<PromptButton>]) -> Value {
    let mut blocks = vec![json!({
        "type": "section",
        "text": {
            "type": "mrkdwn",
            "text": crate::common::truncate_chars(text, SLACK_SECTION_MAX_CHARS)
        }
    })];
    for (gi, group) in groups
        .iter()
        .enumerate()
        .take(SLACK_MAX_BLOCKS.saturating_sub(1))
    {
        let elements: Vec<Value> = group
            .iter()
            .take(SLACK_MAX_ACTION_ELEMENTS)
            .enumerate()
            .map(|(bi, b)| {
                let mut el = json!({
                    "type": "button",
                    "text": { "type": "plain_text", "text": b.label },
                    "action_id": format!("hespa_prompt_{gi}_{bi}"),
                    "value": b.data,
                });
                if b.style == ButtonStyle::Primary {
                    el["style"] = json!("primary");
                }
                el
            })
            .collect();
        if elements.is_empty() {
            continue;
        }
        blocks.push(json!({
            "type": "actions",
            "block_id": format!("hespa_prompt_{token}_{gi}"),
            "elements": elements,
        }));
    }
    Value::Array(blocks)
}

/// Current blocks of an open question / plan prompt (progress included).
fn open_prompt_blocks(prompt: &PendingPrompt<SlackTarget>) -> (String, Value) {
    let status = prompt.status_text(TextStyle::Slack);
    let text = compose_message(
        &prompt.base_text,
        status.as_deref(),
        SLACK_SECTION_MAX_CHARS,
    );
    let groups = match &prompt.body {
        PromptBody::Question { questions, answers } => question_buttons(
            &prompt.token,
            questions,
            answers,
            SLACK_BUTTON_LABEL_MAX_CHARS,
        ),
        PromptBody::Plan { .. } => vec![plan_buttons(&prompt.token)],
    };
    let blocks = build_prompt_blocks(&text, &prompt.token, &groups);
    (text, blocks)
}

/// Blocks of a closed prompt: its text plus the outcome note, no buttons.
#[must_use]
fn build_closed_prompt_blocks(base_text: &str, note: &str) -> (String, Value) {
    let text = compose_message(base_text, Some(note), SLACK_SECTION_MAX_CHARS);
    let blocks = json!([
        {
            "type": "section",
            "text": {
                "type": "mrkdwn",
                "text": text
            }
        }
    ]);
    (text, blocks)
}

/// Builds a resolved Block Kit message payload with all interactive buttons removed.
#[must_use]
pub fn build_resolved_permission_blocks(base_text: &str, decision_label: &str) -> Value {
    let summary = format!(
        "{}\n\n*Decision:* {decision_label}",
        crate::common::truncate_chars(base_text.trim(), 2_700)
    );
    json!([
        {
            "type": "section",
            "text": {
                "type": "mrkdwn",
                "text": summary
            }
        }
    ])
}

/// Builds the mandatory Socket Mode envelope acknowledgment JSON payload.
#[must_use]
pub fn build_envelope_ack(envelope_id: &str) -> String {
    json!({ "envelope_id": envelope_id }).to_string()
}

/// Built-in Slack slash-style commands handled directly by the bridge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlackCommand {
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

/// Parses a built-in Hespa slash command (after stripping any leading Slack `<@U...>` mention).
#[must_use]
pub fn parse_command(text: &str) -> Option<SlackCommand> {
    let trimmed = strip_slack_mentions(text);
    if !trimmed.starts_with('/') {
        return None;
    }

    let split_idx = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
    let cmd = &trimmed[..split_idx];
    let arg = trimmed[split_idx..].trim();

    match cmd.to_ascii_lowercase().as_str() {
        "/bots" => Some(SlackCommand::Bots),
        "/threads" => {
            let bot_name = if arg.is_empty() {
                None
            } else {
                Some(arg.trim_start_matches('@').to_owned())
            };
            Some(SlackCommand::Threads { bot_name })
        }
        "/thread" => Some(SlackCommand::Thread {
            title: arg.to_owned(),
        }),
        "/main" => Some(SlackCommand::Main),
        "/stop" | "/cancel" => {
            let target_bot = if arg.is_empty() {
                None
            } else {
                Some(arg.trim_start_matches('@').to_owned())
            };
            Some(SlackCommand::Stop { target_bot })
        }
        "/model" => Some(SlackCommand::Model {
            arg: arg.to_owned(),
        }),
        "/effort" => Some(SlackCommand::Effort {
            arg: arg.to_owned(),
        }),
        "/mode" => Some(SlackCommand::Mode {
            arg: arg.to_owned(),
        }),
        "/memory" => Some(SlackCommand::Memory {
            query: arg.to_owned(),
        }),
        "/goal" => Some(SlackCommand::Goal {
            arg: arg.to_owned(),
        }),
        "/loop" => Some(SlackCommand::Loop {
            arg: arg.to_owned(),
        }),
        "/btw" => Some(SlackCommand::Btw {
            question: arg.to_owned(),
        }),
        "/bg" => Some(SlackCommand::Bg {
            prompt: arg.to_owned(),
        }),
        "/kanban" => Some(SlackCommand::Kanban {
            arg: arg.to_owned(),
        }),
        "/save" => Some(SlackCommand::Save {
            arg: arg.to_owned(),
        }),
        "/needs" => Some(SlackCommand::Needs {
            arg: arg.to_owned(),
        }),
        "/voice" => Some(SlackCommand::Voice {
            arg: arg.to_owned(),
        }),
        "/status" => Some(SlackCommand::Status),
        "/help" => Some(SlackCommand::Help),
        _ => None,
    }
}

/// Formats a Postfach / Inbox item as a compact Slack digest.
#[must_use]
pub fn format_postfach_digest(
    item: &PostfachItem,
    bot_name: Option<&str>,
    priority: hespa_proto::NotifyPriority,
) -> String {
    let source = bot_name.map(|n| format!(" [@{n}]")).unwrap_or_default();
    let badge = match priority.channel_badge() {
        "" => String::new(),
        b => format!("{b} · "),
    };
    let summary = item.summary.trim();
    if summary.is_empty() {
        format!("*{badge}Inbox{source}:* {}", item.title)
    } else {
        format!("*{badge}Inbox{source}:* {}\n{summary}", item.title)
    }
}

/// Escapes Slack's control characters (`&`, `<`, `>`) so job output cannot trigger
/// `<!channel>`-style mentions or links.
fn slack_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Formats targeted job output (`ChannelDelivery`) for Slack (mrkdwn, escaped; long
/// bodies are chunked by the sender).
#[must_use]
pub fn format_channel_delivery(delivery: &ChannelDelivery, bot_name: Option<&str>) -> String {
    let source = bot_name.map(|n| format!(" [@{n}]")).unwrap_or_default();
    let title = slack_escape(delivery.title.trim());
    let header = if title.is_empty() {
        format!("*Hespa{source}*")
    } else {
        format!("*{title}*{source}")
    };
    let body = slack_escape(delivery.text.trim());
    if body.is_empty() {
        header
    } else {
        format!("{header}\n{body}")
    }
}

/// Slack direct-message channel ids start with `D`.
fn is_slack_dm_channel(channel_id: &str) -> bool {
    channel_id.trim().starts_with('D')
}

// ============================================================================
// Socket Mode Envelope Parsing
// ============================================================================

/// Parsed Slack Socket Mode envelope delivered over WebSocket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlackSocketEvent {
    /// Inbound user message (`events_api` `message` or `app_mention`).
    Message(SlackInboundMessage),
    /// Block Kit permission button click (`interactive` `block_actions`).
    BlockAction(SlackBlockAction),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlackInboundMessage {
    pub channel_id: String,
    pub channel_type: Option<String>,
    pub user_id: String,
    pub text: String,
    pub ts: String,
    pub thread_ts: Option<String>,
    /// Audio files shared with the message (transcribed by the shared voice module).
    pub audio_files: Vec<SlackInboundFile>,
}

/// An audio file attached to an inbound Slack message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlackInboundFile {
    pub name: String,
    pub mimetype: Option<String>,
    pub url: String,
    pub size: u64,
}

impl SlackInboundMessage {
    /// Returns `true` when this message arrived in a direct message (`im` / `D...`).
    #[must_use]
    pub fn is_dm(&self) -> bool {
        self.channel_type
            .as_deref()
            .is_some_and(|t| t.eq_ignore_ascii_case("im"))
            || self.channel_id.starts_with('D')
    }

    /// Thread timestamp to reply under (existing thread or parent message ts for mentions in channels).
    #[must_use]
    pub fn reply_thread_ts(&self) -> Option<String> {
        if let Some(ref thread) = self.thread_ts {
            return Some(thread.clone());
        }
        if !self.is_dm() && !self.ts.is_empty() {
            return Some(self.ts.clone());
        }
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlackBlockAction {
    pub channel_id: String,
    pub message_ts: Option<String>,
    pub message_text: Option<String>,
    pub user_id: String,
    pub action_id: String,
    pub value: String,
}

#[derive(Debug, Deserialize)]
struct RawSocketEnvelope {
    #[serde(default)]
    envelope_id: Option<String>,
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    payload: Value,
}

/// Parses a raw Slack Socket Mode WebSocket JSON frame into `(optional envelope_id, optional event, should_reconnect)`.
#[must_use]
pub fn parse_socket_envelope(raw: &str) -> (Option<String>, Option<SlackSocketEvent>, bool) {
    let Ok(env) = serde_json::from_str::<RawSocketEnvelope>(raw) else {
        return (None, None, false);
    };
    let envelope_id = env.envelope_id.filter(|id| !id.is_empty());

    match env.kind.as_str() {
        "disconnect" => (envelope_id, None, true),
        "hello" => (envelope_id, None, false),
        "events_api" => {
            let parsed = parse_events_api_payload(&env.payload);
            (envelope_id, parsed.map(SlackSocketEvent::Message), false)
        }
        "interactive" => {
            let parsed = parse_interactive_payload(&env.payload);
            (
                envelope_id,
                parsed.map(SlackSocketEvent::BlockAction),
                false,
            )
        }
        _ => (envelope_id, None, false),
    }
}

fn parse_events_api_payload(payload: &Value) -> Option<SlackInboundMessage> {
    let event = payload.get("event")?;
    let event_type = event.get("type")?.as_str()?;
    if event_type != "message" && event_type != "app_mention" {
        return None;
    }

    // Ignore bot/system messages to prevent echo loops.
    if event.get("bot_id").is_some_and(|v| !v.is_null()) {
        return None;
    }
    if let Some(subtype) = event.get("subtype").and_then(Value::as_str)
        && subtype != "file_share"
    {
        return None;
    }

    let channel_id = event.get("channel")?.as_str()?.trim().to_owned();
    if channel_id.is_empty() {
        return None;
    }
    let user_id = event
        .get("user")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_owned();
    let text = event
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let ts = event
        .get("ts")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let thread_ts = event
        .get("thread_ts")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let channel_type = event
        .get("channel_type")
        .and_then(Value::as_str)
        .map(str::to_owned);

    let audio_files = parse_audio_files(event);

    Some(SlackInboundMessage {
        channel_id,
        channel_type,
        user_id,
        text,
        ts,
        thread_ts,
        audio_files,
    })
}

/// Audio entries of a message's `files` array (needs the `files:read` scope to download).
fn parse_audio_files(event: &Value) -> Vec<SlackInboundFile> {
    let Some(files) = event.get("files").and_then(Value::as_array) else {
        return Vec::new();
    };
    files
        .iter()
        .filter_map(|f| {
            let name = f
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("audio")
                .to_owned();
            let mimetype = f.get("mimetype").and_then(Value::as_str).map(str::to_owned);
            if !hespa_voice::is_audio(&name, mimetype.as_deref()) {
                return None;
            }
            let url = f
                .get("url_private_download")
                .or_else(|| f.get("url_private"))
                .and_then(Value::as_str)?
                .to_owned();
            let size = f.get("size").and_then(Value::as_u64).unwrap_or(0);
            Some(SlackInboundFile {
                name,
                mimetype,
                url,
                size,
            })
        })
        .collect()
}

fn parse_interactive_payload(payload: &Value) -> Option<SlackBlockAction> {
    if payload.get("type").and_then(Value::as_str) != Some("block_actions") {
        return None;
    }
    let channel_id = payload
        .get("channel")
        .and_then(|c| c.get("id"))
        .and_then(Value::as_str)?
        .trim()
        .to_owned();
    if channel_id.is_empty() {
        return None;
    }
    let user_id = payload
        .get("user")
        .and_then(|u| u.get("id"))
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_owned();
    let message_ts = payload
        .get("message")
        .and_then(|m| m.get("ts"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let message_text = payload
        .get("message")
        .and_then(|m| m.get("text"))
        .and_then(Value::as_str)
        .map(str::to_owned);

    let first_action = payload.get("actions")?.as_array()?.first()?;
    let action_id = first_action
        .get("action_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let value = first_action
        .get("value")
        .and_then(Value::as_str)?
        .to_owned();

    Some(SlackBlockAction {
        channel_id,
        message_ts,
        message_text,
        user_id,
        action_id,
        value,
    })
}

// ============================================================================
// Slack Web API Client (with HTTP 429 Retry-After handling)
// ============================================================================

#[derive(Clone)]
struct SlackApi {
    http: reqwest::Client,
    base_url: String,
    bot_token: SlackToken,
    app_token: SlackToken,
}

impl fmt::Debug for SlackApi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SlackApi")
            .field("base_url", &self.base_url)
            .field("bot_token", &self.bot_token)
            .field("app_token", &self.app_token)
            .finish()
    }
}

impl SlackApi {
    fn new(bot_token: SlackToken, app_token: SlackToken) -> Result<Self, ChannelError> {
        Self::with_base_url(bot_token, app_token, SLACK_API_BASE.to_owned())
    }

    fn with_base_url(
        bot_token: SlackToken,
        app_token: SlackToken,
        base_url: String,
    ) -> Result<Self, ChannelError> {
        let mut builder =
            reqwest::Client::builder().timeout(Duration::from_secs(HTTP_TIMEOUT_SECS));
        if base_url.starts_with("http://127.0.0.1") || base_url.starts_with("http://localhost") {
            builder = builder.no_proxy();
        }
        let http = builder
            .build()
            .map_err(|e| ChannelError::Http(e.to_string()))?;
        Ok(Self {
            http,
            base_url: base_url.trim_end_matches('/').to_owned(),
            bot_token,
            app_token,
        })
    }

    /// Downloads a `url_private` file with the bot token (`files:read` scope).
    async fn download_private_file(
        &self,
        url: &str,
        dest_path: &Path,
        max_bytes: u64,
    ) -> Result<(PathBuf, u64), ChannelError> {
        let local = url.starts_with("http://127.0.0.1") || url.starts_with("http://localhost");
        if !url.starts_with("https://") && !local {
            return Err(ChannelError::SlackApi {
                description: "refusing non-HTTPS file URL".to_owned(),
            });
        }
        let resp = self
            .http
            .get(url)
            .bearer_auth(self.bot_token.as_str())
            .send()
            .await
            .map_err(|e| ChannelError::Http(e.without_url().to_string()))?;
        if !resp.status().is_success() {
            return Err(ChannelError::SlackApi {
                description: format!("file download failed with HTTP {}", resp.status()),
            });
        }
        let is_html = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("text/html"));
        if is_html {
            // Slack answers with its login page when the token lacks `files:read`.
            return Err(ChannelError::SlackApi {
                description: "file download returned HTML (add the `files:read` scope)".to_owned(),
            });
        }
        if let Some(len) = resp.content_length()
            && let Err(reason) = check_upload_size(len, max_bytes)
        {
            return Err(ChannelError::SlackApi {
                description: reason,
            });
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| ChannelError::Http(e.without_url().to_string()))?;
        let size = bytes.len() as u64;
        if let Err(reason) = check_upload_size(size, max_bytes) {
            return Err(ChannelError::SlackApi {
                description: reason,
            });
        }
        if let Some(parent) = dest_path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| ChannelError::Http(format!("create media dir: {e}")))?;
        }
        tokio::fs::write(dest_path, &bytes)
            .await
            .map_err(|e| ChannelError::Http(format!("write attachment: {e}")))?;
        Ok((dest_path.to_path_buf(), size))
    }

    async fn post_json(
        &self,
        method: &str,
        token: &SlackToken,
        body: &Value,
    ) -> Result<Value, ChannelError> {
        let url = format!("{}/{method}", self.base_url);
        for attempt in 0..MAX_RATE_LIMIT_ATTEMPTS {
            let resp = self
                .http
                .post(&url)
                .bearer_auth(token.as_str())
                .json(body)
                .send()
                .await
                .map_err(|e| ChannelError::Http(e.to_string()))?;

            let status = resp.status();
            if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                let retry_after = resp
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.trim().parse::<f64>().ok());
                if attempt + 1 < MAX_RATE_LIMIT_ATTEMPTS {
                    tokio::time::sleep(clamp_retry_after_secs(retry_after)).await;
                    continue;
                }
                return Err(ChannelError::RateLimited {
                    service: "Slack",
                    description: format!("HTTP 429 on `{method}` after retries"),
                    retry_after_secs: retry_after,
                });
            }

            let text = resp
                .text()
                .await
                .map_err(|e| ChannelError::Http(e.to_string()))?;
            if !status.is_success() {
                return Err(ChannelError::SlackApi {
                    description: format!("HTTP {status} calling `{method}`: {text}"),
                });
            }
            let parsed: Value =
                serde_json::from_str(&text).map_err(|e| ChannelError::SlackApi {
                    description: format!("invalid JSON from `{method}`: {e}"),
                })?;
            if parsed.get("ok").and_then(Value::as_bool) != Some(true) {
                let err_code = parsed
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown_error");
                return Err(ChannelError::SlackApi {
                    description: format!("Slack `{method}` error: {err_code}"),
                });
            }
            return Ok(parsed);
        }
        Err(ChannelError::SlackApi {
            description: format!("Slack `{method}` exhausted retry attempts"),
        })
    }

    /// Calls `apps.connections.open` using the `xapp-...` App-Level token to obtain a
    /// fresh Socket Mode `wss://...` URL.
    async fn open_socket_connection(&self) -> Result<String, ChannelError> {
        let resp = self
            .post_json("apps.connections.open", &self.app_token, &json!({}))
            .await?;
        let url = resp
            .get("url")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ChannelError::SlackApi {
                description: "apps.connections.open response missing `url`".to_owned(),
            })?;
        Ok(url.to_owned())
    }

    /// Sends a text message (automatically chunked) via `chat.postMessage`.
    async fn post_message(
        &self,
        channel: &str,
        thread_ts: Option<&str>,
        text: &str,
    ) -> Result<Option<String>, ChannelError> {
        self.post_chunks(channel, thread_ts, &slack_chunks(text), None)
            .await
            .map_err(|e| e.error)
    }

    /// Sends pre-split chunks via `chat.postMessage` (Block Kit `blocks` on the last one, with
    /// that chunk as notification fallback text) and returns the last `ts`. On failure reports
    /// how many chunks were already delivered.
    async fn post_chunks(
        &self,
        channel: &str,
        thread_ts: Option<&str>,
        chunks: &[String],
        blocks: Option<&Value>,
    ) -> Result<Option<String>, ChunkSendError> {
        let last_idx = chunks.len().saturating_sub(1);
        let mut last_ts = None;
        for (idx, chunk) in chunks.iter().enumerate() {
            let mut body = match blocks {
                Some(blocks) if idx == last_idx => json!({
                    "channel": channel,
                    "text": chunk,
                    "blocks": blocks,
                }),
                _ => json!({
                    "channel": channel,
                    "text": chunk,
                    "mrkdwn": true,
                }),
            };
            if let Some(ts) = thread_ts.filter(|s| !s.is_empty()) {
                body["thread_ts"] = json!(ts);
            }
            let resp = self
                .post_json("chat.postMessage", &self.bot_token, &body)
                .await
                .map_err(|error| ChunkSendError::new(idx, error))?;
            last_ts = resp.get("ts").and_then(Value::as_str).map(str::to_owned);
        }
        Ok(last_ts)
    }

    /// Updates an existing Slack message via `chat.update` (used to clear permission buttons).
    async fn update_message(
        &self,
        channel: &str,
        ts: &str,
        text: &str,
        blocks: &Value,
    ) -> Result<(), ChannelError> {
        let body = json!({
            "channel": channel,
            "ts": ts,
            "text": text,
            "blocks": blocks,
        });
        let _ = self
            .post_json("chat.update", &self.bot_token, &body)
            .await?;
        Ok(())
    }

    /// Uploads a file using Slack's modern 3-step external upload API
    /// (`files.getUploadURLExternal` -> raw POST -> `files.completeUploadExternal`).
    async fn upload_file_bytes(
        &self,
        channel: &str,
        thread_ts: Option<&str>,
        filename: &str,
        mime_type: &str,
        bytes: &[u8],
        initial_comment: Option<&str>,
    ) -> Result<(), ChannelError> {
        let safe_name = sanitize_filename(filename);
        let init_resp = self
            .post_json(
                "files.getUploadURLExternal",
                &self.bot_token,
                &json!({
                    "filename": safe_name,
                    "length": bytes.len(),
                }),
            )
            .await?;
        let upload_url = init_resp
            .get("upload_url")
            .and_then(Value::as_str)
            .ok_or_else(|| ChannelError::SlackApi {
                description: "files.getUploadURLExternal missing upload_url".to_owned(),
            })?;
        let file_id = init_resp
            .get("file_id")
            .and_then(Value::as_str)
            .ok_or_else(|| ChannelError::SlackApi {
                description: "files.getUploadURLExternal missing file_id".to_owned(),
            })?;

        let put_resp = self
            .http
            .post(upload_url)
            .header(reqwest::header::CONTENT_TYPE, mime_type)
            .body(bytes.to_vec())
            .send()
            .await
            .map_err(|e| ChannelError::Http(e.to_string()))?;
        if !put_resp.status().is_success() {
            return Err(ChannelError::SlackApi {
                description: format!("file upload PUT returned HTTP {}", put_resp.status()),
            });
        }

        let mut complete_body = json!({
            "files": [{ "id": file_id, "title": safe_name }],
            "channel_id": channel,
        });
        if let Some(ts) = thread_ts.filter(|s| !s.is_empty()) {
            complete_body["thread_ts"] = json!(ts);
        }
        if let Some(comment) = initial_comment.filter(|s| !s.is_empty()) {
            complete_body["initial_comment"] = json!(comment);
        }
        let _ = self
            .post_json(
                "files.completeUploadExternal",
                &self.bot_token,
                &complete_body,
            )
            .await?;
        Ok(())
    }
}

// ============================================================================
// Bridge Coordination Types
// ============================================================================

/// What the bridge state needs to fetch inbound audio files.
#[derive(Debug, Clone)]
struct SlackInboundMedia {
    api: SlackApi,
    media_dir: PathBuf,
    internal_tx: mpsc::Sender<SlackInternal>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SlackTarget {
    channel_id: String,
    thread_ts: Option<String>,
}

impl SlackTarget {
    fn channel_only(channel_id: impl Into<String>) -> Self {
        Self {
            channel_id: channel_id.into(),
            thread_ts: None,
        }
    }

    fn new(channel_id: impl Into<String>, thread_ts: Option<String>) -> Self {
        Self {
            channel_id: channel_id.into(),
            thread_ts,
        }
    }
}

#[derive(Debug)]
enum WsBridgeEvent {
    Connected,
    Disconnected,
    Frame(Box<ServerFrame>),
}

#[derive(Debug)]
enum SlackOutbound {
    Message {
        channel_id: String,
        thread_ts: Option<String>,
        text: String,
    },
    PermissionPrompt {
        channel_id: String,
        thread_ts: Option<String>,
        request_id: String,
        fallback_text: String,
        blocks: Value,
    },
    UpdateMessage {
        channel_id: String,
        ts: String,
        text: String,
        blocks: Value,
    },
    File {
        channel_id: String,
        thread_ts: Option<String>,
        filename: String,
        mime_type: String,
        bytes: Vec<u8>,
        caption: Option<String>,
    },
    Deliverables {
        channel_id: String,
        thread_ts: Option<String>,
        files: Vec<DeliverableFile>,
    },
    /// A message with buttons that are not tied to one permission prompt (`/needs`).
    BlocksMessage {
        channel_id: String,
        thread_ts: Option<String>,
        fallback_text: String,
        blocks: Value,
    },
    /// Inbox digest push (retried, but never reported back to the Inbox when undeliverable).
    InboxDigest { channel_id: String, text: String },
    /// The permission was resolved elsewhere: drop any queued retry of its prompt.
    DropPermissionPrompt { request_id: String },
}

#[derive(Debug)]
enum SlackInternal {
    PermissionMessageSent {
        request_id: String,
        channel_id: String,
        ts: String,
        prompt_text: String,
    },
    /// A queued outbound message exhausted its retry window.
    DeadLetter(Box<DeadLetter>),
    /// Inbound message whose audio files were downloaded and transcribed.
    DispatchMessage {
        target: SlackTarget,
        text: String,
        attachments: Vec<Attachment>,
    },
    ReplyNotice {
        target: SlackTarget,
        text: String,
    },
}

#[derive(Debug, Clone)]
struct PendingDispatch {
    target: SlackTarget,
    bot_name: String,
    text: String,
    attachments: Vec<Attachment>,
}

#[derive(Debug, Clone)]
struct DaemonInfo {
    daemon_version: String,
    host_name: String,
    engines: Vec<EngineAvailability>,
    active_goals: usize,
    active_loops: usize,
    kanban_open_count: usize,
    hooks_count: usize,
}

// ============================================================================
// SlackBridge Public Runner
// ============================================================================

/// Slack Socket Mode + Web API bridge connected to a Hespa daemon over WebSocket.
pub struct SlackBridge {
    ws_url: String,
    config: SlackConfig,
    data_dir: PathBuf,
    collect_debounce_ms: u64,
    routes: Vec<ChannelRoute>,
    api: SlackApi,
}

impl fmt::Debug for SlackBridge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SlackBridge")
            .field("ws_url", &self.ws_url)
            .field("config", &self.config)
            .field("data_dir", &self.data_dir)
            .field("collect_debounce_ms", &self.collect_debounce_ms)
            .field("routes", &self.routes)
            .field("api", &self.api)
            .finish()
    }
}

impl SlackBridge {
    /// Creates a new `SlackBridge`, loading `bot_token_env` (`xoxb-...`) and
    /// `app_token_env` (`xapp-...`) exclusively from environment variables.
    pub fn new(
        ws_url: String,
        config: SlackConfig,
        data_dir: PathBuf,
    ) -> Result<Self, ChannelError> {
        let bot_token = std::env::var(&config.bot_token_env)
            .ok()
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
            .ok_or_else(|| ChannelError::MissingBotToken {
                env_var: config.bot_token_env.clone(),
            })?;
        let app_token = std::env::var(&config.app_token_env)
            .ok()
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
            .ok_or_else(|| ChannelError::MissingBotToken {
                env_var: config.app_token_env.clone(),
            })?;

        let api = SlackApi::new(SlackToken(bot_token), SlackToken(app_token))?;
        Ok(Self {
            ws_url,
            config,
            data_dir,
            collect_debounce_ms: 0,
            routes: Vec::new(),
            api,
        })
    }

    /// Creates a new `SlackBridge` using already-resolved tokens (e.g. from `secret_cmd`).
    pub fn with_tokens(
        ws_url: String,
        config: SlackConfig,
        data_dir: PathBuf,
        bot_token: String,
        app_token: String,
    ) -> Result<Self, ChannelError> {
        let bot_trimmed = bot_token.trim().to_owned();
        if bot_trimmed.is_empty() {
            return Err(ChannelError::MissingBotToken {
                env_var: config.bot_token_env.clone(),
            });
        }
        let app_trimmed = app_token.trim().to_owned();
        if app_trimmed.is_empty() {
            return Err(ChannelError::MissingBotToken {
                env_var: config.app_token_env.clone(),
            });
        }
        let api = SlackApi::new(SlackToken(bot_trimmed), SlackToken(app_trimmed))?;
        Ok(Self {
            ws_url,
            config,
            data_dir,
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

    /// Configures `[[routes]]` (only Slack routes are kept): per-channel default bot,
    /// session pin and Inbox push targets.
    #[must_use]
    pub fn with_routes(mut self, routes: Vec<ChannelRoute>) -> Self {
        self.routes = routes
            .into_iter()
            .filter(|r| r.channel == ChannelKind::Slack)
            .collect();
        self
    }

    /// Runs the Slack Socket Mode bridge indefinitely until interrupted or shutdown.
    pub async fn run(self) -> Result<(), ChannelError> {
        let (_shutdown_tx, shutdown_rx) = watch::channel(false);
        self.run_until(shutdown_rx).await
    }

    /// Runs the Slack Socket Mode bridge until `shutdown_rx` transitions to `true`.
    pub async fn run_until(
        self,
        mut shutdown_rx: watch::Receiver<bool>,
    ) -> Result<(), ChannelError> {
        if self.config.allowed_channel_ids.is_empty() {
            warn!(
                "Slack bridge started with empty allowed_channel_ids; all incoming channels will be rejected until paired"
            );
        } else {
            info!(
                allowed_channels = self.config.allowed_channel_ids.len(),
                default_bot = %self.config.default_bot,
                push_postfach = self.config.push_postfach,
                "starting Slack Socket Mode bridge"
            );
            if self.config.allowed_user_ids.is_empty()
                && self
                    .config
                    .allowed_channel_ids
                    .iter()
                    .any(|c| !c.trim().starts_with('D'))
            {
                warn!(
                    "Slack allowlist contains shared channels but allowed_user_ids is empty: every channel member can prompt bots and answer permission buttons; set `allowed_user_ids` under `[slack]` to restrict"
                );
            }
        }

        let (ws_out_tx, ws_out_rx) = mpsc::channel::<ClientFrame>(128);
        let (ws_ev_tx, mut ws_ev_rx) = mpsc::channel::<WsBridgeEvent>(256);
        let (slack_in_tx, mut slack_in_rx) = mpsc::channel::<SlackSocketEvent>(128);
        let (slack_out_tx, slack_out_rx) = mpsc::channel::<SlackOutbound>(256);
        let (internal_tx, mut internal_rx) = mpsc::channel::<SlackInternal>(64);

        let auth_token = resolve_daemon_auth_token(Some(&self.data_dir));
        let ws_task = spawn_ws_supervisor(
            self.ws_url.clone(),
            auth_token,
            ws_out_rx,
            ws_ev_tx,
            shutdown_rx.clone(),
        );
        let platform_status = PlatformStatus::new(ChannelKind::Slack);
        let status_task = spawn_status_reporter(
            platform_status.clone(),
            ws_out_tx.clone(),
            shutdown_rx.clone(),
        );
        let socket_task = spawn_slack_socket_mode(
            self.api.clone(),
            slack_in_tx,
            shutdown_rx.clone(),
            platform_status.clone(),
        );
        let send_task = spawn_slack_sender(
            self.api.clone(),
            self.data_dir.clone(),
            slack_out_rx,
            internal_tx.clone(),
            platform_status.clone(),
        );

        let media_dir = self.data_dir.join("media");
        let mut state = SlackBridgeState::new(self.config, ws_out_tx, slack_out_tx)
            .with_debounce(self.collect_debounce_ms)
            .with_routes(self.routes)
            .with_platform_status(platform_status)
            .with_inbound_media(self.api.clone(), media_dir, internal_tx.clone());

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
                maybe_ev = slack_in_rx.recv() => {
                    match maybe_ev {
                        Some(SlackSocketEvent::Message(msg)) => {
                            state.handle_slack_message(msg).await;
                        }
                        Some(SlackSocketEvent::BlockAction(action)) => {
                            state.handle_block_action(action).await;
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
        socket_task.abort();
        status_task.abort();
        let _ = send_task.await;
        Ok(())
    }
}

// ============================================================================
// Pure State Machine (`SlackBridgeState` — fully testable offline!)
// ============================================================================

type PendingBotUpdateWaiters = HashMap<Uuid, Vec<(Instant, (SlackTarget, BotUpdateKind))>>;

struct SlackBridgeState {
    /// Platform status for the channel status view (`hespa channels`).
    platform_status: PlatformStatus,
    config: SlackConfig,
    /// Where per-channel `/voice` choices are stored (`None` in unit tests).
    voice_data_dir: Option<PathBuf>,
    /// Assistant text of running turns in channels with spoken replies on.
    voice_turns: VoiceTurnBuffer,
    /// Identity links and most-recent-surface delivery shared with the other bridges.
    continuity: ChatContinuity,
    ws_out_tx: mpsc::Sender<ClientFrame>,
    slack_out_tx: mpsc::Sender<SlackOutbound>,

    connected: bool,
    bots_loaded: bool,
    daemon_info: Option<DaemonInfo>,
    bots: Vec<Bot>,
    sessions_by_bot: HashMap<Uuid, Vec<Session>>,
    subscribed_sessions: HashSet<Uuid>,
    session_last_seq: HashMap<Uuid, i64>,
    session_origin_target: HashMap<Uuid, SlackTarget>,
    channel_active_thread: HashMap<(String, Uuid), Uuid>,
    sent_text_in_turn: HashSet<Uuid>,
    router: ChatRouter,

    pending_bot_dispatches: Vec<(Instant, PendingDispatch)>,
    pending_session_dispatches: HashMap<Uuid, Vec<(Instant, PendingDispatch)>>,
    pending_bots_cmd: Vec<(Instant, SlackTarget)>,
    pending_threads_cmd: HashMap<Uuid, Vec<(Instant, SlackTarget)>>,
    pending_thread_creates: HashMap<(Uuid, String), Vec<(Instant, SlackTarget)>>,
    pending_bot_updates: PendingBotUpdateWaiters,
    pending_memory_recalls: HashMap<String, Vec<(Instant, SlackTarget)>>,
    pending_goal_cmds: HashMap<Uuid, Vec<(Instant, SlackTarget)>>,
    pending_loop_cmds: HashMap<Uuid, Vec<(Instant, SlackTarget)>>,
    pending_btw_cmds: HashMap<Uuid, Vec<(Instant, SlackTarget)>>,
    pending_bg_starts: HashMap<Uuid, Vec<(Instant, SlackTarget)>>,
    pending_kanban_list: Vec<(Instant, SlackTarget)>,
    pending_kanban_create: Vec<(Instant, SlackTarget)>,
    pending_exports: HashMap<Uuid, Vec<(Instant, SlackTarget)>>,
    pending_needs_list: Vec<(Instant, SlackTarget)>,
    pending_needs_acts: HashMap<String, Vec<(Instant, SlackTarget)>>,
    needs_tokens: NeedsTokens,
    last_request_target: Option<(Instant, SlackTarget)>,

    seen_permissions: HashSet<String>,
    /// `request_id -> (channel_id, ts, prompt_text)` for clearing buttons on resolve.
    perm_messages: HashMap<String, (String, String, String)>,
    /// Notes (decision / withdrawn) of prompts resolved while queued or in flight.
    resolved_permissions: HashMap<String, String>,
    /// Interactive questions and plan reviews awaiting an answer.
    prompts: PromptTracker<SlackTarget>,

    debouncer: CollectDebouncer<SlackTarget>,
    pairing_requested_at: HashMap<String, Instant>,
    pending_pairing_replies: HashSet<String>,
    /// Downloads inbound audio files for transcription (`None` in unit tests).
    inbound_media: Option<SlackInboundMedia>,
}

impl SlackBridgeState {
    fn new(
        config: SlackConfig,
        ws_out_tx: mpsc::Sender<ClientFrame>,
        slack_out_tx: mpsc::Sender<SlackOutbound>,
    ) -> Self {
        Self {
            platform_status: PlatformStatus::new(ChannelKind::Slack),
            config,
            voice_data_dir: None,
            voice_turns: VoiceTurnBuffer::default(),
            continuity: ChatContinuity::new(ChannelKind::Slack),
            ws_out_tx,
            slack_out_tx,
            connected: false,
            bots_loaded: false,
            daemon_info: None,
            bots: Vec::new(),
            sessions_by_bot: HashMap::new(),
            subscribed_sessions: HashSet::new(),
            session_last_seq: HashMap::new(),
            session_origin_target: HashMap::new(),
            channel_active_thread: HashMap::new(),
            sent_text_in_turn: HashSet::new(),
            router: ChatRouter::new(ChannelKind::Slack, Vec::new()),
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
            last_request_target: None,
            seen_permissions: HashSet::new(),
            perm_messages: HashMap::new(),
            resolved_permissions: HashMap::new(),
            prompts: PromptTracker::default(),
            debouncer: CollectDebouncer::new(0),
            pairing_requested_at: HashMap::new(),
            pending_pairing_replies: HashSet::new(),
            inbound_media: None,
        }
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

    /// `/handoff slack` moved a session to `channel_id`: route the channel there and
    /// deliver replies.
    async fn retarget_chat(&mut self, channel_id: &str, bot_id: Uuid, session_id: Uuid) {
        if !self.check_authorized(channel_id) {
            return;
        }
        self.set_chat_thread(channel_id, bot_id, Some(session_id));
        self.session_origin_target
            .insert(session_id, SlackTarget::new(channel_id.to_owned(), None));
        self.continuity.note_sent(session_id, channel_id);
        if self.subscribed_sessions.insert(session_id) {
            let fallback_seq = self
                .sessions_by_bot
                .get(&bot_id)
                .and_then(|list| list.iter().find(|s| s.id == session_id))
                .map_or(0, |s| s.last_seq);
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

    fn voice_on(&self, target: &SlackTarget) -> bool {
        self.voice_data_dir.as_ref().is_some_and(|dir| {
            voice_reply::voice_enabled(dir, &voice_reply::chat_key("slack", &target.channel_id))
        })
    }

    /// Speaks a finished reply in the background and uploads it into the thread.
    fn spawn_voice_reply(&self, target: &SlackTarget, text: String) {
        let tx = self.slack_out_tx.clone();
        let target = target.clone();
        tokio::spawn(async move {
            let Some(audio) = voice_reply::speak_reply(&text).await else {
                return;
            };
            match tokio::fs::read(&audio.path).await {
                Ok(bytes) => {
                    let _ = tx
                        .send(SlackOutbound::File {
                            channel_id: target.channel_id,
                            thread_ts: target.thread_ts,
                            filename: audio.file_name(),
                            mime_type: audio.mime.to_owned(),
                            bytes,
                            caption: None,
                        })
                        .await;
                }
                Err(err) => warn!(error = %err, "could not read synthesized speech"),
            }
        });
    }

    fn with_inbound_media(
        mut self,
        api: SlackApi,
        media_dir: PathBuf,
        internal_tx: mpsc::Sender<SlackInternal>,
    ) -> Self {
        self.voice_data_dir = media_dir.parent().map(Path::to_path_buf);
        self.inbound_media = Some(SlackInboundMedia {
            api,
            media_dir,
            internal_tx,
        });
        self
    }

    /// Downloads and transcribes the audio files of `msg` in the background, then dispatches
    /// the transcript (plus `text`) via [`SlackInternal::DispatchMessage`].
    fn spawn_audio_dispatch(
        &self,
        target: SlackTarget,
        text: String,
        files: Vec<SlackInboundFile>,
    ) {
        let Some(media) = self.inbound_media.clone() else {
            return;
        };
        tokio::spawn(async move {
            let mut downloaded = Vec::new();
            let mut notices = Vec::new();
            for file in files {
                if file.size > 0
                    && let Err(reason) = check_upload_size(file.size, MAX_INBOUND_ATTACHMENT_BYTES)
                {
                    notices.push(format!("Skipped `{}`: {reason}", file.name));
                    continue;
                }
                let dest =
                    inbound_attachment_dest(&media.media_dir, "sl", Some(&file.name), "audio.m4a");
                match media
                    .api
                    .download_private_file(&file.url, &dest, MAX_INBOUND_ATTACHMENT_BYTES)
                    .await
                {
                    Ok((path, size)) => downloaded.push(build_attachment_from_download(
                        &path,
                        size,
                        file.mimetype.as_deref(),
                    )),
                    Err(err) => {
                        warn!(file = %file.name, error = %err, "failed to download Slack audio file");
                        notices.push(format!("Failed to download `{}`: {err}", file.name));
                    }
                }
            }
            let voice = hespa_voice::shared();
            let heard = transcribe_inbound_audio(&voice, &text, downloaded).await;
            notices.extend(heard.notices);
            if !notices.is_empty() {
                let _ = media
                    .internal_tx
                    .send(SlackInternal::ReplyNotice {
                        target: target.clone(),
                        text: notices.join("\n"),
                    })
                    .await;
            }
            if !heard.text.is_empty() || !heard.attachments.is_empty() {
                let _ = media
                    .internal_tx
                    .send(SlackInternal::DispatchMessage {
                        target,
                        text: heard.text,
                        attachments: heard.attachments,
                    })
                    .await;
            }
        });
    }

    fn with_debounce(mut self, debounce_ms: u64) -> Self {
        self.debouncer = CollectDebouncer::new(debounce_ms);
        self
    }

    fn with_routes(mut self, routes: Vec<ChannelRoute>) -> Self {
        self.router = ChatRouter::new(ChannelKind::Slack, routes);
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

    /// Inbox push targets: channels routed with `inbox = true`, else allowlisted DMs only.
    fn inbox_push_targets(&self) -> Vec<String> {
        let targets = self
            .router
            .inbox_targets(&self.config.allowed_channel_ids)
            .unwrap_or_else(|| {
                self.config
                    .allowed_channel_ids
                    .iter()
                    .filter(|c| is_slack_dm_channel(c))
                    .cloned()
                    .collect()
            });
        let mut unique: Vec<String> = Vec::with_capacity(targets.len());
        for channel_id in targets.into_iter().map(|c| c.trim().to_owned()) {
            if !channel_id.is_empty() && !unique.contains(&channel_id) {
                unique.push(channel_id);
            }
        }
        unique
    }

    async fn send_inbox_digest(&self, channel_id: String, text: String) {
        let _ = self
            .slack_out_tx
            .send(SlackOutbound::InboxDigest { channel_id, text })
            .await;
    }

    /// Targeted job output: an explicit channel must be allowlisted (fail closed); no
    /// channel means the Inbox push targets.
    async fn handle_channel_delivery(&self, delivery: ChannelDelivery) {
        if delivery.channel != ChannelKind::Slack {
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
                    "dropping Slack delivery to a channel that is not in allowed_channel_ids"
                );
                return;
            }
            None => self.inbox_push_targets(),
        };
        if targets.is_empty() {
            warn!(
                delivery_id = %delivery.id,
                "Slack delivery has no target: no DM channel in allowed_channel_ids and no route with inbox = true"
            );
            return;
        }
        let text = format_channel_delivery(&delivery, self.bot_name_by_id(delivery.bot_id));
        for channel_id in targets {
            self.send_inbox_digest(channel_id, text.clone()).await;
        }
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

    fn note_request_target(&mut self, target: &SlackTarget) {
        self.last_request_target = Some((Instant::now(), target.clone()));
    }

    /// Sends a Needs-You action for a local item; the result is replied to `target`.
    async fn request_needs_act(
        &mut self,
        target: &SlackTarget,
        item_id: String,
        action: hespa_proto::NeedsYouAction,
    ) {
        self.note_request_target(target);
        self.pending_needs_acts
            .entry(item_id.clone())
            .or_default()
            .push((Instant::now(), target.clone()));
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
            .last_request_target
            .as_ref()
            .is_some_and(|(ts, _)| now.saturating_duration_since(*ts) > PENDING_WAITER_TTL)
        {
            self.last_request_target = None;
        }
    }

    async fn send_ws(&self, frame: ClientFrame) {
        if let Err(err) = self.ws_out_tx.send(frame).await {
            warn!(error = %err, "failed to queue ClientFrame to daemon WS");
        }
    }

    async fn reply(&self, target: &SlackTarget, text: impl Into<String>) {
        let text = text.into();
        if text.trim().is_empty() {
            return;
        }
        let _ = self
            .slack_out_tx
            .send(SlackOutbound::Message {
                channel_id: target.channel_id.clone(),
                thread_ts: target.thread_ts.clone(),
                text,
            })
            .await;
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

    fn resolve_target_session(
        &self,
        channel_id: &str,
        bot_name: &str,
    ) -> Result<(Bot, Session), String> {
        let Some(bot) = self.find_bot_by_name(bot_name).cloned() else {
            return Err(self.unknown_bot_hint(bot_name));
        };
        let Some(sessions) = self.sessions_by_bot.get(&bot.id) else {
            return Err(format!("Sessions for @{} are still loading.", bot.name));
        };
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

    fn unknown_bot_hint(&self, name: &str) -> String {
        if self.bots.is_empty() {
            format!("Bot @{name} not found (no bots configured on daemon).")
        } else {
            let names: Vec<String> = self.bots.iter().map(|b| format!("@{}", b.name)).collect();
            format!("Bot @{name} not found. Available: {}", names.join(", "))
        }
    }

    fn check_authorized(&self, channel_id: &str) -> bool {
        if is_channel_authorized(&self.config.allowed_channel_ids, channel_id) {
            return true;
        }
        if self.config.allowed_channel_ids.is_empty() {
            warn!(
                channel_id = %channel_id,
                "Slack pairing required: allowed_channel_ids is empty"
            );
        } else {
            warn!(
                channel_id = %channel_id,
                "rejected Slack message from unauthorized channel_id"
            );
        }
        false
    }

    async fn request_dm_pairing(&mut self, msg: &SlackInboundMessage) {
        if !msg.is_dm() {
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
        self.send_ws(ClientFrame::CreatePairingCode {
            channel: ChannelKind::Slack,
            external_id: msg.channel_id.clone(),
            display_name: format!("slack:{}", msg.user_id),
        })
        .await;
    }

    async fn flush_debounced(&mut self, now: Instant) {
        let ready = self.debouncer.drain_ready(now);
        for (target, text, attachments) in ready {
            self.dispatch_plain_text(&target, &text, attachments).await;
        }
    }

    async fn handle_internal_event(&mut self, ev: SlackInternal) {
        match ev {
            SlackInternal::PermissionMessageSent {
                request_id,
                channel_id,
                ts,
                prompt_text,
            } => {
                if let Some(note) = self.resolved_permissions.remove(&request_id) {
                    let (text, blocks) = build_closed_prompt_blocks(&prompt_text, &note);
                    let _ = self
                        .slack_out_tx
                        .send(SlackOutbound::UpdateMessage {
                            channel_id,
                            ts,
                            text,
                            blocks,
                        })
                        .await;
                    return;
                }
                if self.perm_messages.len() >= MAX_SEEN_PERMISSIONS {
                    self.perm_messages.clear();
                }
                self.perm_messages
                    .insert(request_id, (channel_id, ts, prompt_text));
            }
            SlackInternal::DeadLetter(dead) => {
                warn!(
                    channel_id = %dead.entry.target,
                    attempts = dead.entry.attempts,
                    reason = %dead.reason,
                    "Slack message undeliverable; reporting to the Inbox"
                );
                let bot = self.default_bot_for(&dead.entry.target);
                if let Some(frame) = dead.inbox_report(ChannelKind::Slack, Some(&bot)) {
                    self.send_ws(frame).await;
                }
            }
            SlackInternal::DispatchMessage {
                target,
                text,
                attachments,
            } => {
                self.dispatch_plain_text(&target, &text, attachments).await;
            }
            SlackInternal::ReplyNotice { target, text } => {
                self.reply(&target, text).await;
            }
        }
    }

    async fn handle_ws_event(&mut self, event: WsBridgeEvent) {
        match event {
            WsBridgeEvent::Connected => {
                info!("Slack bridge connected to Hespa daemon WebSocket");
                self.connected = true;
                self.platform_status.set_ws_connected(true);
                self.subscribed_sessions.clear();
                let to_resubscribe: Vec<(Uuid, i64)> = self
                    .session_origin_target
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
                warn!("Slack bridge disconnected from Hespa daemon WebSocket; will reconnect");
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
                host_name,
                engines,
                active_goals,
                active_loops,
                kanban_open_count,
                hooks_count,
                ..
            } => {
                self.daemon_info = Some(DaemonInfo {
                    daemon_version,
                    host_name,
                    engines,
                    active_goals: active_goals.len(),
                    active_loops: active_loops.len(),
                    kanban_open_count,
                    hooks_count,
                });
                self.send_ws(ClientFrame::ListBots).await;
            }
            ServerFrame::Bots { bots } => {
                self.bots = bots;
                self.bots_loaded = true;
                let bot_ids: Vec<Uuid> = self.bots.iter().map(|b| b.id).collect();
                for bot_id in bot_ids {
                    self.send_ws(ClientFrame::ListSessions { bot_id }).await;
                }
                let waiters = std::mem::take(&mut self.pending_bots_cmd);
                if !waiters.is_empty() {
                    let msg = self.format_bots_list();
                    for (_, target) in waiters {
                        self.reply(&target, msg.clone()).await;
                    }
                }
                let pending = std::mem::take(&mut self.pending_bot_dispatches);
                for (_, dispatch) in pending {
                    self.dispatch_to_bot(
                        &dispatch.target,
                        &dispatch.bot_name,
                        dispatch.text,
                        dispatch.attachments,
                    )
                    .await;
                }
            }
            ServerFrame::BotCreated { bot, main_session } => {
                let bot_id = bot.id;
                self.bots.retain(|b| b.id != bot_id);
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
                    for (_, (target, kind)) in waiters {
                        self.reply(&target, format_bot_updated(&bot, kind)).await;
                    }
                }
            }
            ServerFrame::BotDeleted { bot_id } => {
                self.bots.retain(|b| b.id != bot_id);
                self.sessions_by_bot.remove(&bot_id);
            }
            ServerFrame::Sessions { bot_id, sessions } => {
                self.sessions_by_bot.insert(bot_id, sessions.clone());
                if let Some(waiters) = self.pending_threads_cmd.remove(&bot_id) {
                    let bot_name = self.bot_name_by_id(bot_id).unwrap_or("bot").to_owned();
                    let text = format_threads_list(&bot_name, &sessions);
                    for (_, target) in waiters {
                        self.reply(&target, text.clone()).await;
                    }
                }
                if let Some(dispatches) = self.pending_session_dispatches.remove(&bot_id) {
                    for (_, dispatch) in dispatches {
                        self.dispatch_to_bot(
                            &dispatch.target,
                            &dispatch.bot_name,
                            dispatch.text,
                            dispatch.attachments,
                        )
                        .await;
                    }
                }
            }
            ServerFrame::SessionUpdated { session } => {
                let bot_id = session.bot_id;
                let entry = self.sessions_by_bot.entry(bot_id).or_default();
                if let Some(existing) = entry.iter_mut().find(|s| s.id == session.id) {
                    *existing = session.clone();
                } else {
                    entry.push(session.clone());
                }
                let key = (bot_id, session.title.clone());
                if let Some(waiters) = self.pending_thread_creates.remove(&key) {
                    for (_, target) in waiters {
                        self.set_chat_thread(&target.channel_id, bot_id, Some(session.id));
                        self.reply(
                            &target,
                            format!("Switched to thread *{}* (`{}`).", session.title, session.id),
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
                let had_prior_seq = self.session_last_seq.contains_key(&session_id);
                let prev_seq = self.session_last_seq.get(&session_id).copied().unwrap_or(0);
                let pending_ids: Vec<&str> = pending_permissions
                    .iter()
                    .map(|p| p.request_id.as_str())
                    .collect();
                for stale in self.prompts.stale_for_session(session_id, &pending_ids) {
                    self.on_permission_cancelled(stale, "no longer pending")
                        .await;
                }
                let mut max_seq = prev_seq;
                for ev in &events {
                    if ev.seq > max_seq {
                        max_seq = ev.seq;
                    }
                }
                if max_seq > 0 {
                    self.session_last_seq.insert(session_id, max_seq);
                }
                if let Some(target) = self.session_origin_target.get(&session_id).cloned() {
                    if had_prior_seq {
                        for ev in &events {
                            if ev.seq <= prev_seq {
                                continue;
                            }
                            match &ev.payload {
                                EventPayload::AssistantText { text, .. }
                                    if !text.trim().is_empty() =>
                                {
                                    self.sent_text_in_turn.insert(session_id);
                                    self.reply(&target, text.clone()).await;
                                }
                                EventPayload::Deliverables { files } if !files.is_empty() => {
                                    let _ = self
                                        .slack_out_tx
                                        .send(SlackOutbound::Deliverables {
                                            channel_id: target.channel_id.clone(),
                                            thread_ts: target.thread_ts.clone(),
                                            files: files.clone(),
                                        })
                                        .await;
                                }
                                EventPayload::ToolImage {
                                    file: Some(file), ..
                                } => {
                                    let _ = self
                                        .slack_out_tx
                                        .send(SlackOutbound::Deliverables {
                                            channel_id: target.channel_id.clone(),
                                            thread_ts: target.thread_ts.clone(),
                                            files: vec![file.clone()],
                                        })
                                        .await;
                                }
                                EventPayload::TurnComplete {
                                    result_text: Some(text),
                                    ..
                                } if !text.trim().is_empty()
                                    && !self.sent_text_in_turn.remove(&session_id) =>
                                {
                                    self.reply(&target, text.clone()).await;
                                }
                                EventPayload::PermissionDecision {
                                    request_id,
                                    behavior,
                                } => {
                                    self.on_permission_decision(request_id.clone(), behavior)
                                        .await;
                                }
                                EventPayload::PermissionCancelled { request_id, reason } => {
                                    self.on_permission_cancelled(request_id.clone(), reason)
                                        .await;
                                }
                                _ => {}
                            }
                        }
                    }
                    for perm in pending_permissions {
                        self.forward_permission_request(
                            &target,
                            session_id,
                            &perm.request_id,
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
                    let msg = format_recalled_memory(&query, &hits, true);
                    for (_, target) in waiters {
                        self.reply(&target, msg.clone()).await;
                    }
                }
            }
            ServerFrame::GoalUpdated { session_id, goal } => {
                if let Some(waiters) = self.pending_goal_cmds.remove(&session_id) {
                    let msg = format_goal_updated(goal.as_ref(), true);
                    for (_, target) in waiters {
                        self.reply(&target, msg.clone()).await;
                    }
                }
            }
            ServerFrame::LoopUpdated {
                session_id,
                session_loop,
            } => {
                if let Some(waiters) = self.pending_loop_cmds.remove(&session_id) {
                    let msg = format_loop_updated(session_loop.as_ref(), true);
                    for (_, target) in waiters {
                        self.reply(&target, msg.clone()).await;
                    }
                }
            }
            ServerFrame::NeedsYou { snapshot } => {
                let waiters = std::mem::take(&mut self.pending_needs_list);
                if !waiters.is_empty() {
                    self.needs_tokens.remember(&snapshot.items);
                    let text = format_needs_list(&snapshot, true);
                    let groups = needs_buttons(&snapshot, SLACK_BUTTON_LABEL_MAX_CHARS);
                    for (_, target) in waiters {
                        if groups.is_empty() {
                            self.reply(&target, text.clone()).await;
                        } else {
                            let _ = self
                                .slack_out_tx
                                .send(SlackOutbound::BlocksMessage {
                                    channel_id: target.channel_id,
                                    thread_ts: target.thread_ts,
                                    fallback_text: text.clone(),
                                    blocks: build_prompt_blocks(&text, "needs", &groups),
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
                    for (_, target) in waiters {
                        self.reply(&target, text.clone()).await;
                    }
                }
            }
            ServerFrame::KanbanBoard { board, tasks } => {
                let waiters = std::mem::take(&mut self.pending_kanban_list);
                if !waiters.is_empty() {
                    let msg = format_kanban_board(&board, &tasks, &self.bots, true);
                    for (_, target) in waiters {
                        self.reply(&target, msg.clone()).await;
                    }
                }
            }
            ServerFrame::KanbanTaskUpdated { task } => {
                let waiters = std::mem::take(&mut self.pending_kanban_create);
                if !waiters.is_empty() {
                    let msg = format_kanban_task_updated(&task, true);
                    for (_, target) in waiters {
                        self.reply(&target, msg.clone()).await;
                    }
                }
            }
            ServerFrame::BtwReply {
                session_id,
                question,
                answer,
                error,
            } => {
                if let Some(waiters) = self.pending_btw_cmds.remove(&session_id) {
                    let msg = format_btw_reply(&question, &answer, error.as_deref(), true);
                    for (_, target) in waiters {
                        self.reply(&target, msg.clone()).await;
                    }
                }
            }
            ServerFrame::BackgroundStarted { session } => {
                let bot_id = session.bot_id;
                let entry = self.sessions_by_bot.entry(bot_id).or_default();
                if let Some(existing) = entry.iter_mut().find(|s| s.id == session.id) {
                    *existing = session.clone();
                } else {
                    entry.push(session.clone());
                }
                if let Some(waiters) = self.pending_bg_starts.remove(&bot_id) {
                    let bot_name = self.bot_name_by_id(bot_id).unwrap_or("bot").to_owned();
                    for (_, target) in waiters {
                        self.session_origin_target
                            .insert(session.id, target.clone());
                        if self.subscribed_sessions.insert(session.id) {
                            self.send_ws(ClientFrame::Subscribe {
                                session_id: session.id,
                                after_seq: 0,
                            })
                            .await;
                        }
                        self.reply(
                            &target,
                            format!(
                                "Started background task on @{bot_name}: *{}* (`{}`).",
                                session.title, session.id
                            ),
                        )
                        .await;
                    }
                }
            }
            ServerFrame::HandoffResult {
                session_id,
                target: handoff_target,
                ok,
                detail,
            } => {
                if let Some(target) = self.session_origin_target.get(&session_id).cloned() {
                    self.reply(&target, format_handoff_result(handoff_target, ok, &detail))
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
                if let Some(waiters) = self.pending_exports.remove(&session_id) {
                    let caption = format_export_caption(format, redacted_count);
                    let mime = export_mime_type(format).to_owned();
                    let bytes = content.into_bytes();
                    for (_, target) in waiters {
                        let _ = self
                            .slack_out_tx
                            .send(SlackOutbound::File {
                                channel_id: target.channel_id,
                                thread_ts: target.thread_ts,
                                filename: filename.clone(),
                                mime_type: mime.clone(),
                                bytes: bytes.clone(),
                                caption: Some(caption.clone()),
                            })
                            .await;
                    }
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
                    for channel_id in self.inbox_push_targets() {
                        self.send_inbox_digest(channel_id, digest.clone()).await;
                    }
                }
            }
            ServerFrame::IdentityLinks { groups } => continuity::set_groups(&groups),
            ServerFrame::ChatRetargeted {
                channel: ChannelKind::Slack,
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
                    if item.channel != ChannelKind::Slack {
                        continue;
                    }
                    let ext = item.external_id.trim().to_owned();
                    if self.pending_pairing_replies.remove(&ext) {
                        self.reply(
                            &SlackTarget::channel_only(ext),
                            format_pairing_reply(ChannelKind::Slack, &item.code),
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
                if approved && channel == ChannelKind::Slack {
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
                        info!(channel_id = %ext, "added paired Slack channel_id to live allowlist");
                    }
                    self.reply(
                        &SlackTarget::channel_only(ext),
                        "Pairing approved! You can now chat with Hespa bots.",
                    )
                    .await;
                }
            }
            ServerFrame::Error { code, message } => {
                warn!(%code, %message, "daemon returned error frame to Slack bridge");
                if let Some((_, target)) = self.last_request_target.take() {
                    self.reply(&target, format!("Daemon error (`{code}`): {message}"))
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

        let Some(target) = self.session_origin_target.get(&event.session_id).cloned() else {
            return;
        };
        // A linked identity (or another chat) wrote to this session more recently: its
        // replies go there.
        if !self
            .continuity
            .should_deliver(event.session_id, &target.channel_id)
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
                    if self.voice_on(&target) {
                        self.voice_turns.push(event.session_id, &text);
                    }
                    self.reply(&target, text).await;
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
                    &target,
                    event.session_id,
                    &request_id,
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
            EventPayload::GoalStatusChanged {
                status,
                turns_used,
                max_turns,
                detail,
            } => {
                self.reply(
                    &target,
                    format_goal_status_changed(status, turns_used, max_turns, &detail, true),
                )
                .await;
            }
            EventPayload::LoopTick {
                tick,
                max_ticks,
                detail,
            } => {
                self.reply(&target, format_loop_tick(tick, max_ticks, &detail, true))
                    .await;
            }
            // Subagent steps and live task progress are never sent to the chat.
            EventPayload::SubagentActivity { .. } | EventPayload::TaskProgress { .. } => {}
            ref
            payload @ (EventPayload::TaskStarted { .. } | EventPayload::TaskFinished { .. }) => {
                if let Some(line) = format_task_event(payload, true) {
                    self.reply(&target, line).await;
                }
            }
            EventPayload::Deliverables { files } => {
                if !files.is_empty() {
                    let _ = self
                        .slack_out_tx
                        .send(SlackOutbound::Deliverables {
                            channel_id: target.channel_id,
                            thread_ts: target.thread_ts,
                            files,
                        })
                        .await;
                }
            }
            // Main-thread tool images (screenshots, generated charts) go out as file uploads.
            EventPayload::ToolImage {
                file: Some(file), ..
            } => {
                let _ = self
                    .slack_out_tx
                    .send(SlackOutbound::Deliverables {
                        channel_id: target.channel_id,
                        thread_ts: target.thread_ts,
                        files: vec![file],
                    })
                    .await;
            }
            EventPayload::TurnComplete {
                is_error,
                result_text,
                ..
            } => {
                let already_sent = self.sent_text_in_turn.remove(&event.session_id);
                let spoken = self.voice_turns.take(event.session_id);
                if !is_error && let Some(text) = spoken {
                    self.spawn_voice_reply(&target, text);
                }
                if let Some(text) = result_text
                    && !text.trim().is_empty()
                    && !already_sent
                {
                    let formatted = if is_error {
                        format!("*Error:* {text}")
                    } else {
                        text
                    };
                    self.reply(&target, formatted).await;
                }
            }
            EventPayload::Error { message } => {
                self.sent_text_in_turn.remove(&event.session_id);
                if !message.trim().is_empty() {
                    self.reply(&target, format!("*Engine error:* {message}"))
                        .await;
                }
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn forward_permission_request(
        &mut self,
        target: &SlackTarget,
        session_id: Uuid,
        request_id: &str,
        tool_name: &str,
        description: Option<&str>,
        input: &Value,
        suggestions: &[Value],
    ) {
        if self.seen_permissions.len() >= MAX_SEEN_PERMISSIONS {
            self.seen_permissions.clear();
        }
        if !self.seen_permissions.insert(request_id.to_owned()) {
            return;
        }
        let (fallback_text, blocks) = match PromptKind::of(tool_name, input) {
            PromptKind::Question => {
                let questions = parse_questions(input);
                let base = compose_message(
                    &render_question_text(&questions, TextStyle::Slack),
                    None,
                    SLACK_PROMPT_BASE_MAX_CHARS,
                );
                let answers = vec![None; questions.len()];
                let token = self.prompts.track(
                    session_id,
                    request_id,
                    target.clone(),
                    base.clone(),
                    PromptBody::Question {
                        questions: questions.clone(),
                        answers: answers.clone(),
                    },
                );
                let groups =
                    question_buttons(&token, &questions, &answers, SLACK_BUTTON_LABEL_MAX_CHARS);
                let blocks = build_prompt_blocks(&base, &token, &groups);
                (base, blocks)
            }
            PromptKind::Plan => {
                let base =
                    render_plan_text(plan_markdown(input), TextStyle::Slack, SLACK_PLAN_MAX_CHARS);
                let token = self.prompts.track(
                    session_id,
                    request_id,
                    target.clone(),
                    base.clone(),
                    PromptBody::Plan {
                        awaiting_feedback: false,
                    },
                );
                let blocks = build_prompt_blocks(&base, &token, &[plan_buttons(&token)]);
                (base, blocks)
            }
            PromptKind::Permission => {
                let mut prompt = format_permission_prompt(tool_name, description, input, true);
                let always = describe_suggestions(suggestions).map(|desc| {
                    let (label, line) =
                        always_allow_label(&desc, SLACK_BUTTON_LABEL_MAX_CHARS, TextStyle::Slack);
                    if let Some(line) = line {
                        prompt.push_str("\n\n");
                        prompt.push_str(&line);
                    }
                    label
                });
                let blocks =
                    build_permission_blocks(&prompt, session_id, request_id, always.as_deref());
                (prompt, blocks)
            }
        };
        let _ = self
            .slack_out_tx
            .send(SlackOutbound::PermissionPrompt {
                channel_id: target.channel_id.clone(),
                thread_ts: target.thread_ts.clone(),
                request_id: request_id.to_owned(),
                fallback_text,
                blocks,
            })
            .await;
    }

    /// Clears a prompt resolved elsewhere (or withdrawn): updates its message with `note` and
    /// removes the buttons. A prompt still queued or in flight is dropped from the retry
    /// queue and cleared as soon as it lands.
    async fn close_prompt_message(&mut self, request_id: String, note: String) {
        if let Some((channel_id, ts, prompt_text)) = self.perm_messages.remove(&request_id) {
            let (text, blocks) = build_closed_prompt_blocks(&prompt_text, &note);
            let _ = self
                .slack_out_tx
                .send(SlackOutbound::UpdateMessage {
                    channel_id,
                    ts,
                    text,
                    blocks,
                })
                .await;
            return;
        }
        if self.resolved_permissions.len() >= MAX_SEEN_PERMISSIONS {
            self.resolved_permissions.clear();
        }
        self.resolved_permissions.insert(request_id.clone(), note);
        let _ = self
            .slack_out_tx
            .send(SlackOutbound::DropPermissionPrompt { request_id })
            .await;
    }

    async fn on_permission_decision(&mut self, request_id: String, behavior: &PermissionBehavior) {
        let note = match self.prompts.remove(&request_id) {
            Some(prompt) => remote_decision_note(&prompt, behavior, TextStyle::Slack),
            None => format!("*Decision:* {}", permission_decision_label(behavior)),
        };
        if self.resolved_permissions.contains_key(&request_id)
            && !self.perm_messages.contains_key(&request_id)
        {
            // Answered from this chat while the prompt was in flight: keep that note.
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
    async fn handle_prompt_action(
        &mut self,
        action: SlackBlockAction,
        token: &str,
        prompt_action: PromptAction,
    ) {
        let Some(request_id) = self.prompts.request_for_token(token) else {
            if let Some(ts) = action.message_ts {
                let base = action.message_text.unwrap_or_else(|| "Prompt".to_owned());
                let (text, blocks) = build_closed_prompt_blocks(
                    &base,
                    "This prompt expired or was already answered.",
                );
                let _ = self
                    .slack_out_tx
                    .send(SlackOutbound::UpdateMessage {
                        channel_id: action.channel_id,
                        ts,
                        text,
                        blocks,
                    })
                    .await;
            }
            return;
        };
        if let Some(ts) = action.message_ts.as_ref()
            && !self.perm_messages.contains_key(&request_id)
            && let Some(prompt) = self.prompts.get(&request_id)
        {
            self.perm_messages.insert(
                request_id.clone(),
                (
                    action.channel_id.clone(),
                    ts.clone(),
                    prompt.base_text.clone(),
                ),
            );
        }
        let Some((update, target)) = self.prompts.get_mut(&request_id).map(|p| {
            let update = p.apply_action(prompt_action);
            (update, p.chat.clone())
        }) else {
            return;
        };
        self.apply_prompt_update(&request_id, &target, update, false)
            .await;
    }

    /// Sends the daemon frame for a completed prompt and refreshes its message. `from_text`
    /// adds a short confirmation reply in `reply_target`.
    async fn apply_prompt_update(
        &mut self,
        request_id: &str,
        reply_target: &SlackTarget,
        update: PromptUpdate,
        from_text: bool,
    ) {
        let frame = match &update {
            PromptUpdate::Answered(answers) => {
                self.prompts
                    .get(request_id)
                    .map(|prompt| ClientFrame::AnswerQuestion {
                        session_id: prompt.session_id,
                        request_id: request_id.to_owned(),
                        answers: answers.clone(),
                    })
            }
            PromptUpdate::PlanDecision(behavior) => {
                self.prompts
                    .get(request_id)
                    .map(|prompt| ClientFrame::RespondPermission {
                        session_id: prompt.session_id,
                        request_id: request_id.to_owned(),
                        behavior: behavior.clone(),
                    })
            }
            PromptUpdate::Progress | PromptUpdate::AwaitingFeedback => None,
            PromptUpdate::Invalid(hint) => {
                // Block actions have no reply surface besides the chat itself.
                self.reply(reply_target, hint.clone()).await;
                return;
            }
        };

        if let Some(frame) = frame {
            let Some(prompt) = self.prompts.remove(request_id) else {
                return;
            };
            let note = prompt.outcome_note(&update, TextStyle::Slack);
            self.note_request_target(reply_target);
            self.send_ws(frame).await;
            self.close_prompt_message(request_id.to_owned(), note).await;
            self.mark_resolved_locally(request_id);
            if from_text {
                let text = match update {
                    PromptUpdate::PlanDecision(PermissionBehavior::Reject { .. }) => {
                        "Feedback sent; the agent keeps planning."
                    }
                    PromptUpdate::PlanDecision(_) => "Plan decision sent.",
                    _ => "Answer sent.",
                };
                self.reply(reply_target, text).await;
            }
            return;
        }

        let Some(prompt) = self.prompts.get(request_id) else {
            return;
        };
        let (text, blocks) = open_prompt_blocks(prompt);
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
        if let Some((channel_id, ts, _)) = self.perm_messages.get(request_id) {
            let _ = self
                .slack_out_tx
                .send(SlackOutbound::UpdateMessage {
                    channel_id: channel_id.clone(),
                    ts: ts.clone(),
                    text,
                    blocks,
                })
                .await;
        }
        if from_text && let Some(waiting) = waiting {
            self.reply(reply_target, waiting).await;
        }
    }

    /// A prompt answered from this chat: a late `PermissionDecision` must not overwrite the
    /// answer note.
    fn mark_resolved_locally(&mut self, request_id: &str) {
        if self.resolved_permissions.len() >= MAX_SEEN_PERMISSIONS {
            self.resolved_permissions.clear();
        }
        self.resolved_permissions
            .entry(request_id.to_owned())
            .or_insert_with(|| "*Answered.*".to_owned());
    }

    /// Takes a plain text message as the answer of a pending question / plan feedback in
    /// this conversation. Returns `false` (message is chat as usual) when nothing is pending.
    async fn try_answer_prompt(&mut self, msg: &SlackInboundMessage, text: &str) -> bool {
        if self.prompts.len() == 0 || !is_answer_candidate(text) {
            return false;
        }
        let target = SlackTarget::new(msg.channel_id.clone(), msg.reply_thread_ts());
        // A threaded reply on the prompt message itself answers that prompt.
        let replied = msg.thread_ts.as_deref().and_then(|thread| {
            self.perm_messages
                .iter()
                .find(|(_, (c, ts, _))| *c == msg.channel_id && ts == thread)
                .map(|(id, _)| id.clone())
        });
        let chat = replied
            .as_deref()
            .and_then(|id| self.prompts.get(id))
            .map_or_else(|| target.clone(), |p| p.chat.clone());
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
        self.apply_prompt_update(&request_id, &target, update, true)
            .await;
        true
    }

    async fn handle_block_action(&mut self, action: SlackBlockAction) {
        if !self.check_authorized(&action.channel_id) {
            return;
        }
        let sender = Some(&action.user_id).filter(|u| !u.trim().is_empty());
        if !is_sender_authorized(
            &self.config.allowed_user_ids,
            action.channel_id.starts_with('D'),
            sender,
        ) {
            warn!(channel_id = %action.channel_id, "rejected Slack action from a user not in allowed_user_ids");
            return;
        }
        if let Some((token, needs_action)) = decode_needs_button(&action.value) {
            let target = SlackTarget::channel_only(action.channel_id.clone());
            match self.needs_tokens.item_id(token).map(str::to_owned) {
                Some(item_id) => {
                    self.request_needs_act(&target, item_id, needs_action).await;
                }
                None => {
                    self.reply(&target, "This list is outdated; send `/needs` again.")
                        .await;
                }
            }
            return;
        }
        if let Some((token, prompt_action)) = decode_prompt_action(&action.value) {
            let token = token.to_owned();
            self.handle_prompt_action(action, &token, prompt_action)
                .await;
            return;
        }
        let Some(parsed) = decode_perm_value(&action.value) else {
            debug!(
                action_id = %action.action_id,
                "ignoring non-permission Slack block_action"
            );
            return;
        };

        let cached = self.perm_messages.remove(&parsed.request_id);
        self.send_ws(ClientFrame::RespondPermission {
            session_id: parsed.session_id,
            request_id: parsed.request_id,
            behavior: parsed.action.to_behavior(),
        })
        .await;

        let ts = action
            .message_ts
            .or_else(|| cached.as_ref().map(|(_, ts, _)| ts.clone()));
        let base_text = cached
            .map(|(_, _, p)| p)
            .or(action.message_text)
            .unwrap_or_else(|| "Permission request".to_owned());

        if let Some(ts) = ts {
            let label = parsed.action.label();
            let blocks = build_resolved_permission_blocks(&base_text, label);
            let _ = self
                .slack_out_tx
                .send(SlackOutbound::UpdateMessage {
                    channel_id: action.channel_id,
                    ts,
                    text: format!("{base_text}\nDecision: {label}"),
                    blocks,
                })
                .await;
        }
    }

    async fn handle_slack_message(&mut self, msg: SlackInboundMessage) {
        if !self.check_authorized(&msg.channel_id) {
            self.request_dm_pairing(&msg).await;
            return;
        }
        let sender = Some(&msg.user_id).filter(|u| !u.trim().is_empty());
        if !is_sender_authorized(&self.config.allowed_user_ids, msg.is_dm(), sender) {
            warn!(channel_id = %msg.channel_id, "rejected Slack message from a user not in allowed_user_ids");
            return;
        }
        self.router
            .note_sender(msg.channel_id.trim(), Some(&msg.user_id));
        self.platform_status.note_inbound();
        if msg.is_dm() {
            self.continuity
                .note_dm_user(msg.channel_id.trim(), &msg.user_id);
        }

        let target = SlackTarget::new(msg.channel_id.clone(), msg.reply_thread_ts());
        let cleaned = strip_slack_mentions(&msg.text);
        if !msg.audio_files.is_empty() && self.inbound_media.is_some() {
            if let Some((buffered, attachments)) = self.debouncer.flush_key(&target) {
                self.dispatch_plain_text(&target, &buffered, attachments)
                    .await;
            }
            self.spawn_audio_dispatch(target, cleaned.to_owned(), msg.audio_files.clone());
            return;
        }
        if cleaned.is_empty() {
            return;
        }

        if let Some(cmd) = parse_command(cleaned) {
            if let Some((buffered, attachments)) = self.debouncer.flush_key(&target) {
                self.dispatch_plain_text(&target, &buffered, attachments)
                    .await;
            }
            self.handle_command(&target, cmd).await;
            return;
        }

        if self.try_answer_prompt(&msg, cleaned).await {
            return;
        }

        if self.debouncer.is_enabled() {
            self.debouncer
                .push(target, cleaned.to_owned(), Vec::new(), Instant::now());
            return;
        }

        self.dispatch_plain_text(&target, cleaned, Vec::new()).await;
    }

    async fn dispatch_plain_text(
        &mut self,
        target: &SlackTarget,
        text: &str,
        attachments: Vec<Attachment>,
    ) {
        let default_bot = self.default_bot_for(&target.channel_id);
        let (target_bot, body) = parse_bot_routing(text, &default_bot);
        if body.is_empty() && attachments.is_empty() {
            self.reply(
                target,
                format!("Please include a message after @{target_bot}."),
            )
            .await;
            return;
        }
        if let Some(hub) = crate::common::hub_target(target_bot) {
            match crate::common::hub_ack(&hub, !attachments.is_empty()) {
                Ok(ack) => {
                    self.send_ws(crate::common::hub_send_frame(
                        &hub,
                        body,
                        ChannelKind::Slack,
                        &target.channel_id,
                    ))
                    .await;
                    self.reply(target, ack).await;
                }
                Err(msg) => self.reply(target, msg).await,
            }
            return;
        }
        let bot_owned = target_bot.to_owned();
        let body_owned = body.to_owned();
        self.dispatch_to_bot(target, &bot_owned, body_owned, attachments)
            .await;
    }

    async fn dispatch_to_bot(
        &mut self,
        target: &SlackTarget,
        bot_name: &str,
        text: String,
        attachments: Vec<Attachment>,
    ) {
        if !self.connected {
            self.reply(target, "Hespa daemon is currently disconnected.")
                .await;
            return;
        }
        let now = Instant::now();
        if !self.bots_loaded {
            self.pending_bot_dispatches.push((
                now,
                PendingDispatch {
                    target: target.clone(),
                    bot_name: bot_name.to_owned(),
                    text,
                    attachments,
                },
            ));
            self.send_ws(ClientFrame::ListBots).await;
            return;
        }
        let Some(bot) = self.find_bot_by_name(bot_name).cloned() else {
            self.reply(target, self.unknown_bot_hint(bot_name)).await;
            return;
        };
        let Some(sessions) = self.sessions_by_bot.get(&bot.id) else {
            self.pending_session_dispatches
                .entry(bot.id)
                .or_default()
                .push((
                    now,
                    PendingDispatch {
                        target: target.clone(),
                        bot_name: bot_name.to_owned(),
                        text,
                        attachments,
                    },
                ));
            self.send_ws(ClientFrame::ListSessions { bot_id: bot.id })
                .await;
            return;
        };
        let pin = self.session_pin_for(&target.channel_id, &bot.name);
        let Some(session) = pick_session(
            sessions,
            self.chat_thread(&target.channel_id, bot.id),
            pin.as_deref(),
        )
        .cloned() else {
            self.reply(target, format!("Bot @{} has no active session.", bot.name))
                .await;
            return;
        };

        self.note_request_target(target);
        self.session_origin_target
            .insert(session.id, target.clone());
        self.continuity.note_sent(session.id, &target.channel_id);
        if self.subscribed_sessions.insert(session.id) {
            let after_seq = self.session_last_seq.get(&session.id).copied().unwrap_or(0);
            self.send_ws(ClientFrame::Subscribe {
                session_id: session.id,
                after_seq,
            })
            .await;
        }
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

    async fn handle_command(&mut self, target: &SlackTarget, cmd: SlackCommand) {
        self.prune_stale_waiters();
        let now = Instant::now();
        let default_bot = self.default_bot_for(&target.channel_id);
        match cmd {
            SlackCommand::Help => {
                self.reply(
                    target,
                    format!(
                        "*Hespa* · default: `@{}`\n\n\
                         `/bots` · `/threads [bot]` · `/thread <title>` · `/main` · `/stop [bot]`\n\
                         `/model <name|default>` · `/effort <level>` · `/mode <mode>`\n\
                         `/goal <text> | status|pause|resume|clear|gate add <cmd>|gate clear`\n\
                         `/loop [interval] <prompt> [--times N|--forever] | status|pause|resume|stop`\n\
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
            SlackCommand::Status => {
                let text = self.format_status(&target.channel_id);
                self.reply(target, text).await;
            }
            SlackCommand::Voice { arg } => {
                let text = match &self.voice_data_dir {
                    Some(dir) => voice_reply::handle_voice_command(
                        dir,
                        &voice_reply::chat_key("slack", &target.channel_id),
                        &arg,
                    ),
                    None => "Spoken replies are not available in this bridge.".to_owned(),
                };
                self.reply(target, text).await;
            }
            SlackCommand::Bots => {
                if !self.connected {
                    self.reply(target, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                self.note_request_target(target);
                self.pending_bots_cmd.push((now, target.clone()));
                self.send_ws(ClientFrame::ListBots).await;
            }
            SlackCommand::Threads { bot_name } => {
                if !self.connected {
                    self.reply(target, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let bot_target = bot_name.as_deref().unwrap_or(&default_bot);
                let Some(bot) = self.find_bot_by_name(bot_target).cloned() else {
                    self.reply(target, self.unknown_bot_hint(bot_target)).await;
                    return;
                };
                self.note_request_target(target);
                self.pending_threads_cmd
                    .entry(bot.id)
                    .or_default()
                    .push((now, target.clone()));
                self.send_ws(ClientFrame::ListSessions { bot_id: bot.id })
                    .await;
            }
            SlackCommand::Thread { title } => {
                if !self.connected {
                    self.reply(target, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (bot_name, clean_title) = parse_bot_routing(&title, &default_bot);
                let clean_title = clean_title.to_owned();
                if clean_title.is_empty() {
                    self.reply(target, "Usage: `/thread <title>`").await;
                    return;
                }
                let Some(bot) = self.find_bot_by_name(bot_name).cloned() else {
                    let hint = self.unknown_bot_hint(bot_name);
                    self.reply(target, hint).await;
                    return;
                };
                self.note_request_target(target);
                self.pending_thread_creates
                    .entry((bot.id, clean_title.clone()))
                    .or_default()
                    .push((now, target.clone()));
                self.send_ws(ClientFrame::CreateThread {
                    bot_id: bot.id,
                    title: clean_title,
                    worktree: false,
                    id: None,
                    untrusted: false,
                })
                .await;
            }
            SlackCommand::Main => {
                if let Some(bot) = self.find_bot_by_name(&default_bot).cloned() {
                    self.select_main_session(&target.channel_id, &bot);
                }
                self.reply(
                    target,
                    format!("Switched back to @{default_bot} Main session."),
                )
                .await;
            }
            SlackCommand::Stop { target_bot } => {
                if !self.connected {
                    self.reply(target, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let name = target_bot.as_deref().unwrap_or(&default_bot).to_owned();
                match self.resolve_target_session(&target.channel_id, &name) {
                    Ok((bot, session)) => {
                        self.note_request_target(target);
                        self.send_ws(ClientFrame::Interrupt {
                            session_id: session.id,
                        })
                        .await;
                        self.reply(
                            target,
                            format!("Sent interrupt to @{} ({}).", bot.name, session.title),
                        )
                        .await;
                    }
                    Err(msg) => self.reply(target, msg).await,
                }
            }
            SlackCommand::Model { arg } => {
                self.handle_bot_setting(target, &arg, BotUpdateKind::Model)
                    .await;
            }
            SlackCommand::Effort { arg } => {
                self.handle_bot_setting(target, &arg, BotUpdateKind::Effort)
                    .await;
            }
            SlackCommand::Mode { arg } => {
                self.handle_bot_setting(target, &arg, BotUpdateKind::Mode)
                    .await;
            }
            SlackCommand::Memory { query } => {
                if !self.connected {
                    self.reply(target, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let trimmed = query.trim();
                if trimmed.is_empty() {
                    self.reply(target, "Usage: `/memory <query>`").await;
                    return;
                }
                let bot_id = self.find_bot_by_name(&default_bot).map(|b| b.id);
                self.note_request_target(target);
                self.pending_memory_recalls
                    .entry(trimmed.to_owned())
                    .or_default()
                    .push((now, target.clone()));
                self.send_ws(ClientFrame::RecallMemory {
                    query: trimmed.to_owned(),
                    bot_id,
                    as_of: None,
                    limit: MEMORY_RECALL_LIMIT,
                })
                .await;
            }
            SlackCommand::Goal { arg } => {
                if !self.connected {
                    self.reply(target, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (bot_name, rest) = parse_bot_routing(&arg, &default_bot);
                let parsed = match parse_goal_arg(rest) {
                    Ok(p) => p,
                    Err(usage) => {
                        self.reply(target, usage).await;
                        return;
                    }
                };
                match self.resolve_target_session(&target.channel_id, bot_name) {
                    Ok((_bot, session)) => {
                        self.note_request_target(target);
                        self.session_origin_target
                            .insert(session.id, target.clone());
                        self.pending_goal_cmds
                            .entry(session.id)
                            .or_default()
                            .push((now, target.clone()));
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
                    Err(msg) => self.reply(target, msg).await,
                }
            }
            SlackCommand::Loop { arg } => {
                if !self.connected {
                    self.reply(target, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (bot_name, rest) = parse_bot_routing(&arg, &default_bot);
                let parsed = match parse_loop_arg(rest) {
                    Ok(p) => p,
                    Err(usage) => {
                        self.reply(target, usage).await;
                        return;
                    }
                };
                match self.resolve_target_session(&target.channel_id, bot_name) {
                    Ok((_bot, session)) => {
                        self.note_request_target(target);
                        self.session_origin_target
                            .insert(session.id, target.clone());
                        self.pending_loop_cmds
                            .entry(session.id)
                            .or_default()
                            .push((now, target.clone()));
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
                    Err(msg) => self.reply(target, msg).await,
                }
            }
            SlackCommand::Btw { question } => {
                if !self.connected {
                    self.reply(target, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (bot_name, rest) = parse_bot_routing(&question, &default_bot);
                let rest = rest.to_owned();
                if rest.is_empty() {
                    self.reply(target, "Usage: `/btw <question>`").await;
                    return;
                }
                match self.resolve_target_session(&target.channel_id, bot_name) {
                    Ok((_bot, session)) => {
                        self.note_request_target(target);
                        self.pending_btw_cmds
                            .entry(session.id)
                            .or_default()
                            .push((now, target.clone()));
                        self.send_ws(ClientFrame::AskBtw {
                            session_id: session.id,
                            question: rest,
                        })
                        .await;
                    }
                    Err(msg) => self.reply(target, msg).await,
                }
            }
            SlackCommand::Bg { prompt } => {
                if !self.connected {
                    self.reply(target, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (bot_name, rest) = parse_bot_routing(&prompt, &default_bot);
                let rest = rest.to_owned();
                if rest.is_empty() {
                    self.reply(target, "Usage: `/bg [@bot] <prompt>`").await;
                    return;
                }
                let Some(bot) = self.find_bot_by_name(bot_name).cloned() else {
                    let hint = self.unknown_bot_hint(bot_name);
                    self.reply(target, hint).await;
                    return;
                };
                self.note_request_target(target);
                self.pending_bg_starts
                    .entry(bot.id)
                    .or_default()
                    .push((now, target.clone()));
                self.send_ws(ClientFrame::RunBackground {
                    bot_id: bot.id,
                    prompt: rest,
                    title: None,
                })
                .await;
            }
            SlackCommand::Needs { arg } => {
                if !self.connected {
                    self.reply(target, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                match parse_needs_arg(&arg) {
                    Ok(ParsedNeedsCmd::List) => {
                        self.note_request_target(target);
                        self.pending_needs_list.push((now, target.clone()));
                        self.send_ws(ClientFrame::ListNeedsYou {
                            include_remote: false,
                        })
                        .await;
                    }
                    Ok(ParsedNeedsCmd::Act { query, action }) => {
                        match self.needs_tokens.resolve(&query) {
                            Ok(item_id) => self.request_needs_act(target, item_id, action).await,
                            Err(err) => self.reply(target, err).await,
                        }
                    }
                    Err(_) => self.reply(target, NEEDS_USAGE).await,
                }
            }
            SlackCommand::Kanban { arg } => {
                if !self.connected {
                    self.reply(target, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let parsed = match parse_kanban_arg(&arg) {
                    Ok(p) => p,
                    Err(usage) => {
                        self.reply(target, usage).await;
                        return;
                    }
                };
                self.note_request_target(target);
                match parsed {
                    ParsedKanbanCmd::List { board } => {
                        self.pending_kanban_list.push((now, target.clone()));
                        self.send_ws(ClientFrame::ListKanban { board }).await;
                    }
                    ParsedKanbanCmd::Create {
                        target_bot,
                        title,
                        body,
                    } => {
                        let assignee_bot_id = match target_bot {
                            Some(ref name) => match self.find_bot_by_name(name) {
                                Some(b) => Some(b.id),
                                None => {
                                    self.reply(target, self.unknown_bot_hint(name)).await;
                                    return;
                                }
                            },
                            None => self.find_bot_by_name(&default_bot).map(|b| b.id),
                        };
                        self.pending_kanban_create.push((now, target.clone()));
                        self.send_ws(ClientFrame::CreateKanbanTask {
                            board: None,
                            title,
                            body,
                            assignee_bot_id,
                            reviewer_bot_id: None,
                            workspace_mode: KanbanWorkspaceMode::default(),
                            parent_ids: Vec::new(),
                            goal_mode: false,
                            quality_gate_cmd: None,
                        })
                        .await;
                    }
                    ParsedKanbanCmd::Dispatch { board } => {
                        self.send_ws(ClientFrame::DispatchKanban { board }).await;
                        self.reply(target, "Dispatched ready Kanban tasks.").await;
                    }
                }
            }
            SlackCommand::Save { arg } => {
                if !self.connected {
                    self.reply(target, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (bot_name, fmt_str) = parse_bot_routing(&arg, &default_bot);
                let Some(format) = parse_export_format_arg(fmt_str) else {
                    self.reply(target, SAVE_USAGE).await;
                    return;
                };
                match self.resolve_target_session(&target.channel_id, bot_name) {
                    Ok((_bot, session)) => {
                        self.note_request_target(target);
                        self.pending_exports
                            .entry(session.id)
                            .or_default()
                            .push((now, target.clone()));
                        self.send_ws(ClientFrame::ExportSession {
                            session_id: session.id,
                            format,
                            redact_secrets: true,
                        })
                        .await;
                    }
                    Err(msg) => self.reply(target, msg).await,
                }
            }
        }
    }

    async fn handle_bot_setting(
        &mut self,
        target: &SlackTarget,
        raw_arg: &str,
        kind: BotUpdateKind,
    ) {
        if !self.connected {
            self.reply(target, "Hespa daemon is currently disconnected.")
                .await;
            return;
        }
        let default_bot = self.default_bot_for(&target.channel_id);
        let (bot_name, value) = parse_bot_routing(raw_arg, &default_bot);
        let Some(bot) = self.find_bot_by_name(bot_name).cloned() else {
            self.reply(target, self.unknown_bot_hint(bot_name)).await;
            return;
        };

        let mut spec = UpdateBotSpec::default();
        match kind {
            BotUpdateKind::Model => match parse_model_arg(value) {
                Some(model_opt) => spec.model = Some(model_opt),
                None => {
                    self.reply(target, "Usage: `/model [@bot] <name|default>`")
                        .await;
                    return;
                }
            },
            BotUpdateKind::Effort => match parse_effort_arg(value) {
                Some(eff) => spec.effort = Some(eff),
                None => {
                    self.reply(
                        target,
                        "Usage: `/effort [@bot] <default|low|medium|high|xhigh|max>`",
                    )
                    .await;
                    return;
                }
            },
            BotUpdateKind::Mode => match parse_permission_mode_arg(value) {
                Some(mode) => spec.permissions = Some(mode),
                None => {
                    self.reply(
                        target,
                        "Usage: `/mode [@bot] <bypass|acceptEdits|plan|manual>`",
                    )
                    .await;
                    return;
                }
            },
        }

        self.note_request_target(target);
        self.pending_bot_updates
            .entry(bot.id)
            .or_default()
            .push((Instant::now(), (target.clone(), kind)));
        self.send_ws(ClientFrame::UpdateBot {
            bot_id: bot.id,
            spec,
        })
        .await;
    }

    fn format_bots_list(&self) -> String {
        if self.bots.is_empty() {
            return "No bots configured on Hespa daemon.".to_owned();
        }
        let mut lines = vec![format!("*Bots* ({}):", self.bots.len())];
        for b in &self.bots {
            let marker = if b.name.eq_ignore_ascii_case(&self.config.default_bot) {
                " (default)"
            } else {
                ""
            };
            lines.push(format!(
                "• `@{}`{marker} — {} · model: `{}` · mode: `{:?}`",
                b.name,
                b.engine.display_name(),
                b.model.as_deref().unwrap_or("default"),
                b.permissions,
            ));
        }
        lines.join("\n")
    }

    fn format_status(&self, channel_id: &str) -> String {
        let mut lines = vec![format!(
            "*Hespa Slack Bridge* · {}",
            if self.connected {
                "connected"
            } else {
                "disconnected"
            }
        )];
        if let Some(ref info) = self.daemon_info {
            let ready: Vec<&str> = info
                .engines
                .iter()
                .filter(|e| e.available)
                .map(|e| e.engine.display_name())
                .collect();
            lines.push(format!(
                "Daemon: v{} on `{}` · engines: {}",
                info.daemon_version,
                info.host_name,
                if ready.is_empty() {
                    "none".to_owned()
                } else {
                    ready.join(", ")
                }
            ));
            lines.push(format!(
                "Goals: {} · Loops: {} · Kanban open: {} · Hooks: {}",
                info.active_goals, info.active_loops, info.kanban_open_count, info.hooks_count
            ));
        }
        lines.push(format!(
            "Default bot: `@{}` · Bots: {}",
            self.default_bot_for(channel_id),
            self.bots.len()
        ));
        lines.join("\n")
    }
}

fn format_threads_list(bot_name: &str, sessions: &[Session]) -> String {
    if sessions.is_empty() {
        return format!("No sessions for @{bot_name}.");
    }
    let mut lines = vec![format!("*Sessions for @{bot_name}* ({}):", sessions.len())];
    for s in sessions.iter().take(15) {
        let kind = if s.kind == SessionKind::Main {
            "main"
        } else {
            "thread"
        };
        lines.push(format!("• [{kind}] *{}* (`{}`)", s.title, s.id));
    }
    lines.join("\n")
}

// ============================================================================
// Background Supervisors (Daemon WS, Slack Socket Mode WS, Outbound Sender)
// ============================================================================

async fn sleep_or_shutdown(delay: Duration, shutdown_rx: &mut watch::Receiver<bool>) -> bool {
    tokio::select! {
        () = tokio::time::sleep(delay) => *shutdown_rx.borrow(),
        res = shutdown_rx.changed() => res.is_err() || *shutdown_rx.borrow(),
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
        let mut backoff_idx = 0usize;
        loop {
            if *shutdown_rx.borrow() {
                break;
            }
            match connect_daemon_ws(&ws_url, auth_token.as_deref()).await {
                Ok((mut ws, _)) => {
                    backoff_idx = 0;
                    let hello = ClientFrame::Hello {
                        protocol_version: PROTOCOL_VERSION,
                        client_name: "hespa-slack".to_owned(),
                        client_version: env!("CARGO_PKG_VERSION").to_owned(),
                        features: vec![
                            FEATURE_INTERACTIVE_PROMPTS.to_owned(),
                            FEATURE_CHANNEL_DELIVERY.to_owned(),
                            FEATURE_IDENTITY_LINKS.to_owned(),
                        ],
                    };
                    if let Ok(txt) = serde_json::to_string(&hello)
                        && ws.send(Message::Text(txt.into())).await.is_err()
                    {
                        continue;
                    }
                    let _ = ev_tx.send(WsBridgeEvent::Connected).await;
                    let mut ping = tokio::time::interval(WS_HEARTBEAT_INTERVAL);
                    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

                    loop {
                        tokio::select! {
                            changed = shutdown_rx.changed() => {
                                if changed.is_err() || *shutdown_rx.borrow() {
                                    let _ = ws.close(None).await;
                                    return;
                                }
                            }
                            _ = ping.tick() => {
                                if let Ok(txt) = serde_json::to_string(&ClientFrame::Ping)
                                    && ws.send(Message::Text(txt.into())).await.is_err()
                                {
                                    break;
                                }
                            }
                            maybe_out = out_rx.recv() => {
                                match maybe_out {
                                    Some(frame) => {
                                        if let Ok(txt) = serde_json::to_string(&frame)
                                            && ws.send(Message::Text(txt.into())).await.is_err()
                                        {
                                            break;
                                        }
                                    }
                                    None => return,
                                }
                            }
                            maybe_in = ws.next() => {
                                match maybe_in {
                                    Some(Ok(Message::Text(txt))) => {
                                        match serde_json::from_str::<ServerFrame>(txt.as_str()) {
                                            Ok(frame) => {
                                                if ev_tx.send(WsBridgeEvent::Frame(Box::new(frame))).await.is_err() {
                                                    return;
                                                }
                                            }
                                            Err(err) => {
                                                debug!(error = %err, "ignoring unrecognized ServerFrame in Slack bridge");
                                            }
                                        }
                                    }
                                    Some(Ok(Message::Ping(payload))) => {
                                        let _ = ws.send(Message::Pong(payload)).await;
                                    }
                                    Some(Ok(Message::Close(_))) | None => break,
                                    Some(Err(err)) => {
                                        warn!(error = %err, "daemon WS read error in Slack bridge");
                                        break;
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                    let _ = ev_tx.send(WsBridgeEvent::Disconnected).await;
                }
                Err(err) => {
                    warn!(url = %ws_url, error = %err, "Slack bridge failed connecting to Hespa daemon");
                }
            }
            let delay_ms = WS_BACKOFF_MS[backoff_idx.min(WS_BACKOFF_MS.len() - 1)];
            backoff_idx = (backoff_idx + 1).min(WS_BACKOFF_MS.len() - 1);
            if sleep_or_shutdown(Duration::from_millis(delay_ms), &mut shutdown_rx).await {
                break;
            }
        }
    })
}

fn spawn_slack_socket_mode(
    api: SlackApi,
    in_tx: mpsc::Sender<SlackSocketEvent>,
    mut shutdown_rx: watch::Receiver<bool>,
    status: PlatformStatus,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut backoff_idx = 0usize;
        loop {
            if *shutdown_rx.borrow() {
                break;
            }
            let wss_url = match api.open_socket_connection().await {
                Ok(url) => url,
                Err(err) => {
                    error!(error = %err, "Slack apps.connections.open failed");
                    status.degraded(format!("apps.connections.open failed: {err}"));
                    let secs = SOCKET_BACKOFF_SECS[backoff_idx.min(SOCKET_BACKOFF_SECS.len() - 1)];
                    backoff_idx = (backoff_idx + 1).min(SOCKET_BACKOFF_SECS.len() - 1);
                    if sleep_or_shutdown(Duration::from_secs(secs), &mut shutdown_rx).await {
                        break;
                    }
                    continue;
                }
            };

            match tokio_tungstenite::connect_async(&wss_url).await {
                Ok((mut ws, _)) => {
                    info!("connected to Slack Socket Mode WebSocket");
                    status.connected();
                    backoff_idx = 0;

                    loop {
                        tokio::select! {
                            changed = shutdown_rx.changed() => {
                                if changed.is_err() || *shutdown_rx.borrow() {
                                    let _ = ws.close(None).await;
                                    return;
                                }
                            }
                            maybe_msg = ws.next() => {
                                match maybe_msg {
                                    Some(Ok(Message::Text(txt))) => {
                                        let (envelope_id, event, should_reconnect) = parse_socket_envelope(txt.as_str());
                                        if let Some(env_id) = envelope_id {
                                            let ack = build_envelope_ack(&env_id);
                                            if ws.send(Message::Text(ack.into())).await.is_err() {
                                                break;
                                            }
                                        }
                                        if let Some(ev) = event
                                            && in_tx.send(ev).await.is_err()
                                        {
                                            return;
                                        }
                                        if should_reconnect {
                                            info!("Slack Socket Mode requested disconnect; reconnecting cleanly");
                                            break;
                                        }
                                    }
                                    Some(Ok(Message::Ping(payload))) => {
                                        let _ = ws.send(Message::Pong(payload)).await;
                                    }
                                    Some(Ok(Message::Close(_))) | None => {
                                        status.degraded("Socket Mode connection closed; reconnecting");
                                        break;
                                    }
                                    Some(Err(err)) => {
                                        warn!(error = %err, "Slack Socket Mode WS error");
                                        status.degraded(format!("Socket Mode error: {err}; reconnecting"));
                                        break;
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                }
                Err(err) => {
                    warn!(error = %err, "Slack Socket Mode WS connect failed");
                    status.degraded(format!("Socket Mode connect failed: {err}"));
                }
            }

            let secs = SOCKET_BACKOFF_SECS[backoff_idx.min(SOCKET_BACKOFF_SECS.len() - 1)];
            backoff_idx = (backoff_idx + 1).min(SOCKET_BACKOFF_SECS.len() - 1);
            if sleep_or_shutdown(Duration::from_secs(secs), &mut shutdown_rx).await {
                break;
            }
        }
    })
}

/// Notifies the bridge once a permission prompt is on screen so its buttons can be cleared.
async fn notify_slack_prompt_sent(
    internal_tx: &mpsc::Sender<SlackInternal>,
    request_id: Option<String>,
    channel_id: String,
    ts: Option<String>,
    prompt_text: String,
) {
    if let (Some(request_id), Some(ts)) = (request_id, ts) {
        let _ = internal_tx
            .send(SlackInternal::PermissionMessageSent {
                request_id,
                channel_id,
                ts,
                prompt_text,
            })
            .await;
    }
}

/// First delivery attempt; on failure only the undelivered chunks are queued for retry.
async fn send_or_enqueue_slack(
    api: &SlackApi,
    queue: &mut OutboundQueue,
    internal_tx: &mpsc::Sender<SlackInternal>,
    item: OutboundItem,
) {
    let chunks = slack_chunks(&item.text);
    match api
        .post_chunks(
            &item.target,
            item.thread_ts.as_deref(),
            &chunks,
            item.markup.as_ref(),
        )
        .await
    {
        Ok(ts) => {
            notify_slack_prompt_sent(internal_tx, item.request_id, item.target, ts, item.text)
                .await;
        }
        Err(err) => {
            warn!(
                channel_id = %item.target,
                error = %err,
                "failed to send Slack message; enqueueing for retry"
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
async fn retry_due_slack_entries(
    api: &SlackApi,
    queue: &mut OutboundQueue,
    internal_tx: &mpsc::Sender<SlackInternal>,
    now: i64,
) {
    for entry in queue.due_entries(now) {
        match api
            .post_chunks(
                &entry.target,
                entry.thread_ts.as_deref(),
                &entry.pending_chunks,
                entry.markup.as_ref(),
            )
            .await
        {
            Ok(ts) => {
                queue.mark_delivered(entry.id);
                notify_slack_prompt_sent(
                    internal_tx,
                    entry.request_id,
                    entry.target,
                    ts,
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
                log_slack_retry_failure(&entry, &err, &outcome);
                if let RetryOutcome::DeadLettered(dead) = outcome {
                    let _ = internal_tx.send(SlackInternal::DeadLetter(dead)).await;
                }
            }
        }
    }
}

fn log_slack_retry_failure(entry: &OutboundEntry, err: &ChunkSendError, outcome: &RetryOutcome) {
    match outcome {
        RetryOutcome::DeadLettered(_) => warn!(
            channel_id = %entry.target,
            attempts = entry.attempts + 1,
            error = %err,
            "Slack outbound message undeliverable after retry window; moved to dead letters"
        ),
        _ => warn!(
            channel_id = %entry.target,
            attempts = entry.attempts + 1,
            error = %err,
            "Slack queued outbound retry failed"
        ),
    }
}

fn spawn_slack_sender(
    api: SlackApi,
    data_dir: PathBuf,
    mut rx: mpsc::Receiver<SlackOutbound>,
    internal_tx: mpsc::Sender<SlackInternal>,
    status: PlatformStatus,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut outbound_queue = OutboundQueue::open(&data_dir, "slack", slack_chunks);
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
                    retry_due_slack_entries(&api, &mut outbound_queue, &internal_tx, now_epoch_secs()).await;
                    status.set_outbound_pending(outbound_queue.len());
                    continue;
                }
            };

            match job {
                SlackOutbound::Message {
                    channel_id,
                    thread_ts,
                    text,
                } => {
                    let item = OutboundItem::message(channel_id, thread_ts, text);
                    send_or_enqueue_slack(&api, &mut outbound_queue, &internal_tx, item).await;
                    status.set_outbound_pending(outbound_queue.len());
                }
                SlackOutbound::InboxDigest { channel_id, text } => {
                    let item = OutboundItem::inbox_digest(channel_id, None, text);
                    send_or_enqueue_slack(&api, &mut outbound_queue, &internal_tx, item).await;
                    status.set_outbound_pending(outbound_queue.len());
                }
                SlackOutbound::BlocksMessage {
                    channel_id,
                    thread_ts,
                    fallback_text,
                    blocks,
                } => {
                    let item = OutboundItem {
                        markup: Some(blocks),
                        ..OutboundItem::message(channel_id, thread_ts, fallback_text)
                    };
                    send_or_enqueue_slack(&api, &mut outbound_queue, &internal_tx, item).await;
                    status.set_outbound_pending(outbound_queue.len());
                }
                SlackOutbound::PermissionPrompt {
                    channel_id,
                    thread_ts,
                    request_id,
                    fallback_text,
                    blocks,
                } => {
                    let item = OutboundItem::permission_prompt(
                        channel_id,
                        thread_ts,
                        fallback_text,
                        request_id,
                        blocks,
                    );
                    send_or_enqueue_slack(&api, &mut outbound_queue, &internal_tx, item).await;
                    status.set_outbound_pending(outbound_queue.len());
                }
                SlackOutbound::DropPermissionPrompt { request_id } => {
                    let dropped = outbound_queue.drop_permission_prompt(&request_id);
                    if dropped > 0 {
                        debug!(%request_id, dropped, "dropped queued Slack permission prompt resolved elsewhere");
                    }
                }
                SlackOutbound::UpdateMessage {
                    channel_id,
                    ts,
                    text,
                    blocks,
                } => {
                    if let Err(err) = api.update_message(&channel_id, &ts, &text, &blocks).await {
                        debug!(%channel_id, %ts, error = %err, "failed to update Slack permission message");
                    }
                }
                SlackOutbound::File {
                    channel_id,
                    thread_ts,
                    filename,
                    mime_type,
                    bytes,
                    caption,
                } => {
                    let check = check_upload_size(bytes.len() as u64, SLACK_MAX_UPLOAD_BYTES);
                    let res = match check {
                        Ok(()) => {
                            api.upload_file_bytes(
                                &channel_id,
                                thread_ts.as_deref(),
                                &filename,
                                &mime_type,
                                &bytes,
                                caption.as_deref(),
                            )
                            .await
                        }
                        Err(reason) => Err(ChannelError::SlackApi {
                            description: reason,
                        }),
                    };
                    if let Err(err) = res {
                        warn!(%channel_id, %filename, error = %err, "failed to upload Slack file");
                        let _ = api
                            .post_message(
                                &channel_id,
                                thread_ts.as_deref(),
                                &format!("Failed to upload `{filename}`: {err}"),
                            )
                            .await;
                    }
                }
                SlackOutbound::Deliverables {
                    channel_id,
                    thread_ts,
                    files,
                } => {
                    for file in files {
                        if let Err(reason) =
                            check_upload_size(file.size_bytes, SLACK_MAX_UPLOAD_BYTES)
                        {
                            let _ = api
                                .post_message(
                                    &channel_id,
                                    thread_ts.as_deref(),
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
                                        .post_message(
                                            &channel_id,
                                            thread_ts.as_deref(),
                                            &format_deliverable_fallback(&file, &err.to_string()),
                                        )
                                        .await;
                                    continue;
                                }
                            };
                        if let Err(err) = api
                            .upload_file_bytes(
                                &channel_id,
                                thread_ts.as_deref(),
                                &file.filename,
                                &file.mime_type,
                                &bytes,
                                Some(&file.filename),
                            )
                            .await
                        {
                            warn!(
                                %channel_id,
                                filename = %file.filename,
                                error = %err,
                                "failed to upload Slack deliverable; sending fallback"
                            );
                            let _ = api
                                .post_message(
                                    &channel_id,
                                    thread_ts.as_deref(),
                                    &format_deliverable_fallback(&file, &err.to_string()),
                                )
                                .await;
                        }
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
mod tests {
    use super::*;

    fn test_config(allowed: Vec<&str>) -> SlackConfig {
        SlackConfig {
            bot_token_env: "HESPA_SLACK_BOT_TOKEN".to_owned(),
            app_token_env: "HESPA_SLACK_APP_TOKEN".to_owned(),
            allowed_channel_ids: allowed.into_iter().map(str::to_owned).collect(),
            allowed_user_ids: Vec::new(),
            default_bot: "coder".to_owned(),
            push_postfach: true,
        }
    }

    fn seed_bot() -> (Bot, Session) {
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
        let session: Session = serde_json::from_value(json!({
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
        (bot, session)
    }

    #[test]
    fn strip_slack_mentions_and_route_bots() {
        assert_eq!(
            strip_slack_mentions("<@U12345> @reviewer check PR"),
            "@reviewer check PR"
        );
        assert_eq!(strip_slack_mentions("<@U12345>: /bots"), "/bots");
        assert_eq!(
            parse_bot_routing("<@U12345> @reviewer audit auth", "coder"),
            ("reviewer", "audit auth")
        );
        assert_eq!(
            parse_bot_routing("<@U12345> run tests", "coder"),
            ("coder", "run tests")
        );
        assert_eq!(
            parse_command("<@U12345> /goal status"),
            Some(SlackCommand::Goal {
                arg: "status".to_owned()
            })
        );
    }

    #[test]
    fn file_share_messages_collect_audio_files_only() {
        let raw = json!({
            "envelope_id": "env-9",
            "type": "events_api",
            "payload": {
                "event": {
                    "type": "message",
                    "subtype": "file_share",
                    "channel": "D123",
                    "user": "U42",
                    "text": "",
                    "ts": "1700000000.000200",
                    "files": [
                        {
                            "name": "audio_message.m4a",
                            "mimetype": "audio/mp4",
                            "size": 2048,
                            "url_private_download": "https://files.slack.com/files-pri/T1-F1/download/audio_message.m4a"
                        },
                        {
                            "name": "spec.pdf",
                            "mimetype": "application/pdf",
                            "url_private": "https://files.slack.com/files-pri/T1-F2/spec.pdf"
                        }
                    ]
                }
            }
        })
        .to_string();
        let (_, ev, _) = parse_socket_envelope(&raw);
        let Some(SlackSocketEvent::Message(m)) = ev else {
            panic!("expected a message event");
        };
        assert_eq!(m.audio_files.len(), 1);
        assert_eq!(m.audio_files[0].name, "audio_message.m4a");
        assert_eq!(m.audio_files[0].size, 2048);
        assert!(
            m.audio_files[0]
                .url
                .ends_with("/download/audio_message.m4a")
        );
    }

    #[test]
    fn parse_socket_envelopes_for_events_interactive_and_disconnect() {
        let events_json = json!({
            "envelope_id": "env-1",
            "type": "events_api",
            "payload": {
                "event": {
                    "type": "app_mention",
                    "channel": "C123",
                    "user": "U42",
                    "text": "<@UBOT> run cargo test",
                    "ts": "1700000000.000100"
                }
            }
        })
        .to_string();
        let (env_id, ev, reconnect) = parse_socket_envelope(&events_json);
        assert_eq!(env_id.as_deref(), Some("env-1"));
        assert!(!reconnect);
        assert!(matches!(
            ev,
            Some(SlackSocketEvent::Message(ref m))
                if m.channel_id == "C123" && m.ts == "1700000000.000100"
        ));
        assert_eq!(build_envelope_ack("env-1"), r#"{"envelope_id":"env-1"}"#);

        // Bot messages are ignored to avoid loops.
        let bot_echo = json!({
            "envelope_id": "env-2",
            "type": "events_api",
            "payload": {
                "event": {
                    "type": "message",
                    "channel": "C123",
                    "bot_id": "B999",
                    "text": "my own reply",
                    "ts": "1700000001.000100"
                }
            }
        })
        .to_string();
        let (env_id2, ev2, _) = parse_socket_envelope(&bot_echo);
        assert_eq!(env_id2.as_deref(), Some("env-2"));
        assert!(ev2.is_none());

        // Interactive block_actions envelope.
        let sid = Uuid::new_v4();
        let val = encode_perm_value(SlackPermAction::Once, sid, "req-7");
        let interactive_json = json!({
            "envelope_id": "env-3",
            "type": "interactive",
            "payload": {
                "type": "block_actions",
                "channel": { "id": "C123" },
                "user": { "id": "U42" },
                "message": { "ts": "1700000002.000200", "text": "Permission requested: bash" },
                "actions": [
                    { "action_id": "hespa_perm_once", "value": val }
                ]
            }
        })
        .to_string();
        let (env_id3, ev3, _) = parse_socket_envelope(&interactive_json);
        assert_eq!(env_id3.as_deref(), Some("env-3"));
        assert!(matches!(
            ev3,
            Some(SlackSocketEvent::BlockAction(ref a))
                if a.channel_id == "C123" && a.message_ts.as_deref() == Some("1700000002.000200")
        ));

        // Disconnect envelope triggers clean reconnect.
        let disc = json!({ "type": "disconnect", "reason": "refresh_requested" }).to_string();
        let (_, _, should_reconnect) = parse_socket_envelope(&disc);
        assert!(should_reconnect);
    }

    #[test]
    fn permission_blocks_encode_and_decode_roundtrip() {
        let sid = Uuid::new_v4();
        let blocks =
            build_permission_blocks("Allow bash?", sid, "perm:42:x", Some("Always allow Bash"));
        let elements = blocks[1]["elements"].as_array().expect("elements");
        assert_eq!(elements.len(), 3);
        let once_val = elements[0]["value"].as_str().expect("once value");
        let decoded = decode_perm_value(once_val).expect("decode");
        assert_eq!(decoded.action, SlackPermAction::Once);
        assert_eq!(decoded.session_id, sid);
        assert_eq!(decoded.request_id, "perm:42:x");
    }

    #[tokio::test]
    async fn slack_permission_click_responds_and_clears_buttons() {
        let (ws_out_tx, mut ws_out_rx) = mpsc::channel(16);
        let (slack_out_tx, mut slack_out_rx) = mpsc::channel(16);
        let mut state = SlackBridgeState::new(test_config(vec!["C123"]), ws_out_tx, slack_out_tx);
        state.connected = true;
        let (bot, session) = seed_bot();
        let sid = session.id;
        state
            .handle_server_frame(ServerFrame::BotCreated {
                bot,
                main_session: session,
            })
            .await;
        state.bots_loaded = true;

        // User sends message in channel C123 -> threaded reply target.
        state
            .handle_slack_message(SlackInboundMessage {
                channel_id: "C123".to_owned(),
                channel_type: Some("channel".to_owned()),
                user_id: "U1".to_owned(),
                text: "<@UBOT> run cargo test".to_owned(),
                ts: "1700.001".to_owned(),
                thread_ts: None,
                audio_files: Vec::new(),
            })
            .await;
        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::Subscribe { session_id, .. }) if session_id == sid
        ));
        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::SendMessage { session_id, ref text, .. })
                if session_id == sid && text == "run cargo test"
        ));

        // PermissionRequest emits Block Kit prompt in the thread.
        let perm_ev: SessionEvent = serde_json::from_value(json!({
            "session_id": sid,
            "seq": 2,
            "ts": "2026-12-06T00:00:01Z",
            "payload": {
                "kind": "permission_request",
                "request_id": "req-9",
                "tool_name": "Bash",
                "tool_use_id": "tu-1",
                "description": "Run cargo test",
                "input": { "command": "cargo test" }
            }
        }))
        .expect("perm event json");
        state
            .handle_server_frame(ServerFrame::Event { event: perm_ev })
            .await;
        assert!(matches!(
            slack_out_rx.try_recv().ok(),
            Some(SlackOutbound::PermissionPrompt {
                ref channel_id,
                ref thread_ts,
                ref request_id,
                ..
            }) if channel_id == "C123"
                && thread_ts.as_deref() == Some("1700.001")
                && request_id == "req-9"
        ));

        // User clicks Allow Once button -> RespondPermission + UpdateMessage clearing buttons!
        state
            .handle_block_action(SlackBlockAction {
                channel_id: "C123".to_owned(),
                message_ts: Some("1700.002".to_owned()),
                message_text: Some("Permission requested: Bash".to_owned()),
                user_id: "U1".to_owned(),
                action_id: "hespa_perm_once".to_owned(),
                value: encode_perm_value(SlackPermAction::Once, sid, "req-9"),
            })
            .await;
        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::RespondPermission {
                session_id,
                ref request_id,
                behavior: PermissionBehavior::AllowOnce,
            }) if session_id == sid && request_id == "req-9"
        ));
        assert!(matches!(
            slack_out_rx.try_recv().ok(),
            Some(SlackOutbound::UpdateMessage {
                ref channel_id,
                ref ts,
                ref blocks,
                ..
            }) if channel_id == "C123"
                && ts == "1700.002"
                && blocks.as_array().is_some_and(|arr| arr.len() == 1 && arr[0]["type"] == "section")
        ));
    }

    #[tokio::test]
    async fn slack_dm_pairing_fail_closed_and_live_allowlist() {
        let (ws_out_tx, mut ws_out_rx) = mpsc::channel(16);
        let (slack_out_tx, mut slack_out_rx) = mpsc::channel(16);
        let mut state = SlackBridgeState::new(test_config(vec![]), ws_out_tx, slack_out_tx);
        state.connected = true;
        let (bot, session) = seed_bot();
        let sid = session.id;
        state
            .handle_server_frame(ServerFrame::BotCreated {
                bot,
                main_session: session,
            })
            .await;
        state.bots_loaded = true;

        let dm = SlackInboundMessage {
            channel_id: "D999".to_owned(),
            channel_type: Some("im".to_owned()),
            user_id: "U77".to_owned(),
            text: "hi there".to_owned(),
            ts: "1700.010".to_owned(),
            thread_ts: None,
            audio_files: Vec::new(),
        };

        state.handle_slack_message(dm.clone()).await;
        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::CreatePairingCode {
                channel: ChannelKind::Slack,
                ref external_id,
                ..
            }) if external_id == "D999"
        ));
        assert!(ws_out_rx.try_recv().is_err());

        let code_entry: hespa_proto::ChannelPairingCode = serde_json::from_value(json!({
            "code": "SLK45678",
            "channel": "slack",
            "external_id": "D999",
            "display_name": "slack:U77",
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
            slack_out_rx.try_recv().ok(),
            Some(SlackOutbound::Message { ref channel_id, ref text, .. })
                if channel_id == "D999" && text.contains("hespa pairing approve slack SLK45678")
        ));

        state
            .handle_server_frame(ServerFrame::PairingResolved {
                code: "SLK45678".to_owned(),
                approved: true,
                channel: ChannelKind::Slack,
                external_id: "D999".to_owned(),
                persisted: true,
                persist_error: None,
            })
            .await;
        assert!(state.config.allowed_channel_ids.iter().any(|c| c == "D999"));
        let _ = slack_out_rx.try_recv();

        state.handle_slack_message(dm).await;
        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::Subscribe { session_id, .. }) if session_id == sid
        ));
        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::SendMessage { session_id, ref text, .. })
                if session_id == sid && text == "hi there"
        ));
    }

    #[tokio::test]
    async fn slack_api_retries_http_429_with_retry_after() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock slack server");
        let addr = listener.local_addr().expect("addr");

        let server = tokio::spawn(async move {
            for attempt in 0..2usize {
                let (mut sock, _) = listener.accept().await.expect("accept");
                let mut buf = [0u8; 4096];
                let _ = sock.read(&mut buf).await;
                let resp = if attempt == 0 {
                    let body = r#"{"ok":false,"error":"ratelimited"}"#;
                    format!(
                        "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 0.05\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                } else {
                    let body = r#"{"ok":true,"ts":"1700.999"}"#;
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                };
                sock.write_all(resp.as_bytes()).await.expect("write");
            }
        });

        let api = SlackApi::with_base_url(
            SlackToken("xoxb-test".to_owned()),
            SlackToken("xapp-test".to_owned()),
            format!("http://{addr}"),
        )
        .expect("api");
        let ts = api
            .post_message("C123", None, "hello slack")
            .await
            .expect("should succeed after 429 retry");
        assert_eq!(ts.as_deref(), Some("1700.999"));
        server.await.expect("server");
    }

    #[tokio::test]
    async fn slack_formats_antigravity_bot_and_engine_availability() {
        let (ws_out_tx, _ws_out_rx) = mpsc::channel(16);
        let (slack_out_tx, _slack_out_rx) = mpsc::channel(16);
        let mut state = SlackBridgeState::new(test_config(vec!["C123"]), ws_out_tx, slack_out_tx);
        state.connected = true;

        let bot_id = Uuid::new_v4();
        let bot: Bot = serde_json::from_value(json!({
            "id": bot_id,
            "name": "scout",
            "engine": "antigravity",
            "model": null,
            "effort": "default",
            "auth_mode": { "kind": "subscription" },
            "workspace_path": "/tmp/ws",
            "persona": "",
            "permissions": "manual",
            "created_at": "2026-12-06T00:00:00Z"
        }))
        .expect("antigravity bot json");
        let session: Session = serde_json::from_value(json!({
            "id": Uuid::new_v4(),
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
            .handle_server_frame(ServerFrame::HelloAck {
                protocol_version: hespa_proto::PROTOCOL_VERSION,
                min_protocol_version: 1,
                daemon_version: "0.4.0".to_owned(),
                claude_version: None,
                host_name: "devbox".to_owned(),
                engines: vec![EngineAvailability {
                    acp_presets: Vec::new(),
                    engine: hespa_proto::EngineKind::Antigravity,
                    available: true,
                    version: Some("1.5.25".to_owned()),
                    logged_in: true,
                    models: Vec::new(),
                }],
                active_goals: Vec::new(),
                active_loops: Vec::new(),
                kanban_open_count: 0,
                hooks_count: 0,
                config_issues: Vec::new(),
            })
            .await;
        state
            .handle_server_frame(ServerFrame::BotCreated {
                bot,
                main_session: session,
            })
            .await;

        assert!(state.format_bots_list().contains("Antigravity CLI"));
        assert!(state.format_status("C1").contains("Antigravity CLI"));
    }

    #[tokio::test]
    async fn slack_sends_task_lines_but_never_subagent_steps() {
        let (ws_out_tx, _ws_out_rx) = mpsc::channel(16);
        let (slack_out_tx, mut slack_out_rx) = mpsc::channel(16);
        let mut state = SlackBridgeState::new(test_config(vec!["C123"]), ws_out_tx, slack_out_tx);
        let sid = Uuid::new_v4();
        state
            .session_origin_target
            .insert(sid, SlackTarget::channel_only("C123"));

        for event in crate::common::subagent_task_test_events(sid) {
            state
                .handle_server_frame(ServerFrame::Event { event })
                .await;
        }
        let mut sent = Vec::new();
        while let Ok(out) = slack_out_rx.try_recv() {
            match out {
                SlackOutbound::Message {
                    channel_id, text, ..
                } => {
                    assert_eq!(channel_id, "C123");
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
    async fn slack_bridge_drops_resolved_prompts_and_surfaces_dead_letters() {
        let (ws_out_tx, mut ws_out_rx) = mpsc::channel(16);
        let (slack_out_tx, mut slack_out_rx) = mpsc::channel(16);
        let mut state = SlackBridgeState::new(test_config(vec!["C123"]), ws_out_tx, slack_out_tx);
        let sid = Uuid::new_v4();
        state
            .session_origin_target
            .insert(sid, SlackTarget::channel_only("C123"));
        let (request, decision) = perm_events(sid);

        state
            .handle_server_frame(ServerFrame::Event { event: request })
            .await;
        assert!(matches!(
            slack_out_rx.try_recv().ok(),
            Some(SlackOutbound::PermissionPrompt { ref request_id, .. }) if request_id == "req-5"
        ));
        state
            .handle_server_frame(ServerFrame::Event { event: decision })
            .await;
        assert!(matches!(
            slack_out_rx.try_recv().ok(),
            Some(SlackOutbound::DropPermissionPrompt { ref request_id }) if request_id == "req-5"
        ));
        state
            .handle_internal_event(SlackInternal::PermissionMessageSent {
                request_id: "req-5".to_owned(),
                channel_id: "C123".to_owned(),
                ts: "17.5".to_owned(),
                prompt_text: "Allow Bash?".to_owned(),
            })
            .await;
        assert!(matches!(
            slack_out_rx.try_recv().ok(),
            Some(SlackOutbound::UpdateMessage { ref ts, ref text, .. })
                if ts == "17.5" && text.contains("Denied")
        ));

        state
            .handle_internal_event(SlackInternal::DeadLetter(dead_letter_for("C123")))
            .await;
        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::ReportOutboundDeadLetter { channel: ChannelKind::Slack, ref target, ref bot, .. })
                if target == "C123" && bot.as_deref() == Some("coder")
        ));
    }

    #[tokio::test]
    async fn slack_post_chunks_reports_delivered_count_on_failure() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let script = [
                ("HTTP/1.1 200 OK", r#"{"ok":true,"ts":"1.1"}"#),
                (
                    "HTTP/1.1 200 OK",
                    r#"{"ok":false,"error":"channel_not_found"}"#,
                ),
            ];
            for (status, body) in script {
                let (mut sock, _) = listener.accept().await.expect("accept");
                let mut buf = vec![0u8; 65_536];
                let _ = sock.read(&mut buf).await;
                let resp = format!(
                    "{status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                sock.write_all(resp.as_bytes()).await.expect("write");
            }
        });
        let api = SlackApi::with_base_url(
            SlackToken("xoxb-test".to_owned()),
            SlackToken("xapp-test".to_owned()),
            format!("http://{addr}"),
        )
        .expect("api");
        let chunks = vec!["one".to_owned(), "two".to_owned(), "three".to_owned()];
        let err = api
            .post_chunks("C123", None, &chunks, None)
            .await
            .expect_err("second chunk fails");
        assert_eq!(err.delivered, 1);
        assert!(err.error.to_string().contains("channel_not_found"));
        server.await.expect("server");
    }

    fn slack_prompt_state() -> (
        SlackBridgeState,
        mpsc::Receiver<ClientFrame>,
        mpsc::Receiver<SlackOutbound>,
        Uuid,
    ) {
        let (ws_out_tx, ws_out_rx) = mpsc::channel(64);
        let (slack_out_tx, slack_out_rx) = mpsc::channel(64);
        let mut state = SlackBridgeState::new(test_config(vec!["C123"]), ws_out_tx, slack_out_tx);
        let sid = Uuid::new_v4();
        state.session_origin_target.insert(
            sid,
            SlackTarget::new("C123", Some("1700000000.000100".to_owned())),
        );
        (state, ws_out_rx, slack_out_rx, sid)
    }

    fn slack_msg(text: &str, ts: &str, thread_ts: Option<&str>) -> SlackInboundMessage {
        SlackInboundMessage {
            channel_id: "C123".to_owned(),
            channel_type: Some("channel".to_owned()),
            user_id: "U1".to_owned(),
            text: text.to_owned(),
            ts: ts.to_owned(),
            thread_ts: thread_ts.map(str::to_owned),
            audio_files: Vec::new(),
        }
    }

    fn slack_press(value: &str, ts: &str) -> SlackBlockAction {
        SlackBlockAction {
            channel_id: "C123".to_owned(),
            message_ts: Some(ts.to_owned()),
            message_text: None,
            user_id: "U1".to_owned(),
            action_id: "hespa_prompt_0_0".to_owned(),
            value: value.to_owned(),
        }
    }

    /// Sends a prompt event and confirms its delivery; returns the fallback text and blocks.
    async fn slack_post_prompt(
        state: &mut SlackBridgeState,
        out_rx: &mut mpsc::Receiver<SlackOutbound>,
        event: SessionEvent,
        ts: &str,
    ) -> (String, Value) {
        state
            .handle_server_frame(ServerFrame::Event { event })
            .await;
        let Some(SlackOutbound::PermissionPrompt {
            channel_id,
            thread_ts,
            request_id,
            fallback_text,
            blocks,
        }) = out_rx.try_recv().ok()
        else {
            panic!("expected a Block Kit prompt");
        };
        assert_eq!(channel_id, "C123");
        assert_eq!(thread_ts.as_deref(), Some("1700000000.000100"));
        state
            .handle_internal_event(SlackInternal::PermissionMessageSent {
                request_id,
                channel_id,
                ts: ts.to_owned(),
                prompt_text: fallback_text.clone(),
            })
            .await;
        (fallback_text, blocks)
    }

    fn button_values(blocks: &Value) -> Vec<String> {
        blocks
            .as_array()
            .into_iter()
            .flatten()
            .filter(|b| b["type"] == "actions")
            .flat_map(|b| b["elements"].as_array().cloned().unwrap_or_default())
            .filter_map(|e| e["value"].as_str().map(str::to_owned))
            .collect()
    }

    #[tokio::test]
    async fn slack_questions_buttons_and_thread_text_replies() {
        use crate::interactive::fixtures;
        let (mut state, mut ws_out_rx, mut out_rx, sid) = slack_prompt_state();
        let thread = Some("1700000000.000100");

        let (text, blocks) = slack_post_prompt(
            &mut state,
            &mut out_rx,
            fixtures::ask_event(sid, 1, "req-q"),
            "1700000000.000200",
        )
        .await;
        assert!(text.starts_with("*The agent has questions*"));
        assert_eq!(blocks[0]["type"], "section");
        assert_eq!(blocks[1]["type"], "actions");
        let values = button_values(&blocks);
        assert_eq!(values.len(), 2);
        assert_eq!(blocks[1]["elements"][1]["text"]["text"], "Q1: Blue");
        assert_ne!(
            blocks[1]["elements"][0]["action_id"],
            blocks[1]["elements"][1]["action_id"]
        );

        // A top-level channel message starts its own thread: not an answer.
        assert!(
            !state
                .try_answer_prompt(&slack_msg("hello", "1700000000.000300", None), "hello")
                .await
        );

        // Button, then a thread reply answering the rest.
        state
            .handle_block_action(slack_press(&values[1], "1700000000.000200"))
            .await;
        assert!(matches!(
            out_rx.try_recv().ok(),
            Some(SlackOutbound::UpdateMessage { ref ts, ref text, ref blocks, .. })
                if ts == "1700000000.000200" && text.contains("1. Color: Blue")
                    && blocks.as_array().is_some_and(|b| b.len() == 1)
        ));
        assert!(ws_out_rx.try_recv().is_err());
        state
            .handle_slack_message(slack_msg("2: 2", "1700000000.000400", thread))
            .await;
        let Some(ClientFrame::AnswerQuestion { answers, .. }) = ws_out_rx.try_recv().ok() else {
            panic!("expected AnswerQuestion");
        };
        assert_eq!(answers["Which color?"], "Blue");
        assert_eq!(answers["Which toppings?"], "Ham");
        assert!(matches!(
            out_rx.try_recv().ok(),
            Some(SlackOutbound::UpdateMessage { ref text, ref blocks, .. })
                if text.contains("*Answered:*") && blocks.as_array().is_some_and(|b| b.len() == 1)
        ));
        assert!(matches!(
            out_rx.try_recv().ok(),
            Some(SlackOutbound::Message { ref text, ref thread_ts, .. })
                if text == "Answer sent." && thread_ts.as_deref() == thread
        ));
        assert!(
            !state
                .try_answer_prompt(&slack_msg("thanks", "1700000000.000500", thread), "thanks")
                .await
        );
    }

    #[tokio::test]
    async fn slack_plan_review_cancel_and_always() {
        use crate::interactive::fixtures;
        let (mut state, mut ws_out_rx, mut out_rx, sid) = slack_prompt_state();
        let thread = Some("1700000000.000100");

        let (_, blocks) = slack_post_prompt(
            &mut state,
            &mut out_rx,
            fixtures::plan_event(sid, 1, "req-p"),
            "1700000000.000200",
        )
        .await;
        let values = button_values(&blocks);
        assert_eq!(values.len(), 3);
        assert_eq!(blocks[1]["elements"][0]["style"], "primary");
        assert_eq!(blocks[1]["elements"][2]["text"]["text"], "Keep planning");
        state
            .handle_block_action(slack_press(&values[2], "1700000000.000200"))
            .await;
        assert!(matches!(
            out_rx.try_recv().ok(),
            Some(SlackOutbound::UpdateMessage { ref text, .. }) if text.contains("*Keep planning:*")
        ));
        state
            .handle_slack_message(slack_msg("Use a feature flag", "1700000000.000300", thread))
            .await;
        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::RespondPermission { behavior: PermissionBehavior::Reject { reason: Some(ref r) }, .. })
                if r == "Use a feature flag"
        ));
        while out_rx.try_recv().is_ok() {}

        let _ = slack_post_prompt(
            &mut state,
            &mut out_rx,
            fixtures::ask_event(sid, 2, "req-c"),
            "1700000000.000600",
        )
        .await;
        state
            .handle_server_frame(ServerFrame::Event {
                event: fixtures::cancelled_event(sid, 3, "req-c"),
            })
            .await;
        assert!(matches!(
            out_rx.try_recv().ok(),
            Some(SlackOutbound::UpdateMessage { ref ts, ref text, ref blocks, .. })
                if ts == "1700000000.000600" && text.ends_with("Withdrawn (interrupted).")
                    && blocks.as_array().is_some_and(|b| b.len() == 1)
        ));

        let (_, blocks) = slack_post_prompt(
            &mut state,
            &mut out_rx,
            fixtures::bash_event(sid, 4, "req-a", false),
            "1700000000.000700",
        )
        .await;
        assert_eq!(button_values(&blocks).len(), 2);
        let (_, blocks) = slack_post_prompt(
            &mut state,
            &mut out_rx,
            fixtures::bash_event(sid, 5, "req-b", true),
            "1700000000.000800",
        )
        .await;
        assert_eq!(
            blocks[1]["elements"][1]["text"]["text"],
            "Always allow Bash(npm test:*)"
        );
    }

    #[tokio::test]
    async fn slack_needs_lists_with_blocks_and_acts() {
        use hespa_proto::NeedsYouAction;

        assert_eq!(
            parse_command("/needs"),
            Some(SlackCommand::Needs { arg: String::new() })
        );
        let (mut state, mut ws_out_rx, mut out_rx, _sid) = slack_prompt_state();
        state.connected = true;
        state
            .handle_slack_message(slack_msg("/needs", "1700.010", None))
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
        let Some(SlackOutbound::BlocksMessage {
            channel_id,
            fallback_text,
            blocks,
            ..
        }) = out_rx.try_recv().ok()
        else {
            panic!("expected the /needs list with Block Kit buttons");
        };
        assert_eq!(channel_id, "C123");
        assert!(fallback_text.contains("`perm:11111111`"));
        let blocks = blocks.as_array().cloned().unwrap_or_default();
        assert_eq!(blocks.len(), 4, "section + one actions block per item");
        let ack = blocks[2]["elements"][0]["value"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        assert_eq!(blocks[2]["elements"][0]["text"]["text"], "2 Ack");

        state
            .handle_block_action(slack_press(&ack, "1700.011"))
            .await;
        let kanban_id = snapshot.items[1].id.clone();
        assert!(matches!(
            ws_out_rx.try_recv().ok(),
            Some(ClientFrame::NeedsYouAct { ref item_id, action: NeedsYouAction::Ack, .. })
                if *item_id == kanban_id
        ));
        state
            .handle_server_frame(ServerFrame::NeedsYouActed {
                item_id: kanban_id,
                host: None,
                detail: "Acknowledged.".to_owned(),
            })
            .await;
        assert!(matches!(
            out_rx.try_recv().ok(),
            Some(SlackOutbound::Message { ref channel_id, ref text, .. })
                if channel_id == "C123" && text.ends_with("Acknowledged.")
        ));
    }

    fn sl_text(channel_id: &str, user: &str, text: &str, ts: &str) -> SlackInboundMessage {
        SlackInboundMessage {
            channel_id: channel_id.to_owned(),
            channel_type: Some(
                if channel_id.starts_with('D') {
                    "im"
                } else {
                    "channel"
                }
                .to_owned(),
            ),
            user_id: user.to_owned(),
            text: text.to_owned(),
            ts: ts.to_owned(),
            thread_ts: None,
            audio_files: Vec::new(),
        }
    }

    fn sl_next_sent_session(ws_out_rx: &mut mpsc::Receiver<ClientFrame>) -> Option<Uuid> {
        while let Ok(frame) = ws_out_rx.try_recv() {
            if let ClientFrame::SendMessage { session_id, .. } = frame {
                return Some(session_id);
            }
        }
        None
    }

    fn sl_digests(slack_out_rx: &mut mpsc::Receiver<SlackOutbound>) -> Vec<(String, String)> {
        let mut out = Vec::new();
        while let Ok(item) = slack_out_rx.try_recv() {
            if let SlackOutbound::InboxDigest { channel_id, text } = item {
                out.push((channel_id, text));
            }
        }
        out
    }

    #[tokio::test]
    async fn slack_routes_pick_bot_per_channel_user_and_pin_sessions() {
        use crate::common::route_fixtures::{bot, route, session};
        let sl = ChannelKind::Slack;
        let (ws_out_tx, mut ws_out_rx) = mpsc::channel(64);
        let (slack_out_tx, _slack_out_rx) = mpsc::channel(64);
        let mut state =
            SlackBridgeState::new(test_config(vec!["C100", "D200"]), ws_out_tx, slack_out_tx)
                .with_routes(vec![
                    route(
                        sl,
                        "C100",
                        None,
                        Some("research"),
                        Some("weekly report"),
                        false,
                    ),
                    route(sl, "C100", Some("U7"), Some("ops"), Some("main"), false),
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
            .handle_slack_message(sl_text("C100", "U8", "status?", "1.1"))
            .await;
        assert_eq!(sl_next_sent_session(&mut ws_out_rx), Some(weekly_id));
        state
            .handle_slack_message(sl_text("C100", "U7", "deploy", "1.2"))
            .await;
        assert_eq!(sl_next_sent_session(&mut ws_out_rx), Some(mains["ops"]));
        state
            .handle_slack_message(sl_text("C100", "U8", "@coder hi", "1.3"))
            .await;
        assert_eq!(sl_next_sent_session(&mut ws_out_rx), Some(mains["coder"]));
        state
            .handle_slack_message(sl_text("D200", "U8", "hello", "1.4"))
            .await;
        assert_eq!(sl_next_sent_session(&mut ws_out_rx), Some(mains["coder"]));
        state
            .handle_slack_message(sl_text("C100", "U8", "/main", "1.5"))
            .await;
        state
            .handle_slack_message(sl_text("C100", "U8", "back to main", "1.6"))
            .await;
        assert_eq!(
            sl_next_sent_session(&mut ws_out_rx),
            Some(mains["research"])
        );
    }

    #[tokio::test]
    async fn slack_channel_delivery_is_fail_closed_and_inbox_push_respects_routes() {
        use crate::common::route_fixtures::{delivery, postfach_item, route};
        let sl = ChannelKind::Slack;
        let (ws_out_tx, _ws_out_rx) = mpsc::channel(16);
        let (slack_out_tx, mut out_rx) = mpsc::channel(16);
        let mut cfg = test_config(vec!["C100", "D200", "D300"]);
        cfg.push_postfach = false;
        let mut state = SlackBridgeState::new(cfg, ws_out_tx, slack_out_tx);
        let bot_id = Uuid::new_v4();

        // Allowlisted channel: delivered even with push_postfach = false (escaped mrkdwn).
        let mut targeted = delivery(sl, Some("C100"), bot_id);
        targeted.text = "ping <!channel> & done".to_owned();
        state
            .handle_server_frame(ServerFrame::ChannelDelivery { delivery: targeted })
            .await;
        let sent = sl_digests(&mut out_rx);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, "C100");
        assert!(sent[0].1.starts_with("*Morning briefing*"));
        assert!(sent[0].1.contains("ping &lt;!channel&gt; &amp; done"));

        // Not allowlisted or another channel kind: dropped.
        state
            .handle_server_frame(ServerFrame::ChannelDelivery {
                delivery: delivery(sl, Some("C999"), bot_id),
            })
            .await;
        state
            .handle_server_frame(ServerFrame::ChannelDelivery {
                delivery: delivery(ChannelKind::Discord, Some("C100"), bot_id),
            })
            .await;
        assert!(sl_digests(&mut out_rx).is_empty());

        // No channel: the Inbox targets (DM channels `D...`).
        state
            .handle_server_frame(ServerFrame::ChannelDelivery {
                delivery: delivery(sl, None, bot_id),
            })
            .await;
        let targets: Vec<String> = sl_digests(&mut out_rx)
            .into_iter()
            .map(|(c, _)| c)
            .collect();
        assert_eq!(targets, vec!["D200".to_owned(), "D300".to_owned()]);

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
        assert!(sl_digests(&mut out_rx).is_empty());

        // Default: DMs only, never the shared channel.
        state
            .handle_server_frame(ServerFrame::PostfachAdded {
                item: postfach_item(bot_id),
                push: true,
                priority: hespa_proto::NotifyPriority::Default,
            })
            .await;
        let sent = sl_digests(&mut out_rx);
        assert_eq!(
            sent.iter().map(|(c, _)| c.as_str()).collect::<Vec<_>>(),
            vec!["D200", "D300"]
        );
        assert!(sent[0].1.contains("Nightly build green"));

        // `inbox = true` routes replace the DM default (non-allowlisted ones are skipped).
        let mut state = state.with_routes(vec![
            route(sl, "C100", None, None, None, true),
            route(sl, "C555", None, None, None, true),
        ]);
        state
            .handle_server_frame(ServerFrame::PostfachAdded {
                item: postfach_item(bot_id),
                push: true,
                priority: hespa_proto::NotifyPriority::Default,
            })
            .await;
        let targets: Vec<String> = sl_digests(&mut out_rx)
            .into_iter()
            .map(|(c, _)| c)
            .collect();
        assert_eq!(targets, vec!["C100".to_owned()]);
    }
}
