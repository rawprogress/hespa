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

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use hespa_proto::prompts::{PromptKind, describe_suggestions, parse_questions, plan_markdown};
use hespa_proto::{
    Attachment, Bot, ChannelDelivery, ChannelKind, ChannelRoute, ClientFrame, DeliverableFile,
    EngineAvailability, EventPayload, FEATURE_CHANNEL_DELIVERY, FEATURE_IDENTITY_LINKS,
    FEATURE_INTERACTIVE_PROMPTS, InboxMode, KanbanWorkspaceMode, MessageOrigin, PROTOCOL_VERSION,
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
    MAX_RATE_LIMIT_ATTEMPTS, MEMORY_RECALL_LIMIT, NO_INBOX_TARGET, PAIRING_REQUEST_COOLDOWN,
    PENDING_WAITER_TTL, ParsedGoalCmd, ParsedKanbanCmd, ParsedLoopCmd, PlatformStatus, SAVE_USAGE,
    UploadReport, addresses_hespa_bot, build_attachment_from_download, channel_delivery_result,
    check_upload_size, clamp_retry_after_secs, close_daemon_ws, connect_daemon_ws,
    export_mime_type, format_bot_updated, format_btw_reply, format_deliverable_fallback,
    format_export_caption, format_goal_status_changed, format_goal_updated, format_handoff_result,
    format_kanban_board, format_kanban_task_updated, format_loop_tick, format_loop_updated,
    format_pairing_reply, format_permission_prompt, format_recalled_memory, format_task_event,
    inbound_attachment_dest, now_epoch_secs, parse_effort_arg, parse_export_format_arg,
    parse_goal_arg, parse_kanban_arg, parse_loop_arg, parse_model_arg, parse_permission_mode_arg,
    pick_session, prune_waiter_map, prune_waiter_vec, report_delivery_after_uploads,
    resolve_daemon_auth_token, sanitize_filename, spawn_status_reporter, transcribe_inbound_audio,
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
use commands::*;
pub use helpers::*;
use tasks::*;
pub use wire::*;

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
// Bridge Coordination Types
// ============================================================================

/// What the bridge state needs to fetch inbound files.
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
        /// Gets the files that could not be uploaded (`channel_send`).
        report: Option<UploadReport>,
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
    /// Inbound message whose files were downloaded (audio transcribed).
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
    /// Channel threads started by a message that addressed the bot: follow-ups in them
    /// address it too (mention gating).
    /// Recently handled messages (`channel`, `ts`): Slack delivers a mention as both a
    /// `message` and an `app_mention` event, which must make one turn.
    handled_messages: VecDeque<(String, String)>,
    engaged_threads: HashSet<(String, String)>,
    sessions_by_bot: HashMap<Uuid, Vec<Session>>,
    subscribed_sessions: HashSet<Uuid>,
    session_last_seq: HashMap<Uuid, i64>,
    session_origin_target: HashMap<Uuid, SlackTarget>,
    /// Latest target of every channel that wrote to a session, so a turn's replies reach
    /// the channel (and thread) that started it even after another channel wrote.
    session_chat_targets: HashMap<Uuid, HashMap<String, SlackTarget>>,
    channel_active_thread: HashMap<(String, Uuid), Uuid>,
    sent_text_in_turn: HashSet<Uuid>,
    /// Engine error already posted in the session's current turn (its `TurnComplete`
    /// repeats it as `result_text`, which is then not posted again).
    error_sent_in_turn: HashMap<Uuid, String>,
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
    /// Downloads inbound files (`None` in unit tests).
    inbound_media: Option<SlackInboundMedia>,
}

// ============================================================================
// Unit Tests (Pure, Offline, Deterministic)
// ============================================================================

#[cfg(test)]
mod tests;
