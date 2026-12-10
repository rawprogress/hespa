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

/// Connected WebSocket stream to a Hespa daemon.
pub type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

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

    let (mut ws, _) = tokio_tungstenite::connect_async(req)
        .await
        .with_context(|| {
            format!(
                "could not connect to Hespa daemon at {url} (run `hespa daemon start` or `hespa`)"
            )
        })?;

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
        ServerFrame::HelloAck { .. } => Ok(ws),
        ServerFrame::Error { code, message } => bail!("handshake rejected ({code}): {message}"),
        other => bail!("unexpected handshake frame: {other:?}"),
    }
}

/// Serializes and sends a single [`ClientFrame`] over the WebSocket.
pub async fn send_frame(ws: &mut WsStream, frame: &ClientFrame) -> Result<()> {
    let text = serde_json::to_string(frame)?;
    ws.send(Message::Text(text.into())).await?;
    Ok(())
}

/// Receives and deserializes the next [`ServerFrame`] from the WebSocket,
/// skipping unsolicited `update_status` pushes (see [`recv_any_frame`]).
pub async fn recv_frame(ws: &mut WsStream) -> Result<ServerFrame> {
    loop {
        match recv_any_frame(ws).await? {
            ServerFrame::UpdateStatus { .. } => {}
            frame => return Ok(frame),
        }
    }
}

/// Receives and deserializes the next [`ServerFrame`], including status pushes.
pub async fn recv_any_frame(ws: &mut WsStream) -> Result<ServerFrame> {
    while let Some(msg) = ws.next().await {
        match msg? {
            Message::Text(txt) => return Ok(serde_json::from_str(txt.as_str())?),
            Message::Close(_) => bail!("daemon closed WebSocket connection"),
            _ => {}
        }
    }
    bail!("WebSocket stream ended unexpectedly")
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
