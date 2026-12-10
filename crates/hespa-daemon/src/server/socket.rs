use super::*;

pub(super) async fn ws_handler(
    MaybePeerAddr(peer): MaybePeerAddr,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
    State(manager): State<Arc<SessionManager>>,
    ws: Result<WebSocketUpgrade, axum::extract::ws::rejection::WebSocketUpgradeRejection>,
) -> Response {
    // Peer tokens (`hpt1.…`) are checked first: they always get a restricted connection,
    // even on loopback.
    if let Some(secret) =
        bearer_token(&headers).filter(|t| crate::hub::peer_tokens::is_peer_token(t))
    {
        if let Err(msg) = validate_origin_header(&headers, false) {
            return (StatusCode::FORBIDDEN, Json(json!({ "error": msg }))).into_response();
        }
        let Some(grant) = manager.hub().tokens.validate(secret, chrono::Utc::now()) else {
            return (
                StatusCode::UNAUTHORIZED,
                Json(json!({ "error": "unknown or revoked peer token" })),
            )
                .into_response();
        };
        return match ws {
            Ok(ws) => {
                ws.on_upgrade(move |socket| handle_socket(socket, manager, None, Some(grant)))
            }
            Err(rej) => rej.into_response(),
        };
    }
    let web_session =
        match check_daemon_http_security(&manager, peer, &headers, raw_query.as_deref()) {
            Ok(id) => id,
            Err((status, msg)) => {
                return (status, Json(json!({ "error": msg }))).into_response();
            }
        };
    match ws {
        Ok(ws) => ws.on_upgrade(move |socket| handle_socket(socket, manager, web_session, None)),
        Err(rej) => rej.into_response(),
    }
}

/// Resolves once the Web PWA session `id` is revoked (never for token-authenticated or
/// loopback connections).
pub(super) async fn wait_for_revocation(
    revocations: Option<&mut tokio::sync::broadcast::Receiver<String>>,
    id: Option<&str>,
) {
    let (Some(rx), Some(id)) = (revocations, id) else {
        return std::future::pending().await;
    };
    loop {
        match rx.recv().await {
            Ok(revoked) if revoked == id => return,
            Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
            Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                return std::future::pending().await;
            }
        }
    }
}

/// Resolves once the peer token of a peer connection is revoked (never otherwise).
pub(super) async fn wait_for_peer_revocation(manager: &SessionManager, peer: Option<&PeerGrant>) {
    let Some(grant) = peer else {
        return std::future::pending().await;
    };
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        if !manager.hub().tokens.is_active(&grant.token_id) {
            return;
        }
    }
}

pub(super) async fn handle_socket(
    socket: WebSocket,
    manager: Arc<SessionManager>,
    web_session: Option<String>,
    peer: Option<PeerGrant>,
) {
    let mut revocations = web_session
        .as_ref()
        .map(|_| manager.remote().subscribe_revocations());
    if let Some(id) = web_session.as_deref()
        && !manager.remote().session_active(id)
    {
        return;
    }
    let (mut ws_tx, mut ws_rx) = socket.split();
    let (out_tx, mut out_rx) = mpsc::channel::<ServerFrame>(CLIENT_QUEUE_CAPACITY);
    let subscriptions: Subscriptions = Arc::new(RwLock::new(HashMap::new()));
    let remote_proxies: RemoteProxies = Arc::new(RwLock::new(HashMap::new()));

    // Set once the client's `hello` advertises `FEATURE_INTERACTIVE_PROMPTS`.
    let wants_prompts = Arc::new(AtomicBool::new(false));
    let writer_wants_prompts = Arc::clone(&wants_prompts);

    // Writer task: serializes queued ServerFrames onto the WebSocket.
    let writer = tokio::spawn(async move {
        while let Some(frame) = out_rx.recv().await {
            let Some(frame) =
                gate_client_frame(frame, writer_wants_prompts.load(Ordering::Relaxed))
            else {
                continue;
            };
            match serde_json::to_string(&frame) {
                Ok(text) => {
                    if ws_tx.send(Message::Text(text.into())).await.is_err() {
                        break;
                    }
                }
                Err(err) => {
                    warn!(error = %err, "failed to serialize server frame");
                }
            }
        }
        ws_tx
    });

    let mut forwarder: Option<JoinHandle<()>> = None;
    let mut greeted = false;
    // Whether the client ended the connection (close frame, EOF, read error); otherwise the
    // daemon did (handshake rejected, token revoked) and closes with a handshake below.
    let mut client_closed = false;
    let mut bridge_channel: Option<hespa_proto::ChannelKind> = None;
    // Set once the client's `hello` advertises `FEATURE_PAGED_HISTORY`.
    let mut paged_history = false;

    loop {
        let next = tokio::select! {
            next = ws_rx.next() => next,
            () = wait_for_revocation(revocations.as_mut(), web_session.as_deref()) => {
                info!("closing WebSocket of a revoked Web PWA session");
                break;
            }
            () = wait_for_peer_revocation(&manager, peer.as_ref()) => {
                info!("closing the WebSocket of a revoked peer token");
                break;
            }
        };
        let Some(msg_res) = next else {
            client_closed = true;
            break;
        };
        let msg = match msg_res {
            Ok(m) => m,
            Err(err) => {
                debug!(error = %err, "websocket read ended");
                client_closed = true;
                break;
            }
        };
        match msg {
            Message::Text(raw) => {
                let frame: ClientFrame = match serde_json::from_str(raw.as_str()) {
                    Ok(f) => f,
                    Err(err) => {
                        let _ = out_tx
                            .send(ServerFrame::Error {
                                code: "invalid_frame".to_owned(),
                                message: err.to_string(),
                            })
                            .await;
                        continue;
                    }
                };

                if !greeted {
                    match frame {
                        ClientFrame::Hello {
                            protocol_version,
                            client_name,
                            client_version,
                            features,
                        } => {
                            if protocol_version < MIN_PROTOCOL_VERSION {
                                let _ = out_tx
                                    .send(ServerFrame::Error {
                                        code: "protocol_too_old".to_owned(),
                                        message: format!(
                                            "Client protocol v{protocol_version} < minimum v{MIN_PROTOCOL_VERSION}"
                                        ),
                                    })
                                    .await;
                                break;
                            }
                            debug!(%client_name, %client_version, protocol_version, "client connected");
                            greeted = true;
                            let engines = manager.engines().await;
                            let active_goals = manager.list_active_goals().unwrap_or_default();
                            let active_loops = manager.list_active_loops().unwrap_or_default();
                            let kanban_open_count = manager.count_open_kanban_tasks().unwrap_or(0);
                            let hooks_count = manager.count_hooks().unwrap_or(0);
                            let _ = out_tx
                                .send(ServerFrame::HelloAck {
                                    protocol_version: PROTOCOL_VERSION,
                                    min_protocol_version: MIN_PROTOCOL_VERSION,
                                    daemon_version: env!("CARGO_PKG_VERSION").to_owned(),
                                    claude_version: manager.claude_version().map(str::to_owned),
                                    host_name: manager.host_name().to_owned(),
                                    engines,
                                    active_goals,
                                    active_loops,
                                    kanban_open_count,
                                    hooks_count,
                                    config_issues: crate::config_validate::current_issues(),
                                })
                                .await;
                            // Older clients (and peers) break on unknown pushes: only
                            // send update status to connections that advertise it.
                            let wants_update_status =
                                features.iter().any(|f| f == FEATURE_UPDATE_STATUS);
                            wants_prompts.store(
                                features.iter().any(|f| f == FEATURE_INTERACTIVE_PROMPTS),
                                Ordering::Relaxed,
                            );
                            paged_history = features.iter().any(|f| f == FEATURE_PAGED_HISTORY);
                            if wants_update_status {
                                let _ = out_tx
                                    .send(ServerFrame::UpdateStatus {
                                        status: manager.update_status(),
                                    })
                                    .await;
                            }
                            let wants_needs_you = features.iter().any(|f| f == FEATURE_NEEDS_YOU);
                            let wants_channel_delivery =
                                features.iter().any(|f| f == FEATURE_CHANNEL_DELIVERY);
                            let wants_channel_status =
                                features.iter().any(|f| f == FEATURE_CHANNEL_STATUS);
                            // Peers (hub tokens) never act as channel bridges.
                            bridge_channel = if peer.is_none() {
                                crate::channel_status::channel_for_client(&client_name)
                            } else {
                                None
                            };
                            if let Some(channel) = bridge_channel {
                                manager.channel_bridge_connection(channel, true);
                            }
                            let wants_identity_links = peer.is_none()
                                && features.iter().any(|f| f == FEATURE_IDENTITY_LINKS);
                            if wants_identity_links {
                                match manager.list_identity_links() {
                                    Ok(groups) => {
                                        let _ = out_tx
                                            .send(ServerFrame::IdentityLinks { groups })
                                            .await;
                                    }
                                    Err(err) => {
                                        warn!(error = %err, "failed listing identity links")
                                    }
                                }
                            }

                            // Start broadcast forwarding only after HelloAck is queued so
                            // no live notification can ever race ahead of the handshake.
                            forwarder = Some(spawn_broadcast_forwarder(
                                Arc::clone(&manager),
                                manager.subscribe(),
                                out_tx.clone(),
                                Arc::clone(&subscriptions),
                                ClientPushes {
                                    update_status: wants_update_status && peer.is_none(),
                                    needs_you: wants_needs_you && peer.is_none(),
                                    channel_delivery: wants_channel_delivery && peer.is_none(),
                                    channel_status: wants_channel_status && peer.is_none(),
                                    identity_links: wants_identity_links,
                                    hub: features.iter().any(|f| f == FEATURE_HUB)
                                        && peer.is_none(),
                                    peer: peer.is_some(),
                                },
                            ));
                        }
                        _ => {
                            let _ = out_tx
                                .send(ServerFrame::Error {
                                    code: "handshake_required".to_owned(),
                                    message: "First frame must be `hello`".to_owned(),
                                })
                                .await;
                            break;
                        }
                    }
                    continue;
                }

                let frame = match peer.as_ref() {
                    Some(grant) => match gate_peer_frame(&manager, grant, frame) {
                        Ok(frame) => frame,
                        Err(GateError::Revoked) => {
                            info!(peer = %grant.name, "closing the WebSocket of a revoked peer token");
                            break;
                        }
                        Err(GateError::Denied(message)) => {
                            let _ = out_tx
                                .send(ServerFrame::Error {
                                    code: "forbidden".to_owned(),
                                    message,
                                })
                                .await;
                            continue;
                        }
                    },
                    None => frame,
                };
                dispatch_frame(
                    frame,
                    &manager,
                    &subscriptions,
                    &remote_proxies,
                    &out_tx,
                    peer.as_ref(),
                    paged_history,
                )
                .await;
            }
            Message::Close(_) => {
                client_closed = true;
                break;
            }
            _ => {}
        }
    }

    {
        let mut proxies = remote_proxies.write().await;
        for (_, proxy) in proxies.drain() {
            proxy.relay_task.abort();
        }
    }
    if let Some(handle) = forwarder {
        handle.abort();
    }
    if let Some(channel) = bridge_channel {
        manager.channel_bridge_connection(channel, false);
    }
    drop(out_tx);
    // The writer flushed every queued frame (such as a `protocol_too_old` error). Close with a
    // handshake so a client that still sends frames does not turn our close into a TCP reset
    // that discards those last frames before it read them.
    if let Ok(mut ws_tx) = writer.await
        && !client_closed
    {
        close_handshake(&mut ws_tx, &mut ws_rx, Message::Close(None), CLOSE_WAIT).await;
    }
}

pub(super) enum GateError {
    Revoked,
    Denied(String),
}

/// Enforces a peer token's scopes on one frame (see [`crate::hub::peer_requirement`]):
/// messages only reach Main sessions, carry no attachments, and Needs-You never fans
/// out to further peers.
pub(super) fn gate_peer_frame(
    manager: &SessionManager,
    grant: &PeerGrant,
    frame: ClientFrame,
) -> Result<ClientFrame, GateError> {
    if !manager.hub().tokens.is_active(&grant.token_id) {
        return Err(GateError::Revoked);
    }
    crate::hub::check_peer_frame(grant, &frame).map_err(GateError::Denied)?;
    match frame {
        ClientFrame::SendMessage {
            session_id,
            ref attachments,
            ..
        } => {
            if !attachments.is_empty() {
                return Err(GateError::Denied(
                    "peer tokens cannot send attachments".to_owned(),
                ));
            }
            match manager.get_session(session_id) {
                Ok(session) if session.kind == hespa_proto::SessionKind::Main => Ok(frame),
                _ => Err(GateError::Denied(
                    "peer tokens can only message a bot's Main session".to_owned(),
                )),
            }
        }
        ClientFrame::ListNeedsYou { .. } => Ok(ClientFrame::ListNeedsYou {
            include_remote: false,
        }),
        other => Ok(other),
    }
}

/// Drops event payloads a client did not opt into: `PermissionCancelled` only reaches
/// clients advertising [`FEATURE_INTERACTIVE_PROMPTS`] (older clients cannot decode it).
pub(super) fn gate_client_frame(frame: ServerFrame, wants_prompts: bool) -> Option<ServerFrame> {
    if wants_prompts {
        return Some(frame);
    }
    let is_gated = |ev: &hespa_proto::SessionEvent| {
        matches!(
            ev.payload,
            hespa_proto::EventPayload::PermissionCancelled { .. }
        )
    };
    match frame {
        ServerFrame::Event { ref event } | ServerFrame::RemoteEvent { ref event, .. }
            if is_gated(event) =>
        {
            None
        }
        ServerFrame::Replay {
            session_id,
            mut events,
            pending_permissions,
            window,
        } => {
            events.retain(|e| !is_gated(e));
            Some(ServerFrame::Replay {
                session_id,
                events,
                pending_permissions,
                window,
            })
        }
        ServerFrame::OlderEvents {
            session_id,
            before_seq,
            mut events,
            has_older,
        } => {
            events.retain(|e| !is_gated(e));
            Some(ServerFrame::OlderEvents {
                session_id,
                before_seq,
                events,
                has_older,
            })
        }
        ServerFrame::RemoteReplay {
            host_name,
            session_id,
            mut events,
            pending_permissions,
        } => {
            events.retain(|e| !is_gated(e));
            Some(ServerFrame::RemoteReplay {
                host_name,
                session_id,
                events,
                pending_permissions,
            })
        }
        other => Some(other),
    }
}

pub(super) fn bots_frame(manager: &SessionManager) -> Result<ServerFrame, String> {
    manager
        .list_bots()
        .map(|bots| ServerFrame::Bots { bots })
        .map_err(|e| e.to_string())
}

pub(super) fn sessions_frame(
    manager: &SessionManager,
    bot_id: Uuid,
) -> Result<ServerFrame, String> {
    manager
        .list_sessions(bot_id)
        .map(|sessions| ServerFrame::Sessions { bot_id, sessions })
        .map_err(|e| e.to_string())
}

/// After the broadcast receiver lagged, re-sends the bot/session state a client keeps
/// from `list_bots` / `list_sessions` (and the update status), so lost `BotUpdated` /
/// `SessionUpdated` / `UpdateStatus` notifications heal. These frames replace the
/// client's copy, so re-sending them is idempotent. Returns `false` once the client
/// is gone.
pub(super) async fn resend_client_state(
    manager: &SessionManager,
    out: &mpsc::Sender<ServerFrame>,
    pushes: ClientPushes,
) -> bool {
    let bots = match manager.list_bots() {
        Ok(bots) => bots,
        Err(err) => {
            warn!(error = %err, "failed listing bots for lag resync");
            return true;
        }
    };
    let mut frames = Vec::with_capacity(bots.len() + 2);
    let bot_ids: Vec<Uuid> = bots.iter().map(|b| b.id).collect();
    frames.push(ServerFrame::Bots { bots });
    for bot_id in bot_ids {
        match sessions_frame(manager, bot_id) {
            Ok(frame) => frames.push(frame),
            Err(err) => warn!(%bot_id, error = %err, "failed listing sessions for lag resync"),
        }
    }
    if pushes.update_status {
        frames.push(ServerFrame::UpdateStatus {
            status: manager.update_status(),
        });
    }
    if pushes.needs_you {
        match manager.local_needs_you().await {
            Ok(snapshot) => frames.push(ServerFrame::NeedsYouUpdated { snapshot }),
            Err(err) => warn!(error = %err, "failed computing Needs-You for lag resync"),
        }
    }
    for frame in frames {
        if out.send(frame).await.is_err() {
            return false;
        }
    }
    true
}

/// After the broadcast receiver lagged, sends every persisted event of each subscribed
/// session that the client has not received yet, straight from the store. Returns
/// `false` once the client is gone.
pub(super) async fn resync_subscriptions(
    manager: &SessionManager,
    out: &mpsc::Sender<ServerFrame>,
    subs: &Subscriptions,
) -> bool {
    let cursors: Vec<(Uuid, i64)> = subs
        .read()
        .await
        .iter()
        .map(|(sid, seqs)| (*sid, seqs.base))
        .collect();
    for (session_id, base) in cursors {
        let events = match manager.replay(session_id, base).await {
            Ok((events, _)) => events,
            Err(err) => {
                warn!(%session_id, error = %err, "failed resyncing lagged subscription");
                continue;
            }
        };
        let Some(last_seq) = events.iter().map(|e| e.seq).max() else {
            continue;
        };
        let missing: Vec<_> = {
            let guard = subs.read().await;
            let Some(seqs) = guard.get(&session_id) else {
                continue;
            };
            events
                .into_iter()
                .filter(|e| !seqs.delivered(e.seq))
                .collect()
        };
        for event in missing {
            if out.send(ServerFrame::Event { event }).await.is_err() {
                return false;
            }
        }
        // The backlog still queued in the receiver repeats some of these: skip them.
        if let Some(seqs) = subs.write().await.get_mut(&session_id) {
            seqs.advance_base(last_seq);
        }
    }
    true
}
