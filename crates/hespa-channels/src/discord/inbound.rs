use super::*;

impl DiscordBridgeState {
    pub(super) async fn handle_discord_message(&mut self, msg: DiscordMessageCreate) {
        if msg.author.bot == Some(true) {
            return;
        }
        if !self.check_authorized(&msg.channel_id) {
            self.request_dm_pairing(&msg).await;
            return;
        }
        if !is_sender_authorized(
            &self.config.allowed_user_ids,
            msg.guild_id.is_none(),
            Some(&msg.author.id),
        ) {
            warn!(channel_id = %msg.channel_id, "rejected Discord message from a user not in allowed_user_ids");
            return;
        }
        self.platform_status.note_inbound();
        // Mention gating: in server channels only messages addressing the bot (and
        // commands) count.
        let addressed = msg.addressed || addresses_hespa_bot(&msg.content, &self.bots);
        let gated = self.router.mention_gate_blocks(
            msg.channel_id.trim(),
            Some(&msg.author.id),
            msg.guild_id.is_none(),
            addressed,
        );
        // Commands and answers to open prompts still count; attachments and other text do not.
        if gated && !msg.attachments.is_empty() {
            debug!(channel_id = %msg.channel_id, "ignoring a server message that does not address the bot");
            return;
        }
        self.channel_is_dm
            .insert(msg.channel_id.trim().to_owned(), msg.guild_id.is_none());
        // Chatter only let through to answer a prompt must not become the routed sender.
        if !gated || msg.content.trim_start().starts_with('/') {
            self.router
                .note_sender(msg.channel_id.trim(), Some(&msg.author.id));
        }
        if msg.guild_id.is_none() {
            self.continuity
                .note_dm_user(msg.channel_id.trim(), &msg.author.id);
        }

        let trimmed = msg.content.trim();

        // Download and forward ALL incoming Discord attachments (images, PDFs, Office docs, audio, video, archives, text).
        if !msg.attachments.is_empty() {
            self.handle_discord_attachments(&msg.channel_id, trimmed, msg.attachments)
                .await;
            return;
        }

        if trimmed.is_empty() {
            return;
        }

        if let Some(cmd) = parse_command(trimmed) {
            if let Some((buffered, attachments)) = self.debouncer.flush_key(&msg.channel_id) {
                self.dispatch_plain_text(&msg.channel_id, &buffered, attachments)
                    .await;
            }
            self.handle_command(&msg.channel_id, cmd).await;
            return;
        }

        let reply_to = msg
            .message_reference
            .as_ref()
            .and_then(|r| r.message_id.as_deref());
        if self
            .try_answer_prompt(&msg.channel_id, reply_to, trimmed)
            .await
        {
            return;
        }
        if gated {
            debug!(channel_id = %msg.channel_id, "ignoring a server message that does not address the bot");
            return;
        }

        if self.debouncer.is_enabled() {
            self.debouncer.push(
                msg.channel_id.clone(),
                trimmed.to_owned(),
                Vec::new(),
                Instant::now(),
            );
            return;
        }

        self.dispatch_plain_text(&msg.channel_id, trimmed, Vec::new())
            .await;
    }

    pub(super) async fn handle_discord_attachments(
        &self,
        channel_id: &str,
        content: &str,
        attachments: Vec<DiscordAttachment>,
    ) {
        let default_bot = self.default_bot_for(channel_id);
        let (target_bot, routed_text) = parse_bot_routing(content, &default_bot);
        let target_bot_owned = target_bot.to_owned();
        let text_owned = routed_text.to_owned();
        let channel_owned = channel_id.to_owned();
        let api = self.api.clone();
        let media_dir = self.media_dir.clone();
        let internal_tx = self.internal_tx.clone();

        tokio::spawn(async move {
            let mut downloaded: Vec<Attachment> = Vec::new();
            let mut warnings: Vec<String> = Vec::new();

            for item in attachments {
                if let Err(reason) = check_upload_size(item.size, MAX_INBOUND_ATTACHMENT_BYTES) {
                    warnings.push(format!("Skipped `{}`: {reason}", item.filename));
                    continue;
                }
                let dest = inbound_attachment_dest(
                    &media_dir,
                    "dc",
                    Some(&item.filename),
                    "attachment.bin",
                );
                match api
                    .download_attachment(&item.url, &dest, MAX_INBOUND_ATTACHMENT_BYTES)
                    .await
                {
                    Ok((saved_path, size_bytes)) => {
                        downloaded.push(build_attachment_from_download(
                            &saved_path,
                            size_bytes,
                            item.content_type.as_deref(),
                        ));
                    }
                    Err(err) => {
                        warn!(
                            channel_id = %channel_owned,
                            filename = %item.filename,
                            error = %err,
                            "failed to download Discord attachment"
                        );
                        warnings.push(format!("Failed to download `{}`: {err}", item.filename));
                    }
                }
            }

            // Voice messages and audio attachments are transcribed (shared voice module).
            let voice = hespa_voice::shared();
            let heard = transcribe_inbound_audio(&voice, &text_owned, downloaded).await;
            warnings.extend(heard.notices);

            if !warnings.is_empty() {
                let _ = internal_tx
                    .send(DiscordInternal::ReplyNotice {
                        channel_id: channel_owned.clone(),
                        text: warnings.join("\n"),
                    })
                    .await;
            }

            if !heard.attachments.is_empty() || !heard.text.is_empty() {
                let _ = internal_tx
                    .send(DiscordInternal::DispatchMessage {
                        channel_id: channel_owned,
                        target_bot: target_bot_owned,
                        text: heard.text,
                        attachments: heard.attachments,
                    })
                    .await;
            }
        });
    }

    pub(super) async fn handle_internal_event(&mut self, event: DiscordInternal) {
        match event {
            DiscordInternal::DispatchMessage {
                channel_id,
                target_bot,
                text,
                attachments,
            } => {
                self.dispatch_to_bot(&channel_id, &target_bot, text, attachments)
                    .await;
            }
            DiscordInternal::ReplyNotice { channel_id, text } => {
                self.reply(&channel_id, text).await;
            }
            DiscordInternal::PermissionMessageSent {
                request_id,
                channel_id,
                message_id,
                prompt_text,
            } => {
                if let Some(note) = self.resolved_permissions.remove(&request_id) {
                    let _ = self
                        .discord_out_tx
                        .send(DiscordOutbound::ClearPermissionButtons {
                            channel_id,
                            message_id,
                            content: Some(compose_message(
                                &prompt_text,
                                Some(&note),
                                DISCORD_CHUNK_LIMIT,
                            )),
                        })
                        .await;
                    return;
                }
                if self.perm_messages.len() >= MAX_SEEN_PERMISSIONS {
                    self.perm_messages.clear();
                }
                self.perm_messages
                    .insert(request_id, (channel_id, message_id, prompt_text));
            }
            DiscordInternal::DeadLetter(dead) => {
                warn!(
                    channel_id = %dead.entry.target,
                    attempts = dead.entry.attempts,
                    reason = %dead.reason,
                    "Discord message undeliverable; reporting to the Inbox"
                );
                let bot = self.default_bot_for(&dead.entry.target);
                if let Some(frame) = dead.inbox_report(ChannelKind::Discord, Some(&bot)) {
                    self.send_ws(frame).await;
                }
            }
        }
    }
}

impl DiscordBridgeState {
    pub(super) async fn dispatch_to_bot(
        &mut self,
        channel_id: &str,
        target_bot: &str,
        text: String,
        attachments: Vec<Attachment>,
    ) {
        self.prune_stale_waiters();
        if !self.connected {
            self.reply(
                channel_id,
                "Hespa daemon is currently disconnected. Please retry once it reconnects.",
            )
            .await;
            return;
        }

        let now = Instant::now();
        if !self.bots_loaded {
            self.note_request_channel(channel_id);
            self.pending_bot_dispatches.push((
                now,
                PendingDispatch {
                    channel_id: channel_id.to_owned(),
                    target_bot: target_bot.to_owned(),
                    text,
                    attachments,
                },
            ));
            self.send_ws(ClientFrame::ListBots).await;
            return;
        }

        let Some(bot) = self.find_bot_by_name(target_bot).cloned() else {
            self.reply(channel_id, self.unknown_bot_hint(target_bot))
                .await;
            return;
        };

        let Some(sessions) = self.sessions_by_bot.get(&bot.id) else {
            self.note_request_channel(channel_id);
            self.pending_session_dispatches
                .entry(bot.id)
                .or_default()
                .push((
                    now,
                    PendingDispatch {
                        channel_id: channel_id.to_owned(),
                        target_bot: bot.name.clone(),
                        text,
                        attachments,
                    },
                ));
            self.send_ws(ClientFrame::ListSessions { bot_id: bot.id })
                .await;
            return;
        };

        let pin = self.session_pin_for(channel_id, &bot.name);
        let active_session = pick_session(
            sessions,
            self.chat_thread(channel_id, bot.id),
            pin.as_deref(),
        )
        .cloned();

        let Some(session) = active_session else {
            self.reply(
                channel_id,
                format!("Bot @{} has no active session available.", bot.name),
            )
            .await;
            return;
        };

        self.note_request_channel(channel_id);
        self.session_origin_channel
            .insert(session.id, channel_id.to_owned());
        self.ensure_subscribed(session.id, session.last_seq).await;
        self.sent_text_in_turn.remove(&session.id);
        self.send_typing(channel_id).await;

        self.send_ws(ClientFrame::SendMessage {
            session_id: session.id,
            delivery_id: Uuid::new_v4(),
            text,
            mode: InboxMode::Queue,
            attachments,
            untrusted: false,
            origin: Some(MessageOrigin::channel(ChannelKind::Discord, channel_id)),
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
