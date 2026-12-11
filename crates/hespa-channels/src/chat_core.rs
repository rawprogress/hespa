//! Platform-neutral chat bridge core shared by the Matrix, Signal and Email bridges.
//!
//! A bridge is split into a thin **transport** (the platform: HTTP API, `signal-cli`,
//! IMAP/SMTP) and this **core**, which owns everything platform-independent:
//!
//! - the daemon WebSocket connection (reconnect, `hello` as `hespa-<channel>` with
//!   [`FEATURE_INTERACTIVE_PROMPTS`] and [`FEATURE_CHANNEL_DELIVERY`]),
//! - authorization: chat allowlist, [`is_sender_authorized`] and fail-closed pairing (with a
//!   cooldown; a transport can disable pairing),
//! - routing: `@bot` prefixes, `[[routes]]` (bot + session pin) and the default bot,
//! - the session policy: normal chats talk to the selected / pinned session or the bot's Main
//!   session; a message with a [`ConversationKey`] (or one marked `untrusted`) goes into a
//!   dedicated thread per conversation, created on demand and remembered across restarts in
//!   `<data_dir>/channels/<channel>-threads.json`; untrusted messages are sent with
//!   `untrusted: true` and never reach a Main session,
//! - streaming replies (one message per assistant text block, or one per turn), chunking,
//!   deliverables, missed-reply delivery after reconnects (`Replay`),
//! - permission prompts, questions and plan reviews as **text** (`allow` / `always` /
//!   `deny`, numbered answers, `approve` / `keep planning`),
//! - a small command set (`/help`, `/bots`, `/threads`, `/thread`, `/main`, `/stop`,
//!   `/status`, `/needs`),
//! - Inbox pushes and targeted job output (`ChannelDelivery`),
//! - the durable outbound retry queue (`<data_dir>/outbound-<channel>.jsonl`) with dead
//!   letters reported to the Inbox, burst debouncing (`collect_debounce_ms`), media
//!   downloads after authorization and voice transcription (shared `[voice]`),
//! - status reporting (`report_channel_status`).
//!
//! # Writing a transport
//!
//! 1. Implement [`ChatTransport`] (send text, optionally files / typing / media download).
//! 2. In the bridge's `run`, build a [`CoreConfig`] with [`CoreConfig::new`], create the
//!    event channel with [`channel`], spawn the platform receive loop that feeds
//!    [`CoreHandle`] (inbound messages, platform status, fatal errors) and finally await
//!    [`run`] (or [`run_until`] with a shutdown signal).
//!
//! Commands not available here (compared with Telegram): `/model`, `/effort`, `/mode`,
//! `/memory`, `/goal`, `/loop`, `/btw`, `/bg`, `/kanban`, `/save`, buttons and message edits.
//! Unknown slash commands are passed to the bot unchanged (engine commands).

use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use futures_util::{SinkExt, StreamExt};
use hespa_proto::prompts::{
    PromptKind, QuestionSpec, describe_suggestions, parse_questions, plan_markdown,
};
use hespa_proto::{
    Attachment, Bot, ChannelDelivery, ChannelKind, ChannelRoute, ChannelState, ChannelStatusReport,
    ClientFrame, DeliverableFile, EngineAvailability, EventPayload, FEATURE_CHANNEL_DELIVERY,
    FEATURE_INTERACTIVE_PROMPTS, InboxMode, MessageOrigin, NeedsYouAction, PROTOCOL_VERSION,
    PermissionBehavior, PostfachItem, ServerFrame, Session, SessionEvent, SessionKind,
    inbox_route_chats,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message;
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::common::{
    ChatRouter, CollectDebouncer, MAX_INBOUND_ATTACHMENT_BYTES, NO_INBOX_TARGET,
    PAIRING_REQUEST_COOLDOWN, PENDING_WAITER_TTL, UploadReport, addresses_hespa_bot,
    build_attachment_from_download, channel_delivery_result, check_upload_size, close_daemon_ws,
    connect_daemon_ws, format_bytes, format_deliverable_fallback, format_pairing_reply,
    format_permission_prompt, format_task_event, now_epoch_secs, parse_bot_routing, pick_session,
    prune_waiter_map, prune_waiter_vec, read_registered_deliverable, report_delivery_after_uploads,
    resolve_daemon_auth_token, split_message, transcribe_inbound_audio, truncate_chars,
};
use crate::continuity::ReplyOrigins;
use crate::interactive::{
    PromptAction, PromptBody, PromptTracker, PromptUpdate, fit_head, is_answer_candidate,
    permission_decision_label, render_question_text_with,
};
use crate::needs::{
    NeedsTokens, ParsedNeedsCmd, format_needs_acted, format_needs_list_with, parse_needs_arg,
};
use crate::outbound::{
    ChunkSendError, DeadLetter, OUTBOUND_RETRY_TICK, OutboundItem, OutboundKind, OutboundQueue,
    RetryOutcome,
};
use crate::{BridgeOptions, ChannelError, is_sender_authorized};

pub use crate::interactive::TextStyle;

/// Exponential backoff ladder for daemon WebSocket reconnects (milliseconds).
const WS_BACKOFF_MS: &[u64] = &[500, 1_000, 2_000, 5_000, 10_000];

/// Interval of `ping` frames on the daemon WebSocket.
const WS_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);

/// Interval at which a changed status is reported to the daemon.
pub(crate) const STATUS_TICK: Duration = Duration::from_secs(10);

/// Maximum permission request ids remembered for de-duplication.
const MAX_SEEN_PERMISSIONS: usize = 1_024;

/// Maximum sent prompt message references remembered (reply-to-prompt answers).
const MAX_PROMPT_REFS: usize = 512;
/// Recent sent message ids remembered for mention gating (replies to them address the bot).
const MAX_SENT_REFS: usize = 1_024;

/// Maximum conversation threads remembered per channel (oldest evicted first).
const MAX_STORED_THREADS: usize = 2_000;

/// Maximum characters of a conversation thread title.
const THREAD_TITLE_MAX_CHARS: usize = 80;

/// Maximum characters of plan text shown in a plan review prompt.
const PLAN_MAX_CHARS: usize = 3_000;

/// Default chunk size of the outbound queue for entries written without chunk tracking.
const QUEUE_FALLBACK_CHUNK: usize = 4_000;

/// Time the core waits for queued daemon frames / sends to flush on shutdown.
const SHUTDOWN_FLUSH: Duration = Duration::from_secs(2);
/// How long a bridge that failed before reaching the daemon waits to report `failed`.
const FATAL_REPORT_WAIT: Duration = Duration::from_secs(10);

const DISCONNECTED: &str = "Hespa daemon is currently disconnected.";

// ============================================================================
// Public API: transport trait and message types
// ============================================================================

/// What a transport can do; the core adapts prompts, commands and replies to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransportCaps {
    /// Formatting of text produced by the core (bold, code spans, escaping).
    pub style: TextStyle,
    /// Maximum characters per outbound message; longer replies are split (code fences are
    /// closed and reopened across chunks).
    pub chunk_limit: usize,
    /// Maximum upload size of deliverables; larger files get a text fallback.
    pub max_upload_bytes: u64,
    /// Unknown direct chats get a pairing code (`hespa pairing approve <channel> <code>`).
    /// `false`: messages from chats outside the allowlist are dropped silently.
    pub pairing: bool,
    /// Bridge commands (other than `/help` and `/status`) and text answers to permission
    /// prompts, questions and plans are accepted. `false` (recommended for channels whose
    /// sender identity is weak, e.g. Email): prompts are announced with a pointer to the
    /// Hespa app instead, and commands are refused.
    pub remote_control: bool,
    /// Collect the assistant text of a turn and send it as one message when the turn ends
    /// (Email). `false`: every assistant text block is sent as soon as it arrives.
    pub reply_per_turn: bool,
    /// The platform can quote a message ([`OutboundMessage::reply_to`] = the inbound
    /// message's `message_ref`). The first reply of a turn then quotes the user's message in
    /// shared chats, and in direct chats when newer messages arrived meanwhile.
    pub quote_replies: bool,
}

impl Default for TransportCaps {
    fn default() -> Self {
        Self {
            style: TextStyle::Plain,
            chunk_limit: 4_000,
            max_upload_bytes: 50 * 1024 * 1024,
            pairing: true,
            remote_control: true,
            reply_per_turn: false,
            quote_replies: false,
        }
    }
}

/// What an outbound message is (transports may render kinds differently, e.g. an email
/// subject or `m.notice`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageKind {
    /// Assistant reply or command answer.
    Reply,
    /// Short bridge notice (errors, confirmations, pairing).
    Notice,
    /// Permission prompt, question or plan review awaiting a text answer.
    Prompt,
    /// Inbox push.
    InboxDigest,
    /// Targeted job output (`deliver_to`).
    Delivery,
}

/// One outbound text message (already split to [`TransportCaps::chunk_limit`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboundMessage {
    /// Platform chat id (room id, phone number / `group.<id>`, email address).
    pub chat: String,
    pub text: String,
    /// Opaque reference of the message this replies to: a conversation's `reply_ref` (e.g.
    /// the email threading data), or the quoted inbound message's `message_ref` (see
    /// [`TransportCaps::quote_replies`]; only the first chunk of a reply carries it).
    pub reply_to: Option<String>,
    /// Subject-like title for transports that have one (Inbox items, job deliveries).
    pub title: Option<String>,
    pub kind: MessageKind,
}

/// One deliverable file to upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboundFile {
    pub filename: String,
    pub mime_type: String,
    pub bytes: Vec<u8>,
    pub caption: Option<String>,
}

/// Kind of an inbound media item the core downloads after authorization.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    Image,
    File,
    /// Voice note / audio: transcribed with the shared `[voice]` transcriber.
    Audio,
}

/// A media item referenced by an inbound message, downloaded through
/// [`ChatTransport::download`] only once the sender passed authorization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboundMedia {
    pub kind: MediaKind,
    /// Transport-specific source (e.g. an `mxc://` URI).
    pub source: String,
    pub filename: Option<String>,
    pub mime_type: Option<String>,
    /// Declared size; larger than [`MAX_INBOUND_ATTACHMENT_BYTES`] is refused up front.
    pub size: Option<u64>,
}

/// A conversation that gets its own dedicated thread (one email thread, ...).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversationKey {
    /// Stable key of the conversation (e.g. the root `Message-ID`).
    pub key: String,
    /// Title of the thread created for it (e.g. `Email: <subject>`).
    pub title: String,
    /// Opaque reference replies use (stored per conversation, passed back as
    /// [`OutboundMessage::reply_to`]); the latest inbound message's value wins.
    pub reply_ref: Option<String>,
}

/// One inbound platform message.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InboundMessage {
    /// Platform chat id (the allowlist and pairing key).
    pub chat: String,
    /// Sender id (checked against `allowed_user_ids` in shared chats).
    pub sender: Option<String>,
    /// Human-readable sender name (pairing display name).
    pub sender_name: Option<String>,
    /// Direct (1:1) chat: pairing applies and the sender allowlist does not.
    pub is_dm: bool,
    /// Message text (caption for media; empty for a bare voice note).
    pub text: String,
    /// Attachments already stored locally (e.g. by `signal-cli`).
    pub attachments: Vec<Attachment>,
    /// Local audio file to transcribe (voice note already stored locally).
    pub audio: Option<PathBuf>,
    /// Media to download through the transport after authorization.
    pub media: Vec<InboundMedia>,
    /// Platform id of this message (answers to prompts by reply use `reply_to_ref`).
    pub message_ref: Option<String>,
    /// Platform id of the message this one replies to.
    pub reply_to_ref: Option<String>,
    /// Dedicated per-conversation thread (never a Main session).
    pub conversation: Option<ConversationKey>,
    /// External content: the daemon taints the session (`untrusted: true`). An untrusted
    /// message without a conversation gets a per-chat conversation thread.
    pub untrusted: bool,
    /// The message mentions the bridge's own account (set by the transport). Together with
    /// replies to the bridge's messages and `@bot` prefixes it decides mention gating in
    /// shared chats (`[[routes]] require_mention`, default on).
    pub addressed: bool,
}

/// Platform side of a bridge. Methods take owned arguments so futures are `Send + 'static`
/// friendly; implement them with `async fn` in the `impl` block.
pub trait ChatTransport: Send + Sync + 'static {
    /// The channel this transport serves.
    fn kind(&self) -> ChannelKind;

    /// Capabilities (constant for the bridge's lifetime).
    fn caps(&self) -> TransportCaps;

    /// Whether `chat` is a direct chat. Inbox pushes and deliveries without a chat go to
    /// allowlisted direct chats when no route sets `inbox = true`; return `false` to never
    /// push to un-routed chats.
    fn is_direct_chat(&self, chat: &str) -> bool;

    /// Whether `chat` matches the allowlist (default: exact, trimmed match). Email overrides
    /// this for `@domain` entries.
    fn chat_allowed(&self, chat: &str, allowlist: &[String]) -> bool {
        let chat = chat.trim();
        !chat.is_empty() && allowlist.iter().any(|c| c.trim() == chat)
    }

    /// Sends one text message; returns the platform message id when there is one.
    fn send(
        &self,
        message: OutboundMessage,
    ) -> impl Future<Output = Result<Option<String>, ChannelError>> + Send;

    /// Uploads a deliverable. The default refuses, and the core sends a text fallback.
    fn send_file(
        &self,
        chat: String,
        reply_to: Option<String>,
        file: OutboundFile,
    ) -> impl Future<Output = Result<Option<String>, ChannelError>> + Send {
        let _ = (chat, reply_to, file);
        async {
            Err(ChannelError::Config(
                "file uploads are not supported on this channel".to_owned(),
            ))
        }
    }

    /// Shows a typing indicator in `chat` (best effort; default: nothing).
    fn typing(&self, chat: String) -> impl Future<Output = ()> + Send {
        let _ = chat;
        async {}
    }

    /// Downloads `media` into a new file below `dest_dir`; returns `(path, size)`.
    fn download(
        &self,
        media: InboundMedia,
        dest_dir: PathBuf,
    ) -> impl Future<Output = Result<(PathBuf, u64), ChannelError>> + Send {
        let _ = (media, dest_dir);
        async {
            Err(ChannelError::Config(
                "media downloads are not supported on this channel".to_owned(),
            ))
        }
    }
}

/// Configuration of the core for one bridge.
#[derive(Debug, Clone)]
pub struct CoreConfig {
    pub kind: ChannelKind,
    /// Local daemon WebSocket URL.
    pub ws_url: String,
    /// Hespa data dir (`outbound-<channel>.jsonl`, `media/`, `channels/`).
    pub data_dir: PathBuf,
    /// Bot answering un-prefixed messages when no route names one.
    pub default_bot: String,
    /// Chat allowlist (matched with [`ChatTransport::chat_allowed`]). Pairing approvals are
    /// added at runtime.
    pub allowed_chats: Vec<String>,
    /// Sender allowlist for shared chats (empty = chat-level authorization).
    pub allowed_user_ids: Vec<String>,
    /// `[[routes]]` of this channel.
    pub routes: Vec<ChannelRoute>,
    /// Push Inbox items (see [`ChatTransport::is_direct_chat`]).
    pub push_postfach: bool,
    /// Voice transcription for audio media (`[voice]`); `None` forwards audio as a plain
    /// file (e.g. email).
    pub voice: Option<Arc<hespa_voice::Transcriber>>,
    /// Burst coalescing window for normal chats (0 = off).
    pub collect_debounce_ms: u64,
}

impl CoreConfig {
    /// Config for `kind` from the shared bridge options; allowlists start empty,
    /// `push_postfach` on, voice from the options (default: the daemon's shared `[voice]`).
    #[must_use]
    pub fn new(kind: ChannelKind, options: &BridgeOptions, default_bot: impl Into<String>) -> Self {
        Self {
            kind,
            ws_url: options.ws_url.clone(),
            data_dir: options.data_dir.clone(),
            default_bot: default_bot.into(),
            allowed_chats: Vec::new(),
            allowed_user_ids: Vec::new(),
            routes: options
                .routes
                .iter()
                .filter(|r| r.channel == kind)
                .cloned()
                .collect(),
            push_postfach: true,
            voice: Some(options.voice.clone().unwrap_or_else(hespa_voice::shared)),
            collect_debounce_ms: options.collect_debounce_ms,
        }
    }
}

/// Event a transport feeds into the core.
#[derive(Debug)]
pub enum CoreEvent {
    Message(Box<InboundMessage>),
    /// Platform connection state (`Connected`, `Degraded` with a detail, ...).
    Status {
        state: ChannelState,
        detail: Option<String>,
    },
    /// Account the bridge runs as (MXID, number, address).
    Account(String),
    /// Unrecoverable platform error: reported as `Failed`, then [`run`] returns it.
    Fatal(ChannelError),
}

/// Cloneable sender half used by the transport's receive loop.
#[derive(Debug, Clone)]
pub struct CoreHandle {
    tx: mpsc::Sender<CoreEvent>,
}

/// Receiver half passed to [`run`].
#[derive(Debug)]
pub struct CoreEvents {
    rx: mpsc::Receiver<CoreEvent>,
}

/// Creates the transport → core event channel.
#[must_use]
pub fn channel() -> (CoreHandle, CoreEvents) {
    let (tx, rx) = mpsc::channel(256);
    (CoreHandle { tx }, CoreEvents { rx })
}

impl CoreHandle {
    /// Hands an inbound message to the core. Returns `false` once the core stopped.
    pub async fn message(&self, message: InboundMessage) -> bool {
        self.tx
            .send(CoreEvent::Message(Box::new(message)))
            .await
            .is_ok()
    }

    /// Reports the platform connection state (deduplicated by the core).
    pub async fn status(&self, state: ChannelState, detail: Option<String>) -> bool {
        self.tx
            .send(CoreEvent::Status { state, detail })
            .await
            .is_ok()
    }

    /// Sets the account label shown in the channel status.
    pub async fn account(&self, account: impl Into<String>) -> bool {
        self.tx
            .send(CoreEvent::Account(account.into()))
            .await
            .is_ok()
    }

    /// Stops the bridge with an unrecoverable error.
    pub async fn fatal(&self, error: ChannelError) -> bool {
        self.tx.send(CoreEvent::Fatal(error)).await.is_ok()
    }

    /// Whether the core is gone (the receive loop should stop).
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.tx.is_closed()
    }
}

/// `<data_dir>/media`: where inbound media is stored.
#[must_use]
pub fn media_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("media")
}

/// `<data_dir>/channels`: bridge state files (sessions, sync tokens, thread maps).
#[must_use]
pub fn channels_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("channels")
}

/// Writes `contents` atomically (temp file + rename), readable by the owner only on Unix.
pub fn write_private_file(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut tmp = path.as_os_str().to_os_string();
    tmp.push(format!(".{}.tmp", Uuid::new_v4().simple()));
    let tmp = PathBuf::from(tmp);
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let result = write_and_rename(&opts, &tmp, path, contents);
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

fn write_and_rename(
    opts: &std::fs::OpenOptions,
    tmp: &Path,
    path: &Path,
    contents: &[u8],
) -> std::io::Result<()> {
    use std::io::Write;

    let mut file = opts.open(tmp)?;
    file.write_all(contents)?;
    file.sync_all()?;
    std::fs::rename(tmp, path)
}

/// Runs the core until the transport reports a fatal error or every [`CoreHandle`] is
/// dropped.
pub async fn run<T: ChatTransport>(
    config: CoreConfig,
    transport: Arc<T>,
    events: CoreEvents,
) -> Result<(), ChannelError> {
    let (_shutdown_tx, shutdown_rx) = watch::channel(false);
    run_until(config, transport, events, shutdown_rx).await
}

/// [`run`] with a shutdown signal (`true` stops the core cleanly).
pub async fn run_until<T: ChatTransport>(
    config: CoreConfig,
    transport: Arc<T>,
    mut events: CoreEvents,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Result<(), ChannelError> {
    let kind = config.kind;
    if config.allowed_chats.is_empty() {
        warn!(
            channel = kind.as_str(),
            "bridge started with an empty allowlist; every chat is rejected until paired"
        );
    } else {
        info!(
            channel = kind.as_str(),
            allowed_chats = config.allowed_chats.len(),
            default_bot = %config.default_bot,
            "starting channel bridge"
        );
    }

    let (ws_out_tx, ws_out_rx) = mpsc::channel::<ClientFrame>(256);
    let (ws_ev_tx, mut ws_ev_rx) = mpsc::channel::<WsEvent>(256);
    let (out_tx, out_rx) = mpsc::channel::<OutJob>(256);
    let (internal_tx, mut internal_rx) = mpsc::channel::<Internal>(64);
    let pending = Arc::new(AtomicUsize::new(0));

    let auth_token = resolve_daemon_auth_token(Some(&config.data_dir));
    let ws_task = spawn_ws_supervisor(
        config.ws_url.clone(),
        format!("hespa-{}", kind.as_str()),
        auth_token,
        ws_out_rx,
        ws_ev_tx,
        shutdown_rx.clone(),
    );
    let queue = OutboundQueue::open(&config.data_dir, kind.as_str(), queue_chunker);
    let send_task = tokio::spawn(sender_loop(
        Arc::clone(&transport),
        queue,
        out_rx,
        internal_tx.clone(),
        Arc::clone(&pending),
    ));

    let mut state = CoreState::new(config, transport, ws_out_tx, out_tx, internal_tx, pending);
    let mut status_tick = tokio::time::interval(STATUS_TICK);
    status_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut result = Ok(());
    // A fatal error that arrived before the daemon connection: the core keeps running until
    // the `failed` status reached the daemon (or this deadline passes), then stops.
    let mut fatal_deadline: Option<tokio::time::Instant> = None;
    let mut events_closed = false;

    loop {
        if fatal_deadline.is_some() && state.failure_reported() {
            break;
        }
        let fatal_wait = async {
            match fatal_deadline {
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending::<()>().await,
            }
        };
        let debounce_sleep = async {
            match state.debouncer.next_deadline() {
                Some(deadline) => {
                    tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await;
                }
                None => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
            }
            () = debounce_sleep => state.flush_debounced(Instant::now()).await,
            () = fatal_wait => {
                warn!(
                    channel = kind.as_str(),
                    "stopping without reaching the daemon to report the failure"
                );
                break;
            }
            maybe_ws = ws_ev_rx.recv() => match maybe_ws {
                Some(ev) => state.handle_ws_event(ev).await,
                None => break,
            },
            maybe_ev = events.rx.recv(), if !events_closed => match maybe_ev {
                Some(CoreEvent::Fatal(err)) => {
                    warn!(channel = kind.as_str(), error = %err, "channel bridge failed");
                    state.status.set(ChannelState::Failed, Some(err.to_string()));
                    state.report_status(true).await;
                    result = Err(err);
                    if state.failure_reported() {
                        break;
                    }
                    fatal_deadline = Some(tokio::time::Instant::now() + FATAL_REPORT_WAIT);
                }
                Some(ev) => state.handle_core_event(ev).await,
                // The transport is gone; with a pending failure keep going until it is reported.
                None if fatal_deadline.is_some() => events_closed = true,
                None => break,
            },
            maybe_internal = internal_rx.recv() => {
                if let Some(ev) = maybe_internal {
                    state.handle_internal(ev).await;
                }
            }
            _ = status_tick.tick() => state.report_status(false).await,
        }
    }

    drop(state);
    let ws_abort = ws_task.abort_handle();
    if tokio::time::timeout(SHUTDOWN_FLUSH, ws_task).await.is_err() {
        ws_abort.abort();
    }
    let send_abort = send_task.abort_handle();
    if tokio::time::timeout(SHUTDOWN_FLUSH, send_task)
        .await
        .is_err()
    {
        send_abort.abort();
    }
    result
}

// ============================================================================
// Internal plumbing
// ============================================================================

fn queue_chunker(text: &str) -> Vec<String> {
    split_message(text, QUEUE_FALLBACK_CHUNK)
}

/// Where a reply goes: the chat plus an optional reply reference (conversations).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct ChatTarget {
    pub(crate) chat: String,
    pub(crate) reply_to: Option<String>,
}

impl ChatTarget {
    fn chat(chat: impl Into<String>) -> Self {
        Self {
            chat: chat.into(),
            reply_to: None,
        }
    }
}

#[derive(Debug)]
pub(crate) enum WsEvent {
    Connected,
    Disconnected,
    Frame(Box<ServerFrame>),
}

/// Work for the sender task.
#[derive(Debug)]
pub(crate) enum OutJob {
    Text {
        target: ChatTarget,
        text: String,
        kind: MessageKind,
        title: Option<String>,
        request_id: Option<String>,
    },
    Files {
        target: ChatTarget,
        files: Vec<DeliverableFile>,
        /// Gets the files that could not be uploaded (`channel_send`).
        report: Option<UploadReport>,
    },
    Typing {
        chat: String,
    },
    /// The prompt was resolved: drop any queued retry of it.
    DropPrompt {
        request_id: String,
    },
}

/// Events from the sender task and the media preparation tasks.
#[derive(Debug)]
pub(crate) enum Internal {
    PromptSent {
        request_id: String,
        message_ref: String,
    },
    /// A message went out with this platform id (a reply to it addresses the bridge).
    Sent {
        message_ref: String,
    },
    DeadLetter(Box<DeadLetter>),
    /// Media downloaded / voice transcribed: process the message.
    Prepared(Box<InboundMessage>),
    Notice {
        target: ChatTarget,
        text: String,
    },
}

#[derive(Debug, Clone)]
struct DaemonInfo {
    daemon_version: String,
    host_name: String,
    engines: Vec<EngineAvailability>,
}

/// A message waiting for bots / sessions / a thread.
#[derive(Debug, Clone)]
struct Dispatch {
    target: ChatTarget,
    bot_name: String,
    text: String,
    attachments: Vec<Attachment>,
    conversation: Option<ConvSpec>,
    /// `message_ref` of the user message the turn's first reply quotes.
    quote: Option<String>,
}

#[derive(Debug, Clone)]
struct ConvSpec {
    key: String,
    title: String,
    untrusted: bool,
}

/// Why a thread is being created.
#[derive(Debug, Clone)]
enum ThreadWaiter {
    /// `/thread <title>`: switch the chat to it.
    Switch(ChatTarget),
    /// A conversation thread: remember it, then send the waiting messages.
    Conversation { key: String, chat: String },
}

#[derive(Debug, Clone)]
struct PermPrompt {
    session_id: Uuid,
    scope: String,
    handle: u32,
    always: bool,
    seq: u64,
}

/// Platform status tracked by the core and reported to the daemon.
#[derive(Debug, Default)]
struct StatusTracker {
    state: ChannelState,
    detail: Option<String>,
    account: Option<String>,
    last_inbound_at: Option<DateTime<Utc>>,
    last_sent: Option<ChannelStatusReport>,
}

impl StatusTracker {
    fn set(&mut self, state: ChannelState, detail: Option<String>) {
        self.state = state;
        self.detail = detail.map(|d| truncate_chars(d.trim(), 300));
    }
}

// ============================================================================
// Conversation thread map (`<data_dir>/channels/<channel>-threads.json`)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct StoredThread {
    key: String,
    chat: String,
    bot_id: Uuid,
    session_id: Uuid,
    title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reply_ref: Option<String>,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ThreadFile {
    #[serde(default)]
    threads: Vec<StoredThread>,
}

#[derive(Debug)]
struct ThreadStore {
    path: PathBuf,
    threads: HashMap<String, StoredThread>,
}

impl ThreadStore {
    fn open(data_dir: &Path, kind: ChannelKind) -> Self {
        let path = channels_dir(data_dir).join(format!("{}-threads.json", kind.as_str()));
        let threads = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<ThreadFile>(&raw).ok())
            .map(|f| f.threads.into_iter().map(|t| (t.key.clone(), t)).collect())
            .unwrap_or_default();
        Self { path, threads }
    }

    fn get(&self, key: &str) -> Option<&StoredThread> {
        self.threads.get(key)
    }

    fn by_session(&self, session_id: Uuid) -> Option<&StoredThread> {
        self.threads.values().find(|t| t.session_id == session_id)
    }

    fn upsert(&mut self, thread: StoredThread) {
        self.threads.insert(thread.key.clone(), thread);
        while self.threads.len() > MAX_STORED_THREADS {
            let Some(oldest) = self
                .threads
                .values()
                .min_by_key(|t| t.updated_at)
                .map(|t| t.key.clone())
            else {
                break;
            };
            self.threads.remove(&oldest);
        }
        self.persist();
    }

    fn touch(&mut self, key: &str, reply_ref: Option<&str>) {
        if let Some(t) = self.threads.get_mut(key) {
            if let Some(r) = reply_ref {
                t.reply_ref = Some(r.to_owned());
            }
            t.updated_at = Utc::now();
            self.persist();
        }
    }

    fn remove_session(&mut self, session_id: Uuid) -> bool {
        let before = self.threads.len();
        self.threads.retain(|_, t| t.session_id != session_id);
        let changed = before != self.threads.len();
        if changed {
            self.persist();
        }
        changed
    }

    fn persist(&self) {
        let mut threads: Vec<StoredThread> = self.threads.values().cloned().collect();
        threads.sort_by_key(|t| t.updated_at);
        let file = ThreadFile { threads };
        match serde_json::to_vec_pretty(&file) {
            Ok(bytes) => {
                if let Err(err) = write_private_file(&self.path, &bytes) {
                    warn!(path = %self.path.display(), error = %err, "failed to save conversation threads");
                }
            }
            Err(err) => warn!(error = %err, "failed to encode conversation threads"),
        }
    }
}

// ============================================================================
// Commands and text answers
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CoreCommand {
    Help,
    Status,
    Bots,
    Threads { bot: Option<String> },
    Thread { title: String },
    Main,
    Stop { bot: Option<String> },
    Needs { arg: String },
}

impl CoreCommand {
    /// Read-only commands stay available when remote control is off.
    fn is_read_only(&self) -> bool {
        matches!(self, Self::Help | Self::Status)
    }
}

/// Parses a bridge command; unknown `/commands` return `None` (they go to the bot).
pub(crate) fn parse_command(text: &str) -> Option<CoreCommand> {
    let rest = text.trim().strip_prefix('/')?;
    let (head, arg) = match rest.split_once(char::is_whitespace) {
        Some((h, a)) => (h, a.trim()),
        None => (rest, ""),
    };
    let opt = |a: &str| {
        let a = a.trim().trim_start_matches('@');
        (!a.is_empty()).then(|| a.to_owned())
    };
    Some(match head.to_ascii_lowercase().as_str() {
        "help" | "start" => CoreCommand::Help,
        "status" => CoreCommand::Status,
        "bots" => CoreCommand::Bots,
        "threads" => CoreCommand::Threads { bot: opt(arg) },
        "thread" => CoreCommand::Thread {
            title: arg.to_owned(),
        },
        "main" => CoreCommand::Main,
        "stop" => CoreCommand::Stop { bot: opt(arg) },
        "needs" => CoreCommand::Needs {
            arg: arg.to_owned(),
        },
        _ => return None,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PermWord {
    Allow,
    Always,
    Deny,
}

/// Parses `allow|always|deny [#N] [reason]` (a leading `/` is accepted; a reason only for
/// `deny`).
fn parse_permission_reply(text: &str) -> Option<(PermWord, Option<u32>, Option<String>)> {
    let text = text.trim();
    let text = text.strip_prefix('/').unwrap_or(text);
    let (head, rest) = match text.split_once(char::is_whitespace) {
        Some((h, r)) => (h, r.trim()),
        None => (text, ""),
    };
    let word = match head
        .trim_end_matches(['.', '!'])
        .to_ascii_lowercase()
        .as_str()
    {
        "allow" | "yes" => PermWord::Allow,
        "always" => PermWord::Always,
        "deny" | "no" => PermWord::Deny,
        _ => return None,
    };
    let (handle, rest) = match rest.strip_prefix('#') {
        Some(after) => {
            let (num, tail) = match after.split_once(char::is_whitespace) {
                Some((n, t)) => (n, t.trim()),
                None => (after, ""),
            };
            (Some(num.parse::<u32>().ok()?), tail)
        }
        None => (None, rest),
    };
    let reason = (!rest.is_empty()).then(|| rest.to_owned());
    if reason.is_some() && word != PermWord::Deny {
        return None;
    }
    Some((word, handle, reason))
}

/// Parses a plan review answer: `approve`, `approve manual` / `manual`,
/// `keep planning [feedback]` / `revise [feedback]`.
fn parse_plan_reply(text: &str) -> Option<(PromptAction, Option<String>)> {
    let text = text.trim();
    let text = text.strip_prefix('/').unwrap_or(text);
    let lower = text.to_ascii_lowercase();
    let lower = lower.trim_end_matches(['.', '!']);
    match lower {
        "approve" | "approve auto" | "approve all" | "approved" => {
            return Some((PromptAction::PlanApproveAuto, None));
        }
        "approve manual" | "approve manually" | "manual" => {
            return Some((PromptAction::PlanApproveManual, None));
        }
        _ => {}
    }
    for prefix in ["keep planning", "revise"] {
        if lower.starts_with(prefix) {
            let feedback = text[prefix.len()..]
                .trim_start_matches([':', ',', ' '])
                .trim();
            return Some((
                PromptAction::PlanKeepPlanning,
                (!feedback.is_empty()).then(|| feedback.to_owned()),
            ));
        }
    }
    None
}

fn format_threads_list(bot_name: &str, sessions: &[Session], style: TextStyle) -> String {
    if sessions.is_empty() {
        return format!("No sessions for @{bot_name}.");
    }
    let mut lines = vec![style.bold(&format!("Sessions for @{bot_name} ({}):", sessions.len()))];
    for s in sessions.iter().filter(|s| !s.archived).take(15) {
        let kind = if s.kind == SessionKind::Main {
            "main"
        } else {
            "thread"
        };
        lines.push(format!(
            "- [{kind}] {} ({})",
            style.escape(&s.title),
            style.code(&s.id.to_string())
        ));
    }
    lines.join("\n")
}

/// Thread title of a conversation (trimmed and shortened; never empty).
fn conversation_title(kind: ChannelKind, raw: &str, chat: &str) -> String {
    let flat = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let title = if flat.is_empty() {
        format!("{}: {chat}", kind.label())
    } else {
        flat
    };
    truncate_chars(&title, THREAD_TITLE_MAX_CHARS)
}

// ============================================================================
// Core state machine (driven directly by tests)
// ============================================================================

type Waiters<K> = HashMap<K, Vec<(Instant, ChatTarget)>>;

pub(crate) struct CoreState<T: ChatTransport> {
    cfg: CoreConfig,
    caps: TransportCaps,
    transport: Arc<T>,
    ws_out_tx: mpsc::Sender<ClientFrame>,
    out_tx: mpsc::Sender<OutJob>,
    internal_tx: mpsc::Sender<Internal>,
    outbound_pending: Arc<AtomicUsize>,

    connected: bool,
    bots_loaded: bool,
    daemon_info: Option<DaemonInfo>,
    bots: Vec<Bot>,
    sessions_by_bot: HashMap<Uuid, Vec<Session>>,
    subscribed: HashSet<Uuid>,
    last_seq: HashMap<Uuid, i64>,
    origin: HashMap<Uuid, ChatTarget>,
    /// Latest target of every chat that wrote to a session, so a turn's replies reach the
    /// chat that started it even after another chat wrote.
    chat_targets: HashMap<Uuid, HashMap<String, ChatTarget>>,
    /// Where each session's current turn came from: replies go only there.
    reply_origins: ReplyOrigins,
    /// Session → `(chat, message_ref)` the next reply quotes ([`TransportCaps::quote_replies`]).
    pending_quote: HashMap<Uuid, (String, String)>,
    /// Chat → `message_ref` of its newest authorized inbound message.
    last_inbound_ref: HashMap<String, String>,
    /// Shared chat → sender of its newest message that addressed the bridge. In a
    /// mention-gated chat only this person may answer an open prompt without addressing
    /// the bridge again.
    last_addresser: HashMap<String, String>,
    /// Platform ids of recent messages the bridge sent (mention gating: replies to them
    /// address the bridge). Bounded by [`MAX_SENT_REFS`].
    sent_refs: VecDeque<String>,
    active_thread: HashMap<(String, Uuid), Uuid>,
    sent_text_in_turn: HashSet<Uuid>,
    /// Engine error already posted in the session's current turn: the turn's
    /// `TurnComplete` usually repeats it as `result_text`, which is then not posted again.
    error_sent_in_turn: HashMap<Uuid, String>,
    turn_buffer: HashMap<Uuid, String>,
    router: ChatRouter,
    threads: ThreadStore,

    pending_bot_dispatches: Vec<(Instant, Dispatch)>,
    pending_session_dispatches: HashMap<Uuid, Vec<(Instant, Dispatch)>>,
    /// Conversation key → messages waiting for its thread.
    creating: HashMap<String, (Instant, Vec<Dispatch>)>,
    /// Threads requested with a client-chosen id, resolved by `SessionUpdated`.
    pending_thread_creates: HashMap<Uuid, (Instant, ThreadWaiter)>,
    pending_bots_cmd: Vec<(Instant, ChatTarget)>,
    pending_threads_cmd: Waiters<Uuid>,
    pending_needs_list: Vec<(Instant, ChatTarget)>,
    pending_needs_acts: Waiters<String>,
    needs_tokens: NeedsTokens,
    last_request_target: Option<(Instant, ChatTarget)>,

    seen_permissions: HashSet<String>,
    perm_prompts: HashMap<String, PermPrompt>,
    prompts: PromptTracker<String>,
    prompt_refs: HashMap<String, String>,
    prompt_ref_order: VecDeque<String>,
    next_handle: u32,
    next_seq: u64,

    debouncer: CollectDebouncer<String>,
    pairing_requested_at: HashMap<String, Instant>,
    pending_pairing_replies: HashSet<String>,
    status: StatusTracker,
}

impl<T: ChatTransport> CoreState<T> {
    pub(crate) fn new(
        cfg: CoreConfig,
        transport: Arc<T>,
        ws_out_tx: mpsc::Sender<ClientFrame>,
        out_tx: mpsc::Sender<OutJob>,
        internal_tx: mpsc::Sender<Internal>,
        outbound_pending: Arc<AtomicUsize>,
    ) -> Self {
        let caps = transport.caps();
        let router = ChatRouter::new(cfg.kind, cfg.routes.clone());
        let threads = ThreadStore::open(&cfg.data_dir, cfg.kind);
        let debouncer = CollectDebouncer::new(cfg.collect_debounce_ms);
        Self {
            caps,
            transport,
            ws_out_tx,
            out_tx,
            internal_tx,
            outbound_pending,
            connected: false,
            bots_loaded: false,
            daemon_info: None,
            bots: Vec::new(),
            sessions_by_bot: HashMap::new(),
            subscribed: HashSet::new(),
            last_seq: HashMap::new(),
            origin: HashMap::new(),
            chat_targets: HashMap::new(),
            reply_origins: ReplyOrigins::new(cfg.kind),
            pending_quote: HashMap::new(),
            last_inbound_ref: HashMap::new(),
            last_addresser: HashMap::new(),
            sent_refs: VecDeque::new(),
            active_thread: HashMap::new(),
            sent_text_in_turn: HashSet::new(),
            error_sent_in_turn: HashMap::new(),
            turn_buffer: HashMap::new(),
            router,
            threads,
            pending_bot_dispatches: Vec::new(),
            pending_session_dispatches: HashMap::new(),
            creating: HashMap::new(),
            pending_thread_creates: HashMap::new(),
            pending_bots_cmd: Vec::new(),
            pending_threads_cmd: HashMap::new(),
            pending_needs_list: Vec::new(),
            pending_needs_acts: HashMap::new(),
            needs_tokens: NeedsTokens::default(),
            last_request_target: None,
            seen_permissions: HashSet::new(),
            perm_prompts: HashMap::new(),
            prompts: PromptTracker::default(),
            prompt_refs: HashMap::new(),
            prompt_ref_order: VecDeque::new(),
            next_handle: 0,
            next_seq: 0,
            debouncer,
            pairing_requested_at: HashMap::new(),
            pending_pairing_replies: HashSet::new(),
            status: StatusTracker {
                state: ChannelState::Starting,
                ..StatusTracker::default()
            },
            cfg,
        }
    }

    fn kind(&self) -> ChannelKind {
        self.cfg.kind
    }

    fn style(&self) -> TextStyle {
        self.caps.style
    }

    // ---------------------------------------------------------------- output

    async fn send_ws(&self, frame: ClientFrame) {
        if let Err(err) = self.ws_out_tx.send(frame).await {
            warn!(error = %err, "failed to queue a frame for the daemon");
        }
    }

    async fn send_text(
        &self,
        target: &ChatTarget,
        text: impl Into<String>,
        kind: MessageKind,
        title: Option<String>,
        request_id: Option<String>,
    ) {
        let text = text.into();
        if text.trim().is_empty() {
            return;
        }
        let _ = self
            .out_tx
            .send(OutJob::Text {
                target: target.clone(),
                text,
                kind,
                title,
                request_id,
            })
            .await;
    }

    async fn reply(&self, target: &ChatTarget, text: impl Into<String>) {
        self.send_text(target, text, MessageKind::Reply, None, None)
            .await;
    }

    async fn notice(&self, target: &ChatTarget, text: impl Into<String>) {
        self.send_text(target, text, MessageKind::Notice, None, None)
            .await;
    }

    fn note_request_target(&mut self, target: &ChatTarget) {
        self.last_request_target = Some((Instant::now(), target.clone()));
    }

    // ---------------------------------------------------------------- status

    /// Whether the daemon has been told that the bridge failed (`failed` status sent).
    fn failure_reported(&self) -> bool {
        self.status
            .last_sent
            .as_ref()
            .is_some_and(|r| r.state == ChannelState::Failed)
    }

    pub(crate) async fn report_status(&mut self, force: bool) {
        if !self.connected {
            return;
        }
        let report = ChannelStatusReport {
            channel: self.kind(),
            state: self.status.state,
            account: self.status.account.clone(),
            detail: self.status.detail.clone(),
            outbound_pending: self.outbound_pending.load(Ordering::Relaxed),
            last_inbound_at: self.status.last_inbound_at,
        };
        if !force && self.status.last_sent.as_ref() == Some(&report) {
            return;
        }
        self.status.last_sent = Some(report.clone());
        self.send_ws(ClientFrame::ReportChannelStatus { report })
            .await;
    }

    pub(crate) async fn handle_core_event(&mut self, event: CoreEvent) {
        match event {
            CoreEvent::Message(msg) => self.handle_inbound(*msg).await,
            CoreEvent::Status { state, detail } => {
                if self.status.state != state || self.status.detail != detail {
                    self.status.set(state, detail);
                    self.report_status(false).await;
                }
            }
            CoreEvent::Account(account) => {
                let account = account.trim().to_owned();
                if !account.is_empty() && self.status.account.as_deref() != Some(&account) {
                    self.status.account = Some(account);
                    self.report_status(false).await;
                }
            }
            CoreEvent::Fatal(err) => {
                self.status.set(ChannelState::Failed, Some(err.to_string()));
                self.report_status(true).await;
            }
        }
    }

    // ---------------------------------------------------------------- waiters

    fn prune_stale_waiters(&mut self) {
        let now = Instant::now();
        prune_waiter_vec(&mut self.pending_bot_dispatches, now);
        prune_waiter_map(&mut self.pending_session_dispatches, now);
        prune_waiter_vec(&mut self.pending_bots_cmd, now);
        prune_waiter_map(&mut self.pending_threads_cmd, now);
        prune_waiter_vec(&mut self.pending_needs_list, now);
        prune_waiter_map(&mut self.pending_needs_acts, now);
        self.pending_thread_creates
            .retain(|_, (ts, _)| now.saturating_duration_since(*ts) <= PENDING_WAITER_TTL);
        self.creating.retain(|key, (ts, _)| {
            let keep = now.saturating_duration_since(*ts) <= PENDING_WAITER_TTL;
            if !keep {
                warn!(conversation = %key, "conversation thread was not created in time; dropping its messages");
            }
            keep
        });
        if self
            .last_request_target
            .as_ref()
            .is_some_and(|(ts, _)| now.saturating_duration_since(*ts) > PENDING_WAITER_TTL)
        {
            self.last_request_target = None;
        }
    }

    // ---------------------------------------------------------------- lookup

    fn find_bot_by_name(&self, name: &str) -> Option<&Bot> {
        self.bots.iter().find(|b| b.name.eq_ignore_ascii_case(name))
    }

    fn bot_name_by_id(&self, bot_id: Uuid) -> Option<&str> {
        self.bots
            .iter()
            .find(|b| b.id == bot_id)
            .map(|b| b.name.as_str())
    }

    fn unknown_bot_hint(&self, name: &str) -> String {
        if self.bots.is_empty() {
            format!("Bot @{name} not found (no bots configured on the daemon).")
        } else {
            let names: Vec<String> = self.bots.iter().map(|b| format!("@{}", b.name)).collect();
            format!("Bot @{name} not found. Available: {}", names.join(", "))
        }
    }

    fn default_bot_for(&self, chat: &str) -> String {
        self.router.default_bot(chat.trim(), &self.cfg.default_bot)
    }

    fn chat_allowed(&self, chat: &str) -> bool {
        self.transport.chat_allowed(chat, &self.cfg.allowed_chats)
    }

    fn resolve_chat_session(&self, chat: &str, bot_name: &str) -> Result<(Bot, Session), String> {
        let Some(bot) = self.find_bot_by_name(bot_name).cloned() else {
            return Err(self.unknown_bot_hint(bot_name));
        };
        let Some(sessions) = self.sessions_by_bot.get(&bot.id) else {
            return Err(format!("Sessions for @{} are still loading.", bot.name));
        };
        let pin = self.router.session_pin(chat.trim(), &bot.name);
        let session = pick_session(
            sessions,
            self.active_thread.get(&(chat.to_owned(), bot.id)).copied(),
            pin.as_deref(),
        )
        .cloned()
        .ok_or_else(|| format!("Bot @{} has no active session.", bot.name))?;
        Ok((bot, session))
    }

    /// Inbox push targets: chats routed with `inbox = true` (allowlisted), else allowlisted
    /// direct chats.
    fn inbox_targets(&self) -> Vec<String> {
        let routed = inbox_route_chats(&self.cfg.routes, self.kind());
        let candidates: Vec<String> = if routed.is_empty() {
            self.cfg
                .allowed_chats
                .iter()
                .map(|c| c.trim().to_owned())
                .filter(|c| !c.is_empty() && self.transport.is_direct_chat(c))
                .collect()
        } else {
            routed
                .into_iter()
                .filter(|chat| {
                    let ok = self.chat_allowed(chat);
                    if !ok {
                        warn!(
                            channel = self.kind().as_str(),
                            %chat,
                            "route sets inbox = true for a chat that is not in the allowlist; skipping"
                        );
                    }
                    ok
                })
                .collect()
        };
        let mut unique: Vec<String> = Vec::with_capacity(candidates.len());
        for chat in candidates {
            if !unique.contains(&chat) {
                unique.push(chat);
            }
        }
        unique
    }

    // ---------------------------------------------------------------- daemon

    pub(crate) async fn handle_ws_event(&mut self, event: WsEvent) {
        match event {
            WsEvent::Connected => {
                info!(
                    channel = self.kind().as_str(),
                    "bridge connected to the Hespa daemon"
                );
                self.connected = true;
                self.subscribed.clear();
                let resubscribe: Vec<(Uuid, i64)> = self
                    .origin
                    .keys()
                    .map(|sid| (*sid, self.last_seq.get(sid).copied().unwrap_or(0)))
                    .collect();
                for (session_id, after_seq) in resubscribe {
                    self.subscribed.insert(session_id);
                    self.send_ws(ClientFrame::Subscribe {
                        session_id,
                        after_seq,
                        tail: None,
                    })
                    .await;
                }
                let channel = self.kind();
                self.send_ws(ClientFrame::ListChannelChats { channel })
                    .await;
            }
            WsEvent::Disconnected => {
                warn!(
                    channel = self.kind().as_str(),
                    "bridge disconnected from the Hespa daemon; reconnecting"
                );
                self.connected = false;
                self.subscribed.clear();
                self.status.last_sent = None;
            }
            WsEvent::Frame(frame) => self.handle_server_frame(*frame).await,
        }
    }

    pub(crate) async fn handle_server_frame(&mut self, frame: ServerFrame) {
        self.prune_stale_waiters();
        match frame {
            ServerFrame::HelloAck {
                daemon_version,
                host_name,
                engines,
                ..
            } => {
                self.daemon_info = Some(DaemonInfo {
                    daemon_version,
                    host_name,
                    engines,
                });
                self.report_status(true).await;
                self.send_ws(ClientFrame::ListBots).await;
            }
            ServerFrame::Bots { bots } => {
                self.bots = bots;
                self.bots_loaded = true;
                let ids: Vec<Uuid> = self.bots.iter().map(|b| b.id).collect();
                for bot_id in ids {
                    self.send_ws(ClientFrame::ListSessions { bot_id }).await;
                }
                let waiters = std::mem::take(&mut self.pending_bots_cmd);
                if !waiters.is_empty() {
                    let text = self.format_bots_list();
                    for (_, target) in waiters {
                        self.reply(&target, text.clone()).await;
                    }
                }
                for (_, d) in std::mem::take(&mut self.pending_bot_dispatches) {
                    self.dispatch(d).await;
                }
            }
            ServerFrame::BotCreated { bot, main_session } => {
                let bot_id = bot.id;
                self.bots.retain(|b| b.id != bot_id);
                self.bots.push(bot);
                self.sessions_by_bot.insert(bot_id, vec![main_session]);
            }
            ServerFrame::BotUpdated { bot, .. } => {
                match self.bots.iter_mut().find(|b| b.id == bot.id) {
                    Some(existing) => *existing = bot,
                    None => self.bots.push(bot),
                }
            }
            ServerFrame::BotDeleted { bot_id } => {
                self.bots.retain(|b| b.id != bot_id);
                self.sessions_by_bot.remove(&bot_id);
            }
            ServerFrame::Sessions { bot_id, sessions } => {
                self.sessions_by_bot.insert(bot_id, sessions.clone());
                if let Some(waiters) = self.pending_threads_cmd.remove(&bot_id) {
                    let name = self.bot_name_by_id(bot_id).unwrap_or("bot").to_owned();
                    let text = format_threads_list(&name, &sessions, self.style());
                    for (_, target) in waiters {
                        self.reply(&target, text.clone()).await;
                    }
                }
                if let Some(list) = self.pending_session_dispatches.remove(&bot_id) {
                    for (_, d) in list {
                        self.dispatch(d).await;
                    }
                }
            }
            ServerFrame::SessionUpdated { session } => self.on_session_updated(session).await,
            ServerFrame::SessionDeleted { bot_id, session_id } => {
                if let Some(list) = self.sessions_by_bot.get_mut(&bot_id) {
                    list.retain(|s| s.id != session_id);
                }
                self.origin.remove(&session_id);
                self.active_thread.retain(|_, sid| *sid != session_id);
                self.threads.remove_session(session_id);
            }
            ServerFrame::Replay {
                session_id,
                events,
                pending_permissions,
                ..
            } => {
                let had_prior = self.last_seq.contains_key(&session_id);
                let prev = self.last_seq.get(&session_id).copied().unwrap_or(0);
                let pending_ids: Vec<&str> = pending_permissions
                    .iter()
                    .map(|p| p.request_id.as_str())
                    .collect();
                for stale in self.prompts.stale_for_session(session_id, &pending_ids) {
                    self.forget_prompt(&stale).await;
                }
                let stale_perms: Vec<String> = self
                    .perm_prompts
                    .iter()
                    .filter(|(id, p)| {
                        p.session_id == session_id && !pending_ids.contains(&id.as_str())
                    })
                    .map(|(id, _)| id.clone())
                    .collect();
                for stale in stale_perms {
                    self.forget_prompt(&stale).await;
                }
                let max_seq = events.iter().map(|e| e.seq).max().unwrap_or(0).max(prev);
                if max_seq > 0 {
                    self.last_seq.insert(session_id, max_seq);
                }
                let Some(target) = self.target_for_session(session_id) else {
                    for ev in &events {
                        self.reply_origins.observe(session_id, &ev.payload);
                    }
                    return;
                };
                for ev in events {
                    self.reply_origins.observe(session_id, &ev.payload);
                    if !had_prior || ev.seq <= prev {
                        continue;
                    }
                    let decision = matches!(
                        ev.payload,
                        EventPayload::PermissionDecision { .. }
                            | EventPayload::PermissionCancelled { .. }
                    );
                    if decision || self.delivers_to(session_id, &target) {
                        self.replay_event(session_id, &target, ev.payload).await;
                    }
                }
                if !self.delivers_to(session_id, &target) {
                    return;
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
            ServerFrame::Event { event } => self.handle_session_event(event).await,
            ServerFrame::NeedsYou { snapshot } => {
                let waiters = std::mem::take(&mut self.pending_needs_list);
                if !waiters.is_empty() {
                    self.needs_tokens.remember(&snapshot.items);
                    let text =
                        format_needs_list_with(&snapshot, self.style() != TextStyle::Plain, false);
                    for (_, target) in waiters {
                        self.reply(&target, text.clone()).await;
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
            ServerFrame::PostfachAdded {
                item,
                push,
                priority,
            } => {
                if push && self.cfg.push_postfach {
                    let text = self.format_postfach(&item, priority);
                    let title = Some(item.title.trim().to_owned()).filter(|t| !t.is_empty());
                    for chat in self.inbox_targets() {
                        self.send_text(
                            &ChatTarget::chat(chat),
                            text.clone(),
                            MessageKind::InboxDigest,
                            title.clone(),
                            None,
                        )
                        .await;
                    }
                }
            }
            ServerFrame::ChannelChats { channel, chats } if channel == self.kind() => {
                self.seed_session_chats(chats).await;
            }
            ServerFrame::ChannelDelivery { delivery } => {
                self.handle_channel_delivery(delivery).await;
            }
            ServerFrame::PairingCodes { codes } => {
                let kind = self.kind();
                for item in codes.into_iter().filter(|c| c.channel == kind) {
                    let ext = item.external_id.trim().to_owned();
                    if self.pending_pairing_replies.remove(&ext) {
                        self.notice(
                            &ChatTarget::chat(ext),
                            format_pairing_reply(self.kind(), &item.code),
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
                if approved && channel == self.kind() {
                    let ext = external_id.trim().to_owned();
                    self.pending_pairing_replies.remove(&ext);
                    self.pairing_requested_at.remove(&ext);
                    if ext.is_empty() {
                        return;
                    }
                    if !self.chat_allowed(&ext) {
                        self.cfg.allowed_chats.push(ext.clone());
                        info!(channel = self.kind().as_str(), chat = %ext, "added paired chat to the live allowlist");
                    }
                    self.notice(
                        &ChatTarget::chat(ext),
                        "Pairing approved! You can now chat with Hespa bots.",
                    )
                    .await;
                }
            }
            ServerFrame::Error { code, message } => {
                warn!(channel = self.kind().as_str(), %code, %message, "daemon returned an error");
                if let Some((_, target)) = self.last_request_target.take() {
                    self.notice(&target, format!("Daemon error ({code}): {message}"))
                        .await;
                }
            }
            _ => {}
        }
    }

    async fn on_session_updated(&mut self, session: Session) {
        let bot_id = session.bot_id;
        let list = self.sessions_by_bot.entry(bot_id).or_default();
        let is_new = match list.iter_mut().find(|s| s.id == session.id) {
            Some(existing) => {
                *existing = session.clone();
                false
            }
            None => {
                list.push(session.clone());
                true
            }
        };
        if !is_new {
            return;
        }
        let waiter = self
            .pending_thread_creates
            .remove(&session.id)
            .map(|(_, w)| w);
        match waiter {
            Some(ThreadWaiter::Switch(target)) => {
                self.active_thread
                    .insert((target.chat.clone(), bot_id), session.id);
                let text = format!(
                    "Switched to thread {} ({}).",
                    self.style().bold(&self.style().escape(&session.title)),
                    self.style().code(&session.id.to_string())
                );
                self.notice(&target, text).await;
            }
            Some(ThreadWaiter::Conversation { key, chat }) => {
                let dispatches = self
                    .creating
                    .remove(&key)
                    .map(|(_, list)| list)
                    .unwrap_or_default();
                let reply_ref = dispatches.last().and_then(|d| d.target.reply_to.clone());
                self.threads.upsert(StoredThread {
                    key,
                    chat,
                    bot_id,
                    session_id: session.id,
                    title: session.title.clone(),
                    reply_ref,
                    updated_at: Utc::now(),
                });
                for d in dispatches {
                    self.send_to_session(&session, d).await;
                }
            }
            None => {}
        }
    }

    /// Whether replies of `session_id` go to `target`: its current turn came from that
    /// chat (or is unknown), or the chat mirrors every reply (`[[routes]] mirror = true`).
    fn delivers_to(&self, session_id: Uuid, target: &ChatTarget) -> bool {
        self.reply_origins.should_deliver(
            session_id,
            &target.chat,
            self.router.mirrors(&target.chat),
        )
    }

    /// Sends a reply of `session_id` to the other chats paired with it that mirror every
    /// reply (`[[routes]] mirror = true`): each text as it comes, or the turn's result on
    /// bridges that answer once per turn (email).
    async fn mirror_reply(
        &self,
        session_id: Uuid,
        primary: Option<&ChatTarget>,
        payload: &EventPayload,
    ) {
        let text = match payload {
            EventPayload::AssistantText { text, .. } if !self.caps.reply_per_turn => text,
            EventPayload::TurnComplete {
                result_text: Some(text),
                is_error: false,
                ..
            } if self.caps.reply_per_turn => text,
            _ => return,
        };
        if text.trim().is_empty() {
            return;
        }
        let chats =
            self.reply_origins
                .mirror_chats(session_id, primary.map(|t| t.chat.as_str()), |c| {
                    self.router.mirrors(c)
                });
        for chat in chats {
            let target = self
                .chat_targets
                .get(&session_id)
                .and_then(|targets| targets.get(&chat))
                .cloned()
                .unwrap_or_else(|| ChatTarget::chat(chat));
            self.reply(&target, text.trim().to_owned()).await;
        }
    }

    /// Reply target of a session: where its last message came from, else its stored
    /// conversation.
    fn target_for_session(&self, session_id: Uuid) -> Option<ChatTarget> {
        // The chat whose message started the current turn, even when another chat wrote to
        // the session since.
        let turn_target = self.reply_origins.turn_chat(session_id).map(|chat| {
            self.chat_targets
                .get(&session_id)
                .and_then(|targets| targets.get(chat))
                .cloned()
                .unwrap_or_else(|| ChatTarget::chat(chat.to_owned()))
        });
        turn_target
            .or_else(|| self.origin.get(&session_id).cloned())
            .or_else(|| {
                self.threads.by_session(session_id).map(|t| ChatTarget {
                    chat: t.chat.clone(),
                    reply_to: t.reply_ref.clone(),
                })
            })
    }

    // ---------------------------------------------------------------- events

    async fn emit_assistant_text(&mut self, session_id: Uuid, target: &ChatTarget, text: String) {
        if text.trim().is_empty() {
            return;
        }
        self.sent_text_in_turn.insert(session_id);
        if self.caps.reply_per_turn {
            let buf = self.turn_buffer.entry(session_id).or_default();
            if !buf.is_empty() {
                buf.push_str("\n\n");
            }
            buf.push_str(text.trim());
        } else {
            let target = self.quoted_target(session_id, target);
            self.reply(&target, text).await;
        }
    }

    async fn flush_turn(&mut self, session_id: Uuid, target: &ChatTarget) {
        if let Some(buf) = self.turn_buffer.remove(&session_id) {
            let target = self.quoted_target(session_id, target);
            self.reply(&target, buf).await;
        }
    }

    /// `target`, quoting the user's message for the first reply of a turn (see
    /// [`TransportCaps::quote_replies`]). In a direct chat the quote is left out while the
    /// quoted message is still the newest one there (the context is obvious).
    fn quoted_target(&mut self, session_id: Uuid, target: &ChatTarget) -> ChatTarget {
        let Some((chat, message_ref)) = self.pending_quote.remove(&session_id) else {
            return target.clone();
        };
        if target.reply_to.is_some() || chat != target.chat {
            return target.clone();
        }
        let newest = self.last_inbound_ref.get(&chat) == Some(&message_ref);
        if newest && self.transport.is_direct_chat(&chat) {
            return target.clone();
        }
        ChatTarget {
            chat,
            reply_to: Some(message_ref),
        }
    }

    async fn finish_turn(
        &mut self,
        session_id: Uuid,
        target: &ChatTarget,
        is_error: bool,
        result_text: Option<String>,
    ) {
        let already_sent = self.sent_text_in_turn.remove(&session_id);
        let error_sent = self.error_sent_in_turn.remove(&session_id);
        self.flush_turn(session_id, target).await;
        if let Some(text) = result_text
            && !text.trim().is_empty()
            && !already_sent
            && error_sent.as_deref().map(str::trim) != Some(text.trim())
        {
            let text = if is_error {
                format!("{} {text}", self.style().bold("Error:"))
            } else {
                text
            };
            let target = self.quoted_target(session_id, target);
            self.reply(&target, text).await;
        }
    }

    async fn replay_event(&mut self, session_id: Uuid, target: &ChatTarget, payload: EventPayload) {
        match payload {
            EventPayload::AssistantText { text, .. } => {
                self.emit_assistant_text(session_id, target, text).await;
            }
            EventPayload::Deliverables { files } if !files.is_empty() => {
                self.flush_turn(session_id, target).await;
                let _ = self
                    .out_tx
                    .send(OutJob::Files {
                        target: target.clone(),
                        files,
                        report: None,
                    })
                    .await;
            }
            EventPayload::ToolImage {
                file: Some(file), ..
            } => {
                let _ = self
                    .out_tx
                    .send(OutJob::Files {
                        target: target.clone(),
                        files: vec![file],
                        report: None,
                    })
                    .await;
            }
            EventPayload::TurnComplete {
                is_error,
                result_text,
                ..
            } => {
                self.finish_turn(session_id, target, is_error, result_text)
                    .await;
            }
            EventPayload::PermissionDecision { request_id, .. }
            | EventPayload::PermissionCancelled { request_id, .. } => {
                self.forget_prompt(&request_id).await;
            }
            _ => {}
        }
    }

    pub(crate) async fn handle_session_event(&mut self, event: SessionEvent) {
        let session_id = event.session_id;
        if event.seq > 0 {
            self.last_seq
                .entry(session_id)
                .and_modify(|s| *s = (*s).max(event.seq))
                .or_insert(event.seq);
        }
        self.reply_origins.observe(session_id, &event.payload);
        let target = self.target_for_session(session_id);
        self.mirror_reply(session_id, target.as_ref(), &event.payload)
            .await;
        let Some(target) = target else {
            return;
        };
        // The session's current turn came from a local client or another chat: its
        // replies go there (unless this chat mirrors every reply).
        if !self.delivers_to(session_id, &target) {
            match event.payload {
                EventPayload::PermissionDecision { request_id, .. }
                | EventPayload::PermissionCancelled { request_id, .. } => {
                    self.forget_prompt(&request_id).await;
                }
                EventPayload::TurnStarted { .. } | EventPayload::TurnComplete { .. } => {
                    self.sent_text_in_turn.remove(&session_id);
                    self.error_sent_in_turn.remove(&session_id);
                    self.turn_buffer.remove(&session_id);
                }
                _ => {}
            }
            return;
        }
        match event.payload {
            EventPayload::TurnStarted { .. } => {
                self.sent_text_in_turn.remove(&session_id);
                self.error_sent_in_turn.remove(&session_id);
            }
            EventPayload::PermissionRequest {
                request_id,
                tool_name,
                description,
                input,
                suggestions,
                ..
            } => {
                self.flush_turn(session_id, &target).await;
                self.forward_permission_request(
                    &target,
                    session_id,
                    &request_id,
                    &tool_name,
                    description.as_deref(),
                    &input,
                    &suggestions,
                )
                .await;
            }
            EventPayload::Error { message } => {
                self.sent_text_in_turn.remove(&session_id);
                self.flush_turn(session_id, &target).await;
                if !message.trim().is_empty() {
                    let text = format!("{} {message}", self.style().bold("Engine error:"));
                    self.reply(&target, text).await;
                    self.error_sent_in_turn.insert(session_id, message);
                }
            }
            EventPayload::SubagentActivity { .. } | EventPayload::TaskProgress { .. } => {}
            ref
            payload @ (EventPayload::TaskStarted { .. } | EventPayload::TaskFinished { .. }) => {
                if !self.caps.reply_per_turn
                    && let Some(line) = format_task_event(payload, self.style() != TextStyle::Plain)
                {
                    self.reply(&target, line).await;
                }
            }
            other => self.replay_event(session_id, &target, other).await,
        }
    }

    // ---------------------------------------------------------------- prompts

    fn next_prompt_handle(&mut self) -> u32 {
        self.next_handle = self.next_handle % 999 + 1;
        self.next_handle
    }

    fn scope_of_target(&self, target: &ChatTarget, session_id: Uuid) -> String {
        match self.threads.by_session(session_id) {
            Some(t) => conversation_scope(&target.chat, &t.key),
            None => target.chat.clone(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn forward_permission_request(
        &mut self,
        target: &ChatTarget,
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
        let style = self.style();
        let kind = PromptKind::of(tool_name, input);
        if !self.caps.remote_control {
            let what = match kind {
                PromptKind::Question => "The agent has a question".to_owned(),
                PromptKind::Plan => "A plan is ready for review".to_owned(),
                PromptKind::Permission => format!("Permission requested ({tool_name})"),
            };
            let text = format!(
                "{} Answer it in the Hespa app (Needs You) or with {} on the host.",
                style.bold(&format!("{what}.")),
                style.code("hespa needs")
            );
            self.send_text(target, text, MessageKind::Prompt, None, None)
                .await;
            return;
        }
        let scope = self.scope_of_target(target, session_id);
        let text = match kind {
            PromptKind::Question => {
                let questions: Vec<QuestionSpec> = parse_questions(input);
                let base = render_question_text_with(&questions, style, false);
                let answers = vec![None; questions.len()];
                self.prompts.track(
                    session_id,
                    request_id,
                    scope,
                    base.clone(),
                    PromptBody::Question { questions, answers },
                );
                base
            }
            PromptKind::Plan => {
                let base = render_plan_prompt(plan_markdown(input), style, self.plan_max_chars());
                self.prompts.track(
                    session_id,
                    request_id,
                    scope,
                    base.clone(),
                    PromptBody::Plan {
                        awaiting_feedback: false,
                    },
                );
                base
            }
            PromptKind::Permission => {
                let handle = self.next_prompt_handle();
                self.next_seq += 1;
                let always = describe_suggestions(suggestions);
                self.perm_prompts.insert(
                    request_id.to_owned(),
                    PermPrompt {
                        session_id,
                        scope,
                        handle,
                        always: always.is_some(),
                        seq: self.next_seq,
                    },
                );
                render_permission_prompt(
                    tool_name,
                    description,
                    input,
                    always.as_deref(),
                    handle,
                    style,
                )
            }
        };
        self.send_text(
            target,
            text,
            MessageKind::Prompt,
            None,
            Some(request_id.to_owned()),
        )
        .await;
    }

    fn plan_max_chars(&self) -> usize {
        PLAN_MAX_CHARS.min(self.caps.chunk_limit.saturating_sub(400).max(200))
    }

    /// Drops a prompt resolved elsewhere (or withdrawn), including a queued retry of it.
    async fn forget_prompt(&mut self, request_id: &str) {
        let known = self.prompts.remove(request_id).is_some()
            | self.perm_prompts.remove(request_id).is_some();
        if known {
            let _ = self
                .out_tx
                .send(OutJob::DropPrompt {
                    request_id: request_id.to_owned(),
                })
                .await;
        }
    }

    fn remember_prompt_ref(&mut self, message_ref: String, request_id: String) {
        if self
            .prompt_refs
            .insert(message_ref.clone(), request_id)
            .is_none()
        {
            self.prompt_ref_order.push_back(message_ref);
        }
        while self.prompt_ref_order.len() > MAX_PROMPT_REFS {
            if let Some(old) = self.prompt_ref_order.pop_front() {
                self.prompt_refs.remove(&old);
            }
        }
    }

    /// Takes `text` as the answer to a pending prompt in `scope`. Returns `false` when the
    /// message is normal chat.
    async fn try_answer_prompt(
        &mut self,
        scope: &str,
        target: &ChatTarget,
        reply_to_ref: Option<&str>,
        text: &str,
    ) -> bool {
        if !is_answer_candidate(text) && parse_permission_reply(text).is_none() {
            return false;
        }
        let replied = reply_to_ref.and_then(|r| self.prompt_refs.get(r).cloned());

        // Permission prompts: allow / always / deny [#N] [reason].
        if !self.perm_prompts.is_empty()
            && let Some((word, handle, reason)) = parse_permission_reply(text)
        {
            let found = match handle {
                Some(h) => self
                    .perm_prompts
                    .iter()
                    .find(|(_, p)| p.handle == h && p.scope == scope)
                    .map(|(id, _)| id.clone()),
                None => replied
                    .clone()
                    .filter(|id| self.perm_prompts.get(id).is_some_and(|p| p.scope == scope))
                    .or_else(|| {
                        self.perm_prompts
                            .iter()
                            .filter(|(_, p)| p.scope == scope)
                            .max_by_key(|(_, p)| p.seq)
                            .map(|(id, _)| id.clone())
                    }),
            };
            if let Some(request_id) = found {
                self.answer_permission(&request_id, target, word, reason)
                    .await;
                return true;
            }
            if handle.is_some() {
                self.notice(target, "There is no open prompt with that number here.")
                    .await;
                return true;
            }
        }

        if self.prompts.len() == 0 {
            return false;
        }
        let scope_key = scope.to_owned();
        // Plan reviews: approve / approve manual / keep planning [feedback].
        let candidate = replied
            .clone()
            .filter(|id| self.prompts.get(id).is_some_and(|p| p.chat == scope_key))
            .or_else(|| self.prompts.latest_in_chat(&scope_key));
        if let Some(id) = candidate
            && let Some(prompt) = self.prompts.get(&id)
            && matches!(prompt.body, PromptBody::Plan { .. })
            && let Some((action, feedback)) = parse_plan_reply(text)
        {
            let update = self.prompts.get_mut(&id).map(|p| {
                let first = p.apply_action(action);
                match (&first, feedback) {
                    (PromptUpdate::AwaitingFeedback, Some(fb)) => p.apply_text(&fb),
                    _ => first,
                }
            });
            if let Some(update) = update {
                self.apply_prompt_update(&id, target, update).await;
            }
            return true;
        }
        if !is_answer_candidate(text) {
            return false;
        }
        let Some(request_id) = self.prompts.text_target(&scope_key, replied.as_deref()) else {
            return false;
        };
        let Some(update) = self
            .prompts
            .get_mut(&request_id)
            .map(|p| p.apply_text(text))
        else {
            return false;
        };
        self.apply_prompt_update(&request_id, target, update).await;
        true
    }

    async fn answer_permission(
        &mut self,
        request_id: &str,
        target: &ChatTarget,
        word: PermWord,
        reason: Option<String>,
    ) {
        let Some(prompt) = self.perm_prompts.get(request_id).cloned() else {
            return;
        };
        let behavior = match word {
            PermWord::Allow => PermissionBehavior::AllowOnce,
            PermWord::Always if prompt.always => PermissionBehavior::AllowAlways,
            PermWord::Always => {
                let style = self.style();
                self.notice(
                    target,
                    format!(
                        "This request has no \"always allow\" rule; reply {} or {}.",
                        style.code("allow"),
                        style.code("deny")
                    ),
                )
                .await;
                return;
            }
            PermWord::Deny => PermissionBehavior::Reject { reason },
        };
        self.perm_prompts.remove(request_id);
        self.note_request_target(target);
        self.send_ws(ClientFrame::RespondPermission {
            session_id: prompt.session_id,
            request_id: request_id.to_owned(),
            behavior: behavior.clone(),
        })
        .await;
        let _ = self
            .out_tx
            .send(OutJob::DropPrompt {
                request_id: request_id.to_owned(),
            })
            .await;
        self.notice(
            target,
            format!(
                "#{}: {}.",
                prompt.handle,
                permission_decision_label(&behavior)
            ),
        )
        .await;
    }

    async fn apply_prompt_update(
        &mut self,
        request_id: &str,
        target: &ChatTarget,
        update: PromptUpdate,
    ) {
        let style = self.style();
        let frame = match &update {
            PromptUpdate::Answered(answers) => {
                self.prompts
                    .get(request_id)
                    .map(|p| ClientFrame::AnswerQuestion {
                        session_id: p.session_id,
                        request_id: request_id.to_owned(),
                        answers: answers.clone(),
                    })
            }
            PromptUpdate::PlanDecision(behavior) => {
                self.prompts
                    .get(request_id)
                    .map(|p| ClientFrame::RespondPermission {
                        session_id: p.session_id,
                        request_id: request_id.to_owned(),
                        behavior: behavior.clone(),
                    })
            }
            PromptUpdate::AwaitingFeedback => {
                self.notice(
                    target,
                    "Send your feedback for the plan as your next message here.",
                )
                .await;
                return;
            }
            PromptUpdate::Progress => {
                if let Some(prompt) = self.prompts.get(request_id)
                    && let PromptBody::Question { questions, answers } = &prompt.body
                {
                    let open: Vec<String> = answers
                        .iter()
                        .enumerate()
                        .filter(|(_, a)| a.is_none())
                        .map(|(i, _)| (i + 1).to_string())
                        .collect();
                    let text = format!(
                        "Saved. Still waiting for question {} of {}.",
                        open.join(", "),
                        questions.len()
                    );
                    self.notice(target, text).await;
                }
                return;
            }
            PromptUpdate::Invalid(hint) => {
                self.notice(target, hint.clone()).await;
                return;
            }
        };
        let Some(frame) = frame else {
            return;
        };
        let Some(prompt) = self.prompts.remove(request_id) else {
            return;
        };
        let note = prompt.outcome_note(&update, style);
        self.note_request_target(target);
        self.send_ws(frame).await;
        let _ = self
            .out_tx
            .send(OutJob::DropPrompt {
                request_id: request_id.to_owned(),
            })
            .await;
        if !note.trim().is_empty() {
            self.notice(target, note).await;
        }
    }

    // ---------------------------------------------------------------- inbound

    pub(crate) async fn handle_internal(&mut self, ev: Internal) {
        match ev {
            Internal::Sent { message_ref } => {
                if self.sent_refs.len() >= MAX_SENT_REFS {
                    self.sent_refs.pop_front();
                }
                self.sent_refs.push_back(message_ref);
            }
            Internal::PromptSent {
                request_id,
                message_ref,
            } => {
                if self.prompts.get(&request_id).is_some()
                    || self.perm_prompts.contains_key(&request_id)
                {
                    self.remember_prompt_ref(message_ref, request_id);
                }
            }
            Internal::DeadLetter(dead) => {
                warn!(
                    channel = self.kind().as_str(),
                    chat = %dead.entry.target,
                    attempts = dead.entry.attempts,
                    reason = %dead.reason,
                    "message undeliverable; reporting it to the Inbox"
                );
                let bot = self.default_bot_for(&dead.entry.target);
                if let Some(frame) = dead.inbox_report(self.kind(), Some(&bot)) {
                    self.send_ws(frame).await;
                }
            }
            Internal::Prepared(msg) => self.process_authorized(*msg).await,
            Internal::Notice { target, text } => self.notice(&target, text).await,
        }
    }

    pub(crate) async fn handle_inbound(&mut self, msg: InboundMessage) {
        self.prune_stale_waiters();
        self.status.last_inbound_at = Some(Utc::now());
        let chat = msg.chat.trim().to_owned();
        if chat.is_empty() {
            return;
        }
        if !self.chat_allowed(&chat) {
            if self.caps.pairing && msg.is_dm {
                self.request_pairing(&chat, &msg).await;
            } else {
                debug!(channel = self.kind().as_str(), %chat, "ignoring message from a chat outside the allowlist");
            }
            return;
        }
        let sender = msg
            .sender
            .as_ref()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        if !is_sender_authorized(&self.cfg.allowed_user_ids, msg.is_dm, sender.as_ref()) {
            warn!(channel = self.kind().as_str(), %chat, "rejected a message from a sender not in allowed_user_ids");
            return;
        }
        let is_command = msg.text.trim_start().starts_with('/');
        let gated = self.mention_gated(&msg, sender.as_deref());
        if !gated
            && !msg.is_dm
            && let Some(sender) = sender.as_ref()
        {
            self.last_addresser.insert(chat.clone(), sender.clone());
        }
        if gated && !is_command {
            // Only the person who last addressed the bridge in this chat may answer an open
            // prompt without addressing it again; other members mention or reply to it.
            let from_addresser = sender
                .as_ref()
                .is_some_and(|s| self.last_addresser.get(&chat) == Some(s));
            let pending_answer = from_addresser
                && msg.media.is_empty()
                && msg.audio.is_none()
                && msg.attachments.is_empty()
                && self.caps.remote_control
                && (is_answer_candidate(&msg.text) || parse_permission_reply(&msg.text).is_some());
            if !pending_answer {
                debug!(channel = self.kind().as_str(), %chat, "ignoring a group message that does not address the bot");
                return;
            }
            // A text answer to an open prompt is still accepted; anything else is dropped
            // after the prompt check in `process_authorized`.
        }
        // Chatter only let through to answer a prompt must not become the routed sender.
        if !gated || is_command {
            self.router.note_sender(&chat, sender.as_deref());
        }
        if !msg.media.is_empty() || msg.audio.is_some() {
            let target = self.inbound_target(&msg);
            let media_dir = media_dir(&self.cfg.data_dir);
            tokio::spawn(prepare_inbound(
                Arc::clone(&self.transport),
                msg,
                target,
                media_dir,
                self.cfg.voice.clone(),
                self.kind(),
                self.internal_tx.clone(),
            ));
            return;
        }
        self.process_authorized(msg).await;
    }

    /// Mention gating: a message in a shared chat that neither mentions the bridge, replies
    /// to one of its messages nor starts with an `@bot` prefix, while no route opts the chat
    /// out (`require_mention = false`).
    fn mention_gated(&self, msg: &InboundMessage, sender: Option<&str>) -> bool {
        let replied_to_bridge = msg
            .reply_to_ref
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .is_some_and(|r| {
                self.sent_refs.iter().any(|s| s == r) || self.prompt_refs.contains_key(r)
            });
        let addressed =
            msg.addressed || replied_to_bridge || addresses_hespa_bot(&msg.text, &self.bots);
        self.router
            .mention_gate_blocks(msg.chat.trim(), sender, msg.is_dm, addressed)
    }

    async fn request_pairing(&mut self, chat: &str, msg: &InboundMessage) {
        let now = Instant::now();
        if let Some(prev) = self.pairing_requested_at.get(chat)
            && now.saturating_duration_since(*prev) < PAIRING_REQUEST_COOLDOWN
        {
            return;
        }
        if !self.connected {
            return;
        }
        self.pairing_requested_at.insert(chat.to_owned(), now);
        self.pending_pairing_replies.insert(chat.to_owned());
        let who = msg
            .sender_name
            .as_deref()
            .or(msg.sender.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(chat);
        self.send_ws(ClientFrame::CreatePairingCode {
            channel: self.kind(),
            external_id: chat.to_owned(),
            display_name: format!("{}:{who}", self.kind().as_str()),
        })
        .await;
    }

    /// Conversation of an (authorized) message: its own, or a per-chat one for untrusted
    /// messages without one.
    fn conversation_of(&self, msg: &InboundMessage) -> Option<ConversationKey> {
        match &msg.conversation {
            Some(conv) => Some(conv.clone()),
            None if msg.untrusted => Some(ConversationKey {
                key: format!("chat:{}", msg.chat.trim()),
                title: String::new(),
                reply_ref: msg.message_ref.clone(),
            }),
            None => None,
        }
    }

    fn inbound_target(&self, msg: &InboundMessage) -> ChatTarget {
        let chat = msg.chat.trim().to_owned();
        match self.conversation_of(msg) {
            Some(conv) => {
                let reply_to = conv.reply_ref.clone().or_else(|| {
                    self.threads
                        .get(&conv.key)
                        .and_then(|t| t.reply_ref.clone())
                });
                ChatTarget { chat, reply_to }
            }
            None => ChatTarget::chat(chat),
        }
    }

    async fn process_authorized(&mut self, msg: InboundMessage) {
        let chat = msg.chat.trim().to_owned();
        let gated = self.mention_gated(&msg, msg.sender.as_deref().map(str::trim));
        let text = msg.text.trim().to_owned();
        // Chatter only let through to answer a prompt is not the message a reply quotes.
        if (!gated || text.starts_with('/'))
            && let Some(message_ref) = msg.message_ref.as_ref().filter(|r| !r.trim().is_empty())
        {
            self.last_inbound_ref
                .insert(chat.clone(), message_ref.clone());
        }
        let target = self.inbound_target(&msg);
        let conversation = self.conversation_of(&msg);
        let scope = match &conversation {
            Some(c) => conversation_scope(&chat, &c.key),
            None => chat.clone(),
        };

        if let Some(cmd) = parse_command(&text) {
            if let Some((buffered, attachments)) = self.debouncer.flush_key(&scope) {
                self.dispatch_plain(&chat, &buffered, attachments, None)
                    .await;
            }
            if !self.caps.remote_control && !cmd.is_read_only() {
                self.notice(&target, "Commands are not available on this channel.")
                    .await;
                return;
            }
            self.handle_command(&target, conversation.as_ref(), cmd)
                .await;
            return;
        }

        if self.caps.remote_control
            && msg.attachments.is_empty()
            && self
                .try_answer_prompt(&scope, &target, msg.reply_to_ref.as_deref(), &text)
                .await
        {
            return;
        }

        if text.is_empty() && msg.attachments.is_empty() {
            return;
        }

        if gated {
            debug!(channel = self.kind().as_str(), %chat, "ignoring a group message that does not address the bot");
            return;
        }

        if let Some(conv) = conversation {
            let default_bot = self.default_bot_for(&chat);
            let (bot_name, body) = parse_bot_routing(&text, &default_bot);
            let body = if body.is_empty() { text.as_str() } else { body };
            let title = conversation_title(self.kind(), &conv.title, &chat);
            let d = Dispatch {
                target,
                bot_name: bot_name.to_owned(),
                text: body.to_owned(),
                attachments: msg.attachments,
                conversation: Some(ConvSpec {
                    key: conv.key,
                    title,
                    untrusted: msg.untrusted,
                }),
                quote: None,
            };
            self.dispatch(d).await;
            return;
        }

        if self.debouncer.is_enabled() {
            self.debouncer
                .push(scope, text, msg.attachments, Instant::now());
            return;
        }
        let quote = msg.message_ref.clone();
        self.dispatch_plain(&chat, &text, msg.attachments, quote)
            .await;
    }

    pub(crate) async fn flush_debounced(&mut self, now: Instant) {
        for (chat, text, attachments) in self.debouncer.drain_ready(now) {
            // A coalesced burst quotes its newest message.
            let quote = self.last_inbound_ref.get(&chat).cloned();
            self.dispatch_plain(&chat, &text, attachments, quote).await;
        }
    }

    async fn dispatch_plain(
        &mut self,
        chat: &str,
        text: &str,
        attachments: Vec<Attachment>,
        quote: Option<String>,
    ) {
        let target = ChatTarget::chat(chat);
        let default_bot = self.default_bot_for(chat);
        let (bot_name, body) = parse_bot_routing(text, &default_bot);
        if body.is_empty() && attachments.is_empty() {
            self.notice(
                &target,
                format!("Please include a message after @{bot_name}."),
            )
            .await;
            return;
        }
        let d = Dispatch {
            target,
            bot_name: bot_name.to_owned(),
            text: body.to_owned(),
            attachments,
            conversation: None,
            quote: quote.filter(|_| self.caps.quote_replies),
        };
        self.dispatch(d).await;
    }

    async fn dispatch(&mut self, d: Dispatch) {
        if !self.connected {
            self.notice(&d.target, DISCONNECTED).await;
            return;
        }
        let now = Instant::now();
        if !self.bots_loaded {
            self.pending_bot_dispatches.push((now, d));
            self.send_ws(ClientFrame::ListBots).await;
            return;
        }
        let stored = d
            .conversation
            .as_ref()
            .and_then(|c| self.threads.get(&c.key).cloned());
        let bot = match stored
            .as_ref()
            .and_then(|t| self.bots.iter().find(|b| b.id == t.bot_id))
            .or_else(|| self.find_bot_by_name(&d.bot_name))
        {
            Some(bot) => bot.clone(),
            None => {
                self.notice(&d.target, self.unknown_bot_hint(&d.bot_name))
                    .await;
                return;
            }
        };
        let Some(sessions) = self.sessions_by_bot.get(&bot.id) else {
            self.pending_session_dispatches
                .entry(bot.id)
                .or_default()
                .push((now, d));
            self.send_ws(ClientFrame::ListSessions { bot_id: bot.id })
                .await;
            return;
        };

        let Some(conv) = d.conversation.clone() else {
            let pin = self.router.session_pin(&d.target.chat, &bot.name);
            let Some(session) = pick_session(
                sessions,
                self.active_thread
                    .get(&(d.target.chat.clone(), bot.id))
                    .copied(),
                pin.as_deref(),
            )
            .cloned() else {
                self.notice(
                    &d.target,
                    format!("Bot @{} has no active session.", bot.name),
                )
                .await;
                return;
            };
            self.send_to_session(&session, d).await;
            return;
        };

        if let Some(thread) = stored.filter(|t| t.bot_id == bot.id)
            && let Some(session) = sessions.iter().find(|s| s.id == thread.session_id).cloned()
        {
            self.threads.touch(&conv.key, d.target.reply_to.as_deref());
            self.send_to_session(&session, d).await;
            return;
        }

        // A new (or vanished) conversation thread: create it once, queue the messages.
        if let Some((_, waiting)) = self.creating.get_mut(&conv.key) {
            waiting.push(d);
            return;
        }
        let title = conv.title.trim().to_owned();
        let chat = d.target.chat.clone();
        self.creating
            .insert(conv.key.clone(), (now, vec![d.clone()]));
        let thread_id = Uuid::new_v4();
        self.pending_thread_creates.insert(
            thread_id,
            (
                now,
                ThreadWaiter::Conversation {
                    key: conv.key.clone(),
                    chat,
                },
            ),
        );
        self.note_request_target(&d.target);
        // Untrusted conversations are tainted from the moment the thread exists.
        self.send_ws(ClientFrame::CreateThread {
            bot_id: bot.id,
            title,
            worktree: false,
            id: Some(thread_id),
            untrusted: conv.untrusted,
        })
        .await;
    }

    /// The chats sessions were paired with, from the daemon (`channel_chats`, oldest
    /// first): after a daemon restart their replies reach the chat again. Sessions this
    /// bridge already follows keep their live state.
    pub(crate) async fn seed_session_chats(&mut self, chats: Vec<hespa_proto::ChannelSessionChat>) {
        let known: HashSet<Uuid> = self.origin.keys().copied().collect();
        for c in chats {
            let chat = c.chat.trim().to_owned();
            if known.contains(&c.session_id) || !self.chat_allowed(&chat) {
                continue;
            }
            let target = ChatTarget::chat(chat.clone());
            self.reply_origins.retarget(c.session_id, &chat);
            self.chat_targets
                .entry(c.session_id)
                .or_default()
                .insert(chat, target.clone());
            self.origin.insert(c.session_id, target);
            self.last_seq.entry(c.session_id).or_insert(c.last_seq);
            if self.subscribed.insert(c.session_id) {
                let after_seq = self
                    .last_seq
                    .get(&c.session_id)
                    .copied()
                    .unwrap_or(c.last_seq);
                self.send_ws(ClientFrame::Subscribe {
                    session_id: c.session_id,
                    after_seq,
                    tail: None,
                })
                .await;
            }
        }
    }

    async fn send_to_session(&mut self, session: &Session, d: Dispatch) {
        let untrusted = d.conversation.as_ref().is_some_and(|c| c.untrusted);
        if untrusted && session.kind == SessionKind::Main {
            warn!(
                channel = self.kind().as_str(),
                "refusing to send untrusted content to a Main session"
            );
            return;
        }
        self.note_request_target(&d.target);
        self.origin.insert(session.id, d.target.clone());
        self.chat_targets
            .entry(session.id)
            .or_default()
            .insert(d.target.chat.clone(), d.target.clone());
        match d.quote {
            Some(message_ref) => {
                self.pending_quote
                    .insert(session.id, (d.target.chat.clone(), message_ref));
            }
            None => {
                self.pending_quote.remove(&session.id);
            }
        }
        if self.subscribed.insert(session.id) {
            let after_seq = self.last_seq.get(&session.id).copied().unwrap_or(0);
            self.send_ws(ClientFrame::Subscribe {
                session_id: session.id,
                after_seq,
                tail: None,
            })
            .await;
        }
        let _ = self
            .out_tx
            .send(OutJob::Typing {
                chat: d.target.chat.clone(),
            })
            .await;
        self.send_ws(ClientFrame::SendMessage {
            session_id: session.id,
            delivery_id: Uuid::new_v4(),
            text: d.text,
            mode: InboxMode::Queue,
            attachments: d.attachments,
            untrusted,
            origin: Some(MessageOrigin::channel(self.kind(), d.target.chat.clone())),
        })
        .await;
    }

    // ---------------------------------------------------------------- commands

    async fn handle_command(
        &mut self,
        target: &ChatTarget,
        conversation: Option<&ConversationKey>,
        cmd: CoreCommand,
    ) {
        let now = Instant::now();
        let chat = target.chat.clone();
        let default_bot = self.default_bot_for(&chat);
        let style = self.style();
        match cmd {
            CoreCommand::Help => {
                let text = self.help_text(&default_bot);
                self.reply(target, text).await;
            }
            CoreCommand::Status => {
                let text = self.format_status(&chat);
                self.reply(target, text).await;
            }
            CoreCommand::Bots => {
                if !self.connected {
                    self.notice(target, DISCONNECTED).await;
                    return;
                }
                self.note_request_target(target);
                self.pending_bots_cmd.push((now, target.clone()));
                self.send_ws(ClientFrame::ListBots).await;
            }
            CoreCommand::Threads { bot } => {
                if !self.connected {
                    self.notice(target, DISCONNECTED).await;
                    return;
                }
                let name = bot.unwrap_or_else(|| default_bot.clone());
                let Some(bot) = self.find_bot_by_name(&name).cloned() else {
                    self.notice(target, self.unknown_bot_hint(&name)).await;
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
            CoreCommand::Thread { title } => {
                if conversation.is_some() {
                    self.notice(target, "This conversation always uses its own thread.")
                        .await;
                    return;
                }
                if !self.connected {
                    self.notice(target, DISCONNECTED).await;
                    return;
                }
                let (bot_name, clean) = parse_bot_routing(&title, &default_bot);
                let clean = clean.trim().to_owned();
                if clean.is_empty() {
                    self.notice(target, format!("Usage: {}", style.code("/thread <title>")))
                        .await;
                    return;
                }
                let Some(bot) = self.find_bot_by_name(bot_name).cloned() else {
                    self.notice(target, self.unknown_bot_hint(bot_name)).await;
                    return;
                };
                self.note_request_target(target);
                let thread_id = Uuid::new_v4();
                self.pending_thread_creates
                    .insert(thread_id, (now, ThreadWaiter::Switch(target.clone())));
                self.send_ws(ClientFrame::CreateThread {
                    bot_id: bot.id,
                    title: clean,
                    worktree: false,
                    id: Some(thread_id),
                    untrusted: false,
                })
                .await;
            }
            CoreCommand::Main => {
                if conversation.is_some() {
                    self.notice(target, "This conversation always uses its own thread.")
                        .await;
                    return;
                }
                if let Some(bot) = self.find_bot_by_name(&default_bot).cloned() {
                    self.select_main_session(&chat, &bot);
                }
                self.notice(
                    target,
                    format!("Switched back to the @{default_bot} Main session."),
                )
                .await;
            }
            CoreCommand::Stop { bot } => {
                if !self.connected {
                    self.notice(target, DISCONNECTED).await;
                    return;
                }
                let session = match conversation.and_then(|c| self.threads.get(&c.key)) {
                    Some(t) => Ok((
                        self.bot_name_by_id(t.bot_id).unwrap_or("bot").to_owned(),
                        t.session_id,
                        t.title.clone(),
                    )),
                    None => {
                        let name = bot.unwrap_or_else(|| default_bot.clone());
                        self.resolve_chat_session(&chat, &name)
                            .map(|(b, s)| (b.name, s.id, s.title))
                    }
                };
                match session {
                    Ok((bot_name, session_id, title)) => {
                        self.note_request_target(target);
                        self.send_ws(ClientFrame::Interrupt { session_id }).await;
                        self.notice(target, format!("Sent interrupt to @{bot_name} ({title})."))
                            .await;
                    }
                    Err(msg) => self.notice(target, msg).await,
                }
            }
            CoreCommand::Needs { arg } => {
                if !self.connected {
                    self.notice(target, DISCONNECTED).await;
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
                            Err(err) => self.notice(target, err).await,
                        }
                    }
                    Err(usage) => self.notice(target, usage).await,
                }
            }
        }
    }

    async fn request_needs_act(
        &mut self,
        target: &ChatTarget,
        item_id: String,
        action: NeedsYouAction,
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

    /// `/main`: back to the bot's Main session (explicitly selected when a route pins
    /// another session).
    fn select_main_session(&mut self, chat: &str, bot: &Bot) {
        let key = (chat.to_owned(), bot.id);
        let main_id = self.router.session_pin(chat, &bot.name).and_then(|_| {
            self.sessions_by_bot
                .get(&bot.id)
                .and_then(|list| list.iter().find(|s| s.kind == SessionKind::Main))
                .map(|s| s.id)
        });
        match main_id {
            Some(sid) => {
                self.active_thread.insert(key, sid);
            }
            None => {
                self.active_thread.remove(&key);
            }
        }
    }

    fn help_text(&self, default_bot: &str) -> String {
        let s = self.style();
        let mut lines = vec![format!(
            "{} · {} · default bot: @{default_bot}",
            s.bold("Hespa"),
            self.kind().label()
        )];
        if self.caps.remote_control {
            lines.push(format!(
                "{} · {} · {} · {} · {} · {} · {}",
                s.code("/bots"),
                s.code("/threads [bot]"),
                s.code("/thread <title>"),
                s.code("/main"),
                s.code("/stop [bot]"),
                s.code("/status"),
                s.code("/needs [<action> <id>]")
            ));
            lines.push(format!(
                "Prefix a message with {} to talk to another bot. Answer permission prompts with {}, {} or {}; questions with the option number or your own text; plans with {}, {} or {}.",
                s.code("@bot"),
                s.code("allow"),
                s.code("always"),
                s.code("deny [reason]"),
                s.code("approve"),
                s.code("approve manual"),
                s.code("keep planning <feedback>")
            ));
        } else {
            lines.push(format!(
                "{} · {}. Every conversation gets its own thread; prompts are answered in the Hespa app.",
                s.code("/help"),
                s.code("/status")
            ));
        }
        lines.join("\n")
    }

    fn format_bots_list(&self) -> String {
        if self.bots.is_empty() {
            return "No bots configured on the Hespa daemon.".to_owned();
        }
        let s = self.style();
        let mut lines = vec![s.bold(&format!("Bots ({}):", self.bots.len()))];
        for b in &self.bots {
            let marker = if b.name.eq_ignore_ascii_case(&self.cfg.default_bot) {
                " (default)"
            } else {
                ""
            };
            lines.push(format!(
                "- @{}{marker} · {} · model: {}",
                b.name,
                b.engine.display_name(),
                b.model.as_deref().unwrap_or("default")
            ));
        }
        lines.join("\n")
    }

    fn format_status(&self, chat: &str) -> String {
        let s = self.style();
        let mut lines = vec![format!(
            "{} · daemon {} · {} {}",
            s.bold(&format!("Hespa {} bridge", self.kind().label())),
            if self.connected {
                "connected"
            } else {
                "disconnected"
            },
            self.kind().label(),
            self.status.state.label()
        )];
        if let Some(account) = &self.status.account {
            lines.push(format!("Account: {account}"));
        }
        if let Some(detail) = &self.status.detail {
            lines.push(format!("Detail: {detail}"));
        }
        if let Some(info) = &self.daemon_info {
            let ready: Vec<&str> = info
                .engines
                .iter()
                .filter(|e| e.available)
                .map(|e| e.engine.display_name())
                .collect();
            lines.push(format!(
                "Daemon: v{} on {} · engines: {}",
                info.daemon_version,
                info.host_name,
                if ready.is_empty() {
                    "none".to_owned()
                } else {
                    ready.join(", ")
                }
            ));
        }
        lines.push(format!(
            "Default bot: @{} · Bots: {} · Outbound queue: {}",
            self.default_bot_for(chat),
            self.bots.len(),
            self.outbound_pending.load(Ordering::Relaxed)
        ));
        lines.join("\n")
    }

    fn format_postfach(
        &self,
        item: &PostfachItem,
        priority: hespa_proto::NotifyPriority,
    ) -> String {
        let s = self.style();
        let source = self
            .bot_name_by_id(item.bot_id)
            .map(|n| format!(" [@{n}]"))
            .unwrap_or_default();
        let badge = match priority.channel_badge() {
            "" => String::new(),
            b => format!("{b} · "),
        };
        let head = format!(
            "{} {}",
            s.bold(&format!("{badge}Inbox{source}:")),
            item.title.trim()
        );
        let summary = item.summary.trim();
        if summary.is_empty() {
            head
        } else {
            format!("{head}\n{summary}")
        }
    }

    async fn handle_channel_delivery(&mut self, delivery: ChannelDelivery) {
        if delivery.channel != self.kind() {
            return;
        }
        let id = delivery.id;
        match self.deliver_to_channel(delivery).await {
            // Confirmed once the files are uploaded (or failed), not when they are queued.
            Ok((chats, uploads)) => {
                report_delivery_after_uploads(self.ws_out_tx.clone(), id, chats, uploads).await;
            }
            Err(err) => self.send_ws(channel_delivery_result(id, Err(err))).await,
        }
    }

    /// Targeted job output and direct sends (`channel_send`): an explicit chat must be
    /// allowlisted (fail closed); no chat means the Inbox targets. Returns the chats and
    /// the pending upload reports of the files.
    async fn deliver_to_channel(
        &mut self,
        delivery: ChannelDelivery,
    ) -> Result<
        (
            Vec<String>,
            Vec<tokio::sync::oneshot::Receiver<Vec<String>>>,
        ),
        String,
    > {
        let targets = match delivery.chat.as_deref().map(str::trim) {
            Some(chat) if self.chat_allowed(chat) => vec![chat.to_owned()],
            Some(chat) => {
                warn!(
                    channel = self.kind().as_str(),
                    delivery_id = %delivery.id,
                    %chat,
                    "dropping a delivery to a chat that is not in the allowlist"
                );
                return Err(format!(
                    "{} chat `{chat}` is not in the allowlist",
                    self.kind().label()
                ));
            }
            None => self.inbox_targets(),
        };
        if targets.is_empty() {
            warn!(
                channel = self.kind().as_str(),
                delivery_id = %delivery.id,
                "delivery has no target: no allowlisted direct chat and no route with inbox = true"
            );
            return Err(NO_INBOX_TARGET.to_owned());
        }
        let s = self.style();
        let source = self
            .bot_name_by_id(delivery.bot_id)
            .map(|n| format!(" [@{n}]"))
            .unwrap_or_default();
        let title = delivery.title.trim().to_owned();
        let head = if title.is_empty() {
            s.bold(&format!("Hespa{source}"))
        } else {
            format!("{}{source}", s.bold(&title))
        };
        let body = delivery.text.trim();
        let text = if body.is_empty() {
            head
        } else {
            format!("{head}\n{body}")
        };
        let subject = Some(title).filter(|t| !t.is_empty());
        let mut uploads = Vec::new();
        for chat in &targets {
            self.send_text(
                &ChatTarget::chat(chat.clone()),
                text.clone(),
                MessageKind::Delivery,
                subject.clone(),
                None,
            )
            .await;
            if !delivery.files.is_empty() {
                let (report, upload) = tokio::sync::oneshot::channel();
                let _ = self
                    .out_tx
                    .send(OutJob::Files {
                        target: ChatTarget::chat(chat.clone()),
                        files: delivery.files.clone(),
                        report: Some(report),
                    })
                    .await;
                uploads.push(upload);
            }
        }
        Ok((targets, uploads))
    }
}

fn conversation_scope(chat: &str, key: &str) -> String {
    format!("{chat}\u{1f}{key}")
}

fn render_permission_prompt(
    tool_name: &str,
    description: Option<&str>,
    input: &Value,
    always: Option<&str>,
    handle: u32,
    style: TextStyle,
) -> String {
    let mut text =
        format_permission_prompt(tool_name, description, input, style != TextStyle::Plain);
    if let Some(desc) = always {
        text.push_str(&format!(
            "\n\n{} {}",
            style.bold("Always allow:"),
            style.escape(desc)
        ));
    }
    let words = if always.is_some() {
        format!(
            "{}, {} or {}",
            style.code("allow"),
            style.code("always"),
            style.code("deny [reason]")
        )
    } else {
        format!("{} or {}", style.code("allow"), style.code("deny [reason]"))
    };
    text.push_str(&format!(
        "\n\nPrompt #{handle}: reply {words}. With several open prompts add the number, e.g. {}.",
        style.code(&format!("allow #{handle}"))
    ));
    text
}

fn render_plan_prompt(plan: Option<&str>, style: TextStyle, max_chars: usize) -> String {
    let mut out = vec![style.bold("Plan ready for review")];
    match plan.map(str::trim).filter(|p| !p.is_empty()) {
        Some(plan) => {
            let total = plan.chars().count();
            let (head, truncated) = fit_head(plan, max_chars);
            out.push(style.escape(&head));
            if truncated {
                out.push(format!(
                    "(Plan truncated: showing the beginning of {total} characters. Open Hespa in the terminal or web app to read all of it.)"
                ));
            }
        }
        None => out.push("(The agent sent no plan text.)".to_owned()),
    }
    out.push(format!(
        "Reply {} (approve and auto-accept edits), {} (approve, review edits yourself) or {}.",
        style.code("approve"),
        style.code("approve manual"),
        style.code("keep planning <feedback>")
    ));
    out.join("\n\n")
}

// ============================================================================
// Media preparation (download after authorization, voice transcription)
// ============================================================================

async fn prepare_inbound<T: ChatTransport>(
    transport: Arc<T>,
    mut msg: InboundMessage,
    target: ChatTarget,
    media_dir: PathBuf,
    voice: Option<Arc<hespa_voice::Transcriber>>,
    kind: ChannelKind,
    internal_tx: mpsc::Sender<Internal>,
) {
    let mut notes: Vec<String> = Vec::new();
    let mut audio: Vec<Attachment> = Vec::new();
    if let Some(path) = msg.audio.take() {
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        audio.push(build_attachment_from_download(&path, size, None));
    }
    for media in std::mem::take(&mut msg.media) {
        let name = media
            .filename
            .clone()
            .unwrap_or_else(|| "attachment".to_owned());
        if let Some(size) = media.size
            && size > MAX_INBOUND_ATTACHMENT_BYTES
        {
            notes.push(format!(
                "{name} is too large ({}; limit {}).",
                format_bytes(size),
                format_bytes(MAX_INBOUND_ATTACHMENT_BYTES)
            ));
            continue;
        }
        match transport.download(media.clone(), media_dir.clone()).await {
            Ok((path, size)) => {
                let attachment =
                    build_attachment_from_download(&path, size, media.mime_type.as_deref());
                match media.kind {
                    MediaKind::Audio => audio.push(attachment),
                    MediaKind::Image | MediaKind::File => msg.attachments.push(attachment),
                }
            }
            Err(err) => {
                warn!(channel = kind.as_str(), error = %err, "failed to download inbound media");
                notes.push(format!("Failed to download {name}: {err}"));
            }
        }
    }
    if !audio.is_empty() {
        match voice {
            // Shared `[voice]` transcription: transcripts join the text, failed audio stays
            // attached, setup hints and "Heard: …" echoes become notices.
            Some(voice) => {
                let heard = transcribe_inbound_audio(&voice, &msg.text, audio).await;
                msg.text = heard.text;
                msg.attachments.extend(heard.attachments);
                notes.extend(heard.notices);
            }
            None => msg.attachments.extend(audio),
        }
    }
    for text in notes {
        let _ = internal_tx
            .send(Internal::Notice {
                target: target.clone(),
                text,
            })
            .await;
    }
    if !msg.text.trim().is_empty() || !msg.attachments.is_empty() {
        let _ = internal_tx.send(Internal::Prepared(Box::new(msg))).await;
    }
}

// ============================================================================
// Sender task (chunking, retry queue, dead letters, deliverables)
// ============================================================================

fn queue_kind(kind: MessageKind) -> OutboundKind {
    match kind {
        MessageKind::Prompt => OutboundKind::PermissionPrompt,
        MessageKind::InboxDigest | MessageKind::Delivery => OutboundKind::InboxDigest,
        MessageKind::Reply | MessageKind::Notice => OutboundKind::Message,
    }
}

fn message_kind(kind: OutboundKind) -> MessageKind {
    match kind {
        OutboundKind::PermissionPrompt => MessageKind::Prompt,
        OutboundKind::InboxDigest => MessageKind::InboxDigest,
        OutboundKind::Message => MessageKind::Reply,
    }
}

async fn send_chunks<T: ChatTransport>(
    transport: &T,
    target: &ChatTarget,
    chunks: &[String],
    kind: MessageKind,
    title: Option<&str>,
) -> Result<Option<String>, ChunkSendError> {
    let mut last = None;
    for (i, chunk) in chunks.iter().enumerate() {
        match transport
            .send(OutboundMessage {
                chat: target.chat.clone(),
                text: chunk.clone(),
                // A quote belongs on the first chunk only; conversation references (email
                // threading) go on every message.
                reply_to: target
                    .reply_to
                    .clone()
                    .filter(|_| i == 0 || !transport.caps().quote_replies),
                title: title.map(str::to_owned),
                kind,
            })
            .await
        {
            Ok(id) => {
                if id.is_some() {
                    last = id;
                }
            }
            Err(err) => return Err(ChunkSendError::new(i, err)),
        }
    }
    Ok(last)
}

#[allow(clippy::too_many_arguments)]
async fn send_or_enqueue<T: ChatTransport>(
    transport: &T,
    queue: &mut OutboundQueue,
    internal_tx: &mpsc::Sender<Internal>,
    target: ChatTarget,
    text: String,
    kind: MessageKind,
    title: Option<String>,
    request_id: Option<String>,
) {
    let chunks: Vec<String> = split_message(&text, transport.caps().chunk_limit)
        .into_iter()
        .filter(|c| !c.trim().is_empty())
        .collect();
    match send_chunks(transport, &target, &chunks, kind, title.as_deref()).await {
        Ok(message_ref) => {
            if let Some(message_ref) = message_ref.clone() {
                let _ = internal_tx.send(Internal::Sent { message_ref }).await;
            }
            if let (Some(request_id), Some(message_ref)) = (request_id, message_ref) {
                let _ = internal_tx
                    .send(Internal::PromptSent {
                        request_id,
                        message_ref,
                    })
                    .await;
            }
        }
        Err(err) => {
            warn!(
                channel = transport.kind().as_str(),
                chat = %target.chat,
                error = %err,
                permanent = err.error.is_permanent(),
                "send failed"
            );
            let remaining = chunks.get(err.delivered..).unwrap_or_default().to_vec();
            let markup = title.as_ref().map(|t| json!({ "title": t }));
            let item = OutboundItem {
                target: target.chat,
                thread_ts: target.reply_to,
                text,
                kind: queue_kind(kind),
                pending_chunks: remaining,
                request_id: request_id.filter(|_| kind == MessageKind::Prompt),
                markup,
            };
            let now = now_epoch_secs();
            let error = err.error.to_string();
            if err.error.is_permanent() {
                if let Some(dead) = queue.reject_new(item, now, &error) {
                    let _ = internal_tx.send(Internal::DeadLetter(Box::new(dead))).await;
                }
            } else {
                queue.enqueue(item, now, err.retry_after(), &error);
            }
        }
    }
}

async fn retry_due<T: ChatTransport>(
    transport: &T,
    queue: &mut OutboundQueue,
    internal_tx: &mpsc::Sender<Internal>,
    now: i64,
) {
    for entry in queue.due_entries(now) {
        let target = ChatTarget {
            chat: entry.target.clone(),
            reply_to: entry.thread_ts.clone(),
        };
        let title = entry
            .markup
            .as_ref()
            .and_then(|m| m.get("title"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        match send_chunks(
            transport,
            &target,
            &entry.pending_chunks,
            message_kind(entry.kind),
            title.as_deref(),
        )
        .await
        {
            Ok(message_ref) => {
                queue.mark_delivered(entry.id);
                if let (Some(request_id), Some(message_ref)) = (entry.request_id, message_ref) {
                    let _ = internal_tx
                        .send(Internal::PromptSent {
                            request_id,
                            message_ref,
                        })
                        .await;
                }
            }
            Err(err) => {
                let outcome = if err.error.is_permanent() {
                    queue.mark_rejected(entry.id, now, err.delivered, &err.error.to_string())
                } else {
                    queue.mark_failed(
                        entry.id,
                        now,
                        err.delivered,
                        err.retry_after(),
                        &err.error.to_string(),
                    )
                };
                warn!(
                    channel = transport.kind().as_str(),
                    chat = %entry.target,
                    attempts = entry.attempts + 1,
                    error = %err,
                    "queued retry failed"
                );
                if let RetryOutcome::DeadLettered(dead) = outcome {
                    let _ = internal_tx.send(Internal::DeadLetter(dead)).await;
                }
            }
        }
    }
}

async fn send_deliverables<T: ChatTransport>(
    transport: &T,
    queue: &mut OutboundQueue,
    internal_tx: &mpsc::Sender<Internal>,
    target: ChatTarget,
    files: Vec<DeliverableFile>,
) -> Vec<String> {
    let limit = transport.caps().max_upload_bytes;
    let mut failed = Vec::new();
    for file in files {
        let failure = match check_upload_size(file.size_bytes, limit) {
            Err(reason) => Some(reason),
            Ok(()) => match read_registered_deliverable(&file.path).await {
                Err(err) => Some(err.to_string()),
                Ok(bytes) => {
                    let upload = OutboundFile {
                        filename: file.filename.clone(),
                        mime_type: file.mime_type.clone(),
                        bytes,
                        caption: None,
                    };
                    transport
                        .send_file(target.chat.clone(), target.reply_to.clone(), upload)
                        .await
                        .err()
                        .map(|e| e.to_string())
                }
            },
        };
        if let Some(reason) = failure {
            debug!(filename = %file.filename, %reason, "deliverable upload failed; sending a text fallback");
            failed.push(format!("{}: {reason}", file.filename));
            send_or_enqueue(
                transport,
                queue,
                internal_tx,
                target.clone(),
                format_deliverable_fallback(&file, &reason),
                MessageKind::Notice,
                None,
                None,
            )
            .await;
        }
    }
    failed
}

async fn sender_loop<T: ChatTransport>(
    transport: Arc<T>,
    mut queue: OutboundQueue,
    mut rx: mpsc::Receiver<OutJob>,
    internal_tx: mpsc::Sender<Internal>,
    pending: Arc<AtomicUsize>,
) {
    let mut retry_tick = tokio::time::interval(OUTBOUND_RETRY_TICK);
    retry_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    pending.store(queue.len(), Ordering::Relaxed);
    loop {
        let job = tokio::select! {
            maybe = rx.recv() => match maybe {
                Some(job) => job,
                None => break,
            },
            _ = retry_tick.tick() => {
                retry_due(transport.as_ref(), &mut queue, &internal_tx, now_epoch_secs()).await;
                pending.store(queue.len(), Ordering::Relaxed);
                continue;
            }
        };
        match job {
            OutJob::Text {
                target,
                text,
                kind,
                title,
                request_id,
            } => {
                send_or_enqueue(
                    transport.as_ref(),
                    &mut queue,
                    &internal_tx,
                    target,
                    text,
                    kind,
                    title,
                    request_id,
                )
                .await;
            }
            OutJob::Files {
                target,
                files,
                report,
            } => {
                let failed =
                    send_deliverables(transport.as_ref(), &mut queue, &internal_tx, target, files)
                        .await;
                if let Some(report) = report {
                    let _ = report.send(failed);
                }
            }
            OutJob::Typing { chat } => transport.typing(chat).await,
            OutJob::DropPrompt { request_id } => {
                queue.drop_permission_prompt(&request_id);
            }
        }
        pending.store(queue.len(), Ordering::Relaxed);
    }
}

// ============================================================================
// Daemon WebSocket supervisor
// ============================================================================

async fn sleep_or_shutdown(delay: Duration, shutdown_rx: &mut watch::Receiver<bool>) -> bool {
    tokio::select! {
        () = tokio::time::sleep(delay) => *shutdown_rx.borrow(),
        res = shutdown_rx.changed() => res.is_err() || *shutdown_rx.borrow(),
    }
}

fn spawn_ws_supervisor(
    ws_url: String,
    client_name: String,
    auth_token: Option<String>,
    mut out_rx: mpsc::Receiver<ClientFrame>,
    ev_tx: mpsc::Sender<WsEvent>,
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
                        client_name: client_name.clone(),
                        client_version: env!("CARGO_PKG_VERSION").to_owned(),
                        features: vec![
                            FEATURE_INTERACTIVE_PROMPTS.to_owned(),
                            FEATURE_CHANNEL_DELIVERY.to_owned(),
                            hespa_proto::FEATURE_TURN_STARTED.to_owned(),
                        ],
                    };
                    let sent = match serde_json::to_string(&hello) {
                        Ok(txt) => ws.send(Message::Text(txt.into())).await.is_ok(),
                        Err(_) => false,
                    };
                    if sent {
                        let _ = ev_tx.send(WsEvent::Connected).await;
                        let mut ping = tokio::time::interval(WS_HEARTBEAT_INTERVAL);
                        ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                        loop {
                            tokio::select! {
                                changed = shutdown_rx.changed() => {
                                    if changed.is_err() || *shutdown_rx.borrow() {
                                        while let Ok(frame) = out_rx.try_recv() {
                                            if let Ok(txt) = serde_json::to_string(&frame) {
                                                let _ = ws.send(Message::Text(txt.into())).await;
                                            }
                                        }
                                        close_daemon_ws(&mut ws).await;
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
                                maybe_out = out_rx.recv() => match maybe_out {
                                    Some(frame) => {
                                        if let Ok(txt) = serde_json::to_string(&frame)
                                            && ws.send(Message::Text(txt.into())).await.is_err()
                                        {
                                            break;
                                        }
                                    }
                                    // The core is gone and every queued frame was written:
                                    // close with a handshake so the daemon reads them all.
                                    None => {
                                        close_daemon_ws(&mut ws).await;
                                        return;
                                    }
                                },
                                maybe_in = ws.next() => match maybe_in {
                                    Some(Ok(Message::Text(txt))) => {
                                        match serde_json::from_str::<ServerFrame>(txt.as_str()) {
                                            Ok(frame) => {
                                                if ev_tx.send(WsEvent::Frame(Box::new(frame))).await.is_err() {
                                                    return;
                                                }
                                            }
                                            Err(err) => debug!(error = %err, "ignoring an unrecognized daemon frame"),
                                        }
                                    }
                                    Some(Ok(Message::Ping(payload))) => {
                                        let _ = ws.send(Message::Pong(payload)).await;
                                    }
                                    Some(Ok(Message::Close(_))) | None => break,
                                    Some(Err(err)) => {
                                        warn!(error = %err, "daemon WebSocket read error");
                                        break;
                                    }
                                    _ => {}
                                },
                            }
                        }
                        let _ = ev_tx.send(WsEvent::Disconnected).await;
                    }
                }
                Err(err) => {
                    warn!(url = %ws_url, error = %err, "failed connecting to the Hespa daemon");
                }
            }
            let delay = WS_BACKOFF_MS[backoff_idx.min(WS_BACKOFF_MS.len() - 1)];
            backoff_idx = (backoff_idx + 1).min(WS_BACKOFF_MS.len() - 1);
            if sleep_or_shutdown(Duration::from_millis(delay), &mut shutdown_rx).await {
                break;
            }
        }
    })
}

#[cfg(test)]
#[path = "chat_core_testkit.rs"]
pub(crate) mod testkit;

#[cfg(test)]
#[path = "chat_core_tests.rs"]
mod tests;
