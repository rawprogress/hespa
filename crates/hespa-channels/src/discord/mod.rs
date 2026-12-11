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
    MessageOrigin, PROTOCOL_VERSION, PermissionBehavior, PostfachItem, ServerFrame, Session,
    SessionEvent, SessionKind, UpdateBotSpec,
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
    MEMORY_RECALL_LIMIT, MultipartBuilder, NO_INBOX_TARGET, PAIRING_REQUEST_COOLDOWN,
    PENDING_WAITER_TTL, ParsedGoalCmd, ParsedKanbanCmd, ParsedLoopCmd, PlatformStatus, SAVE_USAGE,
    UploadReport, addresses_hespa_bot, build_attachment_from_download, channel_delivery_result,
    check_upload_size, clamp_retry_after_secs, connect_daemon_ws, export_mime_type,
    format_bot_updated, format_btw_reply, format_deliverable_fallback, format_export_caption,
    format_goal_status_changed, format_goal_updated, format_handoff_result, format_kanban_board,
    format_kanban_task_updated, format_loop_tick, format_loop_updated, format_pairing_reply,
    format_permission_prompt, format_recalled_memory, format_task_event, inbound_attachment_dest,
    now_epoch_secs, parse_effort_arg, parse_export_format_arg, parse_goal_arg, parse_kanban_arg,
    parse_loop_arg, parse_model_arg, parse_permission_mode_arg, pick_session, prune_waiter_map,
    prune_waiter_vec, report_delivery_after_uploads, resolve_daemon_auth_token, sanitize_filename,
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
pub use wire::*;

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
        /// Gets the files that could not be uploaded (`channel_send`).
        report: Option<UploadReport>,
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

// ============================================================================
// Unit Tests (Pure, Offline, Deterministic)
// ============================================================================

#[cfg(test)]
mod tests;
