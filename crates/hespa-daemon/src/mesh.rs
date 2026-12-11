//! Live Tailscale multi-host mesh federation client.
//!
//! Connects to registered peer Hespa daemons over WebSocket (`tokio-tungstenite`),
//! attaches `Authorization: Bearer <token>` only when a per-peer token is configured
//! via the host's `auth_token_env` (`hespa host auth`), completes the `Hello` handshake
//! with strict timeouts so offline hosts never hang, fetches remote bot rosters,
//! and delivers cross-host messages idempotently.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use hespa_proto::ws_close::{CLOSE_WAIT, close_handshake, drain_until_closed};
use hespa_proto::{
    ClientFrame, HostNode, InboxMode, PROTOCOL_VERSION, RemoteHostState, ServerFrame, Session,
    SessionKind,
};
use tokio::sync::mpsc;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::{HeaderValue, Request, header};
use tracing::{debug, warn};
use uuid::Uuid;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(3);

/// Resolves the Bearer auth token for the remote peer `host_name` from that peer's
/// `auth_token_env` (configured with `hespa host auth`).
///
/// The daemon's own `HESPA_AUTH_TOKEN` is deliberately never used as a fallback:
/// presenting our own credential to a peer would hand it full access to this daemon.
/// Without a per-peer token, no `Authorization` header is sent and a warning is
/// logged once per host.
pub fn resolve_peer_auth_token(host_name: &str, auth_token_env: Option<&str>) -> Option<String> {
    resolve_peer_auth_token_with(host_name, auth_token_env, |name| std::env::var(name).ok())
}

fn resolve_peer_auth_token_with(
    host_name: &str,
    auth_token_env: Option<&str>,
    lookup_env: impl Fn(&str) -> Option<String>,
) -> Option<String> {
    let env_name = auth_token_env.map(str::trim).filter(|s| !s.is_empty());
    let token = env_name
        .and_then(lookup_env)
        .map(|val| val.trim().to_owned())
        .filter(|val| !val.is_empty());
    if token.is_none() && first_missing_token_warning(host_name) {
        match env_name {
            Some(name) => warn!(
                host = %host_name,
                env = %name,
                "peer auth token env var is unset or empty; connecting without Authorization"
            ),
            None => warn!(
                host = %host_name,
                "no auth token configured for peer (`hespa host auth`); connecting without Authorization"
            ),
        }
    }
    token
}

/// Returns `true` the first time it is called for `host_name` in this process.
fn first_missing_token_warning(host_name: &str) -> bool {
    static WARNED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let warned = WARNED.get_or_init(|| Mutex::new(HashSet::new()));
    match warned.lock() {
        Ok(mut set) => set.insert(host_name.to_owned()),
        Err(_) => false,
    }
}

/// Builds a WebSocket handshake `Request` for `ws_url`, attaching
/// `Authorization: Bearer <token>` when an auth token is available.
pub fn build_ws_request(ws_url: &str, auth_token: Option<&str>) -> Result<Request<()>, String> {
    let mut request = ws_url
        .into_client_request()
        .map_err(|err| format!("invalid peer ws_url `{ws_url}`: {err}"))?;
    if let Some(token) = auth_token.map(str::trim).filter(|s| !s.is_empty()) {
        let header_val = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|err| format!("invalid Bearer token for peer `{ws_url}`: {err}"))?;
        request
            .headers_mut()
            .insert(header::AUTHORIZATION, header_val);
    }
    Ok(request)
}

/// Stateless client for live federation with peer Hespa daemons.
#[derive(Debug, Default, Clone)]
pub struct MeshClient;

impl MeshClient {
    pub const fn new() -> Self {
        Self
    }

    /// Queries a single peer host for its live bot roster.
    /// Offline or unreachable hosts return `connected: false` cleanly within `CONNECT_TIMEOUT`.
    pub async fn fetch_host_state(
        &self,
        host: &HostNode,
        auth_token: Option<&str>,
    ) -> RemoteHostState {
        match fetch_host_bots(&host.ws_url, auth_token).await {
            Ok(bots) => RemoteHostState {
                host: host.clone(),
                connected: true,
                bots,
                error: None,
            },
            Err(err) => RemoteHostState {
                host: host.clone(),
                connected: false,
                bots: Vec::new(),
                error: Some(err),
            },
        }
    }

    /// Queries all registered peer hosts concurrently, preserving input order.
    pub async fn fetch_all_hosts(
        &self,
        hosts: &[HostNode],
        auth_envs: &HashMap<Uuid, String>,
    ) -> Vec<RemoteHostState> {
        let futs = hosts.iter().map(|host| {
            let token =
                resolve_peer_auth_token(&host.name, auth_envs.get(&host.id).map(String::as_str));
            async move { self.fetch_host_state(host, token.as_deref()).await }
        });
        futures_util::future::join_all(futs).await
    }

    /// Sends a message to `bot_name`'s Main session on a remote peer daemon.
    pub async fn send_remote_message(
        &self,
        ws_url: &str,
        auth_token: Option<&str>,
        bot_name: &str,
        text: &str,
    ) -> Result<Uuid, String> {
        send_remote_message_with_auth(ws_url, auth_token, bot_name, text).await
    }

    /// Lists all sessions belonging to `bot_id` on a remote peer daemon.
    pub async fn list_remote_sessions(
        &self,
        ws_url: &str,
        auth_token: Option<&str>,
        bot_id: Uuid,
    ) -> Result<Vec<Session>, String> {
        list_remote_sessions_with_auth(ws_url, auth_token, bot_id).await
    }

    /// Opens a live bidirectional WebSocket proxy stream to a remote peer daemon,
    /// completes `Hello`, sends `Subscribe { session_id, after_seq, tail }`, and returns
    /// `(cmd_tx, evt_rx)` for live event streaming and control forwarding.
    pub async fn open_remote_stream(
        &self,
        host_name: &str,
        ws_url: &str,
        auth_token: Option<&str>,
        session_id: Uuid,
        after_seq: i64,
        tail: Option<u32>,
    ) -> Result<(mpsc::Sender<ClientFrame>, mpsc::Receiver<ServerFrame>), String> {
        open_remote_stream_with_auth(host_name, ws_url, auth_token, session_id, after_seq, tail)
            .await
    }

    /// Sends a single control/message frame to a remote peer daemon and awaits a Ping/Pong barrier.
    pub async fn send_remote_frame(
        &self,
        ws_url: &str,
        auth_token: Option<&str>,
        frame: ClientFrame,
    ) -> Result<(), String> {
        send_remote_frame_with_auth(ws_url, auth_token, frame).await
    }
}

type WsStream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn connect_and_hello(ws_url: &str, auth_token: Option<&str>) -> Result<WsStream, String> {
    let request = build_ws_request(ws_url, auth_token)?;
    let (mut ws, _) = timeout(CONNECT_TIMEOUT, tokio_tungstenite::connect_async(request))
        .await
        .map_err(|_| format!("timed out connecting to peer `{ws_url}`"))?
        .map_err(|err| format!("failed connecting to peer `{ws_url}`: {err}"))?;

    send_frame(
        &mut ws,
        &ClientFrame::Hello {
            protocol_version: PROTOCOL_VERSION,
            client_name: "hespa-mesh".to_owned(),
            client_version: env!("CARGO_PKG_VERSION").to_owned(),
            // A peer that pages its history answers `Subscribe::tail` with a window; an
            // older peer ignores both and replays everything.
            features: vec![
                hespa_proto::FEATURE_INTERACTIVE_PROMPTS.to_owned(),
                hespa_proto::FEATURE_PAGED_HISTORY.to_owned(),
            ],
        },
    )
    .await?;

    let ack = recv_matching(&mut ws, |frame| {
        matches!(
            frame,
            ServerFrame::HelloAck { .. } | ServerFrame::Error { .. }
        )
    })
    .await?;

    match ack {
        ServerFrame::HelloAck { .. } => Ok(ws),
        ServerFrame::Error { message, .. } => {
            Err(format!("peer `{ws_url}` rejected handshake: {message}"))
        }
        _ => Err(format!("unexpected handshake reply from `{ws_url}`")),
    }
}

async fn fetch_host_bots(
    ws_url: &str,
    auth_token: Option<&str>,
) -> Result<Vec<hespa_proto::Bot>, String> {
    let mut ws = connect_and_hello(ws_url, auth_token).await?;
    send_frame(&mut ws, &ClientFrame::ListBots).await?;

    let reply = recv_matching(&mut ws, |frame| {
        matches!(frame, ServerFrame::Bots { .. } | ServerFrame::Error { .. })
    })
    .await?;
    close(&mut ws).await;

    match reply {
        ServerFrame::Bots { bots } => Ok(bots),
        ServerFrame::Error { message, .. } => Err(format!("peer `{ws_url}` error: {message}")),
        _ => Err(format!("unexpected response to ListBots from `{ws_url}`")),
    }
}

/// Connects to a remote peer daemon, resolves `bot_name`'s Main session, sends
/// `ClientFrame::SendMessage` with an idempotent `delivery_id`, and returns once accepted.
pub async fn send_remote_message_with_auth(
    ws_url: &str,
    auth_token: Option<&str>,
    bot_name: &str,
    text: &str,
) -> Result<Uuid, String> {
    let mut ws = connect_and_hello(ws_url, auth_token).await?;

    // 1. Resolve bot by name.
    send_frame(&mut ws, &ClientFrame::ListBots).await?;
    let bots = match recv_matching(&mut ws, |frame| {
        matches!(frame, ServerFrame::Bots { .. } | ServerFrame::Error { .. })
    })
    .await?
    {
        ServerFrame::Bots { bots } => bots,
        ServerFrame::Error { message, .. } => {
            return Err(format!("peer `{ws_url}` failed ListBots: {message}"));
        }
        _ => return Err("unexpected reply while listing remote bots".to_owned()),
    };

    let target_bot = bots
        .iter()
        .find(|b| b.name == bot_name)
        .or_else(|| bots.iter().find(|b| b.name.eq_ignore_ascii_case(bot_name)))
        .ok_or_else(|| format!("remote bot `{bot_name}` not found on `{ws_url}`"))?;

    // 2. Resolve Main session for target bot.
    send_frame(
        &mut ws,
        &ClientFrame::ListSessions {
            bot_id: target_bot.id,
        },
    )
    .await?;
    let sessions = match recv_matching(&mut ws, |frame| {
        matches!(
            frame,
            ServerFrame::Sessions { .. } | ServerFrame::Error { .. }
        )
    })
    .await?
    {
        ServerFrame::Sessions { sessions, .. } => sessions,
        ServerFrame::Error { message, .. } => {
            return Err(format!("peer `{ws_url}` failed ListSessions: {message}"));
        }
        _ => return Err("unexpected reply while listing remote sessions".to_owned()),
    };

    let main_session = sessions
        .into_iter()
        .find(|s| s.kind == SessionKind::Main)
        .ok_or_else(|| format!("remote bot `{bot_name}` has no Main session"))?;

    // 3. Deliver message idempotently and confirm acceptance via Ping/Pong barrier.
    let delivery_id = Uuid::new_v4();
    send_frame(
        &mut ws,
        &ClientFrame::SendMessage {
            session_id: main_session.id,
            delivery_id,
            text: text.to_owned(),
            mode: InboxMode::Queue,
            attachments: Vec::new(),
            untrusted: false,
            origin: None,
        },
    )
    .await?;
    send_frame(&mut ws, &ClientFrame::Ping).await?;

    let confirm = recv_matching(&mut ws, |frame| {
        matches!(frame, ServerFrame::Pong | ServerFrame::Error { .. })
    })
    .await?;
    close(&mut ws).await;

    match confirm {
        ServerFrame::Pong => Ok(delivery_id),
        ServerFrame::Error { message, .. } => {
            Err(format!("remote daemon rejected SendMessage: {message}"))
        }
        _ => Err("unexpected confirmation frame from remote daemon".to_owned()),
    }
}

/// Lists sessions for `bot_id` on a remote peer daemon.
pub async fn list_remote_sessions_with_auth(
    ws_url: &str,
    auth_token: Option<&str>,
    bot_id: Uuid,
) -> Result<Vec<Session>, String> {
    let mut ws = connect_and_hello(ws_url, auth_token).await?;
    send_frame(&mut ws, &ClientFrame::ListSessions { bot_id }).await?;
    let reply = recv_matching(&mut ws, |frame| {
        matches!(
            frame,
            ServerFrame::Sessions { .. } | ServerFrame::Error { .. }
        )
    })
    .await?;
    close(&mut ws).await;

    match reply {
        ServerFrame::Sessions { sessions, .. } => Ok(sessions),
        ServerFrame::Error { message, .. } => {
            Err(format!("peer `{ws_url}` failed ListSessions: {message}"))
        }
        _ => Err(format!("unexpected reply to ListSessions from `{ws_url}`")),
    }
}

/// Fetches a peer daemon's local Needs-You queue (`list_needs_you` without remote hosts,
/// so meshes with cycles never recurse).
pub async fn fetch_needs_you_with_auth(
    ws_url: &str,
    auth_token: Option<&str>,
) -> Result<hespa_proto::NeedsYouSnapshot, String> {
    let mut ws = connect_and_hello(ws_url, auth_token).await?;
    send_frame(
        &mut ws,
        &ClientFrame::ListNeedsYou {
            include_remote: false,
        },
    )
    .await?;
    let reply = recv_matching(&mut ws, |frame| {
        matches!(
            frame,
            ServerFrame::NeedsYou { .. } | ServerFrame::Error { .. }
        )
    })
    .await?;
    close(&mut ws).await;
    match reply {
        ServerFrame::NeedsYou { snapshot } => Ok(snapshot),
        ServerFrame::Error { code, .. } if code == "invalid_frame" => {
            Err("peer does not support Needs-You yet (update Hespa there)".to_owned())
        }
        ServerFrame::Error { message, .. } => Err(format!("peer error: {message}")),
        _ => Err(format!("unexpected reply to ListNeedsYou from `{ws_url}`")),
    }
}

/// Sends one request frame and waits for its reply (or an `error` frame).
async fn request_reply(
    ws: &mut WsStream,
    frame: &ClientFrame,
    is_reply: fn(&ServerFrame) -> bool,
) -> Result<ServerFrame, String> {
    send_frame(ws, frame).await?;
    recv_matching(ws, |f| {
        is_reply(f) || matches!(f, ServerFrame::Error { .. })
    })
    .await
}

/// Submits an `@bot@host` message to a peer (`hub_submit`).
pub async fn hub_submit_with_auth(
    ws_url: &str,
    auth_token: Option<&str>,
    submission: hespa_proto::HubSubmission,
) -> Result<(), String> {
    let mut ws = connect_and_hello(ws_url, auth_token).await?;
    let reply = request_reply(&mut ws, &ClientFrame::HubSubmit { submission }, |f| {
        matches!(f, ServerFrame::HubSubmitted { .. })
    })
    .await;
    close(&mut ws).await;
    match reply? {
        ServerFrame::HubSubmitted { .. } => Ok(()),
        ServerFrame::Error { code, .. } if code == "invalid_frame" => {
            Err("the peer does not support the hub yet (update Hespa there)".to_owned())
        }
        ServerFrame::Error { message, .. } => Err(message),
        _ => Err("unexpected reply to hub_submit".to_owned()),
    }
}

/// Polls a peer for the state of earlier submissions (`hub_poll`).
pub async fn hub_poll_with_auth(
    ws_url: &str,
    auth_token: Option<&str>,
    correlation_ids: Vec<Uuid>,
) -> Result<Vec<hespa_proto::HubReply>, String> {
    let mut ws = connect_and_hello(ws_url, auth_token).await?;
    let reply = request_reply(&mut ws, &ClientFrame::HubPoll { correlation_ids }, |f| {
        matches!(f, ServerFrame::HubReplies { .. })
    })
    .await;
    close(&mut ws).await;
    match reply? {
        ServerFrame::HubReplies { replies } => Ok(replies),
        ServerFrame::Error { message, .. } => Err(message),
        _ => Err("unexpected reply to hub_poll".to_owned()),
    }
}

/// A peer's channel bridge claims (`list_bridge_claims`); empty for peers without hub
/// support.
pub async fn fetch_bridge_claims_with_auth(
    ws_url: &str,
    auth_token: Option<&str>,
) -> Result<Vec<hespa_proto::BridgeClaim>, String> {
    let mut ws = connect_and_hello(ws_url, auth_token).await?;
    let reply = request_reply(&mut ws, &ClientFrame::ListBridgeClaims, |f| {
        matches!(f, ServerFrame::BridgeClaims { .. })
    })
    .await;
    close(&mut ws).await;
    bridge_claims_from(reply?)
}

fn bridge_claims_from(frame: ServerFrame) -> Result<Vec<hespa_proto::BridgeClaim>, String> {
    match frame {
        ServerFrame::BridgeClaims { claims } => Ok(claims),
        ServerFrame::Error { code, .. } if code == "invalid_frame" => Ok(Vec::new()),
        ServerFrame::Error { message, .. } => Err(message),
        _ => Err("unexpected reply to list_bridge_claims".to_owned()),
    }
}

/// What the hub view needs from one peer.
#[derive(Debug, Clone, Default)]
pub struct HubPeerSnapshot {
    pub bots: Vec<String>,
    pub inbox: Vec<hespa_proto::PostfachItem>,
    pub claims: Vec<hespa_proto::BridgeClaim>,
}

/// Bots, unread Inbox items and bridge claims of a peer, over one connection.
pub async fn fetch_hub_peer_with_auth(
    ws_url: &str,
    auth_token: Option<&str>,
) -> Result<HubPeerSnapshot, String> {
    let mut ws = connect_and_hello(ws_url, auth_token).await?;
    let result = async {
        let bots = match request_reply(&mut ws, &ClientFrame::ListBots, |f| {
            matches!(f, ServerFrame::Bots { .. })
        })
        .await?
        {
            ServerFrame::Bots { bots } => bots.into_iter().map(|b| b.name).collect(),
            ServerFrame::Error { message, .. } => return Err(message),
            _ => return Err("unexpected reply to list_bots".to_owned()),
        };
        let inbox = match request_reply(
            &mut ws,
            &ClientFrame::ListPostfach { unread_only: true },
            |f| matches!(f, ServerFrame::Postfach { .. }),
        )
        .await?
        {
            ServerFrame::Postfach { items } => items,
            _ => Vec::new(),
        };
        let claims = bridge_claims_from(
            request_reply(&mut ws, &ClientFrame::ListBridgeClaims, |f| {
                matches!(f, ServerFrame::BridgeClaims { .. })
            })
            .await?,
        )
        .unwrap_or_default();
        Ok(HubPeerSnapshot {
            bots,
            inbox,
            claims,
        })
    }
    .await;
    close(&mut ws).await;
    result
}

/// Sends a single `ClientFrame` to a remote peer daemon and confirms acceptance via Ping/Pong.
pub async fn send_remote_frame_with_auth(
    ws_url: &str,
    auth_token: Option<&str>,
    frame: ClientFrame,
) -> Result<(), String> {
    let mut ws = connect_and_hello(ws_url, auth_token).await?;
    send_frame(&mut ws, &frame).await?;
    send_frame(&mut ws, &ClientFrame::Ping).await?;
    let confirm = recv_matching(&mut ws, |f| {
        matches!(f, ServerFrame::Pong | ServerFrame::Error { .. })
    })
    .await?;
    close(&mut ws).await;

    match confirm {
        ServerFrame::Pong => Ok(()),
        ServerFrame::Error { message, .. } => Err(format!("remote daemon error: {message}")),
        _ => Err("unexpected confirmation frame from remote daemon".to_owned()),
    }
}

/// Opens a live remote session subscription stream over WebSocket. With `tail`, a peer
/// that pages its history replays a window (`Replay::window`) and answers
/// `LoadOlderEvents` sent through the returned command channel.
pub async fn open_remote_stream_with_auth(
    host_name: &str,
    ws_url: &str,
    auth_token: Option<&str>,
    session_id: Uuid,
    after_seq: i64,
    tail: Option<u32>,
) -> Result<(mpsc::Sender<ClientFrame>, mpsc::Receiver<ServerFrame>), String> {
    let mut ws = connect_and_hello(ws_url, auth_token).await?;
    send_frame(
        &mut ws,
        &ClientFrame::Subscribe {
            session_id,
            after_seq,
            tail,
        },
    )
    .await?;

    let (mut ws_tx, mut ws_rx) = ws.split();
    let (cmd_tx, mut cmd_rx) = mpsc::channel::<ClientFrame>(64);
    let (evt_tx, evt_rx) = mpsc::channel::<ServerFrame>(256);

    let host_label = host_name.to_owned();
    tokio::spawn(async move {
        debug!(host = %host_label, %session_id, "opened live remote session stream");
        loop {
            tokio::select! {
                _ = evt_tx.closed() => {
                    close_handshake(&mut ws_tx, &mut ws_rx, Message::Close(None), CLOSE_WAIT).await;
                    break;
                }
                maybe_cmd = cmd_rx.recv() => {
                    let Some(frame) = maybe_cmd else {
                        close_handshake(&mut ws_tx, &mut ws_rx, Message::Close(None), CLOSE_WAIT).await;
                        break;
                    };
                    match serde_json::to_string(&frame) {
                        Ok(raw) => {
                            if let Err(err) = ws_tx.send(Message::Text(raw.into())).await {
                                warn!(host = %host_label, error = %err, "failed forwarding remote frame");
                                break;
                            }
                        }
                        Err(err) => {
                            warn!(host = %host_label, error = %err, "failed serializing remote frame");
                        }
                    }
                }
                maybe_msg = ws_rx.next() => {
                    match maybe_msg {
                        Some(Ok(Message::Text(txt))) => {
                            match serde_json::from_str::<ServerFrame>(txt.as_str()) {
                                Ok(frame) => {
                                    let should_relay = matches!(
                                        frame,
                                        ServerFrame::Replay { .. }
                                            | ServerFrame::OlderEvents { .. }
                                            | ServerFrame::Event { .. }
                                            | ServerFrame::Error { .. }
                                    );
                                    if should_relay && evt_tx.send(frame).await.is_err() {
                                        break;
                                    }
                                }
                                Err(err) => {
                                    warn!(host = %host_label, error = %err, "invalid ServerFrame from remote peer");
                                }
                            }
                        }
                        Some(Ok(Message::Close(_))) | None => break,
                        Some(Ok(_)) => {}
                        Some(Err(err)) => {
                            warn!(host = %host_label, error = %err, "remote session stream read error");
                            break;
                        }
                    }
                }
            }
        }
        debug!(host = %host_label, %session_id, "closed live remote session stream");
    });

    Ok((cmd_tx, evt_rx))
}

/// Closes a peer connection with a close handshake, so the peer reads every frame we sent
/// instead of losing it to a TCP reset (see [`hespa_proto::ws_close`]).
async fn close(ws: &mut WsStream) {
    if ws.close(None).await.is_ok() {
        drain_until_closed(ws, CLOSE_WAIT).await;
    }
}

async fn send_frame(ws: &mut WsStream, frame: &ClientFrame) -> Result<(), String> {
    let raw =
        serde_json::to_string(frame).map_err(|err| format!("serialize frame failed: {err}"))?;
    timeout(REQUEST_TIMEOUT, ws.send(Message::Text(raw.into())))
        .await
        .map_err(|_| "timed out sending frame to remote peer".to_owned())?
        .map_err(|err| format!("failed sending frame to remote peer: {err}"))
}

async fn recv_matching<F>(ws: &mut WsStream, predicate: F) -> Result<ServerFrame, String>
where
    F: Fn(&ServerFrame) -> bool,
{
    timeout(REQUEST_TIMEOUT, async {
        while let Some(msg_res) = ws.next().await {
            let msg = msg_res.map_err(|err| format!("peer websocket read failed: {err}"))?;
            match msg {
                Message::Text(txt) => {
                    let frame: ServerFrame = serde_json::from_str(txt.as_str())
                        .map_err(|err| format!("invalid ServerFrame from peer: {err}"))?;
                    if predicate(&frame) {
                        return Ok(frame);
                    }
                }
                Message::Close(_) => {
                    return Err("peer closed websocket before replying".to_owned());
                }
                _ => {}
            }
        }
        Err("peer websocket stream ended unexpectedly".to_owned())
    })
    .await
    .map_err(|_| "timed out waiting for response from remote peer".to_owned())?
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn build_ws_request_attaches_bearer_token_when_present() {
        let req = build_ws_request("ws://127.0.0.1:7420/ws", Some("secret-peer-tok")).unwrap();
        assert_eq!(
            req.headers()
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok()),
            Some("Bearer secret-peer-tok")
        );

        let no_auth = build_ws_request("ws://127.0.0.1:7420/ws", None).unwrap();
        assert!(no_auth.headers().get(header::AUTHORIZATION).is_none());
    }

    fn fake_env(name: &str) -> Option<String> {
        match name {
            "HESPA_AUTH_TOKEN" => Some("our-own-daemon-token".to_owned()),
            "PEER_EDGE_TOKEN" => Some("  edge-peer-token \n".to_owned()),
            "PEER_EMPTY_TOKEN" => Some("   ".to_owned()),
            _ => None,
        }
    }

    #[test]
    fn peer_token_comes_only_from_the_peer_specific_env_var() {
        assert_eq!(
            resolve_peer_auth_token_with("edge", Some("PEER_EDGE_TOKEN"), fake_env).as_deref(),
            Some("edge-peer-token")
        );
    }

    #[test]
    fn peer_token_never_falls_back_to_our_own_daemon_token() {
        // No per-peer env configured: must not present HESPA_AUTH_TOKEN to the peer.
        assert_eq!(resolve_peer_auth_token_with("a", None, fake_env), None);
        assert_eq!(
            resolve_peer_auth_token_with("b", Some("  "), fake_env),
            None
        );
        // Configured but unset/empty env: still no fallback.
        assert_eq!(
            resolve_peer_auth_token_with("c", Some("PEER_MISSING_TOKEN"), fake_env),
            None
        );
        assert_eq!(
            resolve_peer_auth_token_with("d", Some("PEER_EMPTY_TOKEN"), fake_env),
            None
        );
    }

    #[test]
    fn missing_token_warning_is_emitted_once_per_host() {
        assert!(first_missing_token_warning("warn-once-host"));
        assert!(!first_missing_token_warning("warn-once-host"));
        assert!(first_missing_token_warning("warn-once-other-host"));
    }
}
