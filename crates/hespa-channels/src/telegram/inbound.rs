use super::*;

impl BridgeState {
    pub(super) async fn handle_telegram_update(&mut self, update: TgUpdate) {
        if let Some(cb) = update.callback_query {
            self.handle_callback_query(cb).await;
            return;
        }
        if let Some(msg) = update.message {
            self.handle_message(msg).await;
        }
    }

    pub(super) async fn handle_callback_query(&mut self, cb: TgCallbackQuery) {
        let chat_id = cb.message.as_ref().map(|m| m.chat.id).unwrap_or(cb.from.id);

        if !self.check_authorized(chat_id) {
            return;
        }
        let chat_type = cb
            .message
            .as_ref()
            .and_then(|m| m.chat.chat_type.as_deref());
        if !self.check_sender(chat_id, chat_type, Some(cb.from.id)) {
            self.answer_callback(
                cb.id,
                Some("You are not allowed to answer this.".to_owned()),
            )
            .await;
            return;
        }

        let Some(raw_data) = cb.data.as_deref() else {
            self.answer_callback(cb.id, Some("Missing callback payload".to_owned()))
                .await;
            return;
        };

        let msg_id = cb.message.as_ref().and_then(|m| m.message_id);

        if let Some((token, action)) = decode_needs_button(raw_data) {
            let Some(item_id) = self.needs_tokens.item_id(token).map(str::to_owned) else {
                self.answer_callback(
                    cb.id,
                    Some("This list is outdated; send /needs again.".to_owned()),
                )
                .await;
                return;
            };
            let label = action.kind().label();
            self.request_needs_act(chat_id, item_id, action).await;
            self.answer_callback(cb.id, Some(format!("{label}…"))).await;
            return;
        }

        if let Some((token, action)) = decode_prompt_action(raw_data) {
            let token = token.to_owned();
            self.handle_prompt_callback(cb.id, chat_id, msg_id, &token, action)
                .await;
            return;
        }

        let Some(parsed) = self.resolve_perm_callback(raw_data) else {
            warn!(data = %raw_data, "invalid or expired Telegram permission callback");
            self.answer_callback(
                cb.id,
                Some("Permission request expired or invalid.".to_owned()),
            )
            .await;
            if let Some(message_id) = msg_id {
                self.clear_reply_markup(chat_id, message_id).await;
            }
            return;
        };

        self.perm_messages.remove(&parsed.request_id);
        self.send_ws(ClientFrame::RespondPermission {
            session_id: parsed.session_id,
            request_id: parsed.request_id,
            behavior: parsed.action.to_behavior(),
        })
        .await;

        self.answer_callback(cb.id, Some(parsed.action.label().to_owned()))
            .await;
        if let Some(message_id) = msg_id {
            self.clear_reply_markup(chat_id, message_id).await;
        }
    }

    /// Whether a message addresses this bot: it replies to one of the bot's messages,
    /// mentions its `@username` or starts with an `@bot` prefix naming a Hespa bot.
    pub(super) fn addresses_bot(&self, msg: &TgMessage) -> bool {
        let replied_to_bot = msg
            .reply_to_message
            .as_ref()
            .and_then(|r| r.from.as_ref())
            .zip(self.api.bot_user_id())
            .is_some_and(|(author, bot_id)| author.id == bot_id);
        let body = msg
            .text
            .as_deref()
            .or(msg.caption.as_deref())
            .unwrap_or_default();
        replied_to_bot
            || self
                .bot_username
                .as_deref()
                .is_some_and(|u| contains_mention(body, &format!("@{u}")))
            || addresses_hespa_bot(body, &self.bots)
    }

    pub(super) async fn handle_message(&mut self, mut msg: TgMessage) {
        let chat_id = msg.chat.id;
        if !self.check_authorized(chat_id) {
            self.request_dm_pairing(&msg.chat).await;
            return;
        }
        if !self.check_sender(
            chat_id,
            msg.chat.chat_type.as_deref(),
            msg.from.as_ref().map(|u| u.id),
        ) {
            return;
        }
        if msg
            .text
            .as_deref()
            .is_some_and(|t| command_for_other_bot(t, self.bot_username.as_deref()))
        {
            debug!(chat_id, "ignoring a command addressed to another bot");
            return;
        }
        let sender = msg.from.as_ref().map(|u| u.id.to_string());
        self.platform_status.note_inbound();
        // Mention gating: in groups only messages addressing the bot (and commands) count.
        let is_dm = msg
            .chat
            .chat_type
            .as_deref()
            .map_or(chat_id > 0, |t| t.eq_ignore_ascii_case("private"));
        let gated = self.router.mention_gate_blocks(
            &chat_id.to_string(),
            sender.as_deref(),
            is_dm,
            self.addresses_bot(&msg),
        );
        // Commands and answers to open prompts still count; media and other text do not.
        if gated && msg.text.is_none() {
            debug!(
                chat_id,
                "ignoring a group message that does not address the bot"
            );
            return;
        }
        if let Some(username) = self.bot_username.as_deref() {
            let mention = format!("@{username}");
            msg.text = msg
                .text
                .map(|t| strip_leading_mention(&t, &mention).to_owned());
            msg.caption = msg
                .caption
                .map(|c| strip_leading_mention(&c, &mention).to_owned());
        }
        // Chatter that is only let through to answer a prompt must not become the routed
        // sender or the message a reply quotes.
        let is_command = msg
            .text
            .as_deref()
            .is_some_and(|t| t.trim_start().starts_with('/'));
        if !gated || is_command {
            self.router
                .note_sender(&chat_id.to_string(), sender.as_deref());
            if let Some(message_id) = msg.message_id {
                self.last_inbound_message.insert(chat_id, message_id);
            }
        }

        // Photo message
        if let Some(photos) = msg.photo
            && !photos.is_empty()
        {
            self.handle_photo_message(chat_id, photos, msg.caption, msg.media_group_id)
                .await;
            return;
        }

        // Voice message
        if let Some(voice) = msg.voice {
            self.handle_voice_message(chat_id, voice, msg.caption).await;
            return;
        }

        // Document attachment (PDF, Office docs, CSV, archives, code, uncompressed images, etc.)
        if let Some(doc) = msg.document {
            self.handle_media_message(
                chat_id,
                doc.file_id,
                doc.file_name,
                doc.mime_type,
                doc.file_size,
                "document.bin",
                "document",
                msg.caption,
                msg.media_group_id,
            )
            .await;
            return;
        }

        // Audio attachment
        if let Some(audio) = msg.audio {
            self.handle_media_message(
                chat_id,
                audio.file_id,
                audio.file_name,
                audio.mime_type,
                audio.file_size,
                "audio.mp3",
                "audio",
                msg.caption,
                msg.media_group_id,
            )
            .await;
            return;
        }

        // Video attachment
        if let Some(video) = msg.video {
            self.handle_media_message(
                chat_id,
                video.file_id,
                video.file_name,
                video.mime_type,
                video.file_size,
                "video.mp4",
                "video",
                msg.caption,
                msg.media_group_id,
            )
            .await;
            return;
        }

        // Location / venue: forwarded as text.
        if let Some(loc_text) = location_text(msg.location.as_ref(), msg.venue.as_ref()) {
            let text = with_reply_context(&loc_text, msg.reply_to_message.as_ref());
            self.dispatch_plain_text(chat_id, &text, Vec::new()).await;
            return;
        }

        // Plain text message
        let Some(text) = msg.text else {
            return;
        };

        if let Some(cmd) = parse_command(&text) {
            if let Some((buffered, attachments)) = self.debouncer.flush_key(&chat_id) {
                self.dispatch_plain_text(chat_id, &buffered, attachments)
                    .await;
            }
            self.handle_command(chat_id, cmd).await;
            return;
        }

        let reply_to = msg.reply_to_message.as_ref().map(|r| r.message_id);
        if self.try_answer_prompt(chat_id, reply_to, &text).await {
            return;
        }
        if gated {
            debug!(
                chat_id,
                "ignoring a group message that does not address the bot"
            );
            return;
        }
        // Replying to an earlier message quotes it, so the agent knows what is meant.
        let text = with_reply_context(&text, msg.reply_to_message.as_ref());

        if self.debouncer.is_enabled() {
            self.debouncer
                .push(chat_id, text, Vec::new(), Instant::now());
            return;
        }

        self.dispatch_plain_text(chat_id, &text, Vec::new()).await;
    }

    pub(super) async fn handle_photo_message(
        &self,
        chat_id: i64,
        photos: Vec<TgPhotoSize>,
        caption: Option<String>,
        album: Option<String>,
    ) {
        let Some(largest) = photos.into_iter().max_by_key(|p| {
            p.file_size
                .unwrap_or_else(|| u64::from(p.width) * u64::from(p.height))
        }) else {
            return;
        };

        let api = self.api.clone();
        let media_dir = self.media_dir.clone();
        let default_bot = self.default_bot_for(chat_id);
        let internal_tx = self.internal_tx.clone();

        tokio::spawn(async move {
            let dest = media_dir.join(format!("tg-photo-{}.jpg", Uuid::new_v4()));
            match api.download_file(&largest.file_id, &dest).await {
                Ok((saved_path, size_bytes)) => {
                    let raw_caption = caption.as_deref().unwrap_or_default();
                    let (target_bot, routed_text) = parse_bot_routing(raw_caption, &default_bot);
                    let attachment =
                        build_attachment_from_download(&saved_path, size_bytes, Some("image/jpeg"));
                    let _ = internal_tx
                        .send(BridgeInternal::DispatchMessage {
                            chat_id,
                            target_bot: target_bot.to_owned(),
                            text: routed_text.to_owned(),
                            attachments: vec![attachment],
                            album,
                        })
                        .await;
                }
                Err(err) => {
                    warn!(chat_id, error = %err, "failed to download Telegram photo");
                    let _ = internal_tx
                        .send(BridgeInternal::ReplyNotice {
                            chat_id,
                            text: format!("Failed to download photo: {err}"),
                        })
                        .await;
                }
            }
        });
    }

    /// Voice notes arrive as Opus in OGG; they go through the shared voice transcriber.
    pub(super) async fn handle_voice_message(
        &self,
        chat_id: i64,
        voice: TgVoice,
        caption: Option<String>,
    ) {
        self.handle_media_message(
            chat_id,
            voice.file_id,
            None,
            Some(voice.mime_type.unwrap_or_else(|| "audio/ogg".to_owned())),
            voice.file_size,
            "voice.ogg",
            "voice message",
            caption,
            None,
        )
        .await;
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn handle_media_message(
        &self,
        chat_id: i64,
        file_id: String,
        file_name: Option<String>,
        mime_type: Option<String>,
        file_size: Option<u64>,
        fallback_name: &'static str,
        kind_label: &'static str,
        caption: Option<String>,
        album: Option<String>,
    ) {
        if let Some(size) = file_size
            && let Err(reason) = check_upload_size(size, MAX_INBOUND_ATTACHMENT_BYTES)
        {
            self.reply(
                chat_id,
                format!("Skipping Telegram {kind_label} attachment: {reason}"),
            )
            .await;
            return;
        }

        let api = self.api.clone();
        let media_dir = self.media_dir.clone();
        let default_bot = self.default_bot_for(chat_id);
        let internal_tx = self.internal_tx.clone();

        tokio::spawn(async move {
            let dest =
                inbound_attachment_dest(&media_dir, "tg", file_name.as_deref(), fallback_name);
            match api.download_file(&file_id, &dest).await {
                Ok((saved_path, size_bytes)) => {
                    let attachment = build_attachment_from_download(
                        &saved_path,
                        size_bytes,
                        mime_type.as_deref(),
                    );
                    let voice = hespa_voice::shared();
                    let heard = transcribe_inbound_audio(
                        &voice,
                        caption.as_deref().unwrap_or_default(),
                        vec![attachment],
                    )
                    .await;
                    for text in heard.notices {
                        let _ = internal_tx
                            .send(BridgeInternal::ReplyNotice { chat_id, text })
                            .await;
                    }
                    if heard.text.is_empty() && heard.attachments.is_empty() {
                        return;
                    }
                    let (target_bot, routed_text) = parse_bot_routing(&heard.text, &default_bot);
                    let _ = internal_tx
                        .send(BridgeInternal::DispatchMessage {
                            chat_id,
                            target_bot: target_bot.to_owned(),
                            text: routed_text.to_owned(),
                            attachments: heard.attachments,
                            album,
                        })
                        .await;
                }
                Err(err) => {
                    warn!(chat_id, kind = kind_label, error = %err, "failed to download Telegram attachment");
                    let _ = internal_tx
                        .send(BridgeInternal::ReplyNotice {
                            chat_id,
                            text: format!("Failed to download {kind_label}: {err}"),
                        })
                        .await;
                }
            }
        });
    }

    pub(super) async fn handle_internal_event(&mut self, event: BridgeInternal) {
        match event {
            BridgeInternal::DispatchMessage {
                chat_id,
                target_bot,
                text,
                attachments,
                album: Some(album),
            } => {
                self.collect_album_item(
                    chat_id,
                    album,
                    target_bot,
                    text,
                    attachments,
                    Instant::now(),
                );
            }
            BridgeInternal::DispatchMessage {
                chat_id,
                target_bot,
                text,
                attachments,
                album: None,
            } => {
                self.dispatch_to_bot(chat_id, &target_bot, text, attachments)
                    .await;
            }
            BridgeInternal::ReplyNotice { chat_id, text } => {
                self.reply(chat_id, text).await;
            }
            BridgeInternal::PermissionMessageSent {
                request_id,
                chat_id,
                message_id,
                prompt_text,
            } => {
                if let Some(note) = self.resolved_permissions.remove(&request_id) {
                    match note {
                        Some(note) => {
                            self.edit_message(
                                chat_id,
                                message_id,
                                compose_message(&prompt_text, Some(&note), TELEGRAM_CHUNK_LIMIT),
                                None,
                            )
                            .await;
                        }
                        None => self.clear_reply_markup(chat_id, message_id).await,
                    }
                    return;
                }
                if self.perm_messages.len() >= MAX_SEEN_PERMISSIONS {
                    self.perm_messages.clear();
                }
                self.perm_messages
                    .insert(request_id.clone(), (chat_id, message_id, prompt_text));
                // Progress collected while the prompt was in flight.
                if self
                    .prompts
                    .get(&request_id)
                    .and_then(|p| p.status_text(TextStyle::Plain))
                    .is_some()
                {
                    self.refresh_prompt_message(&request_id).await;
                }
            }
            BridgeInternal::BotUsername(username) => {
                debug!(%username, "Telegram bot identity known");
                self.bot_username = Some(username);
            }
            BridgeInternal::DeadLetter(dead) => {
                warn!(
                    chat_id = %dead.entry.target,
                    attempts = dead.entry.attempts,
                    reason = %dead.reason,
                    "Telegram message undeliverable; reporting to the Inbox"
                );
                let bot = dead.entry.target.trim().parse::<i64>().map_or_else(
                    |_| self.config.default_bot.clone(),
                    |c| self.default_bot_for(c),
                );
                if let Some(frame) = dead.inbox_report(ChannelKind::Telegram, Some(&bot)) {
                    self.send_ws(frame).await;
                }
            }
        }
    }
}

impl BridgeState {
    pub(super) async fn dispatch_to_bot(
        &mut self,
        chat_id: i64,
        target_bot: &str,
        text: String,
        attachments: Vec<Attachment>,
    ) {
        self.prune_stale_waiters();
        if !self.connected {
            self.reply(
                chat_id,
                "Hespa daemon is currently disconnected. Please retry once it reconnects.",
            )
            .await;
            return;
        }

        let now = Instant::now();
        if !self.bots_loaded {
            self.note_request_chat(chat_id);
            self.pending_bot_dispatches.push((
                now,
                PendingDispatch {
                    chat_id,
                    target_bot: target_bot.to_owned(),
                    text,
                    attachments,
                },
            ));
            self.send_ws(ClientFrame::ListBots).await;
            return;
        }

        let Some(bot) = self.find_bot_by_name(target_bot).cloned() else {
            self.reply(chat_id, self.unknown_bot_hint(target_bot)).await;
            return;
        };

        let Some(sessions) = self.sessions_by_bot.get(&bot.id) else {
            self.note_request_chat(chat_id);
            self.pending_session_dispatches
                .entry(bot.id)
                .or_default()
                .push((
                    now,
                    PendingDispatch {
                        chat_id,
                        target_bot: bot.name.clone(),
                        text,
                        attachments,
                    },
                ));
            self.send_ws(ClientFrame::ListSessions { bot_id: bot.id })
                .await;
            return;
        };

        let pin = self.session_pin_for(chat_id, &bot.name);
        let active_session =
            pick_session(sessions, self.chat_thread(chat_id, bot.id), pin.as_deref()).cloned();

        let Some(session) = active_session else {
            self.reply(
                chat_id,
                format!("Bot @{} has no active session available.", bot.name),
            )
            .await;
            return;
        };

        self.note_request_chat(chat_id);
        self.session_origin_chat.insert(session.id, chat_id);
        // The turn's first reply quotes the message that started it (the newest one; for a
        // debounced burst, its last message).
        match self.last_inbound_message.get(&chat_id) {
            Some(&message_id) => {
                self.pending_quote.insert(session.id, (chat_id, message_id));
            }
            None => {
                self.pending_quote.remove(&session.id);
            }
        }
        self.ensure_subscribed(session.id, session.last_seq).await;
        self.sent_text_in_turn.remove(&session.id);
        self.send_typing(chat_id).await;

        self.send_ws(ClientFrame::SendMessage {
            session_id: session.id,
            delivery_id: Uuid::new_v4(),
            text,
            mode: InboxMode::Queue,
            attachments,
            untrusted: false,
            origin: Some(MessageOrigin::channel(
                ChannelKind::Telegram,
                chat_id.to_string(),
            )),
        })
        .await;
    }

    pub(super) async fn ensure_subscribed(&mut self, session_id: Uuid, fallback_seq: i64) {
        if self.subscribed_sessions.insert(session_id) {
            let after_seq = self
                .session_last_seq
                .get(&session_id)
                .copied()
                .unwrap_or(fallback_seq);
            self.send_ws(ClientFrame::Subscribe {
                session_id,
                after_seq,
                tail: None,
            })
            .await;
        }
    }
}
