use super::*;

impl DiscordBridgeState {
    pub(super) fn new(
        config: DiscordConfig,
        media_dir: PathBuf,
        api: DiscordApi,
        ws_out_tx: mpsc::Sender<ClientFrame>,
        discord_out_tx: mpsc::Sender<DiscordOutbound>,
        internal_tx: mpsc::Sender<DiscordInternal>,
    ) -> Self {
        Self {
            platform_status: PlatformStatus::new(ChannelKind::Discord),
            config,
            media_dir,
            voice_turns: VoiceTurnBuffer::default(),
            continuity: ChatContinuity::new(ChannelKind::Discord),
            api,
            ws_out_tx,
            discord_out_tx,
            internal_tx,
            connected: false,
            bots_loaded: false,
            daemon_info: None,
            bots: Vec::new(),
            sessions_by_bot: HashMap::new(),
            subscribed_sessions: HashSet::new(),
            session_last_seq: HashMap::new(),
            session_origin_channel: HashMap::new(),
            channel_active_thread: HashMap::new(),
            sent_text_in_turn: HashSet::new(),
            router: ChatRouter::new(ChannelKind::Discord, Vec::new()),
            channel_is_dm: HashMap::new(),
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
            last_request_channel: None,
            seen_permissions: HashSet::new(),
            perm_aliases: HashMap::new(),
            perm_messages: HashMap::new(),
            resolved_permissions: HashMap::new(),
            prompts: PromptTracker::default(),
            debouncer: CollectDebouncer::new(0),
            pairing_requested_at: HashMap::new(),
            pending_pairing_replies: HashSet::new(),
        }
    }

    pub(super) fn with_debounce(mut self, debounce_ms: u64) -> Self {
        self.debouncer = CollectDebouncer::new(debounce_ms);
        self
    }

    pub(super) fn with_routes(mut self, routes: Vec<ChannelRoute>) -> Self {
        self.router = ChatRouter::new(ChannelKind::Discord, routes);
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

    /// Whether an allowlisted channel is a DM: cached, else resolved once via the REST API.
    /// Lookup failures count as "not a DM" (fail closed) and are retried on the next push,
    /// except API refusals (unknown channel, missing access), which are cached.
    pub(super) async fn is_dm_channel(&mut self, channel_id: &str) -> bool {
        if let Some(known) = self.channel_is_dm.get(channel_id) {
            return *known;
        }
        match tokio::time::timeout(
            CHANNEL_TYPE_LOOKUP_TIMEOUT,
            self.api.channel_type(channel_id),
        )
        .await
        {
            Ok(Ok(kind)) => {
                let is_dm = DISCORD_DM_CHANNEL_TYPES.contains(&kind);
                self.channel_is_dm.insert(channel_id.to_owned(), is_dm);
                is_dm
            }
            Ok(Err(err @ ChannelError::DiscordApi { .. })) => {
                warn!(%channel_id, error = %err, "Discord channel type lookup refused; not pushing Inbox items there");
                self.channel_is_dm.insert(channel_id.to_owned(), false);
                false
            }
            Ok(Err(err)) => {
                warn!(%channel_id, error = %err, "Discord channel type lookup failed; skipping this Inbox push target");
                false
            }
            Err(_) => {
                warn!(%channel_id, "Discord channel type lookup timed out; skipping this Inbox push target");
                false
            }
        }
    }

    /// Inbox push targets: channels routed with `inbox = true`, else allowlisted DMs only.
    pub(super) async fn inbox_push_targets(&mut self) -> Vec<String> {
        if let Some(routed) = self.router.inbox_targets(&self.config.allowed_channel_ids) {
            return routed.into_iter().map(|c| c.trim().to_owned()).collect();
        }
        let candidates: Vec<String> = self
            .config
            .allowed_channel_ids
            .iter()
            .map(|c| c.trim().to_owned())
            .filter(|c| !c.is_empty())
            .collect();
        let mut targets = Vec::new();
        for channel_id in candidates {
            if self.is_dm_channel(&channel_id).await && !targets.contains(&channel_id) {
                targets.push(channel_id);
            }
        }
        targets
    }

    pub(super) async fn send_inbox_digest(&self, channel_id: String, text: String) {
        let _ = self
            .discord_out_tx
            .send(DiscordOutbound::InboxDigest { channel_id, text })
            .await;
    }

    /// Targeted job output and direct sends (`channel_send`): an explicit channel must be
    /// allowlisted (fail closed); no channel means the Inbox push targets. The result goes
    /// back to the daemon (`channel_delivery_result`).
    pub(super) async fn handle_channel_delivery(&mut self, delivery: ChannelDelivery) {
        if delivery.channel != ChannelKind::Discord {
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
                    "dropping Discord delivery to a channel that is not in allowed_channel_ids"
                );
                Err(format!(
                    "Discord channel `{raw}` is not in allowed_channel_ids"
                ))
            }
            None => match self.inbox_push_targets().await {
                targets if targets.is_empty() => {
                    warn!(
                        delivery_id = %delivery.id,
                        "Discord delivery has no target: no DM channel in allowed_channel_ids and no route with inbox = true"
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
                    .discord_out_tx
                    .send(DiscordOutbound::Deliverables {
                        channel_id: channel_id.clone(),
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

    pub(super) async fn flush_debounced(&mut self, now: Instant) {
        let ready = self.debouncer.drain_ready(now);
        for (channel_id, text, attachments) in ready {
            self.dispatch_plain_text(&channel_id, &text, attachments)
                .await;
        }
    }

    pub(super) async fn request_dm_pairing(&mut self, msg: &DiscordMessageCreate) {
        if msg.guild_id.is_some() {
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
        let display_name = msg
            .author
            .username
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|u| format!("@{u}"))
            .unwrap_or_else(|| format!("discord:{}", msg.author.id));
        self.send_ws(ClientFrame::CreatePairingCode {
            channel: ChannelKind::Discord,
            external_id: msg.channel_id.clone(),
            display_name,
        })
        .await;
    }

    pub(super) async fn dispatch_plain_text(
        &mut self,
        channel_id: &str,
        text: &str,
        attachments: Vec<Attachment>,
    ) {
        let default_bot = self.default_bot_for(channel_id);
        let (target_bot, body) = parse_bot_routing(text, &default_bot);
        if body.is_empty() && attachments.is_empty() {
            self.reply(
                channel_id,
                format!("Please include a message after @{target_bot}."),
            )
            .await;
            return;
        }
        if let Some(target) = crate::common::hub_target(target_bot) {
            match crate::common::hub_ack(&target, !attachments.is_empty()) {
                Ok(ack) => {
                    self.send_ws(crate::common::hub_send_frame(
                        &target,
                        body,
                        ChannelKind::Discord,
                        channel_id,
                    ))
                    .await;
                    self.reply(channel_id, ack).await;
                }
                Err(msg) => self.reply(channel_id, msg).await,
            }
            return;
        }
        let target_bot_owned = target_bot.to_owned();
        let body_owned = body.to_owned();
        self.dispatch_to_bot(channel_id, &target_bot_owned, body_owned, attachments)
            .await;
    }

    pub(super) fn note_request_channel(&mut self, channel_id: &str) {
        self.last_request_channel = Some((Instant::now(), channel_id.to_owned()));
    }

    /// Sends a Needs-You action for a local item; the result is replied to `channel_id`.
    pub(super) async fn request_needs_act(
        &mut self,
        channel_id: &str,
        item_id: String,
        action: hespa_proto::NeedsYouAction,
    ) {
        self.note_request_channel(channel_id);
        self.pending_needs_acts
            .entry(item_id.clone())
            .or_default()
            .push((Instant::now(), channel_id.to_owned()));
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
            .last_request_channel
            .as_ref()
            .is_some_and(|(ts, _)| now.saturating_duration_since(*ts) > PENDING_WAITER_TTL)
        {
            self.last_request_channel = None;
        }
    }

    pub(super) async fn send_typing(&self, channel_id: &str) {
        let _ = self
            .discord_out_tx
            .send(DiscordOutbound::Typing {
                channel_id: channel_id.to_owned(),
            })
            .await;
    }

    pub(super) async fn send_ws(&self, frame: ClientFrame) {
        if self.ws_out_tx.send(frame).await.is_err() {
            warn!("failed to enqueue WebSocket frame; supervisor channel closed");
        }
    }

    pub(super) async fn reply(&self, channel_id: &str, text: impl Into<String>) {
        let _ = self
            .discord_out_tx
            .send(DiscordOutbound::Message {
                channel_id: channel_id.to_owned(),
                text: text.into(),
            })
            .await;
    }

    pub(super) fn data_dir(&self) -> PathBuf {
        self.media_dir
            .parent()
            .map_or_else(|| self.media_dir.clone(), Path::to_path_buf)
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
    /// first): after a daemon restart their replies reach the channel again. Sessions this
    /// bridge already follows keep their live state.
    pub(super) async fn seed_session_chats(&mut self, chats: Vec<hespa_proto::ChannelSessionChat>) {
        let known: HashSet<Uuid> = self.session_origin_channel.keys().copied().collect();
        for c in chats {
            let channel_id = c.chat.trim().to_owned();
            if known.contains(&c.session_id)
                || !is_channel_authorized(&self.config.allowed_channel_ids, &channel_id)
            {
                continue;
            }
            self.continuity.retarget(c.session_id, &channel_id);
            self.session_origin_channel.insert(c.session_id, channel_id);
            self.session_last_seq
                .entry(c.session_id)
                .or_insert(c.last_seq);
            self.ensure_subscribed(c.session_id, c.last_seq).await;
        }
    }

    /// `/handoff` moved a session to `channel_id`: route the channel there and deliver
    /// replies.
    pub(super) async fn retarget_chat(&mut self, channel_id: &str, bot_id: Uuid, session_id: Uuid) {
        if !self.check_authorized(channel_id) {
            return;
        }
        self.set_chat_thread(channel_id, bot_id, Some(session_id));
        self.session_origin_channel
            .insert(session_id, channel_id.to_owned());
        self.continuity.retarget(session_id, channel_id);
        let fallback_seq = self
            .sessions_by_bot
            .get(&bot_id)
            .and_then(|list| list.iter().find(|s| s.id == session_id))
            .map_or(0, |s| s.last_seq);
        self.ensure_subscribed(session_id, fallback_seq).await;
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

    pub(super) fn voice_on(&self, channel_id: &str) -> bool {
        voice_reply::voice_enabled(
            &self.data_dir(),
            &voice_reply::chat_key("discord", channel_id),
        )
    }

    /// Speaks a finished reply in the background and uploads it as an audio file.
    pub(super) fn spawn_voice_reply(&self, channel_id: &str, text: String) {
        let tx = self.discord_out_tx.clone();
        let channel_id = channel_id.to_owned();
        tokio::spawn(async move {
            let Some(audio) = voice_reply::speak_reply(&text).await else {
                return;
            };
            match tokio::fs::read(&audio.path).await {
                Ok(bytes) => {
                    let _ = tx
                        .send(DiscordOutbound::File {
                            channel_id,
                            filename: audio.file_name(),
                            mime_type: audio.mime.to_owned(),
                            bytes,
                            content: None,
                        })
                        .await;
                }
                Err(err) => warn!(error = %err, "could not read synthesized speech"),
            }
        });
    }

    pub(super) async fn send_file(
        &self,
        channel_id: &str,
        filename: String,
        mime_type: String,
        bytes: Vec<u8>,
        content: Option<String>,
    ) {
        let _ = self
            .discord_out_tx
            .send(DiscordOutbound::File {
                channel_id: channel_id.to_owned(),
                filename,
                mime_type,
                bytes,
                content,
            })
            .await;
    }

    pub(super) async fn send_deliverables(&self, channel_id: &str, files: Vec<DeliverableFile>) {
        if files.is_empty() {
            return;
        }
        let _ = self
            .discord_out_tx
            .send(DiscordOutbound::Deliverables {
                channel_id: channel_id.to_owned(),
                files,
                report: None,
            })
            .await;
    }

    pub(super) fn resolve_active_session(
        &self,
        channel_id: &str,
        target_bot: &str,
    ) -> Result<(Bot, Session), String> {
        let bot = self
            .find_bot_by_name(target_bot)
            .cloned()
            .ok_or_else(|| self.unknown_bot_hint(target_bot))?;
        let sessions = self
            .sessions_by_bot
            .get(&bot.id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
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

    pub(super) fn find_bot_by_name(&self, name: &str) -> Option<&Bot> {
        self.bots.iter().find(|b| b.name.eq_ignore_ascii_case(name))
    }

    pub(super) fn bot_name_by_id(&self, bot_id: Uuid) -> Option<&str> {
        self.bots
            .iter()
            .find(|b| b.id == bot_id)
            .map(|b| b.name.as_str())
    }

    pub(super) fn check_authorized(&self, channel_id: &str) -> bool {
        if is_channel_authorized(&self.config.allowed_channel_ids, channel_id) {
            return true;
        }
        if self.config.allowed_channel_ids.is_empty() {
            warn!(
                channel_id = %channel_id,
                "Discord pairing required: allowed_channel_ids is empty; add `allowed_channel_ids = [\"{channel_id}\"]` under `[discord]` in ~/.config/hespa/config.toml"
            );
        } else {
            warn!(
                channel_id = %channel_id,
                "rejected Discord message from unauthorized channel_id"
            );
        }
        false
    }
}
