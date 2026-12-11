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
/// loopback connections). When revocations were missed (the channel lagged), `is_active`
/// decides.
pub(super) async fn wait_for_revocation(
    revocations: Option<&mut tokio::sync::broadcast::Receiver<String>>,
    id: Option<&str>,
    is_active: impl Fn(&str) -> bool,
) {
    let (Some(rx), Some(id)) = (revocations, id) else {
        return std::future::pending().await;
    };
    loop {
        match rx.recv().await {
            Ok(revoked) if revoked == id => return,
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) if !is_active(id) => return,
            Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
            Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                return std::future::pending().await;
            }
        }
    }
}

/// How often a Web PWA connection re-checks that its session still exists (sessions can
/// also end without a revocation event, e.g. evicted by the session cap or expired).
const WEB_SESSION_RECHECK: std::time::Duration = std::time::Duration::from_secs(30);

/// How often a peer connection re-checks that its peer token is still active.
const PEER_TOKEN_RECHECK: std::time::Duration = std::time::Duration::from_secs(5);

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

    // Set once the client's `hello` advertises `FEATURE_INTERACTIVE_PROMPTS` /
    // `FEATURE_TURN_STARTED`.
    let wants_prompts = Arc::new(AtomicBool::new(false));
    let writer_wants_prompts = Arc::clone(&wants_prompts);
    let wants_turns = Arc::new(AtomicBool::new(false));
    let writer_wants_turns = Arc::clone(&wants_turns);

    // Writer task: serializes queued ServerFrames onto the WebSocket.
    let writer = tokio::spawn(async move {
        while let Some(frame) = out_rx.recv().await {
            let Some(frame) = gate_client_frame(
                frame,
                EventGates {
                    prompts: writer_wants_prompts.load(Ordering::Relaxed),
                    turns: writer_wants_turns.load(Ordering::Relaxed),
                },
            ) else {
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
    // Ordered `request_done` frames for the forwarder (set with it after the handshake).
    let mut barrier_tx: Option<mpsc::Sender<ServerFrame>> = None;
    let mut greeted = false;
    // Whether the client ended the connection (close frame, EOF, read error); otherwise the
    // daemon did (handshake rejected, token revoked) and closes with a handshake below.
    let mut client_closed = false;
    let mut bridge_channel: Option<hespa_proto::ChannelKind> = None;
    // Set once the client's `hello` advertises `FEATURE_PAGED_HISTORY`.
    let mut paged_history = false;

    // Checked on a timer kept outside the loop, so a busy connection is checked too.
    let mut access_recheck = tokio::time::interval(if peer.is_some() {
        PEER_TOKEN_RECHECK
    } else {
        WEB_SESSION_RECHECK
    });
    access_recheck.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        let next = tokio::select! {
            next = ws_rx.next() => next,
            () = wait_for_revocation(
                revocations.as_mut(),
                web_session.as_deref(),
                |id| manager.remote().session_active(id),
            ) => {
                info!("closing WebSocket of a revoked Web PWA session");
                break;
            }
            _ = access_recheck.tick(), if web_session.is_some() || peer.is_some() => {
                if web_session
                    .as_deref()
                    .is_some_and(|id| !manager.remote().session_active(id))
                {
                    info!("closing WebSocket of an ended Web PWA session");
                    break;
                }
                if peer
                    .as_ref()
                    .is_some_and(|grant| !manager.hub().tokens.is_active(&grant.token_id))
                {
                    info!("closing the WebSocket of a revoked peer token");
                    break;
                }
                continue;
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
                // A `request` carries an id its answers are tagged with.
                let (frame, request_id) = match frame {
                    ClientFrame::Request { request_id, frame } => (*frame, Some(request_id)),
                    frame => (frame, None),
                };
                let reply = ReplyTx::new(out_tx.clone(), request_id);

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
                                    features: vec![hespa_proto::FEATURE_REQUEST_IDS.to_owned()],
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
                            wants_turns.store(
                                features
                                    .iter()
                                    .any(|f| f == hespa_proto::FEATURE_TURN_STARTED),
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
                            let (tx, barriers) = mpsc::channel(CLIENT_QUEUE_CAPACITY);
                            barrier_tx = Some(tx);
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
                                barriers,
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
                        Ok(frame) => Some(frame),
                        Err(GateError::Revoked) => {
                            info!(peer = %grant.name, "closing the WebSocket of a revoked peer token");
                            break;
                        }
                        Err(GateError::Denied(message)) => {
                            let _ = reply
                                .send(ServerFrame::Error {
                                    code: "forbidden".to_owned(),
                                    message,
                                })
                                .await;
                            None
                        }
                    },
                    None => Some(frame),
                };
                match frame {
                    Some(ClientFrame::Request { .. }) => {
                        let _ = reply
                            .send(ServerFrame::Error {
                                code: "invalid_frame".to_owned(),
                                message: "requests do not nest".to_owned(),
                            })
                            .await;
                    }
                    Some(frame) => {
                        dispatch_frame(
                            frame,
                            &manager,
                            &subscriptions,
                            &remote_proxies,
                            &reply,
                            peer.as_ref(),
                            paged_history,
                        )
                        .await;
                    }
                    None => {}
                }
                if let Some(request_id) = reply.done_id() {
                    // Every request ends with `request_done`, through the forwarder so it
                    // follows the broadcasts the request caused.
                    let done = ServerFrame::RequestDone { request_id };
                    match &barrier_tx {
                        Some(tx) => {
                            let _ = tx.send(done).await;
                        }
                        None => {
                            let _ = out_tx.send(done).await;
                        }
                    }
                }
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

/// Which feature-gated event payloads a client opted into.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct EventGates {
    /// [`FEATURE_INTERACTIVE_PROMPTS`]: `PermissionCancelled`.
    pub prompts: bool,
    /// [`hespa_proto::FEATURE_TURN_STARTED`]: `TurnStarted`.
    pub turns: bool,
}

/// Drops event payloads a client did not opt into (older clients cannot decode them):
/// `PermissionCancelled` needs [`FEATURE_INTERACTIVE_PROMPTS`], `TurnStarted` needs
/// [`hespa_proto::FEATURE_TURN_STARTED`].
pub(super) fn gate_client_frame(frame: ServerFrame, gates: EventGates) -> Option<ServerFrame> {
    if gates.prompts && gates.turns {
        return Some(frame);
    }
    let is_gated = |ev: &hespa_proto::SessionEvent| match ev.payload {
        hespa_proto::EventPayload::PermissionCancelled { .. } => !gates.prompts,
        hespa_proto::EventPayload::TurnStarted { .. } => !gates.turns,
        _ => false,
    };
    let mut frame = frame;
    match &mut frame {
        ServerFrame::Event { event } | ServerFrame::RemoteEvent { event, .. }
            if is_gated(event) =>
        {
            return None;
        }
        ServerFrame::Replay { events, .. }
        | ServerFrame::OlderEvents { events, .. }
        | ServerFrame::NewerEvents { events, .. }
        | ServerFrame::EventsAround { events, .. }
        | ServerFrame::RemoteReplay { events, .. }
        | ServerFrame::RemoteOlderEvents { events, .. } => events.retain(|e| !is_gated(e)),
        _ => {}
    }
    Some(frame)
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

#[cfg(test)]
mod gate_tests {
    use super::{EventGates, gate_client_frame};
    use hespa_proto::{EventPayload, ServerFrame, SessionEvent};
    use uuid::Uuid;

    fn event(payload: EventPayload) -> SessionEvent {
        SessionEvent {
            seq: 1,
            session_id: Uuid::nil(),
            ts: chrono::Utc::now(),
            payload,
        }
    }

    #[test]
    fn turn_started_reaches_only_clients_that_ask_for_it() {
        let started = || {
            event(EventPayload::TurnStarted {
                delivery_id: Uuid::nil(),
                origin: Some(hespa_proto::MessageOrigin::Local),
            })
        };
        let live = || ServerFrame::Event { event: started() };
        assert!(gate_client_frame(live(), EventGates::default()).is_none());
        assert!(
            gate_client_frame(
                live(),
                EventGates {
                    prompts: true,
                    turns: false
                }
            )
            .is_none()
        );
        assert!(
            gate_client_frame(
                live(),
                EventGates {
                    prompts: false,
                    turns: true
                }
            )
            .is_some()
        );
        let replay = ServerFrame::Replay {
            session_id: Uuid::nil(),
            events: vec![
                started(),
                event(EventPayload::SystemNotice {
                    message: "kept".to_owned(),
                }),
            ],
            pending_permissions: Vec::new(),
            window: None,
        };
        match gate_client_frame(replay, EventGates::default()) {
            Some(ServerFrame::Replay { events, .. }) => assert_eq!(events.len(), 1),
            other => panic!("unexpected {other:?}"),
        }
    }
}
