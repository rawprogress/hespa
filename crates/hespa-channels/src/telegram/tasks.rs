use super::*;
use hespa_proto::ws_close::{CLOSE_WAIT, close_handshake};

// ============================================================================
// Background Tasks (WS Supervisor, Telegram Poller, Outbound Sender)
// ============================================================================

pub(super) fn ws_backoff_delay(attempt: u32) -> Duration {
    let idx = (attempt as usize).min(WS_BACKOFF_MS.len().saturating_sub(1));
    Duration::from_millis(WS_BACKOFF_MS[idx])
}

pub(super) fn poll_backoff_delay(attempt: u32) -> Duration {
    let idx = (attempt as usize).min(POLL_BACKOFF_SECS.len().saturating_sub(1));
    Duration::from_secs(POLL_BACKOFF_SECS[idx])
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
                    client_name: "hespa-telegram".to_owned(),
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
                                        warn!(error = %err, "failed to decode ServerFrame");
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

pub(super) fn spawn_telegram_poller(
    api: TelegramApi,
    tx: mpsc::Sender<TgUpdate>,
    mut shutdown_rx: watch::Receiver<bool>,
    status: PlatformStatus,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut offset: Option<i64> = None;
        let mut attempt: u32 = 0;

        loop {
            if *shutdown_rx.borrow() {
                break;
            }

            let poll_res = tokio::select! {
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                    continue;
                }
                res = api.get_updates(offset, TELEGRAM_POLL_TIMEOUT_SECS) => res,
            };

            match poll_res {
                Ok(updates) => {
                    attempt = 0;
                    status.connected();
                    for update in updates {
                        offset = Some(update.update_id.saturating_add(1));
                        if tx.send(update).await.is_err() {
                            return;
                        }
                    }
                }
                Err(err) => {
                    let delay = poll_backoff_delay(attempt);
                    attempt = attempt.saturating_add(1);
                    warn!(error = %err, ?delay, "Telegram getUpdates failed; backing off");
                    status.degraded(format!("getUpdates failed: {err}"));
                    if sleep_or_shutdown(delay, &mut shutdown_rx).await {
                        break;
                    }
                }
            }
        }
    })
}

/// Notifies the bridge once a permission prompt is on screen so its buttons can be cleared.
pub(super) async fn notify_telegram_prompt_sent(
    internal_tx: &mpsc::Sender<BridgeInternal>,
    request_id: Option<String>,
    chat_id: i64,
    message_id: Option<i64>,
    prompt_text: Option<&String>,
) {
    if let (Some(request_id), Some(message_id)) = (request_id, message_id) {
        let _ = internal_tx
            .send(BridgeInternal::PermissionMessageSent {
                request_id,
                chat_id,
                message_id,
                prompt_text: prompt_text.map(|t| t.trim().to_owned()).unwrap_or_default(),
            })
            .await;
    }
}

/// First delivery attempt; on failure only the undelivered chunks are queued for retry.
pub(super) async fn send_or_enqueue_telegram(
    api: &TelegramApi,
    queue: &mut OutboundQueue,
    internal_tx: &mpsc::Sender<BridgeInternal>,
    item: OutboundItem,
    quote: Option<i64>,
) {
    let Ok(chat_id) = item.target.parse::<i64>() else {
        return;
    };
    let chunks = telegram_chunks(&item.text);
    match api
        .send_chunks(chat_id, &chunks, item.markup.as_ref(), quote)
        .await
    {
        Ok(message_id) => {
            notify_telegram_prompt_sent(
                internal_tx,
                item.request_id,
                chat_id,
                message_id,
                chunks.last(),
            )
            .await;
        }
        Err(err) => {
            warn!(chat_id, error = %err, "failed to send Telegram message; enqueueing for retry");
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
pub(super) async fn retry_due_telegram_entries(
    api: &TelegramApi,
    queue: &mut OutboundQueue,
    internal_tx: &mpsc::Sender<BridgeInternal>,
    now: i64,
) {
    for entry in queue.due_entries(now) {
        let Ok(chat_id) = entry.target.parse::<i64>() else {
            queue.mark_delivered(entry.id);
            continue;
        };
        match api
            .send_chunks(chat_id, &entry.pending_chunks, entry.markup.as_ref(), None)
            .await
        {
            Ok(message_id) => {
                queue.mark_delivered(entry.id);
                notify_telegram_prompt_sent(
                    internal_tx,
                    entry.request_id,
                    chat_id,
                    message_id,
                    entry.pending_chunks.last(),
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
                log_telegram_retry_failure(&entry, &err, &outcome);
                if let RetryOutcome::DeadLettered(dead) = outcome {
                    let _ = internal_tx.send(BridgeInternal::DeadLetter(dead)).await;
                }
            }
        }
    }
}

pub(super) fn log_telegram_retry_failure(
    entry: &OutboundEntry,
    err: &ChunkSendError,
    outcome: &RetryOutcome,
) {
    match outcome {
        RetryOutcome::DeadLettered(_) => warn!(
            chat_id = %entry.target,
            attempts = entry.attempts + 1,
            error = %err,
            "Telegram outbound message undeliverable after retry window; moved to dead letters"
        ),
        _ => warn!(
            chat_id = %entry.target,
            attempts = entry.attempts + 1,
            error = %err,
            "Telegram queued outbound retry failed"
        ),
    }
}

pub(super) fn spawn_telegram_sender(
    api: TelegramApi,
    data_dir: PathBuf,
    mut rx: mpsc::Receiver<TgOutbound>,
    internal_tx: mpsc::Sender<BridgeInternal>,
    status: PlatformStatus,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut outbound_queue = OutboundQueue::open(&data_dir, "telegram", telegram_chunks);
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
                    retry_due_telegram_entries(&api, &mut outbound_queue, &internal_tx, now_epoch_secs()).await;
                    status.set_outbound_pending(outbound_queue.len());
                    continue;
                }
            };
            match job {
                TgOutbound::SendMessage {
                    chat_id,
                    text,
                    reply_markup,
                    perm_request_id,
                    quote,
                } => {
                    let markup = reply_markup
                        .as_ref()
                        .and_then(|m| serde_json::to_value(m).ok());
                    let item = match (perm_request_id, markup) {
                        (Some(request_id), Some(markup)) => OutboundItem::permission_prompt(
                            chat_id.to_string(),
                            None,
                            text,
                            request_id,
                            markup,
                        ),
                        (_, markup) => OutboundItem {
                            markup,
                            ..OutboundItem::message(chat_id.to_string(), None, text)
                        },
                    };
                    send_or_enqueue_telegram(&api, &mut outbound_queue, &internal_tx, item, quote)
                        .await;
                    status.set_outbound_pending(outbound_queue.len());
                }
                TgOutbound::InboxDigest { chat_id, text } => {
                    let item = OutboundItem::inbox_digest(chat_id.to_string(), None, text);
                    send_or_enqueue_telegram(&api, &mut outbound_queue, &internal_tx, item, None)
                        .await;
                    status.set_outbound_pending(outbound_queue.len());
                }
                TgOutbound::DropPermissionPrompt { request_id } => {
                    let dropped = outbound_queue.drop_permission_prompt(&request_id);
                    if dropped > 0 {
                        debug!(%request_id, dropped, "dropped queued Telegram permission prompt resolved elsewhere");
                    }
                }
                TgOutbound::ClearReplyMarkup {
                    chat_id,
                    message_id,
                } => {
                    if let Err(err) = api.clear_reply_markup(chat_id, message_id).await {
                        debug!(
                            chat_id,
                            message_id,
                            error = %err,
                            "failed to clear Telegram inline keyboard markup"
                        );
                    }
                }
                TgOutbound::EditMessage {
                    chat_id,
                    message_id,
                    text,
                    reply_markup,
                } => {
                    let markup = reply_markup
                        .as_ref()
                        .and_then(|m| serde_json::to_value(m).ok());
                    if let Err(err) = api
                        .edit_message_text(chat_id, message_id, &text, markup.as_ref())
                        .await
                    {
                        debug!(
                            chat_id,
                            message_id,
                            error = %err,
                            "failed to edit Telegram prompt message"
                        );
                    }
                }
                TgOutbound::SendTyping { chat_id } => {
                    if let Err(err) = api.send_chat_action(chat_id, "typing").await {
                        debug!(chat_id, error = %err, "failed to send Telegram typing action");
                    }
                }
                TgOutbound::SendVoice {
                    chat_id,
                    filename,
                    mime_type,
                    bytes,
                    is_opus,
                } => {
                    let (method, field) = if is_opus {
                        ("sendVoice", "voice")
                    } else {
                        ("sendAudio", "audio")
                    };
                    if let Err(err) = api
                        .send_multipart_file(
                            method, field, chat_id, &filename, &mime_type, &bytes, None,
                        )
                        .await
                    {
                        warn!(chat_id, error = %err, "failed to send spoken reply");
                    }
                }
                TgOutbound::SendFile {
                    chat_id,
                    filename,
                    mime_type,
                    bytes,
                    caption,
                    is_photo,
                } => {
                    let size_bytes = bytes.len() as u64;
                    let size_check = check_upload_size(size_bytes, TELEGRAM_MAX_UPLOAD_BYTES);
                    let res = match size_check {
                        Ok(()) => {
                            if is_photo
                                && should_send_telegram_as_photo(&filename, &mime_type, size_bytes)
                            {
                                api.send_photo_bytes(
                                    chat_id,
                                    &filename,
                                    &mime_type,
                                    &bytes,
                                    caption.as_deref(),
                                )
                                .await
                            } else {
                                api.send_document_bytes(
                                    chat_id,
                                    &filename,
                                    &mime_type,
                                    &bytes,
                                    caption.as_deref(),
                                )
                                .await
                            }
                        }
                        Err(reason) => Err(ChannelError::TelegramApi {
                            description: reason,
                        }),
                    };
                    if let Err(err) = res {
                        warn!(chat_id, %filename, error = %err, "failed to upload Telegram file");
                        let fallback = format!("Failed to upload `{filename}`: {err}");
                        let _ = api.send_message(chat_id, &fallback, None).await;
                    }
                }
                TgOutbound::SendDeliverables {
                    chat_id,
                    files,
                    report,
                } => {
                    let mut failed = Vec::new();
                    for file in files {
                        if let Err(reason) =
                            check_upload_size(file.size_bytes, TELEGRAM_MAX_UPLOAD_BYTES)
                        {
                            failed.push(format!("{}: {reason}", file.filename));
                            let _ = api
                                .send_message(
                                    chat_id,
                                    &format_deliverable_fallback(&file, &reason),
                                    None,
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
                                            chat_id,
                                            &format_deliverable_fallback(&file, &err.to_string()),
                                            None,
                                        )
                                        .await;
                                    continue;
                                }
                            };
                        let actual_size = bytes.len() as u64;
                        if let Err(reason) =
                            check_upload_size(actual_size, TELEGRAM_MAX_UPLOAD_BYTES)
                        {
                            failed.push(format!("{}: {reason}", file.filename));
                            let _ = api
                                .send_message(
                                    chat_id,
                                    &format_deliverable_fallback(&file, &reason),
                                    None,
                                )
                                .await;
                            continue;
                        }
                        let upload_res = if file.kind == DeliverableKind::Image
                            && should_send_telegram_as_photo(
                                &file.filename,
                                &file.mime_type,
                                actual_size,
                            ) {
                            api.send_photo_bytes(
                                chat_id,
                                &file.filename,
                                &file.mime_type,
                                &bytes,
                                Some(&file.filename),
                            )
                            .await
                        } else {
                            api.send_document_bytes(
                                chat_id,
                                &file.filename,
                                &file.mime_type,
                                &bytes,
                                Some(&file.filename),
                            )
                            .await
                        };
                        if let Err(err) = upload_res {
                            warn!(
                                chat_id,
                                filename = %file.filename,
                                error = %err,
                                "failed to upload Telegram deliverable; sending text fallback"
                            );
                            failed.push(format!("{}: {err}", file.filename));
                            let _ = api
                                .send_message(
                                    chat_id,
                                    &format_deliverable_fallback(&file, &err.to_string()),
                                    None,
                                )
                                .await;
                        }
                    }
                    if let Some(report) = report {
                        let _ = report.send(failed);
                    }
                }
                TgOutbound::AnswerCallback {
                    callback_query_id,
                    text,
                } => {
                    if let Err(err) = api
                        .answer_callback_query(&callback_query_id, text.as_deref())
                        .await
                    {
                        warn!(error = %err, "failed to answer Telegram callback_query");
                    }
                }
            }
        }
    })
}
