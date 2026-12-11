use super::*;
use crate::db::BotUpdate;
use hespa_proto::PersonaSyncReport;

impl SessionManager {
    pub fn get_bot(&self, bot_id: Uuid) -> Result<Bot, ManagerError> {
        Ok(self.store.get_bot(bot_id)?)
    }

    pub fn get_session(&self, session_id: Uuid) -> Result<Session, ManagerError> {
        Ok(self.store.get_session(session_id)?)
    }

    pub fn set_session_status(
        &self,
        session_id: Uuid,
        status: SessionStatus,
    ) -> Result<Session, ManagerError> {
        let updated = self.store.update_session_status(session_id, status)?;
        let _ = self
            .tx
            .send(DaemonBroadcast::SessionUpdated(updated.clone()));
        Ok(updated)
    }

    pub fn record_system_notice(
        &self,
        session_id: Uuid,
        bot_id: Uuid,
        message: String,
    ) -> Result<(), ManagerError> {
        let ev =
            self.store
                .append_event(session_id, bot_id, EventPayload::SystemNotice { message })?;
        let _ = self.tx.send(DaemonBroadcast::Event(ev));
        if let Ok(unread) = self.store.increment_unread(session_id) {
            let _ = self.tx.send(DaemonBroadcast::SessionUpdated(unread));
        }
        Ok(())
    }

    pub fn record_event_quiet(
        &self,
        session_id: Uuid,
        bot_id: Uuid,
        payload: EventPayload,
    ) -> Result<(), ManagerError> {
        let ev = self.store.append_event(session_id, bot_id, payload)?;
        let _ = self.tx.send(DaemonBroadcast::Event(ev));
        Ok(())
    }

    pub fn list_bots(&self) -> Result<Vec<Bot>, ManagerError> {
        Ok(self.store.list_bots()?)
    }

    pub fn create_bot(&self, spec: &CreateBotSpec) -> Result<(Bot, Session), ManagerError> {
        let (bot, main_session) = self.store.create_bot(spec)?;
        let _ = self.tx.send(DaemonBroadcast::BotCreated {
            bot: bot.clone(),
            main_session: main_session.clone(),
        });
        Ok((bot, main_session))
    }

    pub async fn update_bot(
        &self,
        bot_id: Uuid,
        spec: &UpdateBotSpec,
    ) -> Result<Bot, ManagerError> {
        let previous = self.store.get_bot(bot_id)?;
        let engine_changing = spec.engine.is_some_and(|engine| engine != previous.engine);
        let mut effective_spec = spec.clone();
        if engine_changing && effective_spec.model.is_none() {
            // Reset any engine-specific model ID to default on engine switch unless
            // the caller explicitly provided a replacement model.
            effective_spec.model = Some(None);
        }

        let BotUpdate {
            bot: updated,
            persona_sync,
        } = self.store.update_bot_reporting(bot_id, &effective_spec)?;
        let persona_files_changed = persona_sync
            .as_ref()
            .is_some_and(PersonaSyncReport::changed);
        let _ = self
            .tx
            .send(DaemonBroadcast::BotUpdated(updated.clone(), persona_sync));

        // Another ACP agent cannot resume the previous agent's sessions.
        let acp_agent_changed = updated.engine == EngineKind::Acp
            && previous
                .acp
                .as_ref()
                .map(|a| (a.preset_name(), a.command.trim()))
                != updated
                    .acp
                    .as_ref()
                    .map(|a| (a.preset_name(), a.command.trim()));
        if previous.engine != updated.engine || acp_agent_changed {
            match self.migrate_ace_deltas_on_engine_switch(&updated, previous.engine) {
                Ok(0) => {}
                Ok(n) => {
                    info!(%bot_id, copied = n, "copied evolved context deltas to the new persona file")
                }
                Err(err) => {
                    warn!(%bot_id, error = %err, "failed copying evolved context deltas after engine switch")
                }
            }
            if let Err(err) = self.sync_bot_workspace_library(bot_id) {
                warn!(%bot_id, error = %err, "failed resyncing bot library after engine switch");
            }
            let sessions = self.store.list_sessions(bot_id)?;
            for s in sessions {
                self.stop_session_process(s.id).await;
                remove_native_session_sidecar(&self.store.runtime_dir(), s.engine_session_id);
                let reset = self.store.reset_session_engine_context(s.id)?;
                let _ = self.tx.send(DaemonBroadcast::SessionUpdated(reset));
            }
        } else if previous.effort != updated.effort
            || previous.acp != updated.acp
            || previous.isolated_profile != updated.isolated_profile
            || previous.auth_mode != updated.auth_mode
            || persona_files_changed
        {
            // Effort, ACP args/env, the engine profile and the auth mode (key, endpoint)
            // are launch settings only: restart idle processes (resumed on next turn).
            // Same after a persona file changed: engines read it when they start, so a
            // fresh process picks it up where the engine re-reads it on resume.
            self.stop_idle_bot_processes(bot_id).await?;
        } else if previous.model != updated.model || previous.permissions != updated.permissions {
            self.switch_warm_processes_live(&previous, &updated).await?;
        }

        Ok(updated)
    }

    /// Applies a model / permission-mode change to the bot's warm engine processes in
    /// place (Claude Code `set_model` / `set_permission_mode`), keeping the process and
    /// its prompt cache warm. A process that cannot switch live falls back to the restart
    /// path: idle ones are stopped and resume with the new config on their next turn;
    /// running ones keep their config until they go idle, as before.
    pub(super) async fn switch_warm_processes_live(
        &self,
        previous: &Bot,
        updated: &Bot,
    ) -> Result<(), ManagerError> {
        let mode_changed = previous.permissions != updated.permissions;
        let model_changed = previous.model != updated.model;
        let session_ids: HashSet<Uuid> = self
            .store
            .list_sessions(updated.id)?
            .into_iter()
            .map(|s| s.id)
            .collect();
        let handles: Vec<(Uuid, Arc<dyn EngineHandle>)> = {
            let guard = self.warm.lock().await;
            guard
                .iter()
                .filter(|(sid, _)| session_ids.contains(sid))
                .map(|(sid, p)| (*sid, Arc::clone(&p.handle)))
                .collect()
        };
        for (sid, handle) in handles {
            let mut outcome = Ok(());
            let mode = self.effective_permissions(sid, updated.permissions).await;
            if mode_changed {
                outcome = handle.set_permission_mode(mode).await;
                if outcome.is_ok() {
                    let mut guard = self.warm.lock().await;
                    if let Some(p) = guard.get_mut(&sid)
                        && Arc::ptr_eq(&p.handle, &handle)
                    {
                        p.permissions = mode;
                    }
                }
            }
            if outcome.is_ok() && model_changed {
                outcome = handle.set_model(updated.model.as_deref()).await;
            }
            match outcome {
                Ok(()) => {
                    info!(
                        bot_id = %updated.id,
                        session_id = %sid,
                        "switched model/permission mode on warm engine process without restart"
                    );
                    self.record_audit(
                        Some(updated.id),
                        Some(sid),
                        "engine_switch",
                        &format!(
                            "live switch: mode={} model={}",
                            mode.as_cli_arg(),
                            updated.model.as_deref().unwrap_or("default")
                        ),
                    );
                }
                Err(err) => {
                    let stopped = {
                        let mut guard = self.warm.lock().await;
                        let idle_same = guard.get(&sid).is_some_and(|p| {
                            Arc::ptr_eq(&p.handle, &handle) && !p.running && p.background_tasks == 0
                        });
                        if idle_same {
                            guard.remove(&sid);
                        }
                        idle_same
                    };
                    if stopped {
                        info!(
                            session_id = %sid,
                            error = %err,
                            "live engine switch unavailable; restarting idle process on next turn"
                        );
                        let _ = handle.stop().await;
                    } else {
                        warn!(
                            session_id = %sid,
                            error = %err,
                            "live engine switch failed on a busy process; new config applies after it goes idle"
                        );
                    }
                }
            }
        }
        Ok(())
    }

    /// Resets the active engine conversation context for `session_id` (`/clear`)
    /// across all engines by stopping any warm process, deleting any native-session
    /// sidecar, rotating `engine_session_id`, and emitting a durable `SystemNotice`.
    pub async fn clear_session(&self, session_id: Uuid) -> Result<Session, ManagerError> {
        let existing = self.store.get_session(session_id)?;
        let old_engine_session_id = existing.engine_session_id;
        let bot_id = existing.bot_id;

        self.stop_session_process(session_id).await;
        remove_native_session_sidecar(&self.store.runtime_dir(), old_engine_session_id);

        let _ = self.store.reset_session_engine_context(session_id)?;
        self.record_event_quiet(
            session_id,
            bot_id,
            EventPayload::SystemNotice {
                message: "Context cleared — next message starts a fresh session.".to_owned(),
            },
        )?;

        let updated = self.store.get_session(session_id)?;
        let _ = self
            .tx
            .send(DaemonBroadcast::SessionUpdated(updated.clone()));
        Ok(updated)
    }

    pub async fn delete_bot(&self, bot_id: Uuid) -> Result<(), ManagerError> {
        let sessions = self.store.list_sessions(bot_id)?;
        let bot = self.store.get_bot(bot_id).ok();
        for s in &sessions {
            self.stop_session_process(s.id).await;
        }
        self.store.delete_bot(bot_id)?;
        if let Some(bot) = bot {
            for s in &sessions {
                let workspace = super::worktrees::session_workspace(s, &bot);
                crate::worktree::delete_session_checkpoint_refs(&workspace, s.id).await;
            }
            self.cleanup_bot_secrets(&bot);
        }
        let _ = self.tx.send(DaemonBroadcast::BotDeleted(bot_id));
        Ok(())
    }

    pub fn list_sessions(&self, bot_id: Uuid) -> Result<Vec<Session>, ManagerError> {
        Ok(self.store.list_sessions(bot_id)?)
    }

    pub fn create_thread(&self, bot_id: Uuid, title: &str) -> Result<Session, ManagerError> {
        let thread = self.store.create_thread(bot_id, title)?;
        let _ = self
            .tx
            .send(DaemonBroadcast::SessionUpdated(thread.clone()));
        Ok(thread)
    }

    /// Creates a new thread session, optionally backed by an isolated Git worktree.
    ///
    /// `untrusted` taints the new thread before anything runs for it (e.g. a thread opened
    /// from a tainted session), so `.hespa.toml` `worktree_setup` is refused on the host.
    pub async fn create_thread_with_worktree(
        &self,
        bot_id: Uuid,
        title: &str,
        use_worktree: bool,
        taint: Option<TaintSource>,
    ) -> Result<Session, ManagerError> {
        let untrusted = taint.is_some();
        if !use_worktree {
            let thread = self.create_thread(bot_id, title)?;
            if let Some(source) = taint {
                self.taint_session(thread.id, source).await;
            }
            return Ok(thread);
        }

        let bot = self.store.get_bot(bot_id)?;
        let exec = self.shell_exec_for_bot(bot_id).await?;
        let thread_id = Uuid::new_v4();
        let repo_dir = Path::new(&bot.workspace_path);
        let wt_env = self.worktree_env(&crate::worktree::thread_worktree_path(
            repo_dir, thread_id, title,
        ));
        let wt_path = crate::worktree::create_thread_worktree(
            repo_dir, thread_id, title, &exec, untrusted, &wt_env,
        )
        .await
        .map_err(ManagerError::Worktree)?;
        let wt_str = wt_path.to_string_lossy().into_owned();

        let thread = match self.store.create_thread_with_id_and_worktree(
            thread_id,
            bot_id,
            title,
            Some(&wt_str),
        ) {
            Ok(t) => t,
            Err(err) => {
                let _ = crate::worktree::discard_worktree(Path::new(&bot.workspace_path), &wt_path)
                    .await;
                return Err(err.into());
            }
        };
        if let Some(source) = taint {
            self.taint_session(thread.id, source).await;
        }
        let _ = self
            .tx
            .send(DaemonBroadcast::SessionUpdated(thread.clone()));
        if let Some(notice) = self
            .start_worktree_preview(bot_id, repo_dir, &wt_path, untrusted)
            .await
        {
            let _ = self.record_system_notice(thread.id, bot_id, notice);
        }
        Ok(thread)
    }

    /// Creates a new thread forked from an existing session's engine conversation, or
    /// with `at_seq` from one message of it: the fork then holds the events up to that
    /// message and its fresh engine conversation receives them as context with the
    /// first message. Forking at (or after) the latest event forks the whole conversation.
    pub fn fork_session(
        &self,
        session_id: Uuid,
        title: &str,
        at_seq: Option<i64>,
    ) -> Result<Session, ManagerError> {
        let parent = self.store.get_session(session_id)?;
        let forked = match at_seq.filter(|seq| *seq < parent.last_seq) {
            None => self.store.create_forked_session(session_id, title)?,
            Some(seq) => {
                if seq < 1 {
                    return Err(ManagerError::Db(DbError::InvalidInput(format!(
                        "cannot fork at message #{seq}"
                    ))));
                }
                let bot = self.store.get_bot(parent.bot_id)?;
                let events = self.store.replay_events(session_id, 0)?;
                let upto: Vec<_> = events.into_iter().filter(|e| e.seq <= seq).collect();
                let context = crate::session_ops::build_fork_context(&bot, &parent, &upto, seq);
                let forked = self
                    .store
                    .create_forked_session_at(session_id, title, seq, &context)?;
                let _ = self.record_system_notice(
                    forked.id,
                    forked.bot_id,
                    format!(
                        "Forked from `{}` at message #{seq}. The conversation up to here goes to the engine with your first message.",
                        parent.title
                    ),
                );
                self.store.get_session(forked.id)?
            }
        };
        let _ = self
            .tx
            .send(DaemonBroadcast::SessionUpdated(forked.clone()));
        Ok(forked)
    }

    /// The unsent diff review of a session.
    pub fn review_draft(&self, session_id: Uuid) -> Result<ReviewDraft, ManagerError> {
        Ok(self.store.review_draft(session_id)?)
    }

    /// Stores (or with an empty draft deletes) the unsent diff review of a session and
    /// broadcasts it to every client.
    pub fn save_review_draft(
        &self,
        session_id: Uuid,
        draft: &ReviewDraft,
    ) -> Result<ReviewDraft, ManagerError> {
        let stored = self.store.save_review_draft(session_id, draft)?;
        let _ = self.tx.send(DaemonBroadcast::ReviewDraft {
            session_id,
            draft: Box::new(stored.clone()),
        });
        Ok(stored)
    }

    /// Renames a session/thread and broadcasts `SessionUpdated`.
    pub fn rename_session(&self, session_id: Uuid, title: &str) -> Result<Session, ManagerError> {
        let updated = self.store.rename_session(session_id, title)?;
        let _ = self
            .tx
            .send(DaemonBroadcast::SessionUpdated(updated.clone()));
        Ok(updated)
    }

    /// Pins or unpins a session/thread and broadcasts `SessionUpdated`.
    pub fn pin_session(&self, session_id: Uuid, pinned: bool) -> Result<Session, ManagerError> {
        let updated = self.store.set_session_pinned(session_id, pinned)?;
        let _ = self
            .tx
            .send(DaemonBroadcast::SessionUpdated(updated.clone()));
        Ok(updated)
    }

    /// Archives or unarchives a non-main thread and broadcasts `SessionUpdated`.
    pub fn archive_session(
        &self,
        session_id: Uuid,
        archived: bool,
    ) -> Result<Session, ManagerError> {
        let updated = self.store.set_session_archived(session_id, archived)?;
        let _ = self
            .tx
            .send(DaemonBroadcast::SessionUpdated(updated.clone()));
        Ok(updated)
    }

    /// Stops any live process and permanently deletes a non-main thread, broadcasting `SessionDeleted`.
    pub async fn delete_session(
        self: &Arc<Self>,
        session_id: Uuid,
    ) -> Result<(Uuid, Uuid), ManagerError> {
        let _ = self.interrupt(session_id).await;
        let workspace = self.store.get_session(session_id).ok().and_then(|s| {
            let bot = self.store.get_bot(s.bot_id).ok()?;
            Some(super::worktrees::session_workspace(&s, &bot))
        });
        let (bot_id, deleted_id) = self.store.delete_session(session_id)?;
        if let Some(workspace) = workspace {
            // Its checkpoints are gone (cascade): release their Git refs too.
            crate::worktree::delete_session_checkpoint_refs(&workspace, deleted_id).await;
        }
        crate::tool_images::remove_session_tool_images(self.store.data_dir(), deleted_id);
        let _ = self.tx.send(DaemonBroadcast::SessionDeleted {
            bot_id,
            session_id: deleted_id,
        });
        Ok((bot_id, deleted_id))
    }

    pub async fn replay(
        &self,
        session_id: Uuid,
        after_seq: i64,
    ) -> Result<(Vec<SessionEvent>, Vec<PendingPermission>), ManagerError> {
        let events = self.store.replay_events(session_id, after_seq)?;
        let perms = self.pending_permissions_of(session_id).await;
        Ok((events, perms))
    }

    async fn pending_permissions_of(&self, session_id: Uuid) -> Vec<PendingPermission> {
        let guard = self.pending_perms.lock().await;
        guard
            .get(&session_id)
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default()
    }

    /// Like [`Self::replay`], but only the newest `tail` events after `after_seq` (see
    /// [`crate::db::Store::tail_events`]).
    pub async fn replay_tail(
        &self,
        session_id: Uuid,
        after_seq: i64,
        tail: u32,
    ) -> Result<(crate::db::TailWindow, Vec<PendingPermission>), ManagerError> {
        let window = self.store.tail_events(
            session_id,
            after_seq,
            tail.min(hespa_proto::MAX_HISTORY_PAGE),
        )?;
        let perms = self.pending_permissions_of(session_id).await;
        Ok((window, perms))
    }

    /// A page of history older than `before_seq` (see [`crate::db::Store::events_before`]).
    pub fn older_events(
        &self,
        session_id: Uuid,
        before_seq: i64,
        limit: u32,
        down_to_seq: Option<i64>,
    ) -> Result<(Vec<SessionEvent>, bool), ManagerError> {
        Ok(self.store.events_before(
            session_id,
            before_seq,
            limit.clamp(1, hespa_proto::MAX_HISTORY_PAGE),
            down_to_seq,
        )?)
    }

    /// A page of history newer than `after_seq` (see [`crate::db::Store::events_after`]).
    pub fn newer_events(
        &self,
        session_id: Uuid,
        after_seq: i64,
        limit: u32,
    ) -> Result<(Vec<SessionEvent>, bool), ManagerError> {
        Ok(self.store.events_after(
            session_id,
            after_seq,
            limit.clamp(1, hespa_proto::MAX_HISTORY_PAGE),
        )?)
    }

    /// A window of history around `seq` (see [`crate::db::Store::events_around`]).
    pub fn events_around(
        &self,
        session_id: Uuid,
        seq: i64,
        radius: u32,
    ) -> Result<crate::db::AroundWindow, ManagerError> {
        Ok(self.store.events_around(
            session_id,
            seq,
            radius.clamp(1, hespa_proto::MAX_HISTORY_PAGE / 2),
        )?)
    }

    pub fn mark_read(&self, session_id: Uuid) -> Result<Session, ManagerError> {
        let session = self.store.mark_read(session_id)?;
        let _ = self
            .tx
            .send(DaemonBroadcast::SessionUpdated(session.clone()));
        Ok(session)
    }

    pub fn search_history(
        &self,
        query: &str,
        bot_id: Option<Uuid>,
        limit: u32,
    ) -> Result<Vec<SearchHit>, ManagerError> {
        Ok(self.store.search_history(query, bot_id, limit)?)
    }

    /// Returns `true` if any session belonging to `bot_id` currently has an active running turn.
    pub async fn is_bot_busy(&self, bot_id: Uuid) -> bool {
        let session_ids: Vec<Uuid> = match self.store.list_sessions(bot_id) {
            Ok(sessions) => sessions.into_iter().map(|s| s.id).collect(),
            Err(_) => return false,
        };
        let guard = self.warm.lock().await;
        session_ids
            .iter()
            .any(|sid| guard.get(sid).is_some_and(|p| p.running))
    }

    // =========================================================================
    // Jobs, Postfach, User Core Proposals, Library & Hosts
    // =========================================================================
}
