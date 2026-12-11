use super::*;

impl SessionManager {
    pub(super) async fn ensure_warm_process(
        self: &Arc<Self>,
        session_id: Uuid,
    ) -> Result<Arc<dyn EngineHandle>, ManagerError> {
        // A session holding untrusted content never starts a turn on a process that runs
        // commands or edits without asking: switch it live, or restart it below.
        if self.session_tools_restricted(session_id).await {
            self.restrict_warm_process(session_id).await;
            let guard = self.warm.lock().await;
            if guard
                .get(&session_id)
                .is_some_and(|p| taint::is_elevated(p.permissions) && p.running)
            {
                return Err(ManagerError::CommandRefused(
                    "the engine process still runs with an elevated permission mode; the \
                     untrusted message waits until its current turn ends"
                        .to_owned(),
                ));
            }
        }
        let stale_handle = {
            let mut guard = self.warm.lock().await;
            let restart_now = guard.get(&session_id).is_some_and(|p| {
                (p.restart_when_idle && !p.running && p.background_tasks == 0)
                    // Elevated but restricted (live switch failed): restart even with
                    // background tasks rather than run the turn in that mode.
                    || (p.restart_when_idle && !p.running && taint::is_elevated(p.permissions))
            });
            if restart_now {
                guard.remove(&session_id).map(|p| p.handle)
            } else if let Some(proc) = guard.get_mut(&session_id) {
                proc.last_activity = Instant::now();
                return Ok(Arc::clone(&proc.handle));
            } else {
                None
            }
        };
        if let Some(handle) = stale_handle {
            info!(%session_id, "restarting idle engine process to apply changed settings");
            let _ = handle.stop().await;
        }

        // Enforce warm process cap by evicting the oldest idle session without background tasks.
        self.evict_if_at_capacity().await;

        let session = self.store.get_session(session_id)?;
        let bot = self.store.get_bot(session.bot_id)?;
        let resume = self.store.is_engine_started(session_id)?;
        // Endpoint bots: (re)write the bot's OpenCode profile before anything else is set up.
        let endpoint_env = self.endpoint_launch_env(&bot).await?;

        // Identifies this engine process: its MCP token, config file, and task snapshots
        // belong to it alone, so cleanup of an older process never touches a newer one.
        let process_token = Uuid::new_v4();

        // Wire per-process Harness-MCP config if the loopback HTTP server is bound.
        let mcp_url = self.mcp_url.read().await.clone();
        let mut mcp_token: Option<String> = None;
        let mcp_config_path = if let Some(url) = mcp_url {
            let token = self.mcp_registry.issue_token(bot.id, session_id).await;
            match write_session_mcp_config(
                &self.store.runtime_dir(),
                session_id,
                process_token,
                &url,
                &token,
            ) {
                Ok(path) => {
                    mcp_token = Some(token);
                    Some(path)
                }
                Err(err) => {
                    self.mcp_registry.revoke_token(&token).await;
                    warn!(%session_id, error = %err, "failed writing temp MCP config");
                    None
                }
            }
        } else {
            None
        };

        // Picks up direct edits of shared/USER.md before the engine reads its persona file.
        if let Err(err) = self.store.sync_bot_user_core(&bot) {
            warn!(bot = %bot.name, error = %err, "failed refreshing USER.md block in persona file");
        }
        if let Some(worktree) = session
            .worktree_path
            .as_deref()
            .filter(|w| *w != bot.workspace_path)
            && let Err(err) = self.store.sync_workspace_user_core(Path::new(worktree))
        {
            warn!(bot = %bot.name, error = %err, "failed refreshing USER.md block in the session worktree");
        }
        let harness_note = self.build_harness_note(&bot, &session);

        let workspace_path = session
            .worktree_path
            .as_deref()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(&bot.workspace_path));

        let fork_from_session_id = if resume {
            None
        } else {
            self.store.fork_from_engine_session_id(session_id)?
        };

        // Fail closed: if the sandbox configuration cannot be read, refuse to spawn
        // rather than silently falling back to unsandboxed host execution.
        let bot_sandbox = self.store.get_bot_sandbox(bot.id)?;
        let default_image = self.default_sandbox_image().await;
        let sandbox_image = bot_sandbox.image.or(default_image);

        let launch_permissions = self
            .effective_permissions(session_id, bot.permissions)
            .await;
        let profile_dir =
            (bot.engine == EngineKind::Antigravity).then(|| self.antigravity_profile_dir(bot.id));
        let isolated = self.bot_uses_isolated_profile(&bot);
        let profile_notice = profile_dir
            .as_deref()
            .and_then(|dir| profile_switch_notice(dir, session_id, isolated, resume));
        let config = LaunchConfig {
            engine: bot.engine,
            engine_session_id: session.engine_session_id,
            resume,
            fork_from_session_id,
            workspace_path,
            model: bot.model.clone(),
            effort: bot.effort,
            auth_mode: bot.auth_mode.clone(),
            permissions: launch_permissions,
            mcp_config_path: mcp_config_path.clone(),
            append_system_prompt: Some(harness_note),
            sandbox: bot_sandbox.mode,
            sandbox_image,
            sandbox_network_none: bot_sandbox.network_none,
            session_name: Some(session.title.trim().to_owned()).filter(|t| !t.is_empty()),
            state_dir: Some(self.store.runtime_dir()),
            extra_mcp_servers: self.bot_library_mcp_servers(bot.id),
            acp: bot.acp.clone(),
            extra_env: {
                let mut env = self.session_worktree_env(session_id);
                env.extend(endpoint_env);
                env
            },
            antigravity_profile_dir: profile_dir.filter(|_| isolated),
        };

        let tool_hooks = self.engine_tool_hooks(bot.engine, bot.id, session_id);
        let tool_hooks_registration = tool_hooks.as_ref().map(ToolHookRegistration::of);
        let (boxed_handle, mut rx) = match self
            .engine_factory
            .spawn_with_tool_hooks(config, tool_hooks)
            .await
        {
            Ok(pair) => pair,
            Err(err) => {
                self.release_process_mcp(mcp_token.as_deref(), mcp_config_path.as_deref())
                    .await;
                return Err(ManagerError::Engine(err));
            }
        };
        let handle: Arc<dyn EngineHandle> = Arc::from(boxed_handle);
        if let Some(message) = profile_notice
            && let Err(err) = self.record_system_notice(session_id, bot.id, message.to_owned())
        {
            warn!(%session_id, error = %err, "failed recording profile switch notice");
        }
        if let Err(err) = self.store.mark_engine_started(session_id) {
            let _ = handle.stop().await;
            self.release_process_mcp(mcp_token.as_deref(), mcp_config_path.as_deref())
                .await;
            return Err(ManagerError::Db(err));
        }

        {
            let mut guard = self.warm.lock().await;
            guard.insert(
                session_id,
                WarmProcess {
                    handle: Arc::clone(&handle),
                    last_activity: Instant::now(),
                    running: false,
                    background_tasks: 0,
                    turn_output_seen: false,
                    turn_saw_task_finish: false,
                    known_tool_ids: Default::default(),
                    open_tool_names: Default::default(),
                    active_inbox_id: None,
                    steered_inbox_ids: Vec::new(),
                    tool_hooks: tool_hooks_registration,
                    restart_when_idle: false,
                    mcp_config_path: mcp_config_path.clone(),
                    permissions: launch_permissions,
                },
            );
        }

        // Spawn reader loop for this session's engine events.
        let mgr = Arc::clone(self);
        let bot_id = session.bot_id;
        let handle_for_cleanup = Arc::clone(&handle);
        tokio::spawn(async move {
            let mut tasks = EngineTaskTracker::default();
            while let Some(payload) = rx.recv().await {
                tasks.observe(&payload);
                if let EventPayload::BackgroundTasksChanged {
                    active_count,
                    tasks: ref running,
                } = payload
                {
                    mgr.task_snapshots.lock().await.insert(
                        session_id,
                        TaskSnapshot {
                            process_token,
                            active_count,
                            tasks: running.clone(),
                        },
                    );
                }
                let payload = mgr.materialize_tool_image(session_id, payload).await;
                mgr.handle_engine_event(session_id, bot_id, payload).await;
            }
            // Close tasks this process can no longer finish, before any early return below.
            mgr.finish_orphaned_tasks(session_id, bot_id, process_token, &mut tasks)
                .await;
            // This process's MCP token and config file are its own: always release them,
            // even when a newer process already replaced it (whose token stays valid).
            mgr.release_process_mcp(mcp_token.as_deref(), mcp_config_path.as_deref())
                .await;
            // Engine process exited: remove from warm pool & clean pending state,
            // unless a newer warm process has already replaced this session.
            let (replaced, stale_inbox) = {
                let mut guard = mgr.warm.lock().await;
                match guard.get(&session_id) {
                    Some(p) if Arc::ptr_eq(&p.handle, &handle_for_cleanup) => {
                        let inbox = guard
                            .remove(&session_id)
                            .map(|mut p| p.take_turn_inbox_ids())
                            .unwrap_or_default();
                        (false, inbox)
                    }
                    Some(_) => (true, Vec::new()),
                    None => (false, Vec::new()),
                }
            };
            if replaced {
                return;
            }
            mgr.fail_turn_deliveries(
                session_id,
                &stale_inbox,
                "engine process exited before completing the turn",
            );
            mgr.cancel_pending_prompts(session_id, "Engine process exited")
                .await;
            mgr.unattended_turns.lock().await.remove(&session_id);
            mgr.active_room_turns.lock().await.remove(&session_id);
            if let Some(active_run) = mgr.active_job_runs.lock().await.remove(&session_id) {
                let duration_ms =
                    u64::try_from(active_run.started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
                let msg = "engine process exited before completing routine turn";
                let _ = mgr.finish_job_run(
                    active_run.run_id,
                    JobRunOutcome::Failed,
                    Some(session_id),
                    msg,
                    duration_ms,
                );
                mgr.deliver_job_run_output(
                    &active_run.output_ctx(Some(session_id)),
                    JobRunOutcome::Failed,
                    msg,
                );
            }
            mgr.active_loop_turns.lock().await.remove(&session_id);
            mgr.active_turn_text.lock().await.remove(&session_id);
            mgr.active_turn_errors.lock().await.remove(&session_id);
            let has_warm = mgr.warm.lock().await.contains_key(&session_id);
            if !has_warm {
                if let Ok(updated) = mgr
                    .store
                    .update_session_status(session_id, SessionStatus::Idle)
                {
                    let _ = mgr.tx.send(DaemonBroadcast::SessionUpdated(updated));
                }
                if mgr
                    .store
                    .list_sessions_with_pending_inbox()
                    .is_ok_and(|pending| pending.contains(&session_id))
                {
                    let _ = mgr.pump_tx.send(session_id);
                }
            }
        });

        Ok(handle)
    }

    /// Stores the raw image of a `ToolImage` event (top level or inside a subagent step)
    /// and registers it as a deliverable. The base64 payload never leaves this function:
    /// a stored image comes back with `file` set, a rejected one as a `SystemNotice`.
    pub(super) async fn materialize_tool_image(
        &self,
        session_id: Uuid,
        payload: EventPayload,
    ) -> EventPayload {
        match payload {
            EventPayload::SubagentActivity {
                parent_tool_use_id,
                event,
            } if matches!(*event, EventPayload::ToolImage { .. }) => {
                let inner = Box::pin(self.materialize_tool_image(session_id, *event)).await;
                EventPayload::SubagentActivity {
                    parent_tool_use_id,
                    event: Box::new(inner),
                }
            }
            EventPayload::ToolImage {
                tool_use_id,
                media_type,
                data_base64: Some(data),
                ..
            } => {
                let data_dir = self.store.data_dir().to_path_buf();
                let stored = tokio::task::spawn_blocking(move || {
                    crate::tool_images::store_tool_image(&data_dir, session_id, &data)
                })
                .await
                .unwrap_or_else(|err| Err(format!("image task failed ({err})")));
                let registered = stored.and_then(|img| {
                    self.store
                        .register_deliverable(
                            Some(session_id),
                            &img.path.to_string_lossy(),
                            &img.filename,
                            hespa_proto::DeliverableKind::Image,
                            img.mime_type,
                            img.size_bytes,
                        )
                        .map(|file| (img, file))
                        .map_err(|err| format!("cannot register image ({err})"))
                });
                match registered {
                    Ok((img, file)) => EventPayload::ToolImage {
                        tool_use_id,
                        media_type: img.mime_type.to_owned(),
                        width: img.width,
                        height: img.height,
                        size_bytes: img.size_bytes,
                        file: Some(file),
                        data_base64: None,
                    },
                    Err(reason) => {
                        warn!(%session_id, %tool_use_id, %media_type, %reason, "dropping tool result image");
                        EventPayload::SystemNotice {
                            message: format!(
                                "Tool result image ({media_type}) was not stored: {reason}."
                            ),
                        }
                    }
                }
            }
            other => other,
        }
    }

    /// Revokes one engine process's Harness-MCP token and deletes its config file.
    pub(super) async fn release_process_mcp(
        &self,
        token: Option<&str>,
        config_path: Option<&Path>,
    ) {
        if let Some(token) = token {
            self.mcp_registry.revoke_token(token).await;
        }
        if let Some(path) = config_path {
            let _ = std::fs::remove_file(path);
        }
    }
}

impl SessionManager {
    pub(super) async fn evict_if_at_capacity(&self) {
        let victim = {
            let mut guard = self.warm.lock().await;
            if guard.len() < MAX_WARM_PROCESSES {
                return;
            }
            let oldest_idle = guard
                .iter()
                .filter(|(_, p)| !p.running && p.background_tasks == 0)
                .min_by_key(|(_, p)| p.last_activity)
                .map(|(id, _)| *id);
            oldest_idle.and_then(|id| guard.remove(&id).map(|p| (id, p.handle)))
        };
        if let Some((id, handle)) = victim {
            info!(%id, "evicting oldest idle warm process");
            let _ = handle.stop().await;
        }
    }

    pub(super) async fn reap_idle_processes(&self) {
        let now = Instant::now();
        let expired: Vec<(Uuid, Arc<dyn EngineHandle>)> = {
            let mut guard = self.warm.lock().await;
            let ids: Vec<Uuid> = guard
                .iter()
                .filter(|(_, p)| {
                    !p.running
                        && p.background_tasks == 0
                        && now.duration_since(p.last_activity) >= IDLE_TIMEOUT
                })
                .map(|(id, _)| *id)
                .collect();
            ids.into_iter()
                .filter_map(|id| guard.remove(&id).map(|p| (id, p.handle)))
                .collect()
        };
        for (id, handle) in expired {
            info!(%id, "reaping idle warm engine process (resumable on next turn)");
            let _ = handle.stop().await;
        }
    }

    /// Stores a context-window measurement and broadcasts the session when it changed.
    /// A measurement with an unknown window keeps the last known window size.
    pub(super) fn update_session_context(&self, session_id: Uuid, mut context: ContextUsage) {
        let previous = self
            .store
            .get_session(session_id)
            .ok()
            .and_then(|s| s.context);
        if context.window_tokens == 0 {
            match previous {
                Some(prev) if prev.window_tokens > 0 => context.window_tokens = prev.window_tokens,
                _ => {}
            }
        }
        if previous == Some(context) {
            return;
        }
        match self.store.update_session_context(session_id, Some(context)) {
            Ok(updated) => {
                let _ = self.tx.send(DaemonBroadcast::SessionUpdated(updated));
            }
            Err(err) => debug!(%session_id, error = %err, "failed storing session context usage"),
        }
    }

    pub(crate) async fn stop_idle_bot_processes(&self, bot_id: Uuid) -> Result<(), ManagerError> {
        let session_ids: Vec<Uuid> = self
            .store
            .list_sessions(bot_id)?
            .into_iter()
            .map(|s| s.id)
            .collect();
        let idle_handles: Vec<(Uuid, Arc<dyn EngineHandle>)> = {
            let mut guard = self.warm.lock().await;
            let idle_ids: Vec<Uuid> = session_ids
                .into_iter()
                .filter(|sid| {
                    guard
                        .get(sid)
                        .is_some_and(|p| !p.running && p.background_tasks == 0)
                })
                .collect();
            idle_ids
                .into_iter()
                .filter_map(|sid| guard.remove(&sid).map(|p| (sid, p.handle)))
                .collect()
        };
        for (sid, handle) in idle_handles {
            info!(
                %bot_id,
                session_id = %sid,
                "stopping idle warm process after bot config change (will resume on next turn)"
            );
            let _ = handle.stop().await;
        }
        Ok(())
    }

    /// Re-checks the tool hook registration of every warm engine process after a hook
    /// change. Hook commands are evaluated live on every callback, but whether callbacks
    /// are registered (and their timeout budget) is fixed at process start: processes
    /// whose registration no longer matches restart at their next idle point. Idle ones
    /// stop now and resume on the next message; busy ones finish their turn first.
    pub(crate) async fn refresh_tool_hook_registrations(self: &Arc<Self>) {
        let registrations: Vec<(Uuid, Option<ToolHookRegistration>)> = self
            .warm
            .lock()
            .await
            .iter()
            .map(|(sid, p)| (*sid, p.tool_hooks))
            .collect();
        for (session_id, registered) in registrations {
            let Ok(session) = self.store.get_session(session_id) else {
                continue;
            };
            let Ok(bot) = self.store.get_bot(session.bot_id) else {
                continue;
            };
            if !self.engine_factory.supports_tool_hooks(bot.engine) {
                // Other engines evaluate `tool_pre` hooks live on permission requests.
                continue;
            }
            let wanted = self
                .engine_tool_hooks(bot.engine, bot.id, session_id)
                .as_ref()
                .map(ToolHookRegistration::of);
            if wanted == registered {
                continue;
            }
            let idle_handle = {
                let mut guard = self.warm.lock().await;
                let idle = match guard.get_mut(&session_id) {
                    None => continue,
                    Some(p) if !p.running && p.background_tasks == 0 => true,
                    Some(p) => {
                        p.restart_when_idle = true;
                        false
                    }
                };
                if idle {
                    guard.remove(&session_id).map(|p| p.handle)
                } else {
                    None
                }
            };
            let message = if let Some(handle) = idle_handle {
                let _ = handle.stop().await;
                "Tool hooks changed: the engine restarts with them on the next message."
            } else {
                "Tool hooks changed: the engine restarts with them after the current turn."
            };
            info!(%session_id, bot_id = %bot.id, "{message}");
            if let Err(err) = self.record_system_notice(session_id, bot.id, message.to_owned()) {
                debug!(%session_id, error = %err, "failed recording tool hook restart notice");
            }
        }
    }

    pub(super) async fn stop_session_process(&self, session_id: Uuid) {
        let removed = {
            let mut guard = self.warm.lock().await;
            guard
                .remove(&session_id)
                .map(|mut p| (p.take_turn_inbox_ids(), p.handle))
        };
        if let Some((turn_inbox_ids, h)) = removed {
            let _ = h.stop().await;
            // The turn in flight dies with the process: its reader loop no longer owns it.
            self.fail_turn_deliveries(
                session_id,
                &turn_inbox_ids,
                "engine process was stopped before completing the turn",
            );
        }
    }

    /// Fails the inbox rows of a turn whose engine process is gone and notifies waiters
    /// (e.g. OpenAI-compatible API requests) right away instead of letting them time out.
    pub(super) fn fail_turn_deliveries(&self, session_id: Uuid, inbox_ids: &[i64], message: &str) {
        for &inbox_id in inbox_ids {
            let _ = self.store.complete_inbox(inbox_id, false);
            if let Ok(Some(delivery_id)) = self.store.inbox_delivery_id(inbox_id) {
                let _ = self.tx.send(DaemonBroadcast::DeliveryFailed {
                    session_id,
                    delivery_id,
                    message: message.to_owned(),
                });
            }
        }
    }

    /// Gracefully stops all active warm engine processes on daemon shutdown.
    pub async fn shutdown_all(&self) {
        let handles: Vec<Arc<dyn EngineHandle>> = {
            let mut guard = self.warm.lock().await;
            guard.drain().map(|(_, p)| p.handle).collect()
        };
        for h in handles {
            let _ = h.stop().await;
        }
        // Gates, hooks, pre-checks and previews still running: stop their process groups.
        crate::proc_group::terminate_all().await;
    }
}

/// Notice shown once when a resumed session starts in the isolated Antigravity profile.
pub(super) const PROFILE_ISOLATED_NOTICE: &str = "Antigravity now runs with this bot's isolated profile. Its earlier Antigravity conversation stays in your shared profile, so the agent starts a new conversation for this thread; Hespa's history of the thread is unchanged.";
/// Notice shown once when a resumed session moves back to the shared profile.
pub(super) const PROFILE_SHARED_NOTICE: &str = "Antigravity now runs with your shared profile again. The conversation from the isolated profile cannot be resumed there, so the agent starts a new conversation for this thread; Hespa's history of the thread is unchanged.";

/// Tracks which profile each session last started in (a marker file per session under
/// `<profile_dir>/.hespa-sessions/`) and returns the one-time notice when a resumed
/// session switches profiles (its native conversation lives in the other profile).
fn profile_switch_notice(
    profile_dir: &Path,
    session_id: Uuid,
    isolated: bool,
    resume: bool,
) -> Option<&'static str> {
    let marker = profile_dir
        .join(".hespa-sessions")
        .join(session_id.to_string());
    let was_isolated = marker.exists();
    if isolated && !was_isolated {
        if let Some(parent) = marker.parent()
            && let Err(err) = hespa_engine::secure_file::create_private_dir_all(parent)
                .and_then(|()| std::fs::write(&marker, b""))
        {
            warn!(%session_id, error = %err, "failed recording isolated profile marker");
        }
        return resume.then_some(PROFILE_ISOLATED_NOTICE);
    }
    if !isolated && was_isolated {
        if let Err(err) = std::fs::remove_file(&marker) {
            warn!(%session_id, error = %err, "failed removing isolated profile marker");
        }
        return resume.then_some(PROFILE_SHARED_NOTICE);
    }
    None
}
