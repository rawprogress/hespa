use super::*;

impl DiscordBridgeState {
    pub(super) async fn handle_ws_event(&mut self, event: WsBridgeEvent) {
        match event {
            WsBridgeEvent::Connected => {
                info!("Discord bridge connected to Hespa daemon WebSocket");
                self.connected = true;
                self.platform_status.set_ws_connected(true);
                self.subscribed_sessions.clear();
                let to_resubscribe: Vec<(Uuid, i64)> = self
                    .session_origin_channel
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
                    channel: ChannelKind::Discord,
                })
                .await;
            }
            WsBridgeEvent::Disconnected => {
                warn!("Discord bridge disconnected from Hespa daemon WebSocket; will reconnect");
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
                debug!(%daemon_version, %host_name, "Discord bridge received HelloAck from daemon");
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
                    for (_, channel_id) in waiters {
                        self.reply(&channel_id, text.clone()).await;
                    }
                }

                if !self.pending_bot_dispatches.is_empty() {
                    let queued = std::mem::take(&mut self.pending_bot_dispatches);
                    for (_, item) in queued {
                        self.dispatch_to_bot(
                            &item.channel_id,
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
                    for (_, (channel_id, kind)) in waiters {
                        self.reply(&channel_id, format_bot_updated(&bot, kind))
                            .await;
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
                    for (_, channel_id) in waiters {
                        let text = self.format_threads_list(&channel_id, bot_id);
                        self.reply(&channel_id, text).await;
                    }
                }

                if let Some(queued) = self.pending_session_dispatches.remove(&bot_id) {
                    for (_, item) in queued {
                        self.dispatch_to_bot(
                            &item.channel_id,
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
                    for (_, channel_id) in waiters {
                        self.set_chat_thread(&channel_id, session.bot_id, Some(session.id));
                        self.session_origin_channel
                            .insert(session.id, channel_id.clone());
                        self.ensure_subscribed(session.id, session.last_seq).await;
                        self.reply(
                            &channel_id,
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
                let origin_channel = self.session_origin_channel.get(&session_id).cloned();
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
                    let origin_channel = origin_channel.as_ref().filter(|channel| {
                        self.delivers_to(session_id, channel)
                            || matches!(
                                ev.payload,
                                EventPayload::PermissionDecision { .. }
                                    | EventPayload::PermissionCancelled { .. }
                            )
                    });
                    if is_missed && let Some(channel_id) = origin_channel {
                        match ev.payload {
                            EventPayload::AssistantText { text, .. } => {
                                if !text.trim().is_empty() {
                                    self.reply(channel_id, text).await;
                                }
                            }
                            EventPayload::Deliverables { files } => {
                                self.send_deliverables(channel_id, files).await;
                            }
                            EventPayload::ToolImage {
                                file: Some(file), ..
                            } => {
                                self.send_deliverables(channel_id, vec![file]).await;
                            }
                            EventPayload::Error { message } => {
                                if !message.trim().is_empty() {
                                    self.reply(channel_id, format!("Error: {message}")).await;
                                }
                            }
                            EventPayload::GoalStatusChanged {
                                status,
                                turns_used,
                                max_turns,
                                detail,
                            } => {
                                self.reply(
                                    channel_id,
                                    format_goal_status_changed(
                                        status, turns_used, max_turns, &detail, true,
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
                                    channel_id,
                                    format_loop_tick(tick, max_ticks, &detail, true),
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

                if let Some(channel_id) = origin_channel
                    && self.delivers_to(session_id, &channel_id)
                {
                    for perm in pending_permissions {
                        self.forward_permission_request(
                            &channel_id,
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
                    let rendered = format_recalled_memory(&query, &hits, true);
                    for (_, channel_id) in waiters {
                        self.reply(&channel_id, rendered.clone()).await;
                    }
                }
            }
            ServerFrame::GoalUpdated { session_id, goal } => {
                if let Some(waiters) = self.pending_goal_cmds.remove(&session_id) {
                    let rendered = format_goal_updated(goal.as_ref(), true);
                    for (_, channel_id) in waiters {
                        self.reply(&channel_id, rendered.clone()).await;
                    }
                }
            }
            ServerFrame::LoopUpdated {
                session_id,
                session_loop,
            } => {
                if let Some(waiters) = self.pending_loop_cmds.remove(&session_id) {
                    let rendered = format_loop_updated(session_loop.as_ref(), true);
                    for (_, channel_id) in waiters {
                        self.reply(&channel_id, rendered.clone()).await;
                    }
                }
            }
            ServerFrame::NeedsYou { snapshot } => {
                if !self.pending_needs_list.is_empty() {
                    self.needs_tokens.remember(&snapshot.items);
                    let text = format_needs_list(&snapshot, true);
                    let groups = needs_buttons(&snapshot, DISCORD_BUTTON_LABEL_MAX_CHARS);
                    let waiters = std::mem::take(&mut self.pending_needs_list);
                    for (_, channel_id) in waiters {
                        if groups.is_empty() {
                            self.reply(&channel_id, text.clone()).await;
                        } else {
                            let _ = self
                                .discord_out_tx
                                .send(DiscordOutbound::MessageWithComponents {
                                    channel_id,
                                    text: text.clone(),
                                    components: discord_components(groups.clone()),
                                })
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
                    for (_, channel_id) in waiters {
                        self.reply(&channel_id, text.clone()).await;
                    }
                }
            }
            ServerFrame::KanbanBoard { board, tasks } => {
                if !self.pending_kanban_list.is_empty() {
                    let rendered = format_kanban_board(&board, &tasks, &self.bots, true);
                    let waiters = std::mem::take(&mut self.pending_kanban_list);
                    for (_, channel_id) in waiters {
                        self.reply(&channel_id, rendered.clone()).await;
                    }
                }
            }
            ServerFrame::KanbanTaskUpdated { task } => {
                if !self.pending_kanban_create.is_empty() {
                    let rendered = format_kanban_task_updated(&task, true);
                    let waiters = std::mem::take(&mut self.pending_kanban_create);
                    for (_, channel_id) in waiters {
                        self.reply(&channel_id, rendered.clone()).await;
                    }
                }
            }
            ServerFrame::BtwReply {
                session_id,
                question,
                answer,
                error,
            } => {
                let rendered = format_btw_reply(&question, &answer, error.as_deref(), true);
                if let Some(waiters) = self.pending_btw_cmds.remove(&session_id) {
                    for (_, channel_id) in waiters {
                        self.reply(&channel_id, rendered.clone()).await;
                    }
                } else if let Some(channel_id) =
                    self.session_origin_channel.get(&session_id).cloned()
                {
                    self.reply(&channel_id, rendered).await;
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
                    for (_, channel_id) in waiters {
                        self.session_origin_channel
                            .insert(session.id, channel_id.clone());
                        self.ensure_subscribed(session.id, session.last_seq).await;
                        self.reply(
                            &channel_id,
                            format!(
                                "Started background thread **{}** on `@{bot_label}`.",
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
                if let Some(channel_id) = self.session_origin_channel.get(&session_id).cloned() {
                    self.reply(&channel_id, format_handoff_result(target, ok, &detail))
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
                let targets: Vec<String> = self
                    .pending_exports
                    .remove(&session_id)
                    .map(|v| v.into_iter().map(|(_, ch)| ch).collect())
                    .unwrap_or_else(|| {
                        self.session_origin_channel
                            .get(&session_id)
                            .cloned()
                            .into_iter()
                            .collect()
                    });
                for channel_id in targets {
                    self.send_file(
                        &channel_id,
                        filename.clone(),
                        mime.clone(),
                        bytes.clone(),
                        Some(caption.clone()),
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
                    let digest =
                        format_postfach_digest(&item, self.bot_name_by_id(item.bot_id), priority);
                    for channel_id in self.inbox_push_targets().await {
                        self.send_inbox_digest(channel_id, digest.clone()).await;
                    }
                }
            }
            ServerFrame::IdentityLinks { groups } => continuity::set_groups(&groups),
            ServerFrame::ChannelChats {
                channel: ChannelKind::Discord,
                chats,
            } => self.seed_session_chats(chats).await,
            ServerFrame::ChatRetargeted {
                channel: ChannelKind::Discord,
                chat_id,
                bot_id,
                session_id,
            } => {
                self.retarget_chat(chat_id.trim(), bot_id, session_id).await;
            }
            ServerFrame::ChannelDelivery { delivery } => {
                self.handle_channel_delivery(delivery).await;
            }
            ServerFrame::PairingCodes { codes } => {
                for item in codes {
                    if item.channel != ChannelKind::Discord {
                        continue;
                    }
                    let ext = item.external_id.trim().to_owned();
                    if self.pending_pairing_replies.remove(&ext) {
                        self.reply(&ext, format_pairing_reply(ChannelKind::Discord, &item.code))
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
                if approved && channel == ChannelKind::Discord {
                    let ext = external_id.trim().to_owned();
                    self.pending_pairing_replies.remove(&ext);
                    self.pairing_requested_at.remove(&ext);
                    if !ext.is_empty()
                        && !self
                            .config
                            .allowed_channel_ids
                            .iter()
                            .any(|c| c.trim() == ext)
                    {
                        self.config.allowed_channel_ids.push(ext.clone());
                        info!(channel_id = %ext, "added paired Discord channel_id to live allowlist");
                    }
                    // Pairing is only offered in DMs.
                    if !ext.is_empty() {
                        self.channel_is_dm.insert(ext.clone(), true);
                    }
                    self.reply(&ext, "Pairing approved! You can now chat with Hespa bots.")
                        .await;
                }
            }
            ServerFrame::Error { code, message } => {
                warn!(%code, %message, "daemon returned error frame to Discord bridge");
                if let Some((_, channel_id)) = self.last_request_channel.take() {
                    self.reply(&channel_id, format!("Daemon error ({code}): {message}"))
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
        // The channel whose message started the current turn, even when another channel
        // wrote to the session since; else the channel that wrote last.
        let primary = self
            .continuity
            .turn_chat(event.session_id)
            .map(str::to_owned)
            .or_else(|| self.session_origin_channel.get(&event.session_id).cloned());
        if let EventPayload::AssistantText { text, .. } = &event.payload
            && !text.trim().is_empty()
        {
            for mirror in self.mirror_chats(event.session_id, primary.as_deref()) {
                self.reply(&mirror, text.clone()).await;
            }
        }
        let Some(channel_id) = primary else {
            return;
        };
        // The session's current turn came from a local client, a linked identity or
        // another chat: its replies go there (unless this channel mirrors every reply).
        if !self.delivers_to(event.session_id, &channel_id) {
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
                    if self.voice_on(&channel_id) {
                        self.voice_turns.push(event.session_id, &text);
                    }
                    self.reply(&channel_id, text).await;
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
                    &channel_id,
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
                    self.reply(&channel_id, format!("Error: {message}")).await;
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
                    self.reply(&channel_id, format!("Turn error: {text}")).await;
                } else if !is_error && let Some(text) = spoken {
                    self.spawn_voice_reply(&channel_id, text);
                }
            }
            EventPayload::GoalStatusChanged {
                status,
                turns_used,
                max_turns,
                detail,
            } => {
                self.reply(
                    &channel_id,
                    format_goal_status_changed(status, turns_used, max_turns, &detail, true),
                )
                .await;
            }
            EventPayload::LoopTick {
                tick,
                max_ticks,
                detail,
            } => {
                self.reply(
                    &channel_id,
                    format_loop_tick(tick, max_ticks, &detail, true),
                )
                .await;
            }
            // Subagent steps and live task progress are never sent to the chat.
            EventPayload::SubagentActivity { .. } | EventPayload::TaskProgress { .. } => {}
            ref
            payload @ (EventPayload::TaskStarted { .. } | EventPayload::TaskFinished { .. }) => {
                if let Some(line) = format_task_event(payload, true) {
                    self.reply(&channel_id, line).await;
                }
            }
            EventPayload::Deliverables { files } => {
                self.send_deliverables(&channel_id, files).await;
            }
            // Main-thread tool images (screenshots, generated charts) go out as attachments.
            EventPayload::ToolImage {
                file: Some(file), ..
            } => {
                self.send_deliverables(&channel_id, vec![file]).await;
            }
            _ => {}
        }
    }
}
