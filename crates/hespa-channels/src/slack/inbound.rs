use super::*;

/// Remembered channel threads the bot was addressed in (cleared when full).
const MAX_ENGAGED_THREADS: usize = 2048;
/// Recently handled messages remembered to drop Slack's duplicate events.
const MAX_HANDLED_MESSAGES: usize = 512;

impl SlackBridgeState {
    pub(super) async fn handle_slack_message(&mut self, msg: SlackInboundMessage) {
        if !self.check_authorized(&msg.channel_id) {
            self.request_dm_pairing(&msg).await;
            return;
        }
        let sender = Some(&msg.user_id).filter(|u| !u.trim().is_empty());
        if !is_sender_authorized(&self.config.allowed_user_ids, msg.is_dm(), sender) {
            warn!(channel_id = %msg.channel_id, "rejected Slack message from a user not in allowed_user_ids");
            return;
        }
        self.platform_status.note_inbound();
        // Mention gating: in channels only messages addressing the bot (and commands) count.
        let cleaned_text = strip_slack_mentions(&msg.text);
        let channel_key = msg.channel_id.trim().to_owned();
        let in_engaged_thread = msg.thread_ts.as_ref().is_some_and(|t| {
            self.engaged_threads
                .contains(&(channel_key.clone(), t.clone()))
        });
        let addressed =
            msg.addressed || in_engaged_thread || addresses_hespa_bot(cleaned_text, &self.bots);
        if addressed
            && !msg.is_dm()
            && let Some(thread) = msg.reply_thread_ts()
        {
            if self.engaged_threads.len() >= MAX_ENGAGED_THREADS {
                self.engaged_threads.clear();
            }
            self.engaged_threads.insert((channel_key, thread));
        }
        let gated = self.router.mention_gate_blocks(
            msg.channel_id.trim(),
            Some(&msg.user_id),
            msg.is_dm(),
            addressed,
        );
        // The second event of the same message (`message` + `app_mention`). A gated first
        // event is not remembered, so the addressed `app_mention` still counts.
        if !msg.ts.is_empty() {
            let key = (msg.channel_id.trim().to_owned(), msg.ts.clone());
            if self.handled_messages.contains(&key) {
                debug!(channel_id = %msg.channel_id, "ignoring a duplicate Slack event");
                return;
            }
            if !gated {
                if self.handled_messages.len() >= MAX_HANDLED_MESSAGES {
                    self.handled_messages.pop_front();
                }
                self.handled_messages.push_back(key);
            }
        }
        // Commands and answers to open prompts still count; files and other text do not.
        if gated && !msg.files.is_empty() {
            debug!(channel_id = %msg.channel_id, "ignoring a channel message that does not address the bot");
            return;
        }
        // Chatter only let through to answer a prompt must not become the routed sender.
        if !gated || cleaned_text.starts_with('/') {
            self.router
                .note_sender(msg.channel_id.trim(), Some(&msg.user_id));
        }
        if msg.is_dm() {
            self.continuity
                .note_dm_user(msg.channel_id.trim(), &msg.user_id);
        }

        let target = SlackTarget::new(msg.channel_id.clone(), msg.reply_thread_ts());
        let cleaned = strip_slack_mentions(&msg.text);
        if !msg.files.is_empty() && self.inbound_media.is_some() {
            if let Some((buffered, attachments)) = self.debouncer.flush_key(&target) {
                self.dispatch_plain_text(&target, &buffered, attachments)
                    .await;
            }
            self.spawn_file_dispatch(target, cleaned.to_owned(), msg.files.clone());
            return;
        }
        if cleaned.is_empty() {
            return;
        }

        if let Some(cmd) = parse_command(cleaned) {
            if let Some((buffered, attachments)) = self.debouncer.flush_key(&target) {
                self.dispatch_plain_text(&target, &buffered, attachments)
                    .await;
            }
            self.handle_command(&target, cmd).await;
            return;
        }

        if self.try_answer_prompt(&msg, cleaned).await {
            return;
        }
        if gated {
            debug!(channel_id = %msg.channel_id, "ignoring a channel message that does not address the bot");
            return;
        }

        if self.debouncer.is_enabled() {
            self.debouncer
                .push(target, cleaned.to_owned(), Vec::new(), Instant::now());
            return;
        }

        self.dispatch_plain_text(&target, cleaned, Vec::new()).await;
    }

    pub(super) async fn dispatch_plain_text(
        &mut self,
        target: &SlackTarget,
        text: &str,
        attachments: Vec<Attachment>,
    ) {
        let default_bot = self.default_bot_for(&target.channel_id);
        let (target_bot, body) = parse_bot_routing(text, &default_bot);
        if body.is_empty() && attachments.is_empty() {
            self.reply(
                target,
                format!("Please include a message after @{target_bot}."),
            )
            .await;
            return;
        }
        if let Some(hub) = crate::common::hub_target(target_bot) {
            match crate::common::hub_ack(&hub, !attachments.is_empty()) {
                Ok(ack) => {
                    self.send_ws(crate::common::hub_send_frame(
                        &hub,
                        body,
                        ChannelKind::Slack,
                        &target.channel_id,
                    ))
                    .await;
                    self.reply(target, ack).await;
                }
                Err(msg) => self.reply(target, msg).await,
            }
            return;
        }
        let bot_owned = target_bot.to_owned();
        let body_owned = body.to_owned();
        self.dispatch_to_bot(target, &bot_owned, body_owned, attachments)
            .await;
    }

    pub(super) async fn dispatch_to_bot(
        &mut self,
        target: &SlackTarget,
        bot_name: &str,
        text: String,
        attachments: Vec<Attachment>,
    ) {
        if !self.connected {
            self.reply(target, "Hespa daemon is currently disconnected.")
                .await;
            return;
        }
        let now = Instant::now();
        if !self.bots_loaded {
            self.pending_bot_dispatches.push((
                now,
                PendingDispatch {
                    target: target.clone(),
                    bot_name: bot_name.to_owned(),
                    text,
                    attachments,
                },
            ));
            self.send_ws(ClientFrame::ListBots).await;
            return;
        }
        let Some(bot) = self.find_bot_by_name(bot_name).cloned() else {
            self.reply(target, self.unknown_bot_hint(bot_name)).await;
            return;
        };
        let Some(sessions) = self.sessions_by_bot.get(&bot.id) else {
            self.pending_session_dispatches
                .entry(bot.id)
                .or_default()
                .push((
                    now,
                    PendingDispatch {
                        target: target.clone(),
                        bot_name: bot_name.to_owned(),
                        text,
                        attachments,
                    },
                ));
            self.send_ws(ClientFrame::ListSessions { bot_id: bot.id })
                .await;
            return;
        };
        let pin = self.session_pin_for(&target.channel_id, &bot.name);
        let Some(session) = pick_session(
            sessions,
            self.chat_thread(&target.channel_id, bot.id),
            pin.as_deref(),
        )
        .cloned() else {
            self.reply(target, format!("Bot @{} has no active session.", bot.name))
                .await;
            return;
        };

        self.note_request_target(target);
        self.session_origin_target
            .insert(session.id, target.clone());
        self.session_chat_targets
            .entry(session.id)
            .or_default()
            .insert(target.channel_id.clone(), target.clone());
        if self.subscribed_sessions.insert(session.id) {
            let after_seq = self.session_last_seq.get(&session.id).copied().unwrap_or(0);
            self.send_ws(ClientFrame::Subscribe {
                session_id: session.id,
                after_seq,
                tail: None,
            })
            .await;
        }
        self.send_ws(ClientFrame::SendMessage {
            session_id: session.id,
            delivery_id: Uuid::new_v4(),
            text,
            mode: InboxMode::Queue,
            attachments,
            untrusted: false,
            origin: Some(MessageOrigin::channel(
                ChannelKind::Slack,
                target.channel_id.clone(),
            )),
        })
        .await;
    }
}
