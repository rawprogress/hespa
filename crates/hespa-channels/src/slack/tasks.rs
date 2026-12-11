use super::*;

// ============================================================================
// Background Supervisors (Daemon WS, Slack Socket Mode WS, Outbound Sender)
// ============================================================================

pub(super) async fn sleep_or_shutdown(
    delay: Duration,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> bool {
    tokio::select! {
        () = tokio::time::sleep(delay) => *shutdown_rx.borrow(),
        res = shutdown_rx.changed() => res.is_err() || *shutdown_rx.borrow(),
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
                        client_name: "hespa-slack".to_owned(),
                        client_version: env!("CARGO_PKG_VERSION").to_owned(),
                        features: vec![
                            FEATURE_INTERACTIVE_PROMPTS.to_owned(),
                            FEATURE_CHANNEL_DELIVERY.to_owned(),
                            hespa_proto::FEATURE_TURN_STARTED.to_owned(),
                            FEATURE_IDENTITY_LINKS.to_owned(),
                        ],
                    };
                    if let Ok(txt) = serde_json::to_string(&hello)
                        && ws.send(Message::Text(txt.into())).await.is_err()
                    {
                        continue;
                    }
                    let _ = ev_tx.send(WsBridgeEvent::Connected).await;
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
                            maybe_out = out_rx.recv() => {
                                match maybe_out {
                                    Some(frame) => {
                                        if let Ok(txt) = serde_json::to_string(&frame)
                                            && ws.send(Message::Text(txt.into())).await.is_err()
                                        {
                                            break;
                                        }
                                    }
                                    // The bridge is gone and every queued frame was
                                    // written: close with a handshake so the daemon reads them.
                                    None => {
                                        close_daemon_ws(&mut ws).await;
                                        return;
                                    }
                                }
                            }
                            maybe_in = ws.next() => {
                                match maybe_in {
                                    Some(Ok(Message::Text(txt))) => {
                                        match serde_json::from_str::<ServerFrame>(txt.as_str()) {
                                            Ok(frame) => {
                                                if ev_tx.send(WsBridgeEvent::Frame(Box::new(frame))).await.is_err() {
                                                    return;
                                                }
                                            }
                                            Err(err) => {
                                                debug!(error = %err, "ignoring unrecognized ServerFrame in Slack bridge");
                                            }
                                        }
                                    }
                                    Some(Ok(Message::Ping(payload))) => {
                                        let _ = ws.send(Message::Pong(payload)).await;
                                    }
                                    Some(Ok(Message::Close(_))) | None => break,
                                    Some(Err(err)) => {
                                        warn!(error = %err, "daemon WS read error in Slack bridge");
                                        break;
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                    let _ = ev_tx.send(WsBridgeEvent::Disconnected).await;
                }
                Err(err) => {
                    warn!(url = %ws_url, error = %err, "Slack bridge failed connecting to Hespa daemon");
                }
            }
            let delay_ms = WS_BACKOFF_MS[backoff_idx.min(WS_BACKOFF_MS.len() - 1)];
            backoff_idx = (backoff_idx + 1).min(WS_BACKOFF_MS.len() - 1);
            if sleep_or_shutdown(Duration::from_millis(delay_ms), &mut shutdown_rx).await {
                break;
            }
        }
    })
}

pub(super) fn spawn_slack_socket_mode(
    api: SlackApi,
    in_tx: mpsc::Sender<SlackSocketEvent>,
    mut shutdown_rx: watch::Receiver<bool>,
    status: PlatformStatus,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut backoff_idx = 0usize;
        loop {
            if *shutdown_rx.borrow() {
                break;
            }
            let wss_url = match api.open_socket_connection().await {
                Ok(url) => url,
                Err(err) => {
                    error!(error = %err, "Slack apps.connections.open failed");
                    status.degraded(format!("apps.connections.open failed: {err}"));
                    let secs = SOCKET_BACKOFF_SECS[backoff_idx.min(SOCKET_BACKOFF_SECS.len() - 1)];
                    backoff_idx = (backoff_idx + 1).min(SOCKET_BACKOFF_SECS.len() - 1);
                    if sleep_or_shutdown(Duration::from_secs(secs), &mut shutdown_rx).await {
                        break;
                    }
                    continue;
                }
            };

            match tokio_tungstenite::connect_async(&wss_url).await {
                Ok((mut ws, _)) => {
                    info!("connected to Slack Socket Mode WebSocket");
                    status.connected();
                    backoff_idx = 0;

                    loop {
                        tokio::select! {
                            changed = shutdown_rx.changed() => {
                                if changed.is_err() || *shutdown_rx.borrow() {
                                    let _ = ws.close(None).await;
                                    return;
                                }
                            }
                            maybe_msg = ws.next() => {
                                match maybe_msg {
                                    Some(Ok(Message::Text(txt))) => {
                                        let (envelope_id, event, should_reconnect) = parse_socket_envelope(txt.as_str());
                                        if let Some(env_id) = envelope_id {
                                            let ack = build_envelope_ack(&env_id);
                                            if ws.send(Message::Text(ack.into())).await.is_err() {
                                                break;
                                            }
                                        }
                                        if let Some(ev) = event
                                            && in_tx.send(ev).await.is_err()
                                        {
                                            return;
                                        }
                                        if should_reconnect {
                                            info!("Slack Socket Mode requested disconnect; reconnecting cleanly");
                                            break;
                                        }
                                    }
                                    Some(Ok(Message::Ping(payload))) => {
                                        let _ = ws.send(Message::Pong(payload)).await;
                                    }
                                    Some(Ok(Message::Close(_))) | None => {
                                        status.degraded("Socket Mode connection closed; reconnecting");
                                        break;
                                    }
                                    Some(Err(err)) => {
                                        warn!(error = %err, "Slack Socket Mode WS error");
                                        status.degraded(format!("Socket Mode error: {err}; reconnecting"));
                                        break;
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                }
                Err(err) => {
                    warn!(error = %err, "Slack Socket Mode WS connect failed");
                    status.degraded(format!("Socket Mode connect failed: {err}"));
                }
            }

            let secs = SOCKET_BACKOFF_SECS[backoff_idx.min(SOCKET_BACKOFF_SECS.len() - 1)];
            backoff_idx = (backoff_idx + 1).min(SOCKET_BACKOFF_SECS.len() - 1);
            if sleep_or_shutdown(Duration::from_secs(secs), &mut shutdown_rx).await {
                break;
            }
        }
    })
}

/// Notifies the bridge once a permission prompt is on screen so its buttons can be cleared.
pub(super) async fn notify_slack_prompt_sent(
    internal_tx: &mpsc::Sender<SlackInternal>,
    request_id: Option<String>,
    channel_id: String,
    ts: Option<String>,
    prompt_text: String,
) {
    if let (Some(request_id), Some(ts)) = (request_id, ts) {
        let _ = internal_tx
            .send(SlackInternal::PermissionMessageSent {
                request_id,
                channel_id,
                ts,
                prompt_text,
            })
            .await;
    }
}

/// First delivery attempt; on failure only the undelivered chunks are queued for retry.
pub(super) async fn send_or_enqueue_slack(
    api: &SlackApi,
    queue: &mut OutboundQueue,
    internal_tx: &mpsc::Sender<SlackInternal>,
    item: OutboundItem,
) {
    let chunks = slack_chunks(&item.text);
    match api
        .post_chunks(
            &item.target,
            item.thread_ts.as_deref(),
            &chunks,
            item.markup.as_ref(),
        )
        .await
    {
        Ok(ts) => {
            notify_slack_prompt_sent(internal_tx, item.request_id, item.target, ts, item.text)
                .await;
        }
        Err(err) => {
            warn!(
                channel_id = %item.target,
                error = %err,
                "failed to send Slack message; enqueueing for retry"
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
pub(super) async fn retry_due_slack_entries(
    api: &SlackApi,
    queue: &mut OutboundQueue,
    internal_tx: &mpsc::Sender<SlackInternal>,
    now: i64,
) {
    for entry in queue.due_entries(now) {
        match api
            .post_chunks(
                &entry.target,
                entry.thread_ts.as_deref(),
                &entry.pending_chunks,
                entry.markup.as_ref(),
            )
            .await
        {
            Ok(ts) => {
                queue.mark_delivered(entry.id);
                notify_slack_prompt_sent(
                    internal_tx,
                    entry.request_id,
                    entry.target,
                    ts,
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
                log_slack_retry_failure(&entry, &err, &outcome);
                if let RetryOutcome::DeadLettered(dead) = outcome {
                    let _ = internal_tx.send(SlackInternal::DeadLetter(dead)).await;
                }
            }
        }
    }
}

pub(super) fn log_slack_retry_failure(
    entry: &OutboundEntry,
    err: &ChunkSendError,
    outcome: &RetryOutcome,
) {
    match outcome {
        RetryOutcome::DeadLettered(_) => warn!(
            channel_id = %entry.target,
            attempts = entry.attempts + 1,
            error = %err,
            "Slack outbound message undeliverable after retry window; moved to dead letters"
        ),
        _ => warn!(
            channel_id = %entry.target,
            attempts = entry.attempts + 1,
            error = %err,
            "Slack queued outbound retry failed"
        ),
    }
}

pub(super) fn spawn_slack_sender(
    api: SlackApi,
    data_dir: PathBuf,
    mut rx: mpsc::Receiver<SlackOutbound>,
    internal_tx: mpsc::Sender<SlackInternal>,
    status: PlatformStatus,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut outbound_queue = OutboundQueue::open(&data_dir, "slack", slack_chunks);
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
                    retry_due_slack_entries(&api, &mut outbound_queue, &internal_tx, now_epoch_secs()).await;
                    status.set_outbound_pending(outbound_queue.len());
                    continue;
                }
            };

            match job {
                SlackOutbound::Message {
                    channel_id,
                    thread_ts,
                    text,
                } => {
                    let item = OutboundItem::message(channel_id, thread_ts, text);
                    send_or_enqueue_slack(&api, &mut outbound_queue, &internal_tx, item).await;
                    status.set_outbound_pending(outbound_queue.len());
                }
                SlackOutbound::InboxDigest { channel_id, text } => {
                    let item = OutboundItem::inbox_digest(channel_id, None, text);
                    send_or_enqueue_slack(&api, &mut outbound_queue, &internal_tx, item).await;
                    status.set_outbound_pending(outbound_queue.len());
                }
                SlackOutbound::BlocksMessage {
                    channel_id,
                    thread_ts,
                    fallback_text,
                    blocks,
                } => {
                    let item = OutboundItem {
                        markup: Some(blocks),
                        ..OutboundItem::message(channel_id, thread_ts, fallback_text)
                    };
                    send_or_enqueue_slack(&api, &mut outbound_queue, &internal_tx, item).await;
                    status.set_outbound_pending(outbound_queue.len());
                }
                SlackOutbound::PermissionPrompt {
                    channel_id,
                    thread_ts,
                    request_id,
                    fallback_text,
                    blocks,
                } => {
                    let item = OutboundItem::permission_prompt(
                        channel_id,
                        thread_ts,
                        fallback_text,
                        request_id,
                        blocks,
                    );
                    send_or_enqueue_slack(&api, &mut outbound_queue, &internal_tx, item).await;
                    status.set_outbound_pending(outbound_queue.len());
                }
                SlackOutbound::DropPermissionPrompt { request_id } => {
                    let dropped = outbound_queue.drop_permission_prompt(&request_id);
                    if dropped > 0 {
                        debug!(%request_id, dropped, "dropped queued Slack permission prompt resolved elsewhere");
                    }
                }
                SlackOutbound::UpdateMessage {
                    channel_id,
                    ts,
                    text,
                    blocks,
                } => {
                    if let Err(err) = api.update_message(&channel_id, &ts, &text, &blocks).await {
                        debug!(%channel_id, %ts, error = %err, "failed to update Slack permission message");
                    }
                }
                SlackOutbound::File {
                    channel_id,
                    thread_ts,
                    filename,
                    mime_type,
                    bytes,
                    caption,
                } => {
                    let check = check_upload_size(bytes.len() as u64, SLACK_MAX_UPLOAD_BYTES);
                    let res = match check {
                        Ok(()) => {
                            api.upload_file_bytes(
                                &channel_id,
                                thread_ts.as_deref(),
                                &filename,
                                &mime_type,
                                &bytes,
                                caption.as_deref(),
                            )
                            .await
                        }
                        Err(reason) => Err(ChannelError::SlackApi {
                            description: reason,
                        }),
                    };
                    if let Err(err) = res {
                        warn!(%channel_id, %filename, error = %err, "failed to upload Slack file");
                        let _ = api
                            .post_message(
                                &channel_id,
                                thread_ts.as_deref(),
                                &format!("Failed to upload `{filename}`: {err}"),
                            )
                            .await;
                    }
                }
                SlackOutbound::Deliverables {
                    channel_id,
                    thread_ts,
                    files,
                    report,
                } => {
                    let mut failed = Vec::new();
                    for file in files {
                        if let Err(reason) =
                            check_upload_size(file.size_bytes, SLACK_MAX_UPLOAD_BYTES)
                        {
                            failed.push(format!("{}: {reason}", file.filename));
                            let _ = api
                                .post_message(
                                    &channel_id,
                                    thread_ts.as_deref(),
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
                                        .post_message(
                                            &channel_id,
                                            thread_ts.as_deref(),
                                            &format_deliverable_fallback(&file, &err.to_string()),
                                        )
                                        .await;
                                    continue;
                                }
                            };
                        if let Err(err) = api
                            .upload_file_bytes(
                                &channel_id,
                                thread_ts.as_deref(),
                                &file.filename,
                                &file.mime_type,
                                &bytes,
                                Some(&file.filename),
                            )
                            .await
                        {
                            warn!(
                                %channel_id,
                                filename = %file.filename,
                                error = %err,
                                "failed to upload Slack deliverable; sending fallback"
                            );
                            failed.push(format!("{}: {err}", file.filename));
                            let _ = api
                                .post_message(
                                    &channel_id,
                                    thread_ts.as_deref(),
                                    &format_deliverable_fallback(&file, &err.to_string()),
                                )
                                .await;
                        }
                    }
                    if let Some(report) = report {
                        let _ = report.send(failed);
                    }
                }
            }
        }
    })
}
