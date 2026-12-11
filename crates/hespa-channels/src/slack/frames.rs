use super::*;

impl SlackBridgeState {
    pub(super) async fn handle_internal_event(&mut self, ev: SlackInternal) {
        match ev {
            SlackInternal::PermissionMessageSent {
                request_id,
                channel_id,
                ts,
                prompt_text,
            } => {
                if let Some(note) = self.resolved_permissions.remove(&request_id) {
                    let (text, blocks) = build_closed_prompt_blocks(&prompt_text, &note);
                    let _ = self
                        .slack_out_tx
                        .send(SlackOutbound::UpdateMessage {
                            channel_id,
                            ts,
                            text,
                            blocks,
                        })
                        .await;
                    return;
                }
                if self.perm_messages.len() >= MAX_SEEN_PERMISSIONS {
                    self.perm_messages.clear();
                }
                self.perm_messages
                    .insert(request_id, (channel_id, ts, prompt_text));
            }
            SlackInternal::DeadLetter(dead) => {
                warn!(
                    channel_id = %dead.entry.target,
                    attempts = dead.entry.attempts,
                    reason = %dead.reason,
                    "Slack message undeliverable; reporting to the Inbox"
                );
                let bot = self.default_bot_for(&dead.entry.target);
                if let Some(frame) = dead.inbox_report(ChannelKind::Slack, Some(&bot)) {
                    self.send_ws(frame).await;
                }
            }
            SlackInternal::DispatchMessage {
                target,
                text,
                attachments,
            } => {
                self.dispatch_plain_text(&target, &text, attachments).await;
            }
            SlackInternal::ReplyNotice { target, text } => {
                self.reply(&target, text).await;
            }
        }
    }

    pub(super) async fn handle_ws_event(&mut self, event: WsBridgeEvent) {
        match event {
            WsBridgeEvent::Connected => {
                info!("Slack bridge connected to Hespa daemon WebSocket");
                self.connected = true;
                self.platform_status.set_ws_connected(true);
                self.subscribed_sessions.clear();
                let to_resubscribe: Vec<(Uuid, i64)> = self
                    .session_origin_target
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
                    channel: ChannelKind::Slack,
                })
                .await;
            }
            WsBridgeEvent::Disconnected => {
                warn!("Slack bridge disconnected from Hespa daemon WebSocket; will reconnect");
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
                host_name,
                engines,
                active_goals,
                active_loops,
                kanban_open_count,
                hooks_count,
                ..
            } => {
                self.daemon_info = Some(DaemonInfo {
                    daemon_version,
                    host_name,
                    engines,
                    active_goals: active_goals.len(),
                    active_loops: active_loops.len(),
                    kanban_open_count,
                    hooks_count,
                });
                self.send_ws(ClientFrame::ListBots).await;
            }
            ServerFrame::Bots { bots } => {
                self.bots = bots;
                self.bots_loaded = true;
                let bot_ids: Vec<Uuid> = self.bots.iter().map(|b| b.id).collect();
                for bot_id in bot_ids {
                    self.send_ws(ClientFrame::ListSessions { bot_id }).await;
                }
                let waiters = std::mem::take(&mut self.pending_bots_cmd);
                if !waiters.is_empty() {
                    let msg = self.format_bots_list();
                    for (_, target) in waiters {
                        self.reply(&target, msg.clone()).await;
                    }
                }
                let pending = std::mem::take(&mut self.pending_bot_dispatches);
                for (_, dispatch) in pending {
                    self.dispatch_to_bot(
                        &dispatch.target,
                        &dispatch.bot_name,
                        dispatch.text,
                        dispatch.attachments,
                    )
                    .await;
                }
            }
            ServerFrame::BotCreated { bot, main_session } => {
                let bot_id = bot.id;
                self.bots.retain(|b| b.id != bot_id);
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
                    for (_, (target, kind)) in waiters {
                        self.reply(&target, format_bot_updated(&bot, kind)).await;
                    }
                }
            }
            ServerFrame::BotDeleted { bot_id } => {
                self.bots.retain(|b| b.id != bot_id);
                self.sessions_by_bot.remove(&bot_id);
            }
            ServerFrame::Sessions { bot_id, sessions } => {
                self.sessions_by_bot.insert(bot_id, sessions.clone());
                if let Some(waiters) = self.pending_threads_cmd.remove(&bot_id) {
                    let bot_name = self.bot_name_by_id(bot_id).unwrap_or("bot").to_owned();
                    let text = format_threads_list(&bot_name, &sessions);
                    for (_, target) in waiters {
                        self.reply(&target, text.clone()).await;
                    }
                }
                if let Some(dispatches) = self.pending_session_dispatches.remove(&bot_id) {
                    for (_, dispatch) in dispatches {
                        self.dispatch_to_bot(
                            &dispatch.target,
                            &dispatch.bot_name,
                            dispatch.text,
                            dispatch.attachments,
                        )
                        .await;
                    }
                }
            }
            ServerFrame::SessionUpdated { session } => {
                let bot_id = session.bot_id;
                let entry = self.sessions_by_bot.entry(bot_id).or_default();
                if let Some(existing) = entry.iter_mut().find(|s| s.id == session.id) {
                    *existing = session.clone();
                } else {
                    entry.push(session.clone());
                }
                let key = (bot_id, session.title.clone());
                if let Some(waiters) = self.pending_thread_creates.remove(&key) {
                    for (_, target) in waiters {
                        self.set_chat_thread(&target.channel_id, bot_id, Some(session.id));
                        self.reply(
                            &target,
                            format!("Switched to thread *{}* (`{}`).", session.title, session.id),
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
                let had_prior_seq = self.session_last_seq.contains_key(&session_id);
                let prev_seq = self.session_last_seq.get(&session_id).copied().unwrap_or(0);
                let pending_ids: Vec<&str> = pending_permissions
                    .iter()
                    .map(|p| p.request_id.as_str())
                    .collect();
                for stale in self.prompts.stale_for_session(session_id, &pending_ids) {
                    self.on_permission_cancelled(stale, "no longer pending")
                        .await;
                }
                let mut max_seq = prev_seq;
                for ev in &events {
                    if ev.seq > max_seq {
                        max_seq = ev.seq;
                    }
                }
                if max_seq > 0 {
                    self.session_last_seq.insert(session_id, max_seq);
                }
                let target = self.session_origin_target.get(&session_id).cloned();
                for ev in &events {
                    self.continuity.observe(session_id, &ev.payload);
                    let Some(target) = target.as_ref() else {
                        continue;
                    };
                    if !had_prior_seq || ev.seq <= prev_seq {
                        continue;
                    }
                    let decision = matches!(
                        ev.payload,
                        EventPayload::PermissionDecision { .. }
                            | EventPayload::PermissionCancelled { .. }
                    );
                    if !decision && !self.delivers_to(session_id, &target.channel_id) {
                        continue;
                    }
                    match &ev.payload {
                        EventPayload::AssistantText { text, .. } if !text.trim().is_empty() => {
                            self.sent_text_in_turn.insert(session_id);
                            self.reply(target, text.clone()).await;
                        }
                        EventPayload::Deliverables { files } if !files.is_empty() => {
                            let _ = self
                                .slack_out_tx
                                .send(SlackOutbound::Deliverables {
                                    channel_id: target.channel_id.clone(),
                                    thread_ts: target.thread_ts.clone(),
                                    files: files.clone(),
                                    report: None,
                                })
                                .await;
                        }
                        EventPayload::ToolImage {
                            file: Some(file), ..
                        } => {
                            let _ = self
                                .slack_out_tx
                                .send(SlackOutbound::Deliverables {
                                    channel_id: target.channel_id.clone(),
                                    thread_ts: target.thread_ts.clone(),
                                    files: vec![file.clone()],
                                    report: None,
                                })
                                .await;
                        }
                        EventPayload::TurnComplete {
                            result_text: Some(text),
                            ..
                        } if !text.trim().is_empty()
                            && !self.sent_text_in_turn.remove(&session_id) =>
                        {
                            self.reply(target, text.clone()).await;
                        }
                        EventPayload::PermissionDecision {
                            request_id,
                            behavior,
                        } => {
                            self.on_permission_decision(request_id.clone(), behavior)
                                .await;
                        }
                        EventPayload::PermissionCancelled { request_id, reason } => {
                            self.on_permission_cancelled(request_id.clone(), reason)
                                .await;
                        }
                        _ => {}
                    }
                }
                if let Some(target) = target
                    && self.delivers_to(session_id, &target.channel_id)
                {
                    for perm in pending_permissions {
                        self.forward_permission_request(
                            &target,
                            session_id,
                            &perm.request_id,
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
                    let msg = format_recalled_memory(&query, &hits, true);
                    for (_, target) in waiters {
                        self.reply(&target, msg.clone()).await;
                    }
                }
            }
            ServerFrame::GoalUpdated { session_id, goal } => {
                if let Some(waiters) = self.pending_goal_cmds.remove(&session_id) {
                    let msg = format_goal_updated(goal.as_ref(), true);
                    for (_, target) in waiters {
                        self.reply(&target, msg.clone()).await;
                    }
                }
            }
            ServerFrame::LoopUpdated {
                session_id,
                session_loop,
            } => {
                if let Some(waiters) = self.pending_loop_cmds.remove(&session_id) {
                    let msg = format_loop_updated(session_loop.as_ref(), true);
                    for (_, target) in waiters {
                        self.reply(&target, msg.clone()).await;
                    }
                }
            }
            ServerFrame::NeedsYou { snapshot } => {
                let waiters = std::mem::take(&mut self.pending_needs_list);
                if !waiters.is_empty() {
                    self.needs_tokens.remember(&snapshot.items);
                    let text = format_needs_list(&snapshot, true);
                    let groups = needs_buttons(&snapshot, SLACK_BUTTON_LABEL_MAX_CHARS);
                    for (_, target) in waiters {
                        if groups.is_empty() {
                            self.reply(&target, text.clone()).await;
                        } else {
                            let _ = self
                                .slack_out_tx
                                .send(SlackOutbound::BlocksMessage {
                                    channel_id: target.channel_id,
                                    thread_ts: target.thread_ts,
                                    fallback_text: text.clone(),
                                    blocks: build_prompt_blocks(&text, "needs", &groups),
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
                    for (_, target) in waiters {
                        self.reply(&target, text.clone()).await;
                    }
                }
            }
            ServerFrame::KanbanBoard { board, tasks } => {
                let waiters = std::mem::take(&mut self.pending_kanban_list);
                if !waiters.is_empty() {
                    let msg = format_kanban_board(&board, &tasks, &self.bots, true);
                    for (_, target) in waiters {
                        self.reply(&target, msg.clone()).await;
                    }
                }
            }
            ServerFrame::KanbanTaskUpdated { task } => {
                let waiters = std::mem::take(&mut self.pending_kanban_create);
                if !waiters.is_empty() {
                    let msg = format_kanban_task_updated(&task, true);
                    for (_, target) in waiters {
                        self.reply(&target, msg.clone()).await;
                    }
                }
            }
            ServerFrame::BtwReply {
                session_id,
                question,
                answer,
                error,
            } => {
                if let Some(waiters) = self.pending_btw_cmds.remove(&session_id) {
                    let msg = format_btw_reply(&question, &answer, error.as_deref(), true);
                    for (_, target) in waiters {
                        self.reply(&target, msg.clone()).await;
                    }
                }
            }
            ServerFrame::BackgroundStarted { session } => {
                let bot_id = session.bot_id;
                let entry = self.sessions_by_bot.entry(bot_id).or_default();
                if let Some(existing) = entry.iter_mut().find(|s| s.id == session.id) {
                    *existing = session.clone();
                } else {
                    entry.push(session.clone());
                }
                if let Some(waiters) = self.pending_bg_starts.remove(&bot_id) {
                    let bot_name = self.bot_name_by_id(bot_id).unwrap_or("bot").to_owned();
                    for (_, target) in waiters {
                        self.session_origin_target
                            .insert(session.id, target.clone());
                        if self.subscribed_sessions.insert(session.id) {
                            self.send_ws(ClientFrame::Subscribe {
                                session_id: session.id,
                                after_seq: 0,
                                tail: None,
                            })
                            .await;
                        }
                        self.reply(
                            &target,
                            format!(
                                "Started background task on @{bot_name}: *{}* (`{}`).",
                                session.title, session.id
                            ),
                        )
                        .await;
                    }
                }
            }
            ServerFrame::HandoffResult {
                session_id,
                target: handoff_target,
                ok,
                detail,
            } => {
                if let Some(target) = self.session_origin_target.get(&session_id).cloned() {
                    self.reply(&target, format_handoff_result(handoff_target, ok, &detail))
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
                if let Some(waiters) = self.pending_exports.remove(&session_id) {
                    let caption = format_export_caption(format, redacted_count);
                    let mime = export_mime_type(format).to_owned();
                    let bytes = content.into_bytes();
                    for (_, target) in waiters {
                        let _ = self
                            .slack_out_tx
                            .send(SlackOutbound::File {
                                channel_id: target.channel_id,
                                thread_ts: target.thread_ts,
                                filename: filename.clone(),
                                mime_type: mime.clone(),
                                bytes: bytes.clone(),
                                caption: Some(caption.clone()),
                            })
                            .await;
                    }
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
                    for channel_id in self.inbox_push_targets() {
                        self.send_inbox_digest(channel_id, digest.clone()).await;
                    }
                }
            }
            ServerFrame::IdentityLinks { groups } => continuity::set_groups(&groups),
            ServerFrame::ChannelChats {
                channel: ChannelKind::Slack,
                chats,
            } => self.seed_session_chats(chats).await,
            ServerFrame::ChatRetargeted {
                channel: ChannelKind::Slack,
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
                    if item.channel != ChannelKind::Slack {
                        continue;
                    }
                    let ext = item.external_id.trim().to_owned();
                    if self.pending_pairing_replies.remove(&ext) {
                        self.reply(
                            &SlackTarget::channel_only(ext),
                            format_pairing_reply(ChannelKind::Slack, &item.code),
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
                if approved && channel == ChannelKind::Slack {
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
                        info!(channel_id = %ext, "added paired Slack channel_id to live allowlist");
                    }
                    self.reply(
                        &SlackTarget::channel_only(ext),
                        "Pairing approved! You can now chat with Hespa bots.",
                    )
                    .await;
                }
            }
            ServerFrame::Error { code, message } => {
                warn!(%code, %message, "daemon returned error frame to Slack bridge");
                if let Some((_, target)) = self.last_request_target.take() {
                    self.reply(&target, format!("Daemon error (`{code}`): {message}"))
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
        // The channel (and thread) whose message started the current turn, even when
        // another channel wrote to the session since; else the one that wrote last.
        let turn_target = self
            .continuity
            .turn_chat(event.session_id)
            .and_then(|chat| {
                self.session_chat_targets
                    .get(&event.session_id)
                    .and_then(|targets| targets.get(chat))
                    .cloned()
            });
        let primary =
            turn_target.or_else(|| self.session_origin_target.get(&event.session_id).cloned());
        if let EventPayload::AssistantText { text, .. } = &event.payload
            && !text.trim().is_empty()
        {
            let primary_chat = primary.as_ref().map(|t| t.channel_id.as_str());
            for chat in self.mirror_chats(event.session_id, primary_chat) {
                let mirror = self
                    .session_chat_targets
                    .get(&event.session_id)
                    .and_then(|targets| targets.get(&chat))
                    .cloned()
                    .unwrap_or(SlackTarget {
                        channel_id: chat,
                        thread_ts: None,
                    });
                self.reply(&mirror, text.clone()).await;
            }
        }
        let Some(target) = primary else {
            return;
        };
        // The session's current turn came from a local client, a linked identity or
        // another chat: its replies go there (unless this channel mirrors every reply).
        if !self.delivers_to(event.session_id, &target.channel_id) {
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
                    self.error_sent_in_turn.remove(&event.session_id);
                    self.voice_turns.clear(event.session_id);
                }
                _ => {}
            }
            return;
        }

        match event.payload {
            EventPayload::TurnStarted { .. } => {
                self.sent_text_in_turn.remove(&event.session_id);
                self.error_sent_in_turn.remove(&event.session_id);
                self.voice_turns.clear(event.session_id);
            }
            EventPayload::AssistantText { text, .. } => {
                if !text.trim().is_empty() {
                    self.sent_text_in_turn.insert(event.session_id);
                    if self.voice_on(&target) {
                        self.voice_turns.push(event.session_id, &text);
                    }
                    self.reply(&target, text).await;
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
                    &target,
                    event.session_id,
                    &request_id,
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
            EventPayload::GoalStatusChanged {
                status,
                turns_used,
                max_turns,
                detail,
            } => {
                self.reply(
                    &target,
                    format_goal_status_changed(status, turns_used, max_turns, &detail, true),
                )
                .await;
            }
            EventPayload::LoopTick {
                tick,
                max_ticks,
                detail,
            } => {
                self.reply(&target, format_loop_tick(tick, max_ticks, &detail, true))
                    .await;
            }
            // Subagent steps and live task progress are never sent to the chat.
            EventPayload::SubagentActivity { .. } | EventPayload::TaskProgress { .. } => {}
            ref
            payload @ (EventPayload::TaskStarted { .. } | EventPayload::TaskFinished { .. }) => {
                if let Some(line) = format_task_event(payload, true) {
                    self.reply(&target, line).await;
                }
            }
            EventPayload::Deliverables { files } => {
                if !files.is_empty() {
                    let _ = self
                        .slack_out_tx
                        .send(SlackOutbound::Deliverables {
                            channel_id: target.channel_id,
                            thread_ts: target.thread_ts,
                            files,
                            report: None,
                        })
                        .await;
                }
            }
            // Main-thread tool images (screenshots, generated charts) go out as file uploads.
            EventPayload::ToolImage {
                file: Some(file), ..
            } => {
                let _ = self
                    .slack_out_tx
                    .send(SlackOutbound::Deliverables {
                        channel_id: target.channel_id,
                        thread_ts: target.thread_ts,
                        files: vec![file],
                        report: None,
                    })
                    .await;
            }
            EventPayload::TurnComplete {
                is_error,
                result_text,
                ..
            } => {
                let already_sent = self.sent_text_in_turn.remove(&event.session_id);
                let error_sent = self.error_sent_in_turn.remove(&event.session_id);
                let spoken = self.voice_turns.take(event.session_id);
                if !is_error && let Some(text) = spoken {
                    self.spawn_voice_reply(&target, text);
                }
                if let Some(text) = result_text
                    && !text.trim().is_empty()
                    && !already_sent
                    && error_sent.as_deref().map(str::trim) != Some(text.trim())
                {
                    let formatted = if is_error {
                        format!("*Error:* {text}")
                    } else {
                        text
                    };
                    self.reply(&target, formatted).await;
                }
            }
            EventPayload::Error { message } => {
                self.sent_text_in_turn.remove(&event.session_id);
                if !message.trim().is_empty() {
                    self.reply(&target, format!("*Engine error:* {message}"))
                        .await;
                    self.error_sent_in_turn.insert(event.session_id, message);
                }
            }
            _ => {}
        }
    }
}
