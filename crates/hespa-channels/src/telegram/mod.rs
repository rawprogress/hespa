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
    MessageOrigin, PROTOCOL_VERSION, PermissionBehavior, PostfachItem, ServerFrame, Session,
    SessionEvent, SessionKind, TelegramConfig, UpdateBotSpec,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message;
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::common::{
    BotUpdateKind, ChatRouter, CollectDebouncer, MAX_INBOUND_ATTACHMENT_BYTES,
    MAX_RATE_LIMIT_ATTEMPTS, MEMORY_RECALL_LIMIT, MultipartBuilder, NO_INBOX_TARGET,
    PAIRING_REQUEST_COOLDOWN, PENDING_WAITER_TTL, ParsedGoalCmd, ParsedKanbanCmd, ParsedLoopCmd,
    PlatformStatus, SAVE_USAGE, TELEGRAM_MAX_UPLOAD_BYTES, UploadReport, addresses_hespa_bot,
    build_attachment_from_download, channel_delivery_result, check_upload_size,
    clamp_retry_after_secs, connect_daemon_ws, contains_mention, export_mime_type,
    format_bot_updated, format_btw_reply, format_deliverable_fallback, format_export_caption,
    format_goal_status_changed, format_goal_updated, format_handoff_result, format_kanban_board,
    format_kanban_task_updated, format_loop_tick, format_loop_updated, format_pairing_reply,
    format_permission_prompt, format_recalled_memory, format_task_event, inbound_attachment_dest,
    now_epoch_secs, parse_effort_arg, parse_export_format_arg, parse_goal_arg, parse_kanban_arg,
    parse_loop_arg, parse_model_arg, parse_permission_mode_arg, pick_session, prune_waiter_map,
    prune_waiter_vec, report_delivery_after_uploads, resolve_daemon_auth_token,
    should_send_telegram_as_photo, spawn_status_reporter, strip_leading_mention,
    transcribe_inbound_audio, truncate_chars,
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

mod api;
mod commands;
mod frames;
mod helpers;
mod inbound;
mod prompts;
mod state;
mod tasks;
mod wire;

use api::*;
pub use helpers::*;
use tasks::*;
use wire::*;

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
        /// Gets the files that could not be uploaded (`channel_send`).
        report: Option<UploadReport>,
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

/// The downloaded items of an album so far; dispatched as one message once no item
/// arrived for [`ALBUM_QUIET`].
#[derive(Debug)]
struct PendingAlbum {
    target_bot: String,
    text: String,
    attachments: Vec<Attachment>,
    deadline: Instant,
}

/// How long an album waits for its next item.
const ALBUM_QUIET: Duration = Duration::from_secs(3);

#[derive(Debug)]
enum BridgeInternal {
    DispatchMessage {
        chat_id: i64,
        target_bot: String,
        text: String,
        attachments: Vec<Attachment>,
        /// Album (`media_group_id`) the message belongs to: its items make one turn.
        album: Option<String>,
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
    /// The bot's `@username` from `getMe` (mention detection in group chats).
    BotUsername(String),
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
        let identity_task =
            spawn_bot_identity_lookup(self.api.clone(), internal_tx.clone(), shutdown_rx.clone());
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
            let next_deadline = [state.debouncer.next_deadline(), state.next_album_deadline()]
                .into_iter()
                .flatten()
                .min();
            let debounce_sleep = async {
                if let Some(deadline) = next_deadline {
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
        identity_task.abort();
        status_task.abort();
        let _ = send_task.await;
        Ok(())
    }
}

/// Looks up the bot's `@username` (`getMe`) until it succeeds, for mention gating.
fn spawn_bot_identity_lookup(
    api: TelegramApi,
    internal_tx: mpsc::Sender<BridgeInternal>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            match api.get_me_username().await {
                Ok(Some(username)) => {
                    let _ = internal_tx
                        .send(BridgeInternal::BotUsername(username))
                        .await;
                    return;
                }
                Ok(None) => return,
                Err(err) => {
                    debug!(error = %err, "Telegram getMe failed; retrying");
                }
            }
            tokio::select! {
                _ = shutdown_rx.changed() => return,
                () = tokio::time::sleep(Duration::from_secs(30)) => {}
            }
        }
    })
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
    /// The bot's own `@username` (from `getMe`; `None` until known).
    bot_username: Option<String>,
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
    /// Albums being collected, by (chat, `media_group_id`).
    albums: HashMap<(i64, String), PendingAlbum>,
    pairing_requested_at: HashMap<i64, Instant>,
    pending_pairing_replies: HashSet<i64>,
}

// ============================================================================
// Unit Tests (Pure, Offline, Deterministic)
// ============================================================================

#[cfg(test)]
mod tests;
