use super::*;

impl BridgeState {
    pub(super) async fn handle_ws_event(&mut self, event: WsBridgeEvent) {
        match event {
            WsBridgeEvent::Connected => {
                info!("connected to Hespa daemon WebSocket");
                self.connected = true;
                self.platform_status.set_ws_connected(true);
                self.subscribed_sessions.clear();
                let to_resubscribe: Vec<(Uuid, i64)> = self
                    .session_origin_chat
                    .keys()
                    .map(|&sid| {
                        let after_seq = self.session_last_seq.get(&sid).copied().unwrap_or(0);
                        (sid, after_seq)
                    })
                    .collect();
                for (session_id, after_seq) in to_resubscribe {
                    self.subscribed_sessions.insert(session_id);
                    self.send_ws(ClientFrame::Subscribe {
                        session_id,
                        after_seq,
                        tail: None,
                    })
                    .await;
                }
                self.send_ws(ClientFrame::ListChannelChats {
                    channel: ChannelKind::Telegram,
                })
                .await;
            }
            WsBridgeEvent::Disconnected => {
                warn!("disconnected from Hespa daemon WebSocket; will reconnect");
                self.connected = false;
                self.platform_status.set_ws_connected(false);
                self.subscribed_sessions.clear();
            }
            WsBridgeEvent::Frame(frame) => self.handle_server_frame(*frame).await,
        }
    }

    pub(super) async fn handle_server_frame(&mut self, frame: ServerFrame) {
        self.prune_stale_waiters();
        match frame {
            ServerFrame::HelloAck {
                daemon_version,
                claude_version,
                host_name,
                engines,
                active_goals,
                active_loops,
                kanban_open_count,
                hooks_count,
                ..
            } => {
                debug!(%daemon_version, %host_name, "received HelloAck from daemon");
                self.daemon_info = Some(DaemonInfo {
                    daemon_version,
                    host_name,
                    claude_version,
                    engines,
                    active_goals_count: active_goals.len(),
                    active_loops_count: active_loops.len(),
                    kanban_open_count,
                    hooks_count,
                });
            }
            ServerFrame::Bots { bots } => {
                self.bots = bots;
                self.bots_loaded = true;

                let bot_ids: Vec<Uuid> = self.bots.iter().map(|b| b.id).collect();
                for bot_id in bot_ids {
                    if !self.sessions_by_bot.contains_key(&bot_id) {
                        self.send_ws(ClientFrame::ListSessions { bot_id }).await;
                    }
                }

                if !self.pending_bots_cmd.is_empty() {
                    let text = self.format_bots_list();
                    let waiters = std::mem::take(&mut self.pending_bots_cmd);
                    for (_, chat_id) in waiters {
                        self.reply(chat_id, text.clone()).await;
                    }
                }

                if !self.pending_bot_dispatches.is_empty() {
                    let queued = std::mem::take(&mut self.pending_bot_dispatches);
                    for (_, item) in queued {
                        self.dispatch_to_bot(
                            item.chat_id,
                            &item.target_bot,
                            item.text,
                            item.attachments,
                        )
                        .await;
                    }
                }
            }
            ServerFrame::BotCreated { bot, main_session } => {
                self.bots.retain(|b| b.id != bot.id);
                let bot_id = bot.id;
                self.bots.push(bot);
                self.sessions_by_bot.insert(bot_id, vec![main_session]);
            }
            ServerFrame::BotUpdated { bot, .. } => {
                let bot_id = bot.id;
                if let Some(existing) = self.bots.iter_mut().find(|b| b.id == bot_id) {
                    *existing = bot.clone();
                } else {
                    self.bots.push(bot.clone());
                }
                if let Some(waiters) = self.pending_bot_updates.remove(&bot_id) {
                    for (_, (chat_id, kind)) in waiters {
                        self.reply(chat_id, format_bot_updated(&bot, kind)).await;
                    }
                }
            }
            ServerFrame::BotDeleted { bot_id } => {
                self.bots.retain(|b| b.id != bot_id);
                self.sessions_by_bot.remove(&bot_id);
            }
            ServerFrame::Sessions { bot_id, sessions } => {
                for session in &sessions {
                    self.session_last_seq
                        .entry(session.id)
                        .and_modify(|s| *s = (*s).max(session.last_seq))
                        .or_insert(session.last_seq);
                }
                self.sessions_by_bot.insert(bot_id, sessions);

                if let Some(waiters) = self.pending_threads_cmd.remove(&bot_id) {
                    for (_, chat_id) in waiters {
                        let text = self.format_threads_list(chat_id, bot_id);
                        self.reply(chat_id, text).await;
                    }
                }

                if let Some(queued) = self.pending_session_dispatches.remove(&bot_id) {
                    for (_, item) in queued {
                        self.dispatch_to_bot(
                            item.chat_id,
                            &item.target_bot,
                            item.text,
                            item.attachments,
                        )
                        .await;
                    }
                }
            }
            ServerFrame::SessionUpdated { session } => {
                self.session_last_seq
                    .entry(session.id)
                    .and_modify(|s| *s = (*s).max(session.last_seq))
                    .or_insert(session.last_seq);

                let entry = self.sessions_by_bot.entry(session.bot_id).or_default();
                if let Some(existing) = entry.iter_mut().find(|s| s.id == session.id) {
                    *existing = session.clone();
                } else {
                    entry.push(session.clone());
                }

                if session.kind == SessionKind::Thread
                    && let Some(waiters) = self
                        .pending_thread_creates
                        .remove(&(session.bot_id, session.title.clone()))
                {
                    let bot_label = self
                        .bot_name_by_id(session.bot_id)
                        .unwrap_or(&self.config.default_bot)
                        .to_owned();
                    for (_, chat_id) in waiters {
                        self.set_chat_thread(chat_id, session.bot_id, Some(session.id));
                        self.session_origin_chat.insert(session.id, chat_id);
                        self.ensure_subscribed(session.id, session.last_seq).await;
                        self.reply(
                            chat_id,
                            format!(
                                "Opened thread \"{}\" on @{bot_label}. Messages will route here until /main.",
                                session.title
                            ),
                        )
                        .await;
                    }
                }
            }
            ServerFrame::Replay {
                session_id,
                events,
                pending_permissions,
                ..
            } => {
                let prev_seq = self.session_last_seq.get(&session_id).copied().unwrap_or(0);
                let origin_chat = self.session_origin_chat.get(&session_id).copied();
                let pending_ids: Vec<&str> = pending_permissions
                    .iter()
                    .map(|p| p.request_id.as_str())
                    .collect();
                for stale in self.prompts.stale_for_session(session_id, &pending_ids) {
                    self.on_permission_cancelled(stale, "no longer pending")
                        .await;
                }

                for ev in events {
                    let is_missed = ev.seq > prev_seq;
                    if ev.seq > 0 {
                        self.session_last_seq
                            .entry(session_id)
                            .and_modify(|s| *s = (*s).max(ev.seq))
                            .or_insert(ev.seq);
                    }
                    self.continuity.observe(session_id, &ev.payload);
                    let origin_chat = origin_chat.filter(|&chat| {
                        self.delivers_to(session_id, chat)
                            || matches!(
                                ev.payload,
                                EventPayload::PermissionDecision { .. }
                                    | EventPayload::PermissionCancelled { .. }
                            )
                    });
                    if is_missed && let Some(chat_id) = origin_chat {
                        match ev.payload {
                            EventPayload::AssistantText { text, .. } => {
                                if !text.trim().is_empty() {
                                    self.reply(chat_id, text).await;
                                }
                            }
                            EventPayload::Deliverables { files } => {
                                self.send_deliverables(chat_id, files).await;
                            }
                            EventPayload::ToolImage {
                                file: Some(file), ..
                            } => {
                                self.send_deliverables(chat_id, vec![file]).await;
                            }
                            EventPayload::Error { message } => {
                                if !message.trim().is_empty() {
                                    self.reply(chat_id, format!("Error: {message}")).await;
                                }
                            }
                            EventPayload::GoalStatusChanged {
                                status,
                                turns_used,
                                max_turns,
                                detail,
                            } => {
                                self.reply(
                                    chat_id,
                                    format_goal_status_changed(
                                        status, turns_used, max_turns, &detail, false,
                                    ),
                                )
                                .await;
                            }
                            EventPayload::LoopTick {
                                tick,
                                max_ticks,
                                detail,
                            } => {
                                self.reply(
                                    chat_id,
                                    format_loop_tick(tick, max_ticks, &detail, false),
                                )
                                .await;
                            }
                            EventPayload::PermissionDecision {
                                request_id,
                                behavior,
                            } => {
                                self.on_permission_decision(request_id, &behavior).await;
                            }
                            EventPayload::PermissionCancelled { request_id, reason } => {
                                self.on_permission_cancelled(request_id, &reason).await;
                            }
                            _ => {}
                        }
                    }
                }
                if let Some(chat_id) = origin_chat
                    && self.delivers_to(session_id, chat_id)
                {
                    for perm in pending_permissions {
                        self.forward_permission_request(
                            chat_id,
                            session_id,
                            perm.request_id,
                            &perm.tool_name,
                            perm.description.as_deref(),
                            &perm.input,
                            &perm.suggestions,
                        )
                        .await;
                    }
                }
            }
            ServerFrame::Event { event } => self.handle_session_event(event).await,
            ServerFrame::MemoryRecalled { query, hits } => {
                if let Some(waiters) = self.pending_memory_recalls.remove(&query) {
                    let rendered = format_recalled_memory(&query, &hits, false);
                    for (_, chat_id) in waiters {
                        self.reply(chat_id, rendered.clone()).await;
                    }
                }
            }
            ServerFrame::GoalUpdated { session_id, goal } => {
                if let Some(waiters) = self.pending_goal_cmds.remove(&session_id) {
                    let rendered = format_goal_updated(goal.as_ref(), false);
                    for (_, chat_id) in waiters {
                        self.reply(chat_id, rendered.clone()).await;
                    }
                }
            }
            ServerFrame::LoopUpdated {
                session_id,
                session_loop,
            } => {
                if let Some(waiters) = self.pending_loop_cmds.remove(&session_id) {
                    let rendered = format_loop_updated(session_loop.as_ref(), false);
                    for (_, chat_id) in waiters {
                        self.reply(chat_id, rendered.clone()).await;
                    }
                }
            }
            ServerFrame::NeedsYou { snapshot } => {
                if !self.pending_needs_list.is_empty() {
                    self.needs_tokens.remember(&snapshot.items);
                    let text = format_needs_list(&snapshot, false);
                    let groups = needs_buttons(&snapshot, TELEGRAM_BUTTON_LABEL_MAX_CHARS);
                    let waiters = std::mem::take(&mut self.pending_needs_list);
                    for (_, chat_id) in waiters {
                        if groups.is_empty() {
                            self.reply(chat_id, text.clone()).await;
                        } else {
                            self.reply_with_markup(
                                chat_id,
                                text.clone(),
                                needs_keyboard(groups.clone()),
                                None,
                            )
                            .await;
                        }
                    }
                }
            }
            ServerFrame::NeedsYouActed {
                item_id, detail, ..
            } => {
                if let Some(waiters) = self.pending_needs_acts.remove(&item_id) {
                    let text = format_needs_acted(&item_id, &detail);
                    for (_, chat_id) in waiters {
                        self.reply(chat_id, text.clone()).await;
                    }
                }
            }
            ServerFrame::KanbanBoard { board, tasks } => {
                if !self.pending_kanban_list.is_empty() {
                    let rendered = format_kanban_board(&board, &tasks, &self.bots, false);
                    let waiters = std::mem::take(&mut self.pending_kanban_list);
                    for (_, chat_id) in waiters {
                        self.reply(chat_id, rendered.clone()).await;
                    }
                }
            }
            ServerFrame::KanbanTaskUpdated { task } => {
                if !self.pending_kanban_create.is_empty() {
                    let rendered = format_kanban_task_updated(&task, false);
                    let waiters = std::mem::take(&mut self.pending_kanban_create);
                    for (_, chat_id) in waiters {
                        self.reply(chat_id, rendered.clone()).await;
                    }
                }
            }
            ServerFrame::BtwReply {
                session_id,
                question,
                answer,
                error,
            } => {
                let rendered = format_btw_reply(&question, &answer, error.as_deref(), false);
                if let Some(waiters) = self.pending_btw_cmds.remove(&session_id) {
                    for (_, chat_id) in waiters {
                        self.reply(chat_id, rendered.clone()).await;
                    }
                } else if let Some(&chat_id) = self.session_origin_chat.get(&session_id) {
                    self.reply(chat_id, rendered).await;
                }
            }
            ServerFrame::BackgroundStarted { session } => {
                self.session_last_seq
                    .entry(session.id)
                    .and_modify(|s| *s = (*s).max(session.last_seq))
                    .or_insert(session.last_seq);
                let entry = self.sessions_by_bot.entry(session.bot_id).or_default();
                if let Some(existing) = entry.iter_mut().find(|s| s.id == session.id) {
                    *existing = session.clone();
                } else {
                    entry.push(session.clone());
                }

                if let Some(waiters) = self.pending_bg_starts.remove(&session.bot_id) {
                    let bot_label = self
                        .bot_name_by_id(session.bot_id)
                        .unwrap_or(&self.config.default_bot)
                        .to_owned();
                    for (_, chat_id) in waiters {
                        self.session_origin_chat.insert(session.id, chat_id);
                        self.ensure_subscribed(session.id, session.last_seq).await;
                        self.reply(
                            chat_id,
                            format!(
                                "Started background thread \"{}\" on @{bot_label}.",
                                session.title
                            ),
                        )
                        .await;
                    }
                }
            }
            ServerFrame::HandoffResult {
                session_id,
                target,
                ok,
                detail,
            } => {
                if let Some(&chat_id) = self.session_origin_chat.get(&session_id) {
                    self.reply(chat_id, format_handoff_result(target, ok, &detail))
                        .await;
                }
            }
            ServerFrame::SessionExported {
                session_id,
                format,
                filename,
                content,
                redacted_count,
            } => {
                let caption = format_export_caption(format, redacted_count);
                let mime = export_mime_type(format).to_owned();
                let bytes = content.into_bytes();
                let targets: Vec<i64> = self
                    .pending_exports
                    .remove(&session_id)
                    .map(|v| v.into_iter().map(|(_, c)| c).collect())
                    .unwrap_or_else(|| {
                        self.session_origin_chat
                            .get(&session_id)
                            .copied()
                            .into_iter()
                            .collect()
                    });
                for chat_id in targets {
                    self.send_file(
                        chat_id,
                        filename.clone(),
                        mime.clone(),
                        bytes.clone(),
                        Some(caption.clone()),
                        false,
                    )
                    .await;
                }
            }
            ServerFrame::PostfachAdded {
                item,
                push,
                priority,
            } => {
                if push && self.config.push_postfach {
                    let bot_name = self.bot_name_by_id(item.bot_id);
                    let digest = format_postfach_digest(&item, bot_name, priority);
                    for chat_id in self.inbox_push_targets() {
                        self.send_inbox_digest(chat_id, digest.clone()).await;
                    }
                }
            }
            ServerFrame::ChannelDelivery { delivery } => {
                self.handle_channel_delivery(delivery).await;
            }
            ServerFrame::IdentityLinks { groups } => continuity::set_groups(&groups),
            ServerFrame::ChannelChats {
                channel: ChannelKind::Telegram,
                chats,
            } => self.seed_session_chats(chats).await,
            ServerFrame::ChatRetargeted {
                channel: ChannelKind::Telegram,
                chat_id,
                bot_id,
                session_id,
            } => {
                if let Ok(chat_id) = chat_id.trim().parse::<i64>() {
                    self.retarget_chat(chat_id, bot_id, session_id).await;
                }
            }
            ServerFrame::PairingCodes { codes } => {
                for item in codes {
                    if item.channel != ChannelKind::Telegram {
                        continue;
                    }
                    if let Ok(chat_id) = item.external_id.trim().parse::<i64>()
                        && self.pending_pairing_replies.remove(&chat_id)
                    {
                        self.reply(
                            chat_id,
                            format_pairing_reply(ChannelKind::Telegram, &item.code),
                        )
                        .await;
                    }
                }
            }
            ServerFrame::PairingResolved {
                approved,
                channel,
                external_id,
                ..
            } => {
                if approved
                    && channel == ChannelKind::Telegram
                    && let Ok(chat_id) = external_id.trim().parse::<i64>()
                {
                    self.pending_pairing_replies.remove(&chat_id);
                    self.pairing_requested_at.remove(&chat_id);
                    if !self.config.allowed_chat_ids.contains(&chat_id) {
                        self.config.allowed_chat_ids.push(chat_id);
                        info!(chat_id, "added paired Telegram chat_id to live allowlist");
                    }
                    self.reply(
                        chat_id,
                        "Pairing approved! You can now chat with Hespa bots.",
                    )
                    .await;
                }
            }
            ServerFrame::Error { code, message } => {
                warn!(%code, %message, "daemon returned error frame");
                if let Some((_, chat_id)) = self.last_request_chat.take() {
                    self.reply(chat_id, format!("Daemon error ({code}): {message}"))
                        .await;
                }
            }
            _ => {}
        }
    }

    pub(super) async fn handle_session_event(&mut self, event: SessionEvent) {
        if event.seq > 0 {
            self.session_last_seq
                .entry(event.session_id)
                .and_modify(|s| *s = (*s).max(event.seq))
                .or_insert(event.seq);
        }

        self.continuity.observe(event.session_id, &event.payload);
        // The chat whose message started the current turn, even when another chat wrote
        // to the session since; else the chat that wrote last.
        let primary = self
            .continuity
            .turn_chat(event.session_id)
            .and_then(|chat| chat.parse::<i64>().ok())
            .or_else(|| self.session_origin_chat.get(&event.session_id).copied());
        if let EventPayload::AssistantText { text, .. } = &event.payload
            && !text.trim().is_empty()
        {
            for mirror in self.mirror_chats(event.session_id, primary) {
                self.reply(mirror, text.clone()).await;
            }
        }
        let Some(chat_id) = primary else {
            return;
        };
        // The session's current turn came from a local client, a linked identity or
        // another chat: its replies go there (unless this chat mirrors every reply).
        if !self.delivers_to(event.session_id, chat_id) {
            match event.payload {
                EventPayload::PermissionDecision {
                    request_id,
                    behavior,
                } => self.on_permission_decision(request_id, &behavior).await,
                EventPayload::PermissionCancelled { request_id, reason } => {
                    self.on_permission_cancelled(request_id, &reason).await;
                }
                EventPayload::TurnStarted { .. } | EventPayload::TurnComplete { .. } => {
                    self.sent_text_in_turn.remove(&event.session_id);
                    self.voice_turns.clear(event.session_id);
                }
                _ => {}
            }
            return;
        }

        match event.payload {
            EventPayload::TurnStarted { .. } => {
                self.sent_text_in_turn.remove(&event.session_id);
                self.voice_turns.clear(event.session_id);
            }
            EventPayload::AssistantText { text, .. } => {
                if !text.trim().is_empty() {
                    self.sent_text_in_turn.insert(event.session_id);
                    if self.voice_on(chat_id) {
                        self.voice_turns.push(event.session_id, &text);
                    }
                    self.reply_for_session(event.session_id, chat_id, text)
                        .await;
                }
            }
            EventPayload::PermissionRequest {
                request_id,
                tool_name,
                description,
                input,
                suggestions,
                ..
            } => {
                self.forward_permission_request(
                    chat_id,
                    event.session_id,
                    request_id,
                    &tool_name,
                    description.as_deref(),
                    &input,
                    &suggestions,
                )
                .await;
            }
            EventPayload::PermissionDecision {
                request_id,
                behavior,
            } => {
                self.on_permission_decision(request_id, &behavior).await;
            }
            EventPayload::PermissionCancelled { request_id, reason } => {
                self.on_permission_cancelled(request_id, &reason).await;
            }
            EventPayload::Error { message } => {
                if !message.trim().is_empty() {
                    self.reply(chat_id, format!("Error: {message}")).await;
                }
            }
            EventPayload::TurnComplete {
                is_error,
                result_text,
                ..
            } => {
                let already_sent = self.sent_text_in_turn.remove(&event.session_id);
                let spoken = self.voice_turns.take(event.session_id);
                if is_error
                    && !already_sent
                    && let Some(text) = result_text.filter(|t| !t.trim().is_empty())
                {
                    self.reply_for_session(
                        event.session_id,
                        chat_id,
                        format!("Turn error: {text}"),
                    )
                    .await;
                } else if !is_error && let Some(text) = spoken {
                    self.spawn_voice_reply(chat_id, text);
                }
                self.pending_quote.remove(&event.session_id);
            }
            EventPayload::GoalStatusChanged {
                status,
                turns_used,
                max_turns,
                detail,
            } => {
                self.reply(
                    chat_id,
                    format_goal_status_changed(status, turns_used, max_turns, &detail, false),
                )
                .await;
            }
            EventPayload::LoopTick {
                tick,
                max_ticks,
                detail,
            } => {
                self.reply(chat_id, format_loop_tick(tick, max_ticks, &detail, false))
                    .await;
            }
            // Subagent steps and live task progress are never sent to the chat.
            EventPayload::SubagentActivity { .. } | EventPayload::TaskProgress { .. } => {}
            ref
            payload @ (EventPayload::TaskStarted { .. } | EventPayload::TaskFinished { .. }) => {
                if let Some(line) = format_task_event(payload, false) {
                    self.reply(chat_id, line).await;
                }
            }
            EventPayload::Deliverables { files } => {
                self.send_deliverables(chat_id, files).await;
            }
            // Main-thread tool images (screenshots, generated charts) go out as photos.
            EventPayload::ToolImage {
                file: Some(file), ..
            } => {
                self.send_deliverables(chat_id, vec![file]).await;
            }
            _ => {}
        }
    }
}
