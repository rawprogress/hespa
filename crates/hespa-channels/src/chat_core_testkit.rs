//! Test doubles for bridges built on [`crate::chat_core`]: a fake daemon WebSocket server
//! that answers the frames a bridge needs (`hello`, `list_bots`, `list_sessions`,
//! `create_thread`, `subscribe`) and records every client frame, plus a recording fake
//! transport.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use hespa_proto::{
    Bot, ChannelKind, ClientFrame, PROTOCOL_VERSION, ServerFrame, Session, SessionEvent,
};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use uuid::Uuid;

use crate::ChannelError;
use crate::chat_core::{ChatTransport, InboundMedia, OutboundFile, OutboundMessage, TransportCaps};
use crate::common::route_fixtures;

/// How long test helpers wait for an expected frame or message.
pub(crate) const WAIT: Duration = Duration::from_secs(5);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Bots and sessions the fake daemon serves.
#[derive(Debug, Default)]
pub(crate) struct DaemonModel {
    pub(crate) bots: Vec<Bot>,
    pub(crate) sessions: HashMap<Uuid, Vec<Session>>,
}

/// A fake daemon WebSocket server on `127.0.0.1` (one client connection at a time).
#[derive(Debug)]
pub(crate) struct FakeDaemon {
    pub(crate) url: String,
    /// How long [`Self::expect`] waits (real-server tests raise it).
    pub(crate) wait: Duration,
    frames: mpsc::UnboundedReceiver<ClientFrame>,
    push: mpsc::UnboundedSender<ServerFrame>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FakeDaemon {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeDaemon {
    /// Starts a daemon serving one bot named `bot_name` with its Main session.
    pub(crate) async fn start(bot_name: &str) -> (Self, Bot, Session) {
        let bot = route_fixtures::bot(bot_name);
        let main = route_fixtures::session(bot.id, "main", "Main");
        let mut model = DaemonModel::default();
        model.bots.push(bot.clone());
        model.sessions.insert(bot.id, vec![main.clone()]);
        (Self::with_model(model).await, bot, main)
    }

    pub(crate) async fn with_model(model: DaemonModel) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap_or_else(|e| panic!("bind fake daemon: {e}"));
        let addr = listener
            .local_addr()
            .unwrap_or_else(|e| panic!("fake daemon addr: {e}"));
        let model = Arc::new(Mutex::new(model));
        let (frames_tx, frames) = mpsc::unbounded_channel();
        let (push, mut push_rx) = mpsc::unbounded_channel::<ServerFrame>();
        let task_model = Arc::clone(&model);
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
                    continue;
                };
                loop {
                    tokio::select! {
                        incoming = ws.next() => {
                            let txt = match incoming {
                                Some(Ok(Message::Text(txt))) => txt,
                                Some(Ok(_)) => continue,
                                Some(Err(_)) | None => break,
                            };
                            let Ok(frame) = serde_json::from_str::<ClientFrame>(txt.as_str()) else {
                                continue;
                            };
                            if matches!(frame, ClientFrame::Ping) {
                                continue;
                            }
                            for reply in auto_reply(&task_model, &frame) {
                                if let Ok(txt) = serde_json::to_string(&reply) {
                                    let _ = ws.send(Message::Text(txt.into())).await;
                                }
                            }
                            let _ = frames_tx.send(frame);
                        }
                        Some(frame) = push_rx.recv() => {
                            if let Ok(txt) = serde_json::to_string(&frame) {
                                let _ = ws.send(Message::Text(txt.into())).await;
                            }
                        }
                    }
                }
            }
        });
        Self {
            url: format!("ws://{addr}/ws"),
            wait: WAIT,
            frames,
            push,
            task,
        }
    }

    /// Sends a server frame to the connected bridge.
    pub(crate) fn push(&self, frame: ServerFrame) {
        let _ = self.push.send(frame);
    }

    /// Waits for the next client frame matching `pred` (others are skipped).
    pub(crate) async fn expect(
        &mut self,
        what: &str,
        pred: impl Fn(&ClientFrame) -> bool,
    ) -> ClientFrame {
        let deadline = tokio::time::Instant::now() + self.wait;
        loop {
            match tokio::time::timeout_at(deadline, self.frames.recv()).await {
                Ok(Some(frame)) if pred(&frame) => return frame,
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => panic!("fake daemon: timed out waiting for {what}"),
            }
        }
    }

    /// Waits until the bridge sent a `send_message`; returns `(session, text, untrusted)`.
    pub(crate) async fn expect_send_message(&mut self) -> (Uuid, String, bool) {
        match self
            .expect("send_message", |f| {
                matches!(f, ClientFrame::SendMessage { .. })
            })
            .await
        {
            ClientFrame::SendMessage {
                session_id,
                text,
                untrusted,
                ..
            } => (session_id, text, untrusted),
            _ => unreachable!(),
        }
    }

    /// Every frame received so far (non-blocking).
    pub(crate) fn drain(&mut self) -> Vec<ClientFrame> {
        let mut out = Vec::new();
        while let Ok(frame) = self.frames.try_recv() {
            out.push(frame);
        }
        out
    }
}

fn hello_ack() -> ServerFrame {
    ServerFrame::HelloAck {
        protocol_version: PROTOCOL_VERSION,
        min_protocol_version: PROTOCOL_VERSION,
        daemon_version: "0.0.0-test".to_owned(),
        claude_version: None,
        host_name: "test-host".to_owned(),
        engines: Vec::new(),
        active_goals: Vec::new(),
        active_loops: Vec::new(),
        kanban_open_count: 0,
        hooks_count: 0,
        config_issues: Vec::new(),
        features: Vec::new(),
    }
}

fn auto_reply(model: &Mutex<DaemonModel>, frame: &ClientFrame) -> Vec<ServerFrame> {
    let mut model = lock(model);
    match frame {
        ClientFrame::Hello { .. } => vec![hello_ack()],
        ClientFrame::ListBots => vec![ServerFrame::Bots {
            bots: model.bots.clone(),
        }],
        ClientFrame::ListSessions { bot_id } => vec![ServerFrame::Sessions {
            bot_id: *bot_id,
            sessions: model.sessions.get(bot_id).cloned().unwrap_or_default(),
        }],
        ClientFrame::CreateThread {
            bot_id, title, id, ..
        } => {
            let mut session = route_fixtures::session(*bot_id, "thread", title.trim());
            if let Some(id) = id {
                session.id = *id;
            }
            model
                .sessions
                .entry(*bot_id)
                .or_default()
                .push(session.clone());
            vec![ServerFrame::SessionUpdated { session }]
        }
        ClientFrame::Subscribe { session_id, .. } => vec![ServerFrame::Replay {
            session_id: *session_id,
            events: Vec::new(),
            pending_permissions: Vec::new(),
            window: None,
        }],
        _ => Vec::new(),
    }
}

/// A session event from a JSON payload.
pub(crate) fn event(session_id: Uuid, seq: i64, payload: Value) -> SessionEvent {
    serde_json::from_value(json!({
        "seq": seq,
        "session_id": session_id,
        "ts": "2026-12-10T00:00:00Z",
        "payload": payload,
    }))
    .unwrap_or_else(|e| panic!("event fixture: {e}"))
}

pub(crate) fn assistant_text(session_id: Uuid, seq: i64, text: &str) -> SessionEvent {
    event(
        session_id,
        seq,
        json!({"kind": "assistant_text", "text": text}),
    )
}

/// A user message event; `origin` is where it came from (`None` = queued by the daemon).
pub(crate) fn user_message(
    session_id: Uuid,
    seq: i64,
    origin: Option<hespa_proto::MessageOrigin>,
) -> SessionEvent {
    let mut payload = json!({"kind": "user_message", "delivery_id": Uuid::new_v4(), "text": "hi"});
    if let Some(origin) = origin {
        payload["origin"] = serde_json::to_value(origin).unwrap_or_default();
    }
    event(session_id, seq, payload)
}

/// The daemon started a turn (from a message with `origin`).
pub(crate) fn turn_started(
    session_id: Uuid,
    seq: i64,
    origin: Option<hespa_proto::MessageOrigin>,
) -> SessionEvent {
    let mut payload = json!({"kind": "turn_started", "delivery_id": Uuid::new_v4()});
    if let Some(origin) = origin {
        payload["origin"] = serde_json::to_value(origin).unwrap_or_default();
    }
    event(session_id, seq, payload)
}

/// A permission request for `Bash`.
pub(crate) fn permission_request(session_id: Uuid, seq: i64, request_id: &str) -> SessionEvent {
    event(
        session_id,
        seq,
        json!({
            "kind": "permission_request",
            "request_id": request_id,
            "tool_use_id": null,
            "tool_name": "Bash",
            "description": "run tests",
            "input": {"command": "cargo test"}
        }),
    )
}

pub(crate) fn turn_complete(session_id: Uuid, seq: i64, result: Option<&str>) -> SessionEvent {
    event(
        session_id,
        seq,
        json!({
            "kind": "turn_complete",
            "usage": {
                "input_tokens": 0, "output_tokens": 0, "cache_read_tokens": 0,
                "cache_creation_tokens": 0, "thinking_tokens": 0, "cost_usd": 0.0,
                "duration_ms": 0
            },
            "is_error": false,
            "result_text": result,
        }),
    )
}

/// A transport that records sends instead of talking to a platform.
#[derive(Debug)]
pub(crate) struct FakeTransport {
    pub(crate) kind: ChannelKind,
    pub(crate) caps: TransportCaps,
    pub(crate) direct: Mutex<HashSet<String>>,
    /// Bytes served by `download`, keyed by media source.
    pub(crate) media: Mutex<HashMap<String, Vec<u8>>>,
    /// The next N sends fail with a rate limit.
    pub(crate) fail_next: AtomicUsize,
    /// The next N sends are permanently rejected ([`ChannelError::Rejected`]).
    pub(crate) reject_next: AtomicUsize,
    sent_tx: mpsc::UnboundedSender<OutboundMessage>,
    files_tx: mpsc::UnboundedSender<(String, OutboundFile)>,
    counter: AtomicUsize,
}

/// Receivers of a [`FakeTransport`]'s sends.
#[derive(Debug)]
pub(crate) struct FakeOutbox {
    pub(crate) sent: mpsc::UnboundedReceiver<OutboundMessage>,
    pub(crate) files: mpsc::UnboundedReceiver<(String, OutboundFile)>,
}

impl FakeOutbox {
    /// Waits for the next sent message.
    pub(crate) async fn next(&mut self) -> OutboundMessage {
        match tokio::time::timeout(WAIT, self.sent.recv()).await {
            Ok(Some(msg)) => msg,
            _ => panic!("fake transport: timed out waiting for a sent message"),
        }
    }

    /// Waits for a sent message whose text contains `needle`.
    pub(crate) async fn next_containing(&mut self, needle: &str) -> OutboundMessage {
        loop {
            let msg = self.next().await;
            if msg.text.contains(needle) {
                return msg;
            }
        }
    }

    pub(crate) fn drain(&mut self) -> Vec<OutboundMessage> {
        let mut out = Vec::new();
        while let Ok(m) = self.sent.try_recv() {
            out.push(m);
        }
        out
    }
}

impl FakeTransport {
    pub(crate) fn new(kind: ChannelKind, caps: TransportCaps) -> (Arc<Self>, FakeOutbox) {
        let (sent_tx, sent) = mpsc::unbounded_channel();
        let (files_tx, files) = mpsc::unbounded_channel();
        (
            Arc::new(Self {
                kind,
                caps,
                direct: Mutex::new(HashSet::new()),
                media: Mutex::new(HashMap::new()),
                fail_next: AtomicUsize::new(0),
                reject_next: AtomicUsize::new(0),
                sent_tx,
                files_tx,
                counter: AtomicUsize::new(0),
            }),
            FakeOutbox { sent, files },
        )
    }

    pub(crate) fn set_direct(&self, chat: &str) {
        lock(&self.direct).insert(chat.to_owned());
    }
}

impl ChatTransport for FakeTransport {
    fn kind(&self) -> ChannelKind {
        self.kind
    }

    fn caps(&self) -> TransportCaps {
        self.caps
    }

    fn is_direct_chat(&self, chat: &str) -> bool {
        lock(&self.direct).contains(chat)
    }

    async fn send(&self, message: OutboundMessage) -> Result<Option<String>, ChannelError> {
        // `fetch_update` was renamed to `try_update` in Rust 1.95; keep the old name for the MSRV.
        #[allow(deprecated)]
        let reject = self
            .reject_next
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .is_ok();
        if reject {
            return Err(ChannelError::Rejected {
                service: "fake",
                description: "550 no such user".to_owned(),
            });
        }
        let mut fail = false;
        let mut current = self.fail_next.load(Ordering::SeqCst);
        while current > 0 {
            match self.fail_next.compare_exchange(
                current,
                current - 1,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => {
                    fail = true;
                    break;
                }
                Err(actual) => current = actual,
            }
        }
        if fail {
            return Err(ChannelError::RateLimited {
                service: "fake",
                description: "slow down".to_owned(),
                retry_after_secs: Some(1.0),
            });
        }
        let n = self.counter.fetch_add(1, Ordering::SeqCst);
        let _ = self.sent_tx.send(message);
        Ok(Some(format!("msg-{n}")))
    }

    async fn send_file(
        &self,
        chat: String,
        _reply_to: Option<String>,
        file: OutboundFile,
    ) -> Result<Option<String>, ChannelError> {
        let _ = self.files_tx.send((chat, file));
        Ok(None)
    }

    async fn download(
        &self,
        media: InboundMedia,
        dest_dir: PathBuf,
    ) -> Result<(PathBuf, u64), ChannelError> {
        let bytes = lock(&self.media)
            .get(&media.source)
            .cloned()
            .ok_or_else(|| ChannelError::Http(format!("no such media: {}", media.source)))?;
        let name = media.filename.unwrap_or_else(|| "media.bin".to_owned());
        let dir = dest_dir.join(format!("fake-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir)?;
        let path = dir.join(name);
        std::fs::write(&path, &bytes)?;
        Ok((path, bytes.len() as u64))
    }
}

/// A voice transcriber for tests that never finds host tools: with `whisper_dir`, the
/// executable `whisper` script in it is the transcription command (no "Heard:" echo).
pub(crate) fn test_voice(
    whisper_dir: Option<&std::ffi::OsStr>,
) -> Option<Arc<hespa_voice::Transcriber>> {
    let command = whisper_dir
        .map(|d| std::path::Path::new(d).join("whisper"))
        .filter(|p| p.is_file())
        .map(|p| p.display().to_string());
    let cfg = hespa_proto::VoiceConfig {
        command,
        echo_transcript: false,
        ..hespa_proto::VoiceConfig::default()
    };
    Some(Arc::new(
        hespa_voice::Transcriber::new(cfg).with_search_path(""),
    ))
}
