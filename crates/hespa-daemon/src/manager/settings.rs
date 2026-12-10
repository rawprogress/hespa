use super::*;

impl SessionManager {
    /// Optional runtime override for the GitHub webhook secret (primarily for isolated testing).
    pub async fn set_github_webhook_secret(&self, secret: Option<String>) {
        *self.github_webhook_secret_override.write().await = secret
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
    }

    /// Records a GitHub `X-GitHub-Delivery` id. Returns `false` if it was already seen
    /// recently (a redelivery or replay), in which case the payload must not be processed.
    pub async fn record_github_delivery(&self, delivery_id: &str) -> bool {
        const MAX_REMEMBERED: usize = 2048;
        let mut seen = self.github_seen_deliveries.lock().await;
        if seen.iter().any(|d| d == delivery_id) {
            return false;
        }
        if seen.len() >= MAX_REMEMBERED {
            seen.pop_front();
        }
        seen.push_back(delivery_id.to_owned());
        true
    }

    /// Resolves the active GitHub webhook secret (override first, then `HESPA_GITHUB_WEBHOOK_SECRET`).
    pub async fn effective_github_webhook_secret(&self) -> Option<String> {
        if let Some(ref s) = *self.github_webhook_secret_override.read().await
            && !s.trim().is_empty()
        {
            return Some(s.clone());
        }
        std::env::var("HESPA_GITHUB_WEBHOOK_SECRET")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    }

    /// Durably marks a Kanban task as originating from untrusted external input.
    pub async fn mark_kanban_task_untrusted(&self, task_id: Uuid) {
        self.untrusted_kanban_tasks.lock().await.insert(task_id);
        if let Err(err) = self.store.set_kanban_task_untrusted(task_id, true) {
            tracing::warn!(%task_id, error = %err, "failed to persist untrusted Kanban taint");
        }
    }

    pub async fn is_kanban_task_untrusted(&self, task_id: Uuid) -> bool {
        self.untrusted_kanban_tasks.lock().await.contains(&task_id)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<DaemonBroadcast> {
        self.tx.subscribe()
    }

    /// Returns whether trusted sessions auto-confirm memory facts and `USER.md` proposals.
    pub fn auto_confirm_memory(&self) -> bool {
        self.auto_confirm_memory.load(Ordering::SeqCst)
    }

    /// Returns whether trusted sessions/runs auto-promote evolution candidates and skills.
    pub fn auto_confirm_evolution(&self) -> bool {
        self.auto_confirm_evolution.load(Ordering::SeqCst)
    }

    /// Updates live auto-confirm settings for trusted turns and broadcasts the change.
    /// Whether MCP `history_search` may read other bots' history (`allow_cross_bot_history`).
    pub fn allow_cross_bot_history(&self) -> bool {
        self.allow_cross_bot_history.load(Ordering::SeqCst)
    }

    /// Applies `[network] fetch_via_proxy` (default `false`) to library/Playbook fetches.
    pub fn set_fetch_via_proxy(&self, via_proxy: bool) {
        crate::net_guard::set_fetch_via_proxy(via_proxy);
    }

    /// Applies the operator's `allow_cross_bot_history` config flag (default `false`).
    pub fn set_allow_cross_bot_history(&self, allow: bool) {
        self.allow_cross_bot_history.store(allow, Ordering::SeqCst);
    }

    /// Applies `[engine.antigravity] isolated_profile` (default `false`).
    pub fn set_antigravity_isolated_default(&self, isolated: bool) {
        self.antigravity_isolated_default
            .store(isolated, Ordering::SeqCst);
    }

    /// Whether `bot` runs with its isolated Antigravity profile.
    pub fn bot_uses_isolated_profile(&self, bot: &Bot) -> bool {
        bot.uses_isolated_profile(self.antigravity_isolated_default.load(Ordering::SeqCst))
    }

    /// The isolated Antigravity profile directory of `bot_id`:
    /// `<data_dir>/engines/antigravity/<bot_id>`.
    pub fn antigravity_profile_dir(&self, bot_id: Uuid) -> PathBuf {
        self.store
            .data_dir()
            .join("engines")
            .join("antigravity")
            .join(bot_id.to_string())
    }

    pub fn set_auto_confirm(&self, memory: bool, evolution: bool) {
        self.auto_confirm_memory.store(memory, Ordering::SeqCst);
        self.auto_confirm_evolution
            .store(evolution, Ordering::SeqCst);
        let _ = self
            .tx
            .send(DaemonBroadcast::AutoConfirmUpdated { memory, evolution });
    }

    /// Sets the `config.toml` path used for daemon-owned config writes (first caller wins).
    ///
    /// Without it (embedded/test daemons) approved pairings only update running bridges.
    pub fn set_config_path(&self, path: std::path::PathBuf) {
        let _ = self.config_path.set(path);
    }

    /// `config.toml` path set via [`Self::set_config_path`], if any.
    pub fn config_path(&self) -> Option<&std::path::Path> {
        self.config_path.get().map(std::path::PathBuf::as_path)
    }

    /// Latest self-update status (sent to every client after `hello_ack`).
    pub fn update_status(&self) -> UpdateStatus {
        self.update_status
            .read()
            .map_or_else(|poisoned| poisoned.into_inner().clone(), |s| s.clone())
    }

    /// Stores and broadcasts a new self-update status.
    pub fn set_update_status(&self, status: UpdateStatus) {
        match self.update_status.write() {
            Ok(mut guard) => *guard = status.clone(),
            Err(poisoned) => *poisoned.into_inner() = status.clone(),
        }
        let _ = self
            .tx
            .send(DaemonBroadcast::UpdateStatus(Box::new(status)));
    }

    /// Connects the self-updater task's command channel (first caller wins).
    pub fn attach_updater(&self, tx: mpsc::Sender<crate::update::UpdateCommand>) {
        let _ = self.update_tx.set(tx);
    }

    /// Forwards a self-update request. Returns the current status directly when
    /// no updater is running (the updater otherwise broadcasts the new status).
    pub async fn update_command(&self, cmd: crate::update::UpdateCommand) -> Option<UpdateStatus> {
        if let Some(tx) = self.update_tx.get()
            && tx.send(cmd).await.is_ok()
        {
            return None;
        }
        Some(self.update_status())
    }

    /// Why the daemon is not idle (a running turn, background task, permission
    /// prompt, job, loop, room turn, or Kanban dispatch), or `None` when idle.
    pub async fn busy_reason(&self) -> Option<String> {
        {
            let warm = self.warm.lock().await;
            if warm.values().any(|p| p.running) {
                return Some("a session is running a turn".to_owned());
            }
            if warm.values().any(|p| p.background_tasks > 0) {
                return Some("an engine background task is running".to_owned());
            }
        }
        if self
            .pending_perms
            .lock()
            .await
            .values()
            .any(|m| !m.is_empty())
        {
            return Some("a permission prompt is pending".to_owned());
        }
        if !self.active_job_runs.lock().await.is_empty()
            || !self.job_run_deliveries.lock().await.is_empty()
        {
            return Some("a job run is in progress".to_owned());
        }
        if !self.active_loop_turns.lock().await.is_empty() {
            return Some("a session loop turn is in progress".to_owned());
        }
        if !self.active_room_turns.lock().await.is_empty() {
            return Some("a War-Room turn is in progress".to_owned());
        }
        if self.kanban_dispatch_lock.try_lock().is_err() {
            return Some("a Kanban dispatch is in progress".to_owned());
        }
        if self
            .store
            .list_sessions_with_pending_inbox()
            .is_ok_and(|v| !v.is_empty())
        {
            return Some("queued messages are waiting to run".to_owned());
        }
        None
    }

    /// Snapshots `hespa.db` and `memory.db` (if present) into `dir` via `VACUUM INTO`.
    pub async fn backup_databases_to(&self, dir: PathBuf) -> Result<Vec<String>, String> {
        let store = Arc::clone(&self.store);
        tokio::task::spawn_blocking(move || {
            std::fs::create_dir_all(&dir)
                .map_err(|e| format!("failed creating `{}`: {e}", dir.display()))?;
            let mut files = Vec::new();
            store
                .backup_to(&dir.join("hespa.db"))
                .map_err(|e| format!("failed backing up hespa.db: {e}"))?;
            files.push("hespa.db".to_owned());
            let memory_src = store.data_dir().join("memory.db");
            if memory_src.is_file() {
                crate::backup::vacuum_sqlite_file(&memory_src, &dir.join("memory.db"))
                    .map_err(|e| format!("failed backing up memory.db: {e}"))?;
                files.push("memory.db".to_owned());
            }
            Ok(files)
        })
        .await
        .map_err(|e| format!("backup task failed: {e}"))?
    }

    /// Answers a client `backup_databases` request: snapshots both databases into a
    /// fresh daemon-chosen `<data_dir>/backups/online-<ts>/` directory and returns it.
    /// The destination is never client-controlled, so a remote client cannot make the
    /// daemon write outside its data directory.
    pub async fn backup_databases_online(&self) -> Result<(PathBuf, Vec<String>), String> {
        let root = self.store.data_dir().join(crate::backup::BACKUPS_DIR_NAME);
        let dir = crate::backup::unique_timestamped_dir(&root, "online");
        match self.backup_databases_to(dir.clone()).await {
            Ok(files) => {
                let data_dir = self.store.data_dir().to_path_buf();
                let _ = tokio::task::spawn_blocking(move || {
                    crate::backup::prune_managed_backups(&data_dir)
                })
                .await;
                Ok((dir, files))
            }
            Err(err) => {
                let _ = std::fs::remove_dir_all(&dir);
                Err(err)
            }
        }
    }

    pub(crate) fn broadcast(&self, msg: DaemonBroadcast) {
        let _ = self.tx.send(msg);
    }

    pub async fn is_session_running(&self, session_id: Uuid) -> bool {
        self.warm
            .lock()
            .await
            .get(&session_id)
            .is_some_and(|p| p.running)
    }

    pub async fn set_channel_configs(
        &self,
        telegram: Option<TelegramConfig>,
        discord: Option<DiscordConfig>,
        slack: Option<hespa_proto::SlackConfig>,
    ) {
        *self.channel_configs.write().await = (telegram, discord, slack);
    }

    pub fn claude_version(&self) -> Option<&str> {
        self.claude_version.as_deref()
    }

    pub fn host_name(&self) -> &str {
        &self.host_name
    }

    pub fn mcp_registry(&self) -> &Arc<McpRegistry> {
        &self.mcp_registry
    }

    pub async fn set_mcp_url(&self, url: String) {
        *self.mcp_url.write().await = Some(url);
    }

    pub async fn set_rate_limit_utilization(&self, raw: Option<f64>) {
        *self.last_rate_limit_pct.write().await = raw.map(crate::scheduler::utilization_to_pct);
    }

    pub async fn latest_rate_limit_pct(&self) -> Option<f64> {
        *self.last_rate_limit_pct.read().await
    }

    pub async fn set_engines(&self, engines: Vec<EngineAvailability>) {
        *self.engines.write().await = engines;
    }

    pub async fn engines(&self) -> Vec<EngineAvailability> {
        self.engines.read().await.clone()
    }

    pub async fn set_notifications(&self, config: NotificationConfig) {
        self.notifier.set_config(config).await;
    }

    pub fn notify(&self, title: &str, body: &str) {
        self.notifier.notify(title, body);
    }

    /// Sends a categorized notification (desktop, ntfy, Web Push) in the background.
    pub fn notify_event(&self, notification: Notification) {
        self.notifier.send(notification);
    }

    /// Current `[notifications]` settings.
    pub async fn notification_config(&self) -> NotificationConfig {
        self.notifier.config().await
    }

    /// Remote access state (Web PWA sessions, pairing, Web Push, action tokens).
    pub fn remote(&self) -> &Arc<RemoteAccess> {
        &self.remote
    }

    /// Applies `[remote]` settings (public URL, session lifetime).
    pub fn set_remote_config(&self, config: hespa_proto::RemoteConfig) {
        self.remote.set_config(config);
    }

    /// Pushes "turn finished" when a successful turn ran at least
    /// `[notifications] long_turn_secs`.
    pub(super) async fn notify_long_turn(
        &self,
        session_id: Uuid,
        bot_id: Uuid,
        duration_ms: u64,
        result_text: Option<&str>,
    ) {
        let threshold_secs = self.notifier.config().await.long_turn_secs;
        if threshold_secs == 0 || duration_ms < threshold_secs.saturating_mul(1000) {
            return;
        }
        let bot_name = self
            .store
            .get_bot(bot_id)
            .map(|b| b.name)
            .unwrap_or_else(|_| "bot".to_owned());
        let secs = duration_ms / 1000;
        let took = if secs >= 3600 {
            format!("{}h {}m", secs / 3600, (secs % 3600) / 60)
        } else {
            format!("{}m {}s", secs / 60, secs % 60)
        };
        let summary = result_text
            .and_then(|t| t.lines().map(str::trim).find(|l| !l.is_empty()))
            .unwrap_or("The turn finished.");
        self.notifier.send(
            Notification::new(
                hespa_proto::NotifyKind::TurnFinished,
                format!("Hespa Turn Finished ({bot_name})"),
                format!("Finished after {took}. {summary}"),
            )
            .session(session_id),
        );
    }

    /// Sends a test notification through every configured channel and returns the
    /// channels it reached.
    pub async fn send_test_notification(
        &self,
        priority: Option<hespa_proto::NotifyPriority>,
    ) -> Vec<String> {
        self.remote.reachable(false).await;
        let priority = priority.unwrap_or_default();
        let n = Notification::new(
            hespa_proto::NotifyKind::Inbox,
            format!("Hespa test notification ({})", priority.as_str()),
            format!("Notifications from {} reach this device.", self.host_name),
        )
        .with_priority(priority);
        self.notifier.deliver_event(&n).await
    }

    /// Held quiet-hours notifications and escalating Needs-You items (device settings).
    pub fn notification_counters(&self) -> (usize, usize) {
        (self.notifier.held_count(), self.notifier.escalating_count())
    }

    /// Delivers external, untrusted content (e.g. an email) into `session_id`: refuses a
    /// bot's Main session, then taints the session *before* the message is queued.
    pub async fn send_untrusted_message(
        self: &Arc<Self>,
        session_id: Uuid,
        delivery_id: Uuid,
        text: String,
        attachments: Vec<hespa_proto::Attachment>,
        origin: hespa_proto::MessageOrigin,
    ) -> Result<(), ManagerError> {
        let session = self.get_session(session_id)?;
        if session.kind == SessionKind::Main {
            return Err(ManagerError::Db(DbError::InvalidInput(
                "untrusted content is never sent to a Main session; open a thread".to_owned(),
            )));
        }
        self.taint_session(session_id, TaintSource::Channel).await;
        // Always queued: never steered into a turn that may still run with the old mode.
        self.send_user_message_v5(
            session_id,
            delivery_id,
            neutralize_untrusted_text(text),
            hespa_proto::InboxMode::Queue,
            attachments,
            Some(origin),
        )
        .await
    }

    pub fn record_audit(
        &self,
        bot_id: Option<Uuid>,
        session_id: Option<Uuid>,
        kind: &str,
        summary: &str,
    ) {
        if let Err(err) = self.store.record_audit(bot_id, session_id, kind, summary) {
            warn!(%kind, error = %err, "failed writing audit log entry");
        }
    }

    pub fn list_audit(
        &self,
        bot_id: Option<Uuid>,
        kind: Option<&str>,
        limit: u32,
    ) -> Result<Vec<AuditEntry>, ManagerError> {
        Ok(self.store.list_audit(bot_id, kind, limit)?)
    }
}

impl SessionManager {
    /// Applies the `[jobs]` config section.
    /// Channel bridge status view (Telegram, Discord, Slack, Matrix, Signal, Email).
    pub fn channel_statuses(&self) -> Vec<hespa_proto::ChannelStatus> {
        self.channels.snapshot()
    }

    pub(super) fn broadcast_channel_statuses(&self) {
        let _ = self
            .tx
            .send(DaemonBroadcast::ChannelStatuses(self.channels.snapshot()));
    }

    /// Sets the configured channel bridges (daemon startup).
    pub fn configure_channels(&self, channels: &[crate::channel_status::ConfiguredChannel]) {
        self.channels.configure(channels);
        self.broadcast_channel_statuses();
    }

    /// A channel bridge connected to (or disconnected from) the daemon WebSocket.
    pub fn channel_bridge_connection(&self, channel: hespa_proto::ChannelKind, connected: bool) {
        if connected {
            self.channels.bridge_connected(channel);
        } else {
            self.channels.bridge_disconnected(channel);
        }
        self.broadcast_channel_statuses();
    }

    /// A channel bridge task ended, optionally with the error that stopped it.
    pub fn channel_bridge_stopped(&self, channel: hespa_proto::ChannelKind, error: Option<String>) {
        self.channels.bridge_stopped(channel, error);
        self.broadcast_channel_statuses();
    }

    /// A channel bridge reported its platform connection state.
    pub fn report_channel_status(&self, report: hespa_proto::ChannelStatusReport) {
        self.channels.report(report);
        self.broadcast_channel_statuses();
    }
}

impl SessionManager {
    pub async fn set_default_sandbox_image(&self, image: Option<String>) {
        *self.default_sandbox_image.write().await =
            image.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
    }

    pub async fn default_sandbox_image(&self) -> Option<String> {
        self.default_sandbox_image.read().await.clone()
    }

    pub async fn quota_stats(&self) -> Result<QuotaStats, ManagerError> {
        let throttle = hespa_proto::QUOTA_NEAR_LIMIT_PCT;
        let util = *self.last_rate_limit_pct.read().await;
        let engines = self.engine_quotas().await;
        let store = Arc::clone(&self.store);
        let mut stats =
            tokio::task::spawn_blocking(move || store.compute_quota_stats(throttle, util))
                .await
                .map_err(|err| ManagerError::Io(std::io::Error::other(err)))?
                .map_err(ManagerError::Db)?;
        stats.engines = engines;
        Ok(stats)
    }
}
