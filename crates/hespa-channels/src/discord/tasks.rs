use super::*;
use hespa_proto::ws_close::{CLOSE_WAIT, close_handshake};

// ============================================================================
// Background Tasks (Local Daemon WS Supervisor, Discord Gateway v10, Sender)
// ============================================================================

pub(super) fn ws_backoff_delay(attempt: u32) -> Duration {
    let idx = (attempt as usize).min(WS_BACKOFF_MS.len().saturating_sub(1));
    Duration::from_millis(WS_BACKOFF_MS[idx])
}

pub(super) fn gateway_backoff_delay(attempt: u32) -> Duration {
    let idx = (attempt as usize).min(GATEWAY_BACKOFF_SECS.len().saturating_sub(1));
    Duration::from_secs(GATEWAY_BACKOFF_SECS[idx])
}

pub(super) async fn sleep_or_shutdown(
    delay: Duration,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> bool {
    tokio::select! {
        () = tokio::time::sleep(delay) => false,
        changed = shutdown_rx.changed() => changed.is_err() || *shutdown_rx.borrow(),
    }
}

pub(super) fn spawn_ws_supervisor(
    ws_url: String,
    auth_token: Option<String>,
    mut out_rx: mpsc::Receiver<ClientFrame>,
    ev_tx: mpsc::Sender<WsBridgeEvent>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut attempt: u32 = 0;

        loop {
            if *shutdown_rx.borrow() {
                break;
            }

            let connect_res = tokio::select! {
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                    continue;
                }
                res = connect_daemon_ws(&ws_url, auth_token.as_deref()) => res,
            };

            let Ok((ws, _)) = connect_res else {
                let delay = ws_backoff_delay(attempt);
                attempt = attempt.saturating_add(1);
                debug!(?delay, "daemon WebSocket connect failed; backing off");
                if sleep_or_shutdown(delay, &mut shutdown_rx).await {
                    break;
                }
                continue;
            };

            attempt = 0;
            let (mut ws_tx, mut ws_rx) = ws.split();

            let bootstrap = [
                ClientFrame::Hello {
                    protocol_version: PROTOCOL_VERSION,
                    client_name: "hespa-discord".to_owned(),
                    client_version: env!("CARGO_PKG_VERSION").to_owned(),
                    features: vec![
                        FEATURE_INTERACTIVE_PROMPTS.to_owned(),
                        FEATURE_CHANNEL_DELIVERY.to_owned(),
                        hespa_proto::FEATURE_TURN_STARTED.to_owned(),
                        FEATURE_IDENTITY_LINKS.to_owned(),
                    ],
                },
                ClientFrame::ListBots,
            ];

            let mut bootstrap_ok = true;
            for frame in bootstrap {
                if let Ok(json) = serde_json::to_string(&frame)
                    && ws_tx.send(Message::Text(json.into())).await.is_err()
                {
                    bootstrap_ok = false;
                    break;
                }
            }

            if !bootstrap_ok {
                let delay = ws_backoff_delay(attempt);
                attempt = attempt.saturating_add(1);
                if sleep_or_shutdown(delay, &mut shutdown_rx).await {
                    break;
                }
                continue;
            }

            if ev_tx.send(WsBridgeEvent::Connected).await.is_err() {
                break;
            }

            let mut ping_ticker = tokio::time::interval(WS_HEARTBEAT_INTERVAL);
            ping_ticker.tick().await;

            loop {
                tokio::select! {
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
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
                            // The bridge is gone and every queued frame was written:
                            // close with a handshake so the daemon reads them all.
                            None => {
                                close_handshake(&mut ws_tx, &mut ws_rx, Message::Close(None), CLOSE_WAIT).await;
                                return;
                            }
                        }
                    }
                    maybe_in = ws_rx.next() => {
                        match maybe_in {
                            Some(Ok(Message::Text(raw))) => {
                                match serde_json::from_str::<ServerFrame>(raw.as_str()) {
                                    Ok(frame) => {
                                        if ev_tx.send(WsBridgeEvent::Frame(Box::new(frame))).await.is_err() {
                                            return;
                                        }
                                    }
                                    Err(err) => {
                                        warn!(error = %err, "Discord bridge failed to decode ServerFrame");
                                    }
                                }
                            }
                            Some(Ok(Message::Ping(payload))) => {
                                if ws_tx.send(Message::Pong(payload)).await.is_err() {
                                    break;
                                }
                            }
                            Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                            _ => {}
                        }
                    }
                }
            }

            if ev_tx.send(WsBridgeEvent::Disconnected).await.is_err() {
                break;
            }

            let delay = ws_backoff_delay(attempt);
            attempt = attempt.saturating_add(1);
            if sleep_or_shutdown(delay, &mut shutdown_rx).await {
                break;
            }
        }
    })
}

/// Outgoing commands sent from the heartbeat task to the Gateway WebSocket writer.
#[derive(Debug)]
pub(super) enum GatewayOut {
    Heartbeat(Value),
    ZombieReconnect,
}

pub(super) fn spawn_gateway_heartbeat_task(
    interval_ms: u64,
    seq_rx: watch::Receiver<Option<u64>>,
    ack_flag: Arc<AtomicBool>,
    out_tx: mpsc::Sender<GatewayOut>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let interval = Duration::from_millis(interval_ms.max(1_000));
        // Initial short jitter before first heartbeat per Discord Gateway v10 guidance.
        let initial_wait = (interval / 4).min(Duration::from_secs(5));
        tokio::time::sleep(initial_wait).await;

        let mut ticker = tokio::time::interval(interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        loop {
            ticker.tick().await;
            if !ack_flag.swap(false, Ordering::SeqCst) {
                warn!("Discord Gateway missed Heartbeat ACK; triggering reconnect");
                let _ = out_tx.send(GatewayOut::ZombieReconnect).await;
                break;
            }
            let seq = *seq_rx.borrow();
            let payload = build_heartbeat_payload(seq);
            if out_tx.send(GatewayOut::Heartbeat(payload)).await.is_err() {
                break;
            }
        }
    })
}

pub(super) fn spawn_discord_gateway(
    gateway_url: String,
    token: BotToken,
    event_tx: mpsc::Sender<DiscordGatewayEvent>,
    mut shutdown_rx: watch::Receiver<bool>,
    status: PlatformStatus,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut attempt: u32 = 0;
        let mut self_user_id: Option<String> = None;
        let mut session_id: Option<String> = None;
        let mut resume_gateway_url: Option<String> = None;
        let mut last_seq: Option<u64> = None;
        let mut should_resume = false;

        loop {
            if *shutdown_rx.borrow() {
                break;
            }

            let can_resume = should_resume && session_id.is_some() && last_seq.is_some();
            let connect_url = if can_resume {
                resume_gateway_url
                    .as_deref()
                    .map(normalize_gateway_url)
                    .unwrap_or_else(|| gateway_url.clone())
            } else {
                gateway_url.clone()
            };

            let connect_res = tokio::select! {
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                    continue;
                }
                res = tokio_tungstenite::connect_async(&connect_url) => res,
            };

            let (ws, _) = match connect_res {
                Ok(pair) => pair,
                Err(err) => {
                    let delay = gateway_backoff_delay(attempt);
                    attempt = attempt.saturating_add(1);
                    warn!(error = %err, ?delay, "Discord Gateway connect failed; backing off");
                    status.degraded(format!("Gateway connect failed: {err}"));
                    if sleep_or_shutdown(delay, &mut shutdown_rx).await {
                        break;
                    }
                    continue;
                }
            };

            info!(resuming = can_resume, "connected to Discord Gateway v10");
            attempt = 0;

            let (mut gw_tx, mut gw_rx) = ws.split();
            let (seq_tx, seq_rx) = watch::channel::<Option<u64>>(last_seq);
            let (hb_out_tx, mut hb_out_rx) = mpsc::channel::<GatewayOut>(16);
            let ack_flag = Arc::new(AtomicBool::new(true));
            let mut heartbeat_task: Option<tokio::task::JoinHandle<()>> = None;
            let mut fatal_close = false;
            let mut next_resume = false;

            loop {
                tokio::select! {
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            if let Some(task) = heartbeat_task.take() {
                                task.abort();
                            }
                            let _ = gw_tx.send(Message::Close(None)).await;
                            return;
                        }
                    }
                    maybe_hb = hb_out_rx.recv() => {
                        match maybe_hb {
                            Some(GatewayOut::Heartbeat(payload)) => {
                                if let Ok(raw) = serde_json::to_string(&payload)
                                    && gw_tx.send(Message::Text(raw.into())).await.is_err()
                                {
                                    next_resume = true;
                                    break;
                                }
                            }
                            Some(GatewayOut::ZombieReconnect) | None => {
                                next_resume = true;
                                break;
                            }
                        }
                    }
                    maybe_frame = gw_rx.next() => {
                        match maybe_frame {
                            Some(Ok(Message::Text(raw))) => {
                                let payload: GatewayPayload = match serde_json::from_str(raw.as_str()) {
                                    Ok(p) => p,
                                    Err(err) => {
                                        warn!(error = %err, "failed to decode Discord Gateway payload");
                                        continue;
                                    }
                                };

                                if let Some(s) = payload.s {
                                    last_seq = Some(s);
                                    let _ = seq_tx.send(Some(s));
                                }

                                match payload.op {
                                    OP_HELLO => {
                                        let Some(hello) = payload
                                            .d
                                            .and_then(|d| serde_json::from_value::<GatewayHello>(d).ok())
                                        else {
                                            warn!("Discord Gateway HELLO missing heartbeat_interval");
                                            break;
                                        };
                                        debug!(
                                            heartbeat_interval_ms = hello.heartbeat_interval,
                                            "received Discord Gateway HELLO"
                                        );
                                        if let Some(old_task) = heartbeat_task.take() {
                                            old_task.abort();
                                        }
                                        ack_flag.store(true, Ordering::SeqCst);
                                        heartbeat_task = Some(spawn_gateway_heartbeat_task(
                                            hello.heartbeat_interval,
                                            seq_rx.clone(),
                                            Arc::clone(&ack_flag),
                                            hb_out_tx.clone(),
                                        ));

                                        let auth_frame = if can_resume
                                            && let (Some(sid), Some(seq)) = (session_id.as_deref(), last_seq)
                                        {
                                            info!(seq, "sending Discord Gateway RESUME (op 6)");
                                            build_resume_payload(token.as_str(), sid, seq)
                                        } else {
                                            build_identify_payload(&token)
                                        };
                                        if let Ok(auth_raw) = serde_json::to_string(&auth_frame)
                                            && gw_tx.send(Message::Text(auth_raw.into())).await.is_err()
                                        {
                                            next_resume = true;
                                            break;
                                        }
                                    }
                                    OP_HEARTBEAT => {
                                        let hb = build_heartbeat_payload(*seq_rx.borrow());
                                        if let Ok(hb_raw) = serde_json::to_string(&hb)
                                            && gw_tx.send(Message::Text(hb_raw.into())).await.is_err()
                                        {
                                            next_resume = true;
                                            break;
                                        }
                                    }
                                    OP_HEARTBEAT_ACK => {
                                        ack_flag.store(true, Ordering::SeqCst);
                                    }
                                    OP_RECONNECT => {
                                        info!("Discord Gateway requested reconnect (op 7); will RESUME");
                                        next_resume = true;
                                        break;
                                    }
                                    OP_INVALID_SESSION => {
                                        let resumable = payload
                                            .d
                                            .as_ref()
                                            .and_then(Value::as_bool)
                                            .unwrap_or(false);
                                        if resumable {
                                            warn!("Discord Gateway invalid session (op 9, resumable); attempting RESUME");
                                            next_resume = true;
                                        } else {
                                            warn!("Discord Gateway invalid session (op 9, non-resumable); clearing session state");
                                            session_id = None;
                                            resume_gateway_url = None;
                                            last_seq = None;
                                            next_resume = false;
                                        }
                                        break;
                                    }
                                    OP_DISPATCH => {
                                        match payload.t.as_deref() {
                                            Some("READY") => {
                                                if let Some(ready) = payload
                                                    .d
                                                    .and_then(|d| serde_json::from_value::<GatewayReady>(d).ok())
                                                {
                                                    info!(
                                                        bot_user_id = %ready.user.id,
                                                        username = ready.user.username.as_deref().unwrap_or("unknown"),
                                                        "Discord Gateway READY"
                                                    );
                                                    status.set_account(
                                                        ready
                                                            .user
                                                            .username
                                                            .clone()
                                                            .unwrap_or_else(|| ready.user.id.clone()),
                                                    );
                                                    status.connected();
                                                    self_user_id = Some(ready.user.id);
                                                    if ready.session_id.is_some() {
                                                        session_id = ready.session_id;
                                                    }
                                                    if ready.resume_gateway_url.is_some() {
                                                        resume_gateway_url = ready.resume_gateway_url;
                                                    }
                                                }
                                            }
                                            Some("RESUMED") => {
                                                info!("Discord Gateway session RESUMED");
                                                status.connected();
                                            }
                                            Some("MESSAGE_CREATE") => {
                                                if let Some(data) = payload.d
                                                    && let Ok(mut msg) = serde_json::from_value::<DiscordMessageCreate>(data)
                                                    && !should_ignore_message(&msg, self_user_id.as_deref())
                                                    && {
                                                        msg.mark_addressing(self_user_id.as_deref());
                                                        event_tx.send(DiscordGatewayEvent::Message(msg)).await.is_err()
                                                    }
                                                {
                                                    if let Some(task) = heartbeat_task.take() {
                                                        task.abort();
                                                    }
                                                    return;
                                                }
                                            }
                                            Some("INTERACTION_CREATE") => {
                                                if let Some(data) = payload.d
                                                    && let Ok(interaction) = serde_json::from_value::<DiscordInteractionCreate>(data)
                                                    && interaction.kind == 3
                                                    && event_tx.send(DiscordGatewayEvent::Interaction(interaction)).await.is_err()
                                                {
                                                    if let Some(task) = heartbeat_task.take() {
                                                        task.abort();
                                                    }
                                                    return;
                                                }
                                            }
                                            _ => {}
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            Some(Ok(Message::Ping(data))) => {
                                if gw_tx.send(Message::Pong(data)).await.is_err() {
                                    next_resume = true;
                                    break;
                                }
                            }
                            Some(Ok(Message::Close(frame))) => {
                                let close_code: Option<u16> =
                                    frame.as_ref().map(|f| u16::from(f.code));
                                if let Some(code) = close_code
                                    && is_fatal_gateway_close_code(code)
                                {
                                    error!(
                                        code,
                                        reason = frame.as_ref().map(|f| f.reason.as_str()).unwrap_or(""),
                                        "Discord Gateway closed with fatal code; stopping bridge reconnect loop (check bot token and MESSAGE_CONTENT intent)"
                                    );
                                    status.failed(format!(
                                        "Gateway closed with fatal code {code}: check the bot token and the MESSAGE_CONTENT intent"
                                    ));
                                    fatal_close = true;
                                    break;
                                }
                                warn!(?frame, "Discord Gateway closed connection; will reconnect");
                                status.degraded("Gateway closed the connection; reconnecting");
                                next_resume = true;
                                break;
                            }
                            Some(Err(err)) => {
                                warn!(error = %err, "Discord Gateway stream error; will reconnect");
                                status.degraded(format!("Gateway stream error: {err}; reconnecting"));
                                next_resume = true;
                                break;
                            }
                            None => {
                                warn!("Discord Gateway stream ended; will reconnect");
                                status.degraded("Gateway stream ended; reconnecting");
                                next_resume = true;
                                break;
                            }
                            _ => {}
                        }
                    }
                }
            }

            if let Some(task) = heartbeat_task.take() {
                task.abort();
            }

            if fatal_close {
                return;
            }

            should_resume = next_resume && session_id.is_some() && last_seq.is_some();

            let delay = gateway_backoff_delay(attempt);
            attempt = attempt.saturating_add(1);
            if sleep_or_shutdown(delay, &mut shutdown_rx).await {
                break;
            }
        }
    })
}

/// Notifies the bridge once a permission prompt is on screen so its buttons can be cleared.
pub(super) async fn notify_discord_prompt_sent(
    internal_tx: &mpsc::Sender<DiscordInternal>,
    request_id: Option<String>,
    channel_id: String,
    message_id: Option<String>,
    prompt_text: String,
) {
    if let (Some(request_id), Some(message_id)) = (request_id, message_id) {
        let _ = internal_tx
            .send(DiscordInternal::PermissionMessageSent {
                request_id,
                channel_id,
                message_id,
                prompt_text,
            })
            .await;
    }
}

/// First delivery attempt; on failure only the undelivered chunks are queued for retry.
pub(super) async fn send_or_enqueue_discord(
    api: &DiscordApi,
    queue: &mut OutboundQueue,
    internal_tx: &mpsc::Sender<DiscordInternal>,
    item: OutboundItem,
) {
    let chunks = discord_chunks(&item.text);
    match api
        .send_chunks(&item.target, &chunks, item.markup.as_ref())
        .await
    {
        Ok(message_id) => {
            notify_discord_prompt_sent(
                internal_tx,
                item.request_id,
                item.target,
                message_id,
                item.text,
            )
            .await;
        }
        Err(err) => {
            warn!(
                channel_id = %item.target,
                error = %err,
                "failed to send Discord message; enqueueing for retry"
            );
            let remaining = chunks.get(err.delivered..).unwrap_or_default().to_vec();
            queue.enqueue(
                item.with_pending_chunks(remaining),
                now_epoch_secs(),
                err.retry_after(),
                &err.error.to_string(),
            );
        }
    }
}

/// Retries every due queue entry, sending only its still-pending chunks.
pub(super) async fn retry_due_discord_entries(
    api: &DiscordApi,
    queue: &mut OutboundQueue,
    internal_tx: &mpsc::Sender<DiscordInternal>,
    now: i64,
) {
    for entry in queue.due_entries(now) {
        match api
            .send_chunks(&entry.target, &entry.pending_chunks, entry.markup.as_ref())
            .await
        {
            Ok(message_id) => {
                queue.mark_delivered(entry.id);
                notify_discord_prompt_sent(
                    internal_tx,
                    entry.request_id,
                    entry.target,
                    message_id,
                    entry.text,
                )
                .await;
            }
            Err(err) => {
                let outcome = queue.mark_failed(
                    entry.id,
                    now,
                    err.delivered,
                    err.retry_after(),
                    &err.error.to_string(),
                );
                log_discord_retry_failure(&entry, &err, &outcome);
                if let RetryOutcome::DeadLettered(dead) = outcome {
                    let _ = internal_tx.send(DiscordInternal::DeadLetter(dead)).await;
                }
            }
        }
    }
}

pub(super) fn log_discord_retry_failure(
    entry: &OutboundEntry,
    err: &ChunkSendError,
    outcome: &RetryOutcome,
) {
    match outcome {
        RetryOutcome::DeadLettered(_) => warn!(
            channel_id = %entry.target,
            attempts = entry.attempts + 1,
            error = %err,
            "Discord outbound message undeliverable after retry window; moved to dead letters"
        ),
        _ => warn!(
            channel_id = %entry.target,
            attempts = entry.attempts + 1,
            error = %err,
            "Discord queued outbound retry failed"
        ),
    }
}

pub(super) fn spawn_discord_sender(
    api: DiscordApi,
    data_dir: PathBuf,
    mut rx: mpsc::Receiver<DiscordOutbound>,
    internal_tx: mpsc::Sender<DiscordInternal>,
    status: PlatformStatus,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut outbound_queue = OutboundQueue::open(&data_dir, "discord", discord_chunks);
        status.set_outbound_pending(outbound_queue.len());
        let mut retry_ticker = tokio::time::interval(OUTBOUND_RETRY_TICK);
        retry_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        loop {
            let job = tokio::select! {
                maybe_job = rx.recv() => match maybe_job {
                    Some(j) => j,
                    None => break,
                },
                _ = retry_ticker.tick() => {
                    retry_due_discord_entries(&api, &mut outbound_queue, &internal_tx, now_epoch_secs()).await;
                    status.set_outbound_pending(outbound_queue.len());
                    continue;
                }
            };
            match job {
                DiscordOutbound::Message { channel_id, text } => {
                    let item = OutboundItem::message(channel_id, None, text);
                    send_or_enqueue_discord(&api, &mut outbound_queue, &internal_tx, item).await;
                    status.set_outbound_pending(outbound_queue.len());
                }
                DiscordOutbound::MessageWithComponents {
                    channel_id,
                    text,
                    components,
                } => {
                    let item = OutboundItem {
                        markup: Some(components),
                        ..OutboundItem::message(channel_id, None, text)
                    };
                    send_or_enqueue_discord(&api, &mut outbound_queue, &internal_tx, item).await;
                    status.set_outbound_pending(outbound_queue.len());
                }
                DiscordOutbound::InboxDigest { channel_id, text } => {
                    let item = OutboundItem::inbox_digest(channel_id, None, text);
                    send_or_enqueue_discord(&api, &mut outbound_queue, &internal_tx, item).await;
                    status.set_outbound_pending(outbound_queue.len());
                }
                DiscordOutbound::PermissionPrompt {
                    channel_id,
                    request_id,
                    text,
                    components,
                } => {
                    let item = OutboundItem::permission_prompt(
                        channel_id, None, text, request_id, components,
                    );
                    send_or_enqueue_discord(&api, &mut outbound_queue, &internal_tx, item).await;
                    status.set_outbound_pending(outbound_queue.len());
                }
                DiscordOutbound::DropPermissionPrompt { request_id } => {
                    let dropped = outbound_queue.drop_permission_prompt(&request_id);
                    if dropped > 0 {
                        debug!(%request_id, dropped, "dropped queued Discord permission prompt resolved elsewhere");
                    }
                }
                DiscordOutbound::ClearPermissionButtons {
                    channel_id,
                    message_id,
                    content,
                } => {
                    if let Err(err) = api
                        .edit_message(&channel_id, &message_id, content.as_deref(), &json!([]))
                        .await
                    {
                        debug!(
                            channel_id = %channel_id,
                            message_id = %message_id,
                            error = %err,
                            "failed to clear Discord permission buttons"
                        );
                    }
                }
                DiscordOutbound::EditMessage {
                    channel_id,
                    message_id,
                    content,
                    components,
                } => {
                    if let Err(err) = api
                        .edit_message(&channel_id, &message_id, Some(&content), &components)
                        .await
                    {
                        debug!(
                            channel_id = %channel_id,
                            message_id = %message_id,
                            error = %err,
                            "failed to edit Discord prompt message"
                        );
                    }
                }
                DiscordOutbound::InteractionUpdate {
                    interaction_id,
                    interaction_token,
                    content,
                    components,
                } => {
                    if let Err(err) = api
                        .respond_interaction_update(
                            &interaction_id,
                            &interaction_token,
                            &content,
                            components.as_ref(),
                        )
                        .await
                    {
                        warn!(
                            interaction_id = %interaction_id,
                            error = %err,
                            "failed to respond to Discord permission interaction"
                        );
                    }
                }
                DiscordOutbound::InteractionEphemeral {
                    interaction_id,
                    interaction_token,
                    content,
                } => {
                    if let Err(err) = api
                        .respond_interaction_ephemeral(
                            &interaction_id,
                            &interaction_token,
                            &content,
                        )
                        .await
                    {
                        warn!(
                            interaction_id = %interaction_id,
                            error = %err,
                            "failed to send Discord ephemeral interaction response"
                        );
                    }
                }
                DiscordOutbound::Typing { channel_id } => {
                    if let Err(err) = api.send_typing(&channel_id).await {
                        debug!(
                            channel_id = %channel_id,
                            error = %err,
                            "failed to trigger Discord typing indicator"
                        );
                    }
                }
                DiscordOutbound::File {
                    channel_id,
                    filename,
                    mime_type,
                    bytes,
                    content,
                } => {
                    let size_check =
                        check_upload_size(bytes.len() as u64, DISCORD_MAX_UPLOAD_BYTES);
                    let res = match size_check {
                        Ok(()) => {
                            let batch = vec![(filename.clone(), mime_type, bytes)];
                            api.send_message_with_files(&channel_id, content.as_deref(), &batch)
                                .await
                        }
                        Err(reason) => Err(ChannelError::DiscordApi {
                            description: reason,
                        }),
                    };
                    if let Err(err) = res {
                        warn!(%channel_id, %filename, error = %err, "failed to upload Discord file");
                        let fallback = format!("Failed to upload `{filename}`: {err}");
                        let _ = api.send_message(&channel_id, &fallback).await;
                    }
                }
                DiscordOutbound::Deliverables {
                    channel_id,
                    files,
                    report,
                } => {
                    let mut failed = Vec::new();
                    let mut batch: Vec<(String, String, Vec<u8>)> = Vec::new();
                    let mut batch_files: Vec<DeliverableFile> = Vec::new();
                    let mut batch_bytes: u64 = 0;

                    for file in files {
                        if let Err(reason) =
                            check_upload_size(file.size_bytes, DISCORD_MAX_UPLOAD_BYTES)
                        {
                            failed.push(format!("{}: {reason}", file.filename));
                            let _ = api
                                .send_message(
                                    &channel_id,
                                    &format_deliverable_fallback(&file, &reason),
                                )
                                .await;
                            continue;
                        }
                        let bytes =
                            match crate::common::read_registered_deliverable(&file.path).await {
                                Ok(b) => b,
                                Err(err) => {
                                    failed.push(format!("{}: {err}", file.filename));
                                    let _ = api
                                        .send_message(
                                            &channel_id,
                                            &format_deliverable_fallback(&file, &err.to_string()),
                                        )
                                        .await;
                                    continue;
                                }
                            };
                        let actual_size = bytes.len() as u64;
                        if let Err(reason) =
                            check_upload_size(actual_size, DISCORD_MAX_UPLOAD_BYTES)
                        {
                            failed.push(format!("{}: {reason}", file.filename));
                            let _ = api
                                .send_message(
                                    &channel_id,
                                    &format_deliverable_fallback(&file, &reason),
                                )
                                .await;
                            continue;
                        }

                        // Flush current batch if adding this file exceeds Discord's 25 MB / 10-file cap.
                        if !batch.is_empty()
                            && (batch.len() >= DISCORD_MAX_FILES_PER_MESSAGE
                                || batch_bytes.saturating_add(actual_size)
                                    > DISCORD_MAX_UPLOAD_BYTES)
                        {
                            failed.extend(
                                flush_discord_deliverable_batch(
                                    &api,
                                    &channel_id,
                                    &batch,
                                    &batch_files,
                                )
                                .await,
                            );
                            batch.clear();
                            batch_files.clear();
                            batch_bytes = 0;
                        }

                        batch_bytes = batch_bytes.saturating_add(actual_size);
                        batch.push((file.filename.clone(), file.mime_type.clone(), bytes));
                        batch_files.push(file);
                    }

                    if !batch.is_empty() {
                        failed.extend(
                            flush_discord_deliverable_batch(
                                &api,
                                &channel_id,
                                &batch,
                                &batch_files,
                            )
                            .await,
                        );
                    }
                    if let Some(report) = report {
                        let _ = report.send(failed);
                    }
                }
            }
        }
    })
}

pub(super) async fn flush_discord_deliverable_batch(
    api: &DiscordApi,
    channel_id: &str,
    batch: &[(String, String, Vec<u8>)],
    files: &[DeliverableFile],
) -> Vec<String> {
    if let Err(err) = api.send_message_with_files(channel_id, None, batch).await {
        warn!(
            %channel_id,
            count = batch.len(),
            error = %err,
            "failed to upload Discord deliverables; sending text fallback"
        );
        let fallback = files
            .iter()
            .map(|f| format_deliverable_fallback(f, &err.to_string()))
            .collect::<Vec<_>>()
            .join("\n");
        let _ = api.send_message(channel_id, &fallback).await;
        return files
            .iter()
            .map(|f| format!("{}: {err}", f.filename))
            .collect();
    }
    Vec::new()
}
