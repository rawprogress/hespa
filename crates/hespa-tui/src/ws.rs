//! Resilient auto-reconnecting WebSocket client supervisor with exponential backoff,
//! 15-second heartbeats, and full bootstrap sync on every (re)connect.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use hespa_proto::ws_close::{CLOSE_WAIT, close_handshake};
use hespa_proto::{ClientFrame, PROTOCOL_VERSION, ServerFrame};
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;

/// Exponential backoff ladder for WebSocket reconnects (ms).
pub const RECONNECT_BACKOFF_MS: &[u64] = &[500, 1_000, 2_000, 5_000, 10_000];

/// Heartbeat ping interval while connected.
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);

/// Returns the reconnect delay in milliseconds for a zero-indexed retry attempt.
pub fn reconnect_delay_ms(attempt: u32) -> u64 {
    let idx = (attempt as usize).min(RECONNECT_BACKOFF_MS.len().saturating_sub(1));
    RECONNECT_BACKOFF_MS[idx]
}

#[derive(Debug)]
pub(crate) enum WsEvent {
    Connected,
    Reconnecting { attempt: u32, delay_ms: u64 },
    Frame(Box<ServerFrame>),
}

/// Spawns a resilient WebSocket reconnect supervisor with exponential backoff,
/// 15s `ClientFrame::Ping` heartbeats, and full state refresh on every (re)connect.
///
/// On shutdown it sends the frames still queued and closes with a handshake; await the returned
/// handle (bounded) before the process exits so the last frames reach the daemon.
pub(crate) fn spawn_ws_supervisor(
    ws_url: String,
    mut out_rx: mpsc::Receiver<ClientFrame>,
    ev_tx: mpsc::Sender<WsEvent>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut attempt: u32 = 0;

        loop {
            if *shutdown_rx.borrow() {
                break;
            }

            let connect_res = tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                    continue;
                }
                res = async {
                    let mut req = ws_url.as_str().into_client_request()?;
                    if let Ok(token) = std::env::var("HESPA_AUTH_TOKEN") {
                        let trimmed = token.trim();
                        if !trimmed.is_empty()
                            && let Ok(val) = HeaderValue::from_str(&format!("Bearer {trimmed}"))
                        {
                            req.headers_mut().insert("authorization", val);
                        }
                    }
                    tokio_tungstenite::connect_async(req).await
                } => res,
            };

            if let Ok((ws, _)) = connect_res {
                attempt = 0;
                let (mut ws_tx, mut ws_rx) = ws.split();

                let bootstrap_frames = [
                    ClientFrame::Hello {
                        protocol_version: PROTOCOL_VERSION,
                        client_name: "hespa-tui".to_owned(),
                        client_version: env!("CARGO_PKG_VERSION").to_owned(),
                        features: vec![
                            hespa_proto::FEATURE_UPDATE_STATUS.to_owned(),
                            hespa_proto::FEATURE_INTERACTIVE_PROMPTS.to_owned(),
                            hespa_proto::FEATURE_NEEDS_YOU.to_owned(),
                            hespa_proto::FEATURE_CHANNEL_STATUS.to_owned(),
                            hespa_proto::FEATURE_HUB.to_owned(),
                        ],
                    },
                    ClientFrame::ListBots,
                    ClientFrame::ListNeedsYou {
                        include_remote: false,
                    },
                    ClientFrame::ListPostfach { unread_only: false },
                    ClientFrame::ListProposals,
                    ClientFrame::ListJobs { bot_id: None },
                    ClientFrame::ListHosts,
                    ClientFrame::ListRemoteBots,
                    ClientFrame::ListKnowledge,
                    ClientFrame::ListMemory {
                        bot_id: None,
                        include_invalidated: false,
                        limit: 50,
                    },
                    ClientFrame::ListRooms,
                    ClientFrame::ListLibrary,
                    ClientFrame::ListKanban { board: None },
                    ClientFrame::ListHooks,
                    ClientFrame::GetQuotaStats,
                    ClientFrame::ListBotSandboxes,
                    ClientFrame::ListPairingCodes,
                    ClientFrame::ListLibraryMeta,
                    ClientFrame::ListKanbanContracts,
                    ClientFrame::ListKanbanPlans,
                    ClientFrame::GetAutoConfirm,
                ];

                let mut bootstrap_ok = true;
                for frame in bootstrap_frames {
                    if let Ok(json) = serde_json::to_string(&frame)
                        && ws_tx.send(Message::Text(json.into())).await.is_err()
                    {
                        bootstrap_ok = false;
                        break;
                    }
                }

                if !bootstrap_ok {
                    let delay_ms = reconnect_delay_ms(attempt);
                    attempt = attempt.saturating_add(1);
                    let _ = ev_tx
                        .send(WsEvent::Reconnecting { attempt, delay_ms })
                        .await;
                    if sleep_or_shutdown(Duration::from_millis(delay_ms), &mut shutdown_rx).await {
                        break;
                    }
                    continue;
                }

                if ev_tx.send(WsEvent::Connected).await.is_err() {
                    break;
                }

                let mut ping_ticker = tokio::time::interval(HEARTBEAT_INTERVAL);
                ping_ticker.tick().await;

                loop {
                    tokio::select! {
                        _ = shutdown_rx.changed() => {
                            if *shutdown_rx.borrow() {
                                while let Ok(frame) = out_rx.try_recv() {
                                    if let Ok(json) = serde_json::to_string(&frame) {
                                        let _ = ws_tx.send(Message::Text(json.into())).await;
                                    }
                                }
                                close_handshake(&mut ws_tx, &mut ws_rx, Message::Close(None), CLOSE_WAIT).await;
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
                                    close_handshake(&mut ws_tx, &mut ws_rx, Message::Close(None), CLOSE_WAIT).await;
                                    return;
                                }
                            }
                        }
                        maybe_in = ws_rx.next() => {
                            match maybe_in {
                                Some(Ok(Message::Text(txt))) => {
                                    if let Ok(frame) = serde_json::from_str::<ServerFrame>(txt.as_str())
                                        && ev_tx.send(WsEvent::Frame(Box::new(frame))).await.is_err()
                                    {
                                        return;
                                    }
                                }
                                Some(Ok(Message::Ping(payload))) => {
                                    if ws_tx.send(Message::Pong(payload)).await.is_err() {
                                        break;
                                    }
                                }
                                Some(Ok(Message::Pong(_) | Message::Binary(_) | Message::Frame(_))) => {}
                                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => {
                                    break;
                                }
                            }
                        }
                    }
                }
            }

            let delay_ms = reconnect_delay_ms(attempt);
            attempt = attempt.saturating_add(1);
            if ev_tx
                .send(WsEvent::Reconnecting { attempt, delay_ms })
                .await
                .is_err()
            {
                break;
            }
            if sleep_or_shutdown(Duration::from_millis(delay_ms), &mut shutdown_rx).await {
                break;
            }
        }
    })
}

async fn sleep_or_shutdown(duration: Duration, shutdown_rx: &mut watch::Receiver<bool>) -> bool {
    tokio::select! {
        _ = tokio::time::sleep(duration) => false,
        _ = shutdown_rx.changed() => *shutdown_rx.borrow(),
    }
}

#[cfg(test)]
#[path = "ws_tests.rs"]
mod tests;
