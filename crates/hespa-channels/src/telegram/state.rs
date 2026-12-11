use super::*;

impl BridgeState {
    pub(super) fn new(
        config: TelegramConfig,
        media_dir: PathBuf,
        api: TelegramApi,
        ws_out_tx: mpsc::Sender<ClientFrame>,
        tg_out_tx: mpsc::Sender<TgOutbound>,
        internal_tx: mpsc::Sender<BridgeInternal>,
    ) -> Self {
        Self {
            platform_status: PlatformStatus::new(ChannelKind::Telegram),
            config,
            media_dir,
            voice_turns: VoiceTurnBuffer::default(),
            continuity: ChatContinuity::new(ChannelKind::Telegram),
            api,
            ws_out_tx,
            tg_out_tx,
            internal_tx,
            connected: false,
            bots_loaded: false,
            daemon_info: None,
            bots: Vec::new(),
            bot_username: None,
            sessions_by_bot: HashMap::new(),
            subscribed_sessions: HashSet::new(),
            session_last_seq: HashMap::new(),
            session_origin_chat: HashMap::new(),
            chat_active_thread: HashMap::new(),
            sent_text_in_turn: HashSet::new(),
            pending_quote: HashMap::new(),
            last_inbound_message: HashMap::new(),
            router: ChatRouter::new(ChannelKind::Telegram, Vec::new()),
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
            last_request_chat: None,
            seen_permissions: HashSet::new(),
            perm_aliases: HashMap::new(),
            perm_messages: HashMap::new(),
            resolved_permissions: HashMap::new(),
            prompts: PromptTracker::default(),
            debouncer: CollectDebouncer::new(0),
            albums: HashMap::new(),
            pairing_requested_at: HashMap::new(),
            pending_pairing_replies: HashSet::new(),
        }
    }

    pub(super) fn with_debounce(mut self, debounce_ms: u64) -> Self {
        self.debouncer = CollectDebouncer::new(debounce_ms);
        self
    }

    pub(super) fn with_routes(mut self, routes: Vec<ChannelRoute>) -> Self {
        self.router = ChatRouter::new(ChannelKind::Telegram, routes);
        self
    }

    pub(super) fn with_platform_status(mut self, status: PlatformStatus) -> Self {
        self.platform_status = status;
        self
    }

    /// Bot answering un-prefixed messages in `chat_id` (`[[routes]]`, else `default_bot`).
    pub(super) fn default_bot_for(&self, chat_id: i64) -> String {
        self.router
            .default_bot(&chat_id.to_string(), &self.config.default_bot)
    }

    /// Session pin of the chat's route for `bot_name`, if any.
    pub(super) fn session_pin_for(&self, chat_id: i64, bot_name: &str) -> Option<String> {
        self.router.session_pin(&chat_id.to_string(), bot_name)
    }

    /// Inbox push targets: chats routed with `inbox = true`, else private chats only.
    pub(super) fn inbox_push_targets(&self) -> Vec<i64> {
        self.router
            .inbox_targets(&self.config.allowed_chat_ids)
            .unwrap_or_else(|| {
                self.config
                    .allowed_chat_ids
                    .iter()
                    .copied()
                    .filter(|id| *id > 0)
                    .collect()
            })
    }

    pub(super) async fn send_inbox_digest(&self, chat_id: i64, text: String) {
        let _ = self
            .tg_out_tx
            .send(TgOutbound::InboxDigest { chat_id, text })
            .await;
    }

    /// Targeted job output and direct sends (`channel_send`): an explicit chat must be
    /// allowlisted (fail closed); no chat means the Inbox push targets. The result goes back
    /// to the daemon (`channel_delivery_result`).
    pub(super) async fn handle_channel_delivery(&self, delivery: ChannelDelivery) {
        if delivery.channel != ChannelKind::Telegram {
            return;
        }
        let targets = match delivery.chat.as_deref().map(str::trim) {
            Some(raw) => match raw.parse::<i64>() {
                Ok(chat_id) if is_chat_authorized(&self.config.allowed_chat_ids, chat_id) => {
                    Ok(vec![chat_id])
                }
                _ => {
                    warn!(
                        delivery_id = %delivery.id,
                        chat = %raw,
                        "dropping Telegram delivery to a chat that is not in allowed_chat_ids"
                    );
                    Err(format!("Telegram chat `{raw}` is not in allowed_chat_ids"))
                }
            },
            None => match self.inbox_push_targets() {
                targets if targets.is_empty() => {
                    warn!(
                        delivery_id = %delivery.id,
                        "Telegram delivery has no target: no private chat in allowed_chat_ids and no route with inbox = true"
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
        for &chat_id in &targets {
            self.send_inbox_digest(chat_id, text.clone()).await;
            if !delivery.files.is_empty() {
                let (report, upload) = tokio::sync::oneshot::channel();
                let _ = self
                    .tg_out_tx
                    .send(TgOutbound::SendDeliverables {
                        chat_id,
                        files: delivery.files.clone(),
                        report: Some(report),
                    })
                    .await;
                uploads.push(upload);
            }
        }
        // Confirmed once the files are uploaded (or failed), not when they are queued.
        report_delivery_after_uploads(
            self.ws_out_tx.clone(),
            delivery.id,
            targets.iter().map(ToString::to_string).collect(),
            uploads,
        )
        .await;
    }

    pub(super) async fn flush_debounced(&mut self, now: Instant) {
        let ready = self.debouncer.drain_ready(now);
        for (chat_id, text, attachments) in ready {
            self.dispatch_plain_text(chat_id, &text, attachments).await;
        }
        let done: Vec<(i64, String)> = self
            .albums
            .iter()
            .filter(|(_, a)| a.deadline <= now)
            .map(|(k, _)| k.clone())
            .collect();
        for key in done {
            if let Some(album) = self.albums.remove(&key) {
                self.dispatch_to_bot(key.0, &album.target_bot, album.text, album.attachments)
                    .await;
            }
        }
    }

    /// When the next collected album is complete.
    pub(super) fn next_album_deadline(&self) -> Option<Instant> {
        self.albums.values().map(|a| a.deadline).min()
    }

    /// Adds a downloaded album item; the album goes out as one message when complete.
    pub(super) fn collect_album_item(
        &mut self,
        chat_id: i64,
        album: String,
        target_bot: String,
        text: String,
        attachments: Vec<Attachment>,
        now: Instant,
    ) {
        let deadline = now + ALBUM_QUIET;
        let entry = self
            .albums
            .entry((chat_id, album))
            .or_insert_with(|| PendingAlbum {
                target_bot: target_bot.clone(),
                text: String::new(),
                attachments: Vec::new(),
                deadline,
            });
        let text = text.trim();
        if !text.is_empty() {
            // The caption (usually on one item) also carries any `@bot` routing.
            if entry.text.is_empty() {
                entry.target_bot = target_bot;
            } else {
                entry.text.push_str("\n\n");
            }
            entry.text.push_str(text);
        }
        entry.attachments.extend(attachments);
        entry.deadline = deadline;
    }

    pub(super) async fn request_dm_pairing(&mut self, chat: &TgChat) {
        if !chat.is_private_dm() {
            return;
        }
        let now = Instant::now();
        if let Some(prev) = self.pairing_requested_at.get(&chat.id)
            && now.saturating_duration_since(*prev) < PAIRING_REQUEST_COOLDOWN
        {
            return;
        }
        self.pairing_requested_at.insert(chat.id, now);
        self.pending_pairing_replies.insert(chat.id);
        self.send_ws(ClientFrame::CreatePairingCode {
            channel: ChannelKind::Telegram,
            external_id: chat.id.to_string(),
            display_name: chat.display_name(),
        })
        .await;
    }

    pub(super) async fn dispatch_plain_text(
        &mut self,
        chat_id: i64,
        text: &str,
        attachments: Vec<Attachment>,
    ) {
        let default_bot = self.default_bot_for(chat_id);
        let (target_bot, body) = parse_bot_routing(text, &default_bot);
        if body.is_empty() && attachments.is_empty() {
            self.reply(
                chat_id,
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
                        ChannelKind::Telegram,
                        &chat_id.to_string(),
                    ))
                    .await;
                    self.reply(chat_id, ack).await;
                }
                Err(msg) => self.reply(chat_id, msg).await,
            }
            return;
        }
        let target_bot_owned = target_bot.to_owned();
        let body_owned = body.to_owned();
        self.dispatch_to_bot(chat_id, &target_bot_owned, body_owned, attachments)
            .await;
    }

    pub(super) fn note_request_chat(&mut self, chat_id: i64) {
        self.last_request_chat = Some((Instant::now(), chat_id));
    }

    /// Sends a Needs-You action for a local item; the result is replied to `chat_id`.
    pub(super) async fn request_needs_act(
        &mut self,
        chat_id: i64,
        item_id: String,
        action: hespa_proto::NeedsYouAction,
    ) {
        self.note_request_chat(chat_id);
        self.pending_needs_acts
            .entry(item_id.clone())
            .or_default()
            .push((Instant::now(), chat_id));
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
            .last_request_chat
            .as_ref()
            .is_some_and(|(ts, _)| now.saturating_duration_since(*ts) > PENDING_WAITER_TTL)
        {
            self.last_request_chat = None;
        }
    }

    pub(super) async fn send_ws(&self, frame: ClientFrame) {
        if self.ws_out_tx.send(frame).await.is_err() {
            warn!("failed to enqueue WebSocket frame; supervisor channel closed");
        }
    }

    pub(super) async fn reply(&self, chat_id: i64, text: impl Into<String>) {
        let _ = self
            .tg_out_tx
            .send(TgOutbound::SendMessage {
                chat_id,
                text: text.into(),
                reply_markup: None,
                perm_request_id: None,
                quote: None,
            })
            .await;
    }

    /// Sends assistant output of `session_id`; the first reply of a turn quotes the user's
    /// message in groups, and in private chats when newer messages arrived meanwhile.
    pub(super) async fn reply_for_session(&mut self, session_id: Uuid, chat_id: i64, text: String) {
        let quote = self
            .pending_quote
            .remove(&session_id)
            .filter(|(chat, _)| *chat == chat_id)
            .map(|(_, message_id)| message_id)
            .filter(|message_id| {
                // Telegram: private chats have positive ids, groups and channels negative.
                chat_id < 0 || self.last_inbound_message.get(&chat_id) != Some(message_id)
            });
        let _ = self
            .tg_out_tx
            .send(TgOutbound::SendMessage {
                chat_id,
                text,
                reply_markup: None,
                perm_request_id: None,
                quote,
            })
            .await;
    }

    pub(super) async fn reply_with_markup(
        &self,
        chat_id: i64,
        text: impl Into<String>,
        markup: InlineKeyboardMarkup,
        perm_request_id: Option<String>,
    ) {
        let _ = self
            .tg_out_tx
            .send(TgOutbound::SendMessage {
                chat_id,
                text: text.into(),
                reply_markup: Some(markup),
                perm_request_id,
                quote: None,
            })
            .await;
    }

    pub(super) async fn send_typing(&self, chat_id: i64) {
        let _ = self
            .tg_out_tx
            .send(TgOutbound::SendTyping { chat_id })
            .await;
    }

    pub(super) async fn clear_reply_markup(&self, chat_id: i64, message_id: i64) {
        let _ = self
            .tg_out_tx
            .send(TgOutbound::ClearReplyMarkup {
                chat_id,
                message_id,
            })
            .await;
    }

    pub(super) async fn edit_message(
        &self,
        chat_id: i64,
        message_id: i64,
        text: String,
        reply_markup: Option<InlineKeyboardMarkup>,
    ) {
        let _ = self
            .tg_out_tx
            .send(TgOutbound::EditMessage {
                chat_id,
                message_id,
                text,
                reply_markup,
            })
            .await;
    }

    pub(super) async fn answer_callback(&self, callback_query_id: String, text: Option<String>) {
        let _ = self
            .tg_out_tx
            .send(TgOutbound::AnswerCallback {
                callback_query_id,
                text,
            })
            .await;
    }

    pub(super) async fn send_file(
        &self,
        chat_id: i64,
        filename: String,
        mime_type: String,
        bytes: Vec<u8>,
        caption: Option<String>,
        is_photo: bool,
    ) {
        let _ = self
            .tg_out_tx
            .send(TgOutbound::SendFile {
                chat_id,
                filename,
                mime_type,
                bytes,
                caption,
                is_photo,
            })
            .await;
    }

    pub(super) async fn send_deliverables(&self, chat_id: i64, files: Vec<DeliverableFile>) {
        if files.is_empty() {
            return;
        }
        let _ = self
            .tg_out_tx
            .send(TgOutbound::SendDeliverables {
                chat_id,
                files,
                report: None,
            })
            .await;
    }

    pub(super) fn data_dir(&self) -> PathBuf {
        self.media_dir
            .parent()
            .map_or_else(|| self.media_dir.clone(), Path::to_path_buf)
    }

    /// Thread selected for `bot_id` in `chat_id`: the linked identities' shared choice,
    /// else this chat's own.
    pub(super) fn chat_thread(&self, chat_id: i64, bot_id: Uuid) -> Option<Uuid> {
        self.continuity.thread(
            &chat_id.to_string(),
            bot_id,
            self.chat_active_thread.get(&(chat_id, bot_id)).copied(),
        )
    }

    /// Selects a thread for `bot_id` in `chat_id` (`None` = back to main) and shares the
    /// choice with linked identities.
    pub(super) fn set_chat_thread(&mut self, chat_id: i64, bot_id: Uuid, session: Option<Uuid>) {
        match session {
            Some(sid) => {
                self.chat_active_thread.insert((chat_id, bot_id), sid);
            }
            None => {
                self.chat_active_thread.remove(&(chat_id, bot_id));
            }
        }
        let main_id = self.main_session_id(bot_id);
        self.continuity
            .share_thread(&chat_id.to_string(), bot_id, session, main_id);
    }

    pub(super) fn main_session_id(&self, bot_id: Uuid) -> Option<Uuid> {
        self.sessions_by_bot
            .get(&bot_id)
            .and_then(|list| list.iter().find(|s| s.kind == SessionKind::Main))
            .map(|s| s.id)
    }

    /// The chats sessions were paired with, from the daemon (`channel_chats`, oldest
    /// first): after a daemon restart their replies reach the chat again. Sessions this
    /// bridge already follows keep their live state.
    pub(super) async fn seed_session_chats(&mut self, chats: Vec<hespa_proto::ChannelSessionChat>) {
        let known: HashSet<Uuid> = self.session_origin_chat.keys().copied().collect();
        for c in chats {
            let Ok(chat_id) = c.chat.trim().parse::<i64>() else {
                continue;
            };
            if known.contains(&c.session_id)
                || !is_chat_authorized(&self.config.allowed_chat_ids, chat_id)
            {
                continue;
            }
            self.session_origin_chat.insert(c.session_id, chat_id);
            self.continuity.retarget(c.session_id, &chat_id.to_string());
            self.session_last_seq
                .entry(c.session_id)
                .or_insert(c.last_seq);
            self.ensure_subscribed(c.session_id, c.last_seq).await;
        }
    }

    /// `/handoff` moved a session to `chat_id`: route the chat there and deliver replies.
    pub(super) async fn retarget_chat(&mut self, chat_id: i64, bot_id: Uuid, session_id: Uuid) {
        if !self.check_authorized(chat_id) {
            return;
        }
        self.set_chat_thread(chat_id, bot_id, Some(session_id));
        self.session_origin_chat.insert(session_id, chat_id);
        self.continuity.retarget(session_id, &chat_id.to_string());
        let fallback_seq = self
            .sessions_by_bot
            .get(&bot_id)
            .and_then(|list| list.iter().find(|s| s.id == session_id))
            .map_or(0, |s| s.last_seq);
        self.ensure_subscribed(session_id, fallback_seq).await;
    }

    /// Whether replies of `session_id` go to `chat_id`: its current turn came from this
    /// chat (or is unknown), or the chat mirrors every reply (`[[routes]] mirror = true`).
    pub(super) fn delivers_to(&self, session_id: Uuid, chat_id: i64) -> bool {
        let chat = chat_id.to_string();
        self.continuity
            .should_deliver(session_id, &chat, self.router.mirrors(&chat))
    }

    /// Other chats that mirror every reply of `session_id` (`[[routes]] mirror = true`)
    /// and are paired with it.
    pub(super) fn mirror_chats(&self, session_id: Uuid, primary: Option<i64>) -> Vec<i64> {
        let primary = primary.map(|c| c.to_string());
        self.continuity
            .mirror_chats(session_id, primary.as_deref(), |c| self.router.mirrors(c))
            .iter()
            .filter_map(|c| c.parse().ok())
            .collect()
    }

    pub(super) fn voice_on(&self, chat_id: i64) -> bool {
        voice_reply::voice_enabled(
            &self.data_dir(),
            &voice_reply::chat_key("telegram", &chat_id.to_string()),
        )
    }

    /// Speaks a finished reply in the background and sends it as a voice note.
    pub(super) fn spawn_voice_reply(&self, chat_id: i64, text: String) {
        let tx = self.tg_out_tx.clone();
        tokio::spawn(async move {
            let _ = tx.send(TgOutbound::SendTyping { chat_id }).await;
            let Some(audio) = voice_reply::speak_reply(&text).await else {
                return;
            };
            match tokio::fs::read(&audio.path).await {
                Ok(bytes) => {
                    let _ = tx
                        .send(TgOutbound::SendVoice {
                            chat_id,
                            filename: audio.file_name(),
                            mime_type: audio.mime.to_owned(),
                            bytes,
                            is_opus: audio.is_opus,
                        })
                        .await;
                }
                Err(err) => warn!(chat_id, error = %err, "could not read synthesized speech"),
            }
        });
    }

    pub(super) fn resolve_active_session(
        &self,
        chat_id: i64,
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
        let pin = self.session_pin_for(chat_id, &bot.name);
        let active = pick_session(sessions, self.chat_thread(chat_id, bot.id), pin.as_deref())
            .cloned()
            .ok_or_else(|| format!("Bot @{} has no active session available.", bot.name))?;
        Ok((bot, active))
    }

    /// `/main`: back to the bot's Main session. A route session pin would otherwise win
    /// over a cleared selection, so the Main session is selected explicitly then.
    pub(super) fn select_main_session(&mut self, chat_id: i64, bot: &Bot) {
        let main_id = self.session_pin_for(chat_id, &bot.name).and_then(|_| {
            self.sessions_by_bot
                .get(&bot.id)
                .and_then(|list| list.iter().find(|s| s.kind == SessionKind::Main))
                .map(|s| s.id)
        });
        self.set_chat_thread(chat_id, bot.id, main_id);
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

    pub(super) fn check_authorized(&self, chat_id: i64) -> bool {
        if is_chat_authorized(&self.config.allowed_chat_ids, chat_id) {
            return true;
        }
        if self.config.allowed_chat_ids.is_empty() {
            warn!(
                chat_id,
                "Telegram pairing required: allowed_chat_ids is empty; add `allowed_chat_ids = [{chat_id}]` under `[telegram]` in ~/.config/hespa/config.toml"
            );
        } else {
            warn!(
                chat_id,
                "rejected Telegram update from unauthorized chat_id"
            );
        }
        false
    }

    /// Sender check inside an allowed chat: group chats honor `allowed_user_ids`.
    pub(super) fn check_sender(
        &self,
        chat_id: i64,
        chat_type: Option<&str>,
        sender: Option<i64>,
    ) -> bool {
        let is_dm = chat_type.map_or(chat_id > 0, |t| t.eq_ignore_ascii_case("private"));
        if is_sender_authorized(&self.config.allowed_user_ids, is_dm, sender.as_ref()) {
            return true;
        }
        warn!(
            chat_id,
            sender = ?sender,
            "rejected Telegram update from a sender not in allowed_user_ids"
        );
        false
    }
}
