//! WebSocket client helpers for CLI commands talking to the Hespa daemon.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::{Context, Result, bail};
use futures_util::{SinkExt, StreamExt};
use hespa_proto::{Bot, ClientFrame, PROTOCOL_VERSION, ServerFrame};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

/// Raw WebSocket stream to a Hespa daemon.
pub type RawWs = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Most broadcasts kept while a request is pending (older ones are dropped).
const BACKLOG_CAP: usize = 2048;

/// Connected WebSocket session with a Hespa daemon.
///
/// Against a daemon that advertises [`hespa_proto::FEATURE_REQUEST_IDS`], every frame sent
/// with [`send_frame`] is a tagged request: its answer is recognised by id, and broadcasts
/// that arrive meanwhile (other clients' changes, session updates) are kept and delivered
/// afterwards instead of being mistaken for the answer. Older daemons get plain frames.
pub struct WsStream {
    inner: RawWs,
    tagged: bool,
    next_id: u64,
    /// Request whose answer has not arrived yet.
    pending: Option<String>,
    /// Untagged frames that arrived while a request was pending.
    backlog: std::collections::VecDeque<ServerFrame>,
}

impl From<RawWs> for WsStream {
    /// A session without request ids (until a `hello_ack` says otherwise).
    fn from(inner: RawWs) -> Self {
        Self {
            inner,
            tagged: false,
            next_id: 0,
            pending: None,
            backlog: std::collections::VecDeque::new(),
        }
    }
}

/// What the daemon sent, with request tagging resolved.
enum Incoming {
    /// An answer to the pending request.
    Answer(ServerFrame),
    /// The pending request finished: its answers and broadcasts arrived before.
    Done,
    /// Any other frame (broadcast, push, untagged answer).
    Frame(ServerFrame),
}

impl WsStream {
    async fn send_raw(&mut self, frame: &ClientFrame) -> Result<()> {
        let text = serde_json::to_string(frame)?;
        self.inner.send(Message::Text(text.into())).await?;
        Ok(())
    }

    async fn read(&mut self) -> Result<ServerFrame> {
        while let Some(msg) = self.inner.next().await {
            match msg? {
                Message::Text(txt) => return Ok(serde_json::from_str(txt.as_str())?),
                Message::Close(_) => bail!("daemon closed WebSocket connection"),
                _ => {}
            }
        }
        bail!("WebSocket stream ended unexpectedly")
    }

    /// Reads one frame, resolving the tags of the pending request (tagged frames of
    /// earlier requests nobody waits for any more are dropped).
    async fn read_incoming(&mut self) -> Result<Incoming> {
        loop {
            match self.read().await? {
                ServerFrame::Reply { request_id, frame } => {
                    if self.pending.as_deref() == Some(request_id.as_str()) {
                        return Ok(Incoming::Answer(*frame));
                    }
                }
                ServerFrame::RequestDone { request_id } => {
                    if self.pending.as_deref() == Some(request_id.as_str()) {
                        self.pending = None;
                        return Ok(Incoming::Done);
                    }
                }
                frame => return Ok(Incoming::Frame(frame)),
            }
        }
    }

    fn keep(&mut self, frame: ServerFrame) {
        if self.backlog.len() >= BACKLOG_CAP {
            self.backlog.pop_front();
        }
        self.backlog.push_back(frame);
    }
}

static CLI_DATA_DIR: OnceLock<PathBuf> = OnceLock::new();

/// Records the active CLI `--data-dir` so WebSocket calls can read `<data_dir>/auth.token`.
pub fn set_cli_data_dir(dir: PathBuf) {
    let _ = CLI_DATA_DIR.set(dir);
}

/// The data directory resolved at startup (`--data-dir` / `HESPA_DATA_DIR` / OS default).
pub fn cli_data_dir() -> Option<PathBuf> {
    CLI_DATA_DIR.get().cloned()
}

/// Resolves the daemon auth token from `HESPA_AUTH_TOKEN` or `<data_dir>/auth.token`.
pub fn resolve_auth_token(data_dir: Option<&Path>) -> Option<String> {
    if let Ok(tok) = std::env::var("HESPA_AUTH_TOKEN") {
        let trimmed = tok.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    let dir = data_dir
        .map(Path::to_path_buf)
        .or_else(|| CLI_DATA_DIR.get().cloned())
        .or_else(|| crate::config::resolve_data_dir(None).ok())?;
    std::fs::read_to_string(dir.join("auth.token"))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

/// Connects to the Hespa daemon WebSocket endpoint (passing `Authorization: Bearer`
/// when a daemon auth token is present) and completes the `Hello` handshake.
pub async fn connect_and_hello(url: &str) -> Result<WsStream> {
    let mut req = url
        .into_client_request()
        .with_context(|| format!("invalid WebSocket URL: {url}"))?;
    if let Some(tok) = resolve_auth_token(None)
        && let Ok(val) = HeaderValue::from_str(&format!("Bearer {tok}"))
    {
        req.headers_mut().insert(
            tokio_tungstenite::tungstenite::http::header::AUTHORIZATION,
            val,
        );
    }

    let (raw, _) = tokio_tungstenite::connect_async(req)
        .await
        .with_context(|| {
            format!(
                "could not connect to Hespa daemon at {url} (run `hespa daemon start` or `hespa`)"
            )
        })?;
    let mut ws = WsStream::from(raw);

    send_frame(
        &mut ws,
        &ClientFrame::Hello {
            protocol_version: PROTOCOL_VERSION,
            client_name: "hespa-cli".to_owned(),
            client_version: env!("CARGO_PKG_VERSION").to_owned(),
            features: vec![
                hespa_proto::FEATURE_UPDATE_STATUS.to_owned(),
                hespa_proto::FEATURE_INTERACTIVE_PROMPTS.to_owned(),
            ],
        },
    )
    .await?;

    match recv_any_frame(&mut ws).await? {
        ServerFrame::HelloAck { features, .. } => {
            ws.tagged = features
                .iter()
                .any(|f| f == hespa_proto::FEATURE_REQUEST_IDS);
            Ok(ws)
        }
        ServerFrame::Error { code, message } => bail!("handshake rejected ({code}): {message}"),
        other => bail!("unexpected handshake frame: {other:?}"),
    }
}

/// Sends a [`ClientFrame`]. Against a daemon with request ids it goes out as a tagged
/// request whose answer [`recv_frame`] / [`recv_matching`] recognise.
pub async fn send_frame(ws: &mut WsStream, frame: &ClientFrame) -> Result<()> {
    if !ws.tagged || matches!(frame, ClientFrame::Hello { .. }) {
        return ws.send_raw(frame).await;
    }
    ws.next_id += 1;
    let request_id = format!("cli-{}", ws.next_id);
    ws.pending = Some(request_id.clone());
    ws.send_raw(&ClientFrame::Request {
        request_id,
        frame: Box::new(frame.clone()),
    })
    .await
}

/// Receives the next [`ServerFrame`], skipping unsolicited `update_status` pushes.
///
/// While a request is pending this is its answer; broadcasts that arrive meanwhile are
/// kept and returned once the request finished. A request answered only by broadcasts
/// continues with those broadcasts, oldest first: use [`recv_matching`] to pick the
/// confirmation of a change, [`recv_ack`] when none is needed.
pub async fn recv_frame(ws: &mut WsStream) -> Result<ServerFrame> {
    loop {
        match recv_any_frame(ws).await? {
            ServerFrame::UpdateStatus { .. } => {}
            frame => return Ok(frame),
        }
    }
}

/// Receives the next [`ServerFrame`], including status pushes (see [`recv_frame`]).
pub async fn recv_any_frame(ws: &mut WsStream) -> Result<ServerFrame> {
    loop {
        if ws.pending.is_none()
            && let Some(frame) = ws.backlog.pop_front()
        {
            return Ok(frame);
        }
        match ws.read_incoming().await? {
            Incoming::Answer(frame) => return Ok(frame),
            Incoming::Done => {}
            Incoming::Frame(frame) if ws.pending.is_some() => ws.keep(frame),
            Incoming::Frame(frame) => return Ok(frame),
        }
    }
}

/// Receives the answer to the request just sent: its direct reply (including an
/// `error`), or, for a change the daemon confirms by broadcast, the first broadcast of the
/// request that `pick` accepts. Other frames are kept for later [`recv_frame`] calls.
pub async fn recv_matching(
    ws: &mut WsStream,
    pick: impl Fn(&ServerFrame) -> bool,
) -> Result<ServerFrame> {
    if !ws.tagged {
        // Older daemons: the first matching frame or error wins.
        loop {
            let frame = recv_frame(ws).await?;
            if pick(&frame) || matches!(frame, ServerFrame::Error { .. }) {
                return Ok(frame);
            }
        }
    }
    loop {
        if ws.pending.is_none() {
            if let Some(pos) = ws.backlog.iter().position(&pick)
                && let Some(frame) = ws.backlog.remove(pos)
            {
                return Ok(frame);
            }
            bail!("the daemon finished the request without confirming it");
        }
        match ws.read_incoming().await? {
            Incoming::Answer(frame) => return Ok(frame),
            Incoming::Done => {}
            Incoming::Frame(ServerFrame::UpdateStatus { .. }) => {}
            Incoming::Frame(frame) => ws.keep(frame),
        }
    }
}

/// Waits until the daemon finished the request just sent; an `error` answer fails.
/// (Older daemons get a `ping` as barrier: an error arrives before its `pong`.)
pub async fn recv_ack(ws: &mut WsStream) -> Result<()> {
    if !ws.tagged {
        ws.send_raw(&ClientFrame::Ping).await?;
        loop {
            match recv_frame(ws).await? {
                ServerFrame::Pong => return Ok(()),
                ServerFrame::Error { message, .. } => bail!("{message}"),
                _ => {}
            }
        }
    }
    let mut error = None;
    while ws.pending.is_some() {
        match ws.read_incoming().await? {
            Incoming::Answer(ServerFrame::Error { message, .. }) => error = Some(message),
            Incoming::Answer(_) | Incoming::Done => {}
            Incoming::Frame(ServerFrame::UpdateStatus { .. }) => {}
            Incoming::Frame(frame) => ws.keep(frame),
        }
    }
    match error {
        Some(message) => bail!("{message}"),
        None => Ok(()),
    }
}

/// Waits until the daemon finished the request just sent and returns everything that
/// arrived meanwhile in order (its answers and the broadcasts it caused).
/// (Older daemons get a `ping` as barrier.)
pub async fn recv_until_done(ws: &mut WsStream) -> Result<Vec<ServerFrame>> {
    let mut frames = Vec::new();
    if !ws.tagged {
        ws.send_raw(&ClientFrame::Ping).await?;
        loop {
            match recv_frame(ws).await? {
                ServerFrame::Pong => return Ok(frames),
                frame => frames.push(frame),
            }
        }
    }
    while ws.pending.is_some() {
        match ws.read_incoming().await? {
            Incoming::Answer(frame) => frames.push(frame),
            Incoming::Done => {}
            Incoming::Frame(ServerFrame::UpdateStatus { .. }) => {}
            Incoming::Frame(frame) => frames.push(frame),
        }
    }
    Ok(frames)
}

/// Looks up a configured bot by exact name through the daemon.
pub async fn find_bot_by_name(ws: &mut WsStream, bot_name: &str) -> Result<Bot> {
    send_frame(ws, &ClientFrame::ListBots).await?;
    let bots = match recv_frame(ws).await? {
        ServerFrame::Bots { bots } => bots,
        ServerFrame::Error { message, .. } => bail!("{message}"),
        other => bail!("unexpected reply: {other:?}"),
    };
    bots.into_iter()
        .find(|b| b.name == bot_name)
        .with_context(|| format!("bot `{bot_name}` not found"))
}

/// Looks up a configured bot by exact name or UUID string through the daemon.
pub async fn find_bot_by_name_or_id(ws: &mut WsStream, name_or_id: &str) -> Result<Bot> {
    send_frame(ws, &ClientFrame::ListBots).await?;
    let bots = match recv_frame(ws).await? {
        ServerFrame::Bots { bots } => bots,
        ServerFrame::Error { message, .. } => bail!("{message}"),
        other => bail!("unexpected reply: {other:?}"),
    };
    let parsed_id = uuid::Uuid::parse_str(name_or_id).ok();
    bots.into_iter()
        .find(|b| b.name == name_or_id || parsed_id.is_some_and(|id| b.id == id))
        .with_context(|| format!("bot `{name_or_id}` not found"))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use futures_util::{SinkExt, StreamExt};
    use hespa_proto::{ClientFrame, ServerFrame};
    use tokio_tungstenite::tungstenite::Message;
    use uuid::Uuid;

    use super::*;

    /// A daemon with request ids that pushes other clients' changes around every answer:
    /// the CLI must pick its own answer (or confirmation) and keep the rest in order.
    #[tokio::test]
    async fn tagged_requests_find_their_answer_among_interleaved_broadcasts() {
        set_cli_data_dir(std::env::temp_dir().join("hespa-cli-client-no-token"));
        let job = Uuid::new_v4();
        let other_task = Uuid::new_v4();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/ws", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            let push = ServerFrame::KanbanTaskDeleted {
                task_id: other_task,
            };
            while let Some(Ok(Message::Text(text))) = ws.next().await {
                let frame: ClientFrame = serde_json::from_str(text.as_str()).unwrap();
                let (id, inner) = match frame {
                    ClientFrame::Hello { .. } => {
                        let ack = serde_json::json!({
                            "type": "hello_ack",
                            "protocol_version": hespa_proto::PROTOCOL_VERSION,
                            "min_protocol_version": 1,
                            "daemon_version": "test",
                            "claude_version": null,
                            "host_name": "test",
                            "features": [hespa_proto::FEATURE_REQUEST_IDS],
                        });
                        ws.send(Message::Text(ack.to_string().into()))
                            .await
                            .unwrap();
                        continue;
                    }
                    ClientFrame::Request { request_id, frame } => (request_id, *frame),
                    other => panic!("untagged frame {other:?}"),
                };
                let reply = |frame: ServerFrame| ServerFrame::Reply {
                    request_id: id.clone(),
                    frame: Box::new(frame),
                };
                let frames = match inner {
                    ClientFrame::ListHosts => vec![
                        push.clone(),
                        reply(ServerFrame::Hosts { hosts: Vec::new() }),
                        push.clone(),
                    ],
                    // Confirmed by broadcast only.
                    ClientFrame::DeleteJob { job_id } => vec![
                        push.clone(),
                        ServerFrame::JobDeleted { job_id },
                        push.clone(),
                    ],
                    ClientFrame::DeleteKanbanTask { .. } => vec![
                        push.clone(),
                        reply(ServerFrame::Error {
                            code: "request_failed".to_owned(),
                            message: "no such task".to_owned(),
                        }),
                    ],
                    other => panic!("unexpected {other:?}"),
                };
                for frame in frames.into_iter().chain([ServerFrame::RequestDone {
                    request_id: id.clone(),
                }]) {
                    let text = serde_json::to_string(&frame).unwrap();
                    ws.send(Message::Text(text.into())).await.unwrap();
                }
            }
        });
        let mut ws = connect_and_hello(&url).await.unwrap();
        assert!(ws.tagged);

        // A query: its reply, not the push before it.
        send_frame(&mut ws, &ClientFrame::ListHosts).await.unwrap();
        assert!(matches!(
            recv_frame(&mut ws).await.unwrap(),
            ServerFrame::Hosts { .. }
        ));
        // A change confirmed by broadcast.
        send_frame(&mut ws, &ClientFrame::DeleteJob { job_id: job })
            .await
            .unwrap();
        let confirmed = recv_matching(&mut ws, |f| matches!(f, ServerFrame::JobDeleted { .. }))
            .await
            .unwrap();
        assert!(matches!(confirmed, ServerFrame::JobDeleted { job_id } if job_id == job));
        // A failure is the answer even though a push came first.
        send_frame(
            &mut ws,
            &ClientFrame::DeleteKanbanTask {
                task_id: Uuid::new_v4(),
            },
        )
        .await
        .unwrap();
        let err = recv_ack(&mut ws).await.unwrap_err();
        assert!(err.to_string().contains("no such task"));
        // The pushes are not lost: they follow, in order.
        let mut pushes = 0;
        while let Some(frame) = ws.backlog.pop_front() {
            assert!(
                matches!(frame, ServerFrame::KanbanTaskDeleted { task_id } if task_id == other_task)
            );
            pushes += 1;
        }
        assert_eq!(pushes, 5);
    }
}
