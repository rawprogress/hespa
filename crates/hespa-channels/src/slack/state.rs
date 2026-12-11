use super::*;

impl SlackBridgeState {
    pub(super) fn new(
        config: SlackConfig,
        ws_out_tx: mpsc::Sender<ClientFrame>,
        slack_out_tx: mpsc::Sender<SlackOutbound>,
    ) -> Self {
        Self {
            platform_status: PlatformStatus::new(ChannelKind::Slack),
            config,
            voice_data_dir: None,
            voice_turns: VoiceTurnBuffer::default(),
            continuity: ChatContinuity::new(ChannelKind::Slack),
            ws_out_tx,
            slack_out_tx,
            connected: false,
            bots_loaded: false,
            daemon_info: None,
            bots: Vec::new(),
            engaged_threads: HashSet::new(),
            handled_messages: VecDeque::new(),
            sessions_by_bot: HashMap::new(),
            subscribed_sessions: HashSet::new(),
            session_last_seq: HashMap::new(),
            session_origin_target: HashMap::new(),
            session_chat_targets: HashMap::new(),
            channel_active_thread: HashMap::new(),
            sent_text_in_turn: HashSet::new(),
            error_sent_in_turn: HashMap::new(),
            router: ChatRouter::new(ChannelKind::Slack, Vec::new()),
            pending_bot_dispatches: Vec::new(),
            pending_session_dispatches: HashMap::new(),
            pending_bots_cmd: Vec::new(),
            pending_threads_cmd: HashMap::new(),
            pending_thread_creates: HashMap::new(),
            pending_bot_updates: HashMap::new(),
            pending_memory_recalls: HashMap::new(),
            pending_goal_cmds: HashMap::new(),
            pending_loop_cmds: HashMap::new(),
            pending_btw_cmds: HashMap::new(),
            pending_bg_starts: HashMap::new(),
            pending_kanban_list: Vec::new(),
            pending_kanban_create: Vec::new(),
            pending_exports: HashMap::new(),
            pending_needs_list: Vec::new(),
            pending_needs_acts: HashMap::new(),
            needs_tokens: NeedsTokens::default(),
            last_request_target: None,
            seen_permissions: HashSet::new(),
            perm_messages: HashMap::new(),
            resolved_permissions: HashMap::new(),
            prompts: PromptTracker::default(),
            debouncer: CollectDebouncer::new(0),
            pairing_requested_at: HashMap::new(),
            pending_pairing_replies: HashSet::new(),
            inbound_media: None,
        }
    }

    /// Thread selected for `bot_id` in `channel_id`: the linked identities' shared choice,
    /// else this channel's own.
    pub(super) fn chat_thread(&self, channel_id: &str, bot_id: Uuid) -> Option<Uuid> {
        self.continuity.thread(
            channel_id,
            bot_id,
            self.channel_active_thread
                .get(&(channel_id.to_owned(), bot_id))
                .copied(),
        )
    }

    /// Selects a thread for `bot_id` in `channel_id` (`None` = back to main) and shares
    /// the choice with linked identities.
    pub(super) fn set_chat_thread(
        &mut self,
        channel_id: &str,
        bot_id: Uuid,
        session: Option<Uuid>,
    ) {
        let key = (channel_id.to_owned(), bot_id);
        match session {
            Some(sid) => {
                self.channel_active_thread.insert(key, sid);
            }
            None => {
                self.channel_active_thread.remove(&key);
            }
        }
        let main_id = self
            .sessions_by_bot
            .get(&bot_id)
            .and_then(|list| list.iter().find(|s| s.kind == SessionKind::Main))
            .map(|s| s.id);
        self.continuity
            .share_thread(channel_id, bot_id, session, main_id);
    }

    /// The channels sessions were paired with, from the daemon (`channel_chats`, oldest
    /// first): after a daemon restart their replies reach the channel again (top level;
    /// the thread a reply belonged to is not kept). Sessions this bridge already follows
    /// keep their live state.
    pub(super) async fn seed_session_chats(&mut self, chats: Vec<hespa_proto::ChannelSessionChat>) {
        let known: HashSet<Uuid> = self.session_origin_target.keys().copied().collect();
        for c in chats {
            let channel_id = c.chat.trim().to_owned();
            if known.contains(&c.session_id)
                || !is_channel_authorized(&self.config.allowed_channel_ids, &channel_id)
            {
                continue;
            }
            self.continuity.retarget(c.session_id, &channel_id);
            self.session_origin_target
                .insert(c.session_id, SlackTarget::new(channel_id, None));
            self.session_last_seq
                .entry(c.session_id)
                .or_insert(c.last_seq);
            if self.subscribed_sessions.insert(c.session_id) {
                let after_seq = self
                    .session_last_seq
                    .get(&c.session_id)
                    .copied()
                    .unwrap_or(c.last_seq);
                self.send_ws(ClientFrame::Subscribe {
                    session_id: c.session_id,
                    after_seq,
                    tail: None,
                })
                .await;
            }
        }
    }

    /// `/handoff slack` moved a session to `channel_id`: route the channel there and
    /// deliver replies.
    pub(super) async fn retarget_chat(&mut self, channel_id: &str, bot_id: Uuid, session_id: Uuid) {
        if !self.check_authorized(channel_id) {
            return;
        }
        self.set_chat_thread(channel_id, bot_id, Some(session_id));
        self.session_origin_target
            .insert(session_id, SlackTarget::new(channel_id.to_owned(), None));
        self.continuity.retarget(session_id, channel_id);
        if self.subscribed_sessions.insert(session_id) {
            let fallback_seq = self
                .sessions_by_bot
                .get(&bot_id)
                .and_then(|list| list.iter().find(|s| s.id == session_id))
                .map_or(0, |s| s.last_seq);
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

    /// Whether replies of `session_id` go to `channel_id`: its current turn came from
    /// this channel (or is unknown), or the channel mirrors every reply
    /// (`[[routes]] mirror = true`).
    pub(super) fn delivers_to(&self, session_id: Uuid, channel_id: &str) -> bool {
        self.continuity
            .should_deliver(session_id, channel_id, self.router.mirrors(channel_id))
    }

    /// Other chats that mirror every reply of `session_id` (`[[routes]] mirror = true`)
    /// and are paired with it.
    pub(super) fn mirror_chats(&self, session_id: Uuid, primary: Option<&str>) -> Vec<String> {
        self.continuity
            .mirror_chats(session_id, primary, |c| self.router.mirrors(c))
    }

    pub(super) fn voice_on(&self, target: &SlackTarget) -> bool {
        self.voice_data_dir.as_ref().is_some_and(|dir| {
            voice_reply::voice_enabled(dir, &voice_reply::chat_key("slack", &target.channel_id))
        })
    }

    /// Speaks a finished reply in the background and uploads it into the thread.
    pub(super) fn spawn_voice_reply(&self, target: &SlackTarget, text: String) {
        let tx = self.slack_out_tx.clone();
        let target = target.clone();
        tokio::spawn(async move {
            let Some(audio) = voice_reply::speak_reply(&text).await else {
                return;
            };
            match tokio::fs::read(&audio.path).await {
                Ok(bytes) => {
                    let _ = tx
                        .send(SlackOutbound::File {
                            channel_id: target.channel_id,
                            thread_ts: target.thread_ts,
                            filename: audio.file_name(),
                            mime_type: audio.mime.to_owned(),
                            bytes,
                            caption: None,
                        })
                        .await;
                }
                Err(err) => warn!(error = %err, "could not read synthesized speech"),
            }
        });
    }

    pub(super) fn with_inbound_media(
        mut self,
        api: SlackApi,
        media_dir: PathBuf,
        internal_tx: mpsc::Sender<SlackInternal>,
    ) -> Self {
        self.voice_data_dir = media_dir.parent().map(Path::to_path_buf);
        self.inbound_media = Some(SlackInboundMedia {
            api,
            media_dir,
            internal_tx,
        });
        self
    }

    /// Downloads the files of a message in the background (transcribing audio), then
    /// dispatches `text`, transcripts and the other files as attachments via
    /// [`SlackInternal::DispatchMessage`].
    pub(super) fn spawn_file_dispatch(
        &self,
        target: SlackTarget,
        text: String,
        files: Vec<SlackInboundFile>,
    ) {
        let Some(media) = self.inbound_media.clone() else {
            return;
        };
        tokio::spawn(async move {
            let mut downloaded = Vec::new();
            let mut notices = Vec::new();
            for file in files {
                if file.size > 0
                    && let Err(reason) = check_upload_size(file.size, MAX_INBOUND_ATTACHMENT_BYTES)
                {
                    notices.push(format!("Skipped `{}`: {reason}", file.name));
                    continue;
                }
                let dest =
                    inbound_attachment_dest(&media.media_dir, "sl", Some(&file.name), "file.bin");
                match media
                    .api
                    .download_private_file(&file.url, &dest, MAX_INBOUND_ATTACHMENT_BYTES)
                    .await
                {
                    Ok((path, size)) => downloaded.push(build_attachment_from_download(
                        &path,
                        size,
                        file.mimetype.as_deref(),
                    )),
                    Err(err) => {
                        warn!(file = %file.name, error = %err, "failed to download a Slack file");
                        notices.push(format!("Failed to download `{}`: {err}", file.name));
                    }
                }
            }
            let voice = hespa_voice::shared();
            let heard = transcribe_inbound_audio(&voice, &text, downloaded).await;
            notices.extend(heard.notices);
            if !notices.is_empty() {
                let _ = media
                    .internal_tx
                    .send(SlackInternal::ReplyNotice {
                        target: target.clone(),
                        text: notices.join("\n"),
                    })
                    .await;
            }
            if !heard.text.is_empty() || !heard.attachments.is_empty() {
                let _ = media
                    .internal_tx
                    .send(SlackInternal::DispatchMessage {
                        target,
                        text: heard.text,
                        attachments: heard.attachments,
                    })
                    .await;
            }
        });
    }

    pub(super) fn with_debounce(mut self, debounce_ms: u64) -> Self {
        self.debouncer = CollectDebouncer::new(debounce_ms);
        self
    }

    pub(super) fn with_routes(mut self, routes: Vec<ChannelRoute>) -> Self {
        self.router = ChatRouter::new(ChannelKind::Slack, routes);
        self
    }

    pub(super) fn with_platform_status(mut self, status: PlatformStatus) -> Self {
        self.platform_status = status;
        self
    }

    /// Bot answering un-prefixed messages in `channel_id` (`[[routes]]`, else `default_bot`).
    pub(super) fn default_bot_for(&self, channel_id: &str) -> String {
        self.router
            .default_bot(channel_id.trim(), &self.config.default_bot)
    }

    /// Session pin of the channel's route for `bot_name`, if any.
    pub(super) fn session_pin_for(&self, channel_id: &str, bot_name: &str) -> Option<String> {
        self.router.session_pin(channel_id.trim(), bot_name)
    }

    /// Inbox push targets: channels routed with `inbox = true`, else allowlisted DMs only.
    pub(super) fn inbox_push_targets(&self) -> Vec<String> {
        let targets = self
            .router
            .inbox_targets(&self.config.allowed_channel_ids)
            .unwrap_or_else(|| {
                self.config
                    .allowed_channel_ids
                    .iter()
                    .filter(|c| is_slack_dm_channel(c))
                    .cloned()
                    .collect()
            });
        let mut unique: Vec<String> = Vec::with_capacity(targets.len());
        for channel_id in targets.into_iter().map(|c| c.trim().to_owned()) {
            if !channel_id.is_empty() && !unique.contains(&channel_id) {
                unique.push(channel_id);
            }
        }
        unique
    }

    pub(super) async fn send_inbox_digest(&self, channel_id: String, text: String) {
        let _ = self
            .slack_out_tx
            .send(SlackOutbound::InboxDigest { channel_id, text })
            .await;
    }

    /// Targeted job output: an explicit channel must be allowlisted (fail closed); no
    /// channel means the Inbox push targets.
    pub(super) async fn handle_channel_delivery(&self, delivery: ChannelDelivery) {
        if delivery.channel != ChannelKind::Slack {
            return;
        }
        let targets = match delivery.chat.as_deref().map(str::trim) {
            Some(raw) if is_channel_authorized(&self.config.allowed_channel_ids, raw) => {
                Ok(vec![raw.to_owned()])
            }
            Some(raw) => {
                warn!(
                    delivery_id = %delivery.id,
                    channel_id = %raw,
                    "dropping Slack delivery to a channel that is not in allowed_channel_ids"
                );
                Err(format!(
                    "Slack channel `{raw}` is not in allowed_channel_ids"
                ))
            }
            None => match self.inbox_push_targets() {
                targets if targets.is_empty() => {
                    warn!(
                        delivery_id = %delivery.id,
                        "Slack delivery has no target: no DM channel in allowed_channel_ids and no route with inbox = true"
                    );
                    Err(NO_INBOX_TARGET.to_owned())
                }
                targets => Ok(targets),
            },
        };
        let targets = match targets {
            Ok(targets) => targets,
            Err(err) => {
                self.send_ws(channel_delivery_result(delivery.id, Err(err)))
                    .await;
                return;
            }
        };
        let text = format_channel_delivery(&delivery, self.bot_name_by_id(delivery.bot_id));
        let mut uploads = Vec::new();
        for channel_id in &targets {
            self.send_inbox_digest(channel_id.clone(), text.clone())
                .await;
            if !delivery.files.is_empty() {
                let (report, upload) = tokio::sync::oneshot::channel();
                let _ = self
                    .slack_out_tx
                    .send(SlackOutbound::Deliverables {
                        channel_id: channel_id.clone(),
                        thread_ts: None,
                        files: delivery.files.clone(),
                        report: Some(report),
                    })
                    .await;
                uploads.push(upload);
            }
        }
        // Confirmed once the files are uploaded (or failed), not when they are queued.
        report_delivery_after_uploads(self.ws_out_tx.clone(), delivery.id, targets, uploads).await;
    }

    /// `/main`: back to the bot's Main session. A route session pin would otherwise win
    /// over a cleared selection, so the Main session is selected explicitly then.
    pub(super) fn select_main_session(&mut self, channel_id: &str, bot: &Bot) {
        let main_id = self.session_pin_for(channel_id, &bot.name).and_then(|_| {
            self.sessions_by_bot
                .get(&bot.id)
                .and_then(|list| list.iter().find(|s| s.kind == SessionKind::Main))
                .map(|s| s.id)
        });
        self.set_chat_thread(channel_id, bot.id, main_id);
    }

    pub(super) fn note_request_target(&mut self, target: &SlackTarget) {
        self.last_request_target = Some((Instant::now(), target.clone()));
    }

    /// Sends a Needs-You action for a local item; the result is replied to `target`.
    pub(super) async fn request_needs_act(
        &mut self,
        target: &SlackTarget,
        item_id: String,
        action: hespa_proto::NeedsYouAction,
    ) {
        self.note_request_target(target);
        self.pending_needs_acts
            .entry(item_id.clone())
            .or_default()
            .push((Instant::now(), target.clone()));
        self.send_ws(ClientFrame::NeedsYouAct {
            item_id,
            host: None,
            action,
        })
        .await;
    }

    pub(super) fn prune_stale_waiters(&mut self) {
        let now = Instant::now();
        prune_waiter_vec(&mut self.pending_bot_dispatches, now);
        prune_waiter_map(&mut self.pending_session_dispatches, now);
        prune_waiter_vec(&mut self.pending_bots_cmd, now);
        prune_waiter_map(&mut self.pending_threads_cmd, now);
        prune_waiter_map(&mut self.pending_thread_creates, now);
        prune_waiter_map(&mut self.pending_bot_updates, now);
        prune_waiter_map(&mut self.pending_memory_recalls, now);
        prune_waiter_map(&mut self.pending_goal_cmds, now);
        prune_waiter_map(&mut self.pending_loop_cmds, now);
        prune_waiter_map(&mut self.pending_btw_cmds, now);
        prune_waiter_map(&mut self.pending_bg_starts, now);
        prune_waiter_vec(&mut self.pending_kanban_list, now);
        prune_waiter_vec(&mut self.pending_kanban_create, now);
        prune_waiter_map(&mut self.pending_exports, now);
        prune_waiter_vec(&mut self.pending_needs_list, now);
        prune_waiter_map(&mut self.pending_needs_acts, now);
        if self
            .last_request_target
            .as_ref()
            .is_some_and(|(ts, _)| now.saturating_duration_since(*ts) > PENDING_WAITER_TTL)
        {
            self.last_request_target = None;
        }
    }

    pub(super) async fn send_ws(&self, frame: ClientFrame) {
        if let Err(err) = self.ws_out_tx.send(frame).await {
            warn!(error = %err, "failed to queue ClientFrame to daemon WS");
        }
    }

    pub(super) async fn reply(&self, target: &SlackTarget, text: impl Into<String>) {
        let text = text.into();
        if text.trim().is_empty() {
            return;
        }
        let _ = self
            .slack_out_tx
            .send(SlackOutbound::Message {
                channel_id: target.channel_id.clone(),
                thread_ts: target.thread_ts.clone(),
                text,
            })
            .await;
    }

    pub(super) fn find_bot_by_name(&self, name: &str) -> Option<&Bot> {
        self.bots.iter().find(|b| b.name.eq_ignore_ascii_case(name))
    }

    pub(super) fn bot_name_by_id(&self, bot_id: Uuid) -> Option<&str> {
        self.bots
            .iter()
            .find(|b| b.id == bot_id)
            .map(|b| b.name.as_str())
    }

    pub(super) fn resolve_target_session(
        &self,
        channel_id: &str,
        bot_name: &str,
    ) -> Result<(Bot, Session), String> {
        let Some(bot) = self.find_bot_by_name(bot_name).cloned() else {
            return Err(self.unknown_bot_hint(bot_name));
        };
        let Some(sessions) = self.sessions_by_bot.get(&bot.id) else {
            return Err(format!("Sessions for @{} are still loading.", bot.name));
        };
        let pin = self.session_pin_for(channel_id, &bot.name);
        let active = pick_session(
            sessions,
            self.chat_thread(channel_id, bot.id),
            pin.as_deref(),
        )
        .cloned()
        .ok_or_else(|| format!("Bot @{} has no active session available.", bot.name))?;
        Ok((bot, active))
    }

    pub(super) fn unknown_bot_hint(&self, name: &str) -> String {
        if self.bots.is_empty() {
            format!("Bot @{name} not found (no bots configured on daemon).")
        } else {
            let names: Vec<String> = self.bots.iter().map(|b| format!("@{}", b.name)).collect();
            format!("Bot @{name} not found. Available: {}", names.join(", "))
        }
    }

    pub(super) fn check_authorized(&self, channel_id: &str) -> bool {
        if is_channel_authorized(&self.config.allowed_channel_ids, channel_id) {
            return true;
        }
        if self.config.allowed_channel_ids.is_empty() {
            warn!(
                channel_id = %channel_id,
                "Slack pairing required: allowed_channel_ids is empty"
            );
        } else {
            warn!(
                channel_id = %channel_id,
                "rejected Slack message from unauthorized channel_id"
            );
        }
        false
    }

    pub(super) async fn request_dm_pairing(&mut self, msg: &SlackInboundMessage) {
        if !msg.is_dm() {
            return;
        }
        let now = Instant::now();
        if let Some(prev) = self.pairing_requested_at.get(&msg.channel_id)
            && now.saturating_duration_since(*prev) < PAIRING_REQUEST_COOLDOWN
        {
            return;
        }
        self.pairing_requested_at
            .insert(msg.channel_id.clone(), now);
        self.pending_pairing_replies.insert(msg.channel_id.clone());
        self.send_ws(ClientFrame::CreatePairingCode {
            channel: ChannelKind::Slack,
            external_id: msg.channel_id.clone(),
            display_name: format!("slack:{}", msg.user_id),
        })
        .await;
    }

    pub(super) async fn flush_debounced(&mut self, now: Instant) {
        let ready = self.debouncer.drain_ready(now);
        for (target, text, attachments) in ready {
            self.dispatch_plain_text(&target, &text, attachments).await;
        }
    }
}
