use super::*;

impl SessionManager {
    /// Creates a manager that dispatches inbox items immediately (embedders and tests).
    pub fn new(
        store: Arc<Store>,
        engine_factory: Arc<dyn EngineFactory>,
        claude_version: Option<String>,
        host_name: String,
    ) -> Arc<Self> {
        Self::build(store, engine_factory, claude_version, host_name, true)
    }

    /// Creates a manager that keeps queued inbox items (including those persisted before
    /// a restart) waiting until [`Self::complete_startup`] is called, so no engine is
    /// spawned before the daemon's config is applied and its MCP listener is bound.
    pub fn new_awaiting_startup(
        store: Arc<Store>,
        engine_factory: Arc<dyn EngineFactory>,
        claude_version: Option<String>,
        host_name: String,
    ) -> Arc<Self> {
        Self::build(store, engine_factory, claude_version, host_name, false)
    }

    pub(super) fn build(
        store: Arc<Store>,
        engine_factory: Arc<dyn EngineFactory>,
        claude_version: Option<String>,
        host_name: String,
        startup_complete: bool,
    ) -> Arc<Self> {
        let initial_engines = claude_version
            .as_ref()
            .map(|ver| {
                vec![EngineAvailability {
                    acp_presets: Vec::new(),
                    engine: EngineKind::ClaudeCode,
                    available: true,
                    version: Some(ver.clone()),
                    logged_in: true,
                    models: Vec::new(),
                }]
            })
            .unwrap_or_default();
        let initial_engine_quotas: HashMap<EngineKind, hespa_proto::EngineQuota> = store
            .list_engine_quotas()
            .unwrap_or_else(|err| {
                warn!(error = %err, "failed loading stored engine quotas");
                Vec::new()
            })
            .into_iter()
            .map(|q| (q.engine, q))
            .collect();

        let memory = match MemoryStore::open(store.data_dir()) {
            Ok(mem) => {
                // Covers `pre-migrate-memory-*` written by a memory.db migration just now.
                crate::backup::prune_managed_backups(store.data_dir());
                Some(Arc::new(mem))
            }
            Err(err) => {
                error!(error = %err, "failed opening cognitive memory store");
                None
            }
        };

        let default_notify = NotificationConfig {
            desktop: !cfg!(test),
            ..NotificationConfig::default()
        };

        let http_client = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        let (auth_token, auth_token_env_override) = load_or_generate_auth_token(store.data_dir());
        let remote = Arc::new(RemoteAccess::open(store.data_dir()));
        let notifier = Notifier::new(default_notify)
            .with_remote(Arc::clone(&remote))
            .with_state_dir(store.data_dir());
        let hub = crate::hub::HubState::open(store.data_dir());
        // Bot API keys entered in a client live in `<data_dir>/secrets.env`; engines resolve
        // `api_key_env` from the environment first, then from this file.
        hespa_engine::secrets::set_secrets_file(Some(hespa_engine::secrets::secrets_env_path(
            store.data_dir(),
        )));

        // Untrusted taint is durable: reload it so a restart never "launders" a session or
        // Kanban task that already ingested external content.
        let initial_untrusted_sessions = store.list_session_taints().unwrap_or_else(|err| {
            tracing::warn!(error = %err, "failed to load untrusted sessions; starting empty");
            HashMap::new()
        });
        let initial_untrusted_tasks = store.list_untrusted_kanban_task_ids().unwrap_or_else(|err| {
            tracing::warn!(error = %err, "failed to load untrusted Kanban tasks; starting empty");
            HashSet::new()
        });

        let (tx, _) = broadcast::channel(1024);
        let (pump_tx, mut pump_rx) = mpsc::unbounded_channel::<Uuid>();
        let mgr = Arc::new(Self {
            store,
            memory,
            engine_factory,
            warm: Arc::new(Mutex::new(HashMap::new())),
            pump_state: Arc::new(Mutex::new(HashMap::new())),
            pending_perms: Arc::new(Mutex::new(HashMap::new())),
            untrusted_sessions: Arc::new(Mutex::new(initial_untrusted_sessions)),
            source_tool_trust: taint::SourceToolTrust::default(),
            channels: Arc::new(crate::channel_status::ChannelRegistry::new()),
            room_deliveries: Arc::new(Mutex::new(HashMap::new())),
            active_room_turns: Arc::new(Mutex::new(HashMap::new())),
            job_run_deliveries: Arc::new(Mutex::new(HashMap::new())),
            active_job_runs: Arc::new(Mutex::new(HashMap::new())),
            loop_deliveries: Arc::new(Mutex::new(HashSet::new())),
            attended_deliveries: Arc::new(Mutex::new(HashSet::new())),
            channel_send_waiters: Arc::new(std::sync::Mutex::new(HashMap::new())),
            unattended_turns: Arc::new(Mutex::new(HashSet::new())),
            queued_origins: Arc::new(std::sync::Mutex::new(HashMap::new())),
            active_loop_turns: Arc::new(Mutex::new(HashSet::new())),
            active_turn_text: Arc::new(Mutex::new(HashMap::new())),
            active_turn_errors: Arc::new(Mutex::new(HashMap::new())),
            task_snapshots: Arc::new(Mutex::new(HashMap::new())),
            lost_tasks: Arc::new(Mutex::new(HashMap::new())),
            gate_failure_streaks: Arc::new(Mutex::new(HashMap::new())),
            tx,
            pump_tx,
            kanban_dispatch_lock: Arc::new(Mutex::new(())),
            untrusted_kanban_tasks: Arc::new(Mutex::new(initial_untrusted_tasks)),
            auth_token,
            auth_token_env_override,
            github_webhook_secret_override: Arc::new(RwLock::new(None)),
            github_seen_deliveries: Arc::new(Mutex::new(std::collections::VecDeque::new())),
            mcp_registry: Arc::new(McpRegistry::default()),
            mcp_url: Arc::new(RwLock::new(None)),
            claude_version,
            host_name,
            last_rate_limit_pct: Arc::new(RwLock::new(None)),
            engine_quotas: Arc::new(RwLock::new(initial_engine_quotas)),
            quota_refresh_attempts: Arc::new(std::sync::Mutex::new(HashMap::new())),
            quota_refresh_lock: Arc::new(Mutex::new(())),
            engines: Arc::new(RwLock::new(initial_engines)),
            mesh: MeshClient::new(),
            notifier,
            remote,
            http_client,
            channel_configs: Arc::new(RwLock::new((None, None, None))),
            playbooks_config: Arc::new(RwLock::new(hespa_proto::PlaybookConfig::default())),
            default_sandbox_image: Arc::new(RwLock::new(None)),
            openai_idempotency: Arc::new(crate::openai_api::IdempotencyStore::new()),
            auto_confirm_memory: Arc::new(AtomicBool::new(true)),
            auto_confirm_evolution: Arc::new(AtomicBool::new(true)),
            allow_cross_bot_history: Arc::new(AtomicBool::new(false)),
            antigravity_isolated_default: Arc::new(AtomicBool::new(false)),
            archive_nothing_to_do: Arc::new(AtomicBool::new(true)),
            knowledge_vault: std::sync::RwLock::new(None),
            knowledge_vault_untrusted: AtomicBool::new(false),
            update_status: std::sync::RwLock::new(UpdateStatus {
                current_version: env!("CARGO_PKG_VERSION").to_owned(),
                phase: UpdatePhase::Disabled,
                ..UpdateStatus::default()
            }),
            update_tx: std::sync::OnceLock::new(),
            config_path: std::sync::OnceLock::new(),
            startup_complete: AtomicBool::new(startup_complete),
            cockpit: cockpit::CockpitState::default(),
            hub,
            autopilot: crate::autopilot::AutopilotState::default(),
            ship_runtime: Arc::new(crate::ship::ShipRuntime::default()),
            memory_runtime: Arc::new(crate::memory_ops::MemoryRuntime::default()),
            maintenance: Arc::new(crate::maintenance::MaintenanceRuntime::default()),
            endpoints: Arc::new(crate::endpoint::EndpointRuntime::default()),
        });

        // Recover crashed 'running' turns, stale session statuses, and orphaned
        // Kanban tasks BEFORE starting background workers or draining queued inboxes.
        // Kanban tasks and active goals are resumed (or blocked) once the `[autopilot]`
        // config is applied: right away for managers that start complete, otherwise in
        // `complete_startup`.
        match mgr.store.recover_interrupted_on_boot() {
            Ok((interrupted, running_kanban)) => {
                mgr.autopilot_set_boot_recovery(crate::autopilot::BootRecovery {
                    interrupted,
                    running_kanban,
                });
            }
            Err(err) => {
                warn!(error = %err, "failed recovering interrupted state on boot");
            }
        }
        // Job runs parked on a rate limit keep waiting; every other running one is orphaned.
        let kept_job_runs = mgr.autopilot_restore_parked_job_runs();
        match mgr.store.fail_orphaned_job_runs(
            "Interrupted: the daemon stopped before this run finished.",
            &kept_job_runs,
        ) {
            Ok(runs) if !runs.is_empty() => {
                info!(
                    job_runs = runs.len(),
                    "failed job runs orphaned by a daemon restart"
                );
            }
            Ok(_) => {}
            Err(err) => warn!(error = %err, "failed closing orphaned job runs on boot"),
        }

        // Dedicated inbox pump worker (breaks async recursion & serializes follow-up dispatch).
        let weak_pump = Arc::downgrade(&mgr);
        tokio::spawn(async move {
            while let Some(session_id) = pump_rx.recv().await {
                let Some(strong) = weak_pump.upgrade() else {
                    break;
                };
                if let Err(err) = strong.pump_inbox(session_id).await {
                    warn!(%session_id, error = %err, "failed pumping next queued message");
                }
            }
        });

        // Migrate legacy `@shared/USER.md` imports and refresh every bot's User Core block.
        mgr.sync_user_core_all_bots();

        // Needs-You push + Mission Control activity tracker.
        cockpit::spawn_watcher(Arc::downgrade(&mgr), mgr.tx.subscribe());
        // Re-send unanswered high-urgency Needs-You items.
        escalation::spawn_escalation(Arc::downgrade(&mgr));
        // Deliver the quiet-hours summary for notifications held before a restart.
        mgr.notifier.resume_held();

        // Background idle reaper: respects active turns and active background tasks!
        let weak = Arc::downgrade(&mgr);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(60));
            loop {
                interval.tick().await;
                let Some(strong) = weak.upgrade() else {
                    break;
                };
                strong.reap_idle_processes().await;
            }
        });

        // Background proactive job scheduler (ticks every 15s).
        crate::scheduler::spawn_scheduler(Arc::downgrade(&mgr));

        // Background recurring session loop ticker (5s) and Kanban dispatcher (15s).
        crate::loops::spawn_loop_ticker(Arc::downgrade(&mgr));
        crate::kanban::spawn_kanban_dispatcher(Arc::downgrade(&mgr));
        // Rate-limit park resumes and the turn watchdog (15s).
        crate::autopilot::spawn_autopilot_worker(Arc::downgrade(&mgr));
        crate::ship::spawn_ship_worker(Arc::downgrade(&mgr));
        // Daily access-log compaction and (opt-in) embedding backfill.
        crate::memory_ops::spawn_memory_worker(Arc::downgrade(&mgr));
        // Daily retention / database maintenance and daemon.log rotation.
        crate::maintenance::spawn_maintenance_worker(Arc::downgrade(&mgr));
        // Hub: restore peer submissions and poll open `@bot@host` requests (3s).
        mgr.hub_boot();
        hub_ops::spawn_hub_poller(Arc::downgrade(&mgr));

        // Drain any queued 'pending' inbox rows on boot (deferred until startup completes).
        if startup_complete {
            mgr.apply_boot_recovery();
            mgr.drain_pending_inboxes();
        }

        mgr
    }

    /// Marks startup as complete (config applied, listener bound) and drains every inbox
    /// item that was queued meanwhile. Idempotent.
    pub fn complete_startup(&self) {
        if !self.startup_complete.swap(true, Ordering::SeqCst) {
            self.remove_stale_mcp_configs();
            self.apply_boot_recovery();
            self.drain_pending_inboxes();
        }
    }

    /// Whether [`Self::complete_startup`] ran (or the manager started complete).
    pub(crate) fn startup_completed(&self) -> bool {
        self.startup_complete.load(Ordering::SeqCst)
    }

    /// Binds a resumed job run to the turn that will carry `delivery_id`.
    pub(crate) async fn register_job_run_delivery(&self, delivery_id: Uuid, run: ActiveJobRun) {
        self.job_run_deliveries
            .lock()
            .await
            .insert(delivery_id, run);
    }

    /// Every running turn with its time since the last engine event (turn watchdog).
    pub(crate) async fn running_turn_activity(
        &self,
        now: Instant,
    ) -> Vec<crate::autopilot::RunningTurn> {
        let running: Vec<(Uuid, Duration)> = {
            let guard = self.warm.lock().await;
            guard
                .iter()
                .filter(|(_, p)| p.running)
                .map(|(id, p)| (*id, now.saturating_duration_since(p.last_activity)))
                .collect()
        };
        let mut out = Vec::with_capacity(running.len());
        for (session_id, idle) in running {
            let unattended = self.unattended_turns.lock().await.contains(&session_id);
            let awaiting_person = self
                .pending_perms
                .lock()
                .await
                .get(&session_id)
                .is_some_and(|m| !m.is_empty());
            out.push(crate::autopilot::RunningTurn {
                session_id,
                idle,
                unattended,
                awaiting_person,
            });
        }
        out
    }

    /// Removes `<runtime_dir>/mcp-*.json` files that belong to no live engine process
    /// (left behind by a crash or an earlier daemon run; their tokens are void). Best
    /// effort: returns the number of files removed.
    pub fn remove_stale_mcp_configs(&self) -> usize {
        let Ok(warm) = self.warm.try_lock() else {
            debug!("engine processes busy; skipping the stale MCP config sweep");
            return 0;
        };
        let live: HashSet<PathBuf> = warm
            .values()
            .filter_map(|proc| proc.mcp_config_path.clone())
            .collect();
        drop(warm);
        let removed =
            crate::mcp::remove_stale_session_mcp_configs(&self.store.runtime_dir(), &live);
        if removed > 0 {
            info!(removed, "removed stale session MCP config files");
        }
        removed
    }

    /// Triggers inbox pumping for every session with persisted `'pending'` inbox entries.
    pub fn drain_pending_inboxes(&self) {
        if let Ok(pending_sessions) = self.store.list_sessions_with_pending_inbox() {
            for sid in pending_sessions {
                let _ = self.pump_tx.send(sid);
            }
        }
    }

    /// Returns the active 256-bit daemon auth token (`HESPA_AUTH_TOKEN` if set, else `<data_dir>/auth.token`).
    pub fn auth_token(&self) -> String {
        if let Ok(env_tok) = std::env::var("HESPA_AUTH_TOKEN") {
            let trimmed = env_tok.trim();
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }
        self.auth_token.clone()
    }

    /// Returns `true` when `HESPA_AUTH_TOKEN` is explicitly set in the environment.
    pub fn auth_token_env_forced(&self) -> bool {
        self.auth_token_env_override
            || std::env::var("HESPA_AUTH_TOKEN")
                .ok()
                .is_some_and(|v| !v.trim().is_empty())
    }
}
