use super::*;

impl SessionManager {
    /// Pumps the next pending inbox entry if no turn is currently active,
    /// serialized per session so concurrent callers never double-spawn a warm process.
    pub(super) async fn pump_inbox(self: &Arc<Self>, session_id: Uuid) -> Result<(), ManagerError> {
        // Items stay durably pending; `complete_startup` drains them.
        if !self.startup_complete.load(Ordering::SeqCst) {
            return Ok(());
        }
        {
            let mut state = self.pump_state.lock().await;
            if let Some(recheck) = state.get_mut(&session_id) {
                *recheck = true;
                return Ok(());
            }
            state.insert(session_id, false);
        }

        loop {
            let result = self.pump_inbox_exclusive(session_id).await;
            if result.is_err() {
                self.pump_state.lock().await.remove(&session_id);
                return result;
            }
            let should_recheck = {
                let mut state = self.pump_state.lock().await;
                match state.get_mut(&session_id) {
                    Some(recheck) if *recheck => {
                        *recheck = false;
                        true
                    }
                    _ => {
                        state.remove(&session_id);
                        false
                    }
                }
            };
            if !should_recheck {
                return Ok(());
            }
        }
    }

    pub(super) async fn pump_inbox_exclusive(
        self: &Arc<Self>,
        session_id: Uuid,
    ) -> Result<(), ManagerError> {
        {
            let guard = self.warm.lock().await;
            if let Some(proc) = guard.get(&session_id)
                && proc.running
            {
                return Ok(());
            }
        }

        let Some(item) = self.store.claim_next_inbox(session_id)? else {
            return Ok(());
        };
        let origin = self.take_queued_origin(item.delivery_id);
        self.mark_turn_attendance(session_id, &item).await;

        // Bind War-Room reply capture if this inbox item originated from a War-Room.
        let is_room_turn =
            if let Some(target) = self.room_deliveries.lock().await.remove(&item.delivery_id) {
                self.active_room_turns.lock().await.insert(
                    session_id,
                    ActiveRoomTurn {
                        room_id: target.room_id,
                        bot_id: target.bot_id,
                        bot_name: target.bot_name,
                        collected_text: Vec::new(),
                    },
                );
                true
            } else {
                false
            };

        // Bind the reply capture of a message a hub peer submitted.
        self.hub_turn_started(session_id, item.delivery_id);

        // Bind loop-turn tracking if this inbox item originated from a SessionLoop tick.
        let is_loop_turn = self.loop_deliveries.lock().await.remove(&item.delivery_id);
        if is_loop_turn {
            self.active_loop_turns.lock().await.insert(session_id);
        }

        // Bind BotPrompt routine run tracking if this inbox item originated from a Job/Routine.
        let is_job_run = if let Some(active_run) = self
            .job_run_deliveries
            .lock()
            .await
            .remove(&item.delivery_id)
        {
            self.active_job_runs
                .lock()
                .await
                .insert(session_id, active_run);
            true
        } else {
            false
        };

        // Reset collected assistant text for this turn (for goals, loops, and deliverables).
        self.active_turn_text
            .lock()
            .await
            .insert(session_id, Vec::new());

        // Non-destructively capture a Git checkpoint before dispatching the turn (no-op if not a Git repo).
        if let Ok(sess) = self.store.get_session(session_id)
            && let Ok(bot) = self.store.get_bot(sess.bot_id)
        {
            let ws_path = sess
                .worktree_path
                .as_deref()
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(&bot.workspace_path));
            if let Some((git_head, stash_ref)) = crate::worktree::capture_checkpoint(&ws_path).await
            {
                let label = checkpoint_label_from_turn(&item.text, &item.attachments);
                match self.store.create_checkpoint(
                    session_id,
                    sess.last_seq,
                    &git_head,
                    stash_ref.as_deref(),
                    &label,
                ) {
                    Ok(cp) => self.pin_and_prune_checkpoints(&ws_path, &cp).await,
                    Err(err) => {
                        warn!(%session_id, error = %err, "failed persisting pre-turn checkpoint");
                    }
                }
            }
        }

        let handle = match self.ensure_warm_process(session_id).await {
            Ok(h) => h,
            Err(err) => {
                if is_room_turn {
                    self.active_room_turns.lock().await.remove(&session_id);
                }
                if is_loop_turn {
                    self.active_loop_turns.lock().await.remove(&session_id);
                }
                if is_job_run
                    && let Some(active_run) = self.active_job_runs.lock().await.remove(&session_id)
                {
                    let err_msg = err.to_string();
                    let duration_ms = u64::try_from(active_run.started_at.elapsed().as_millis())
                        .unwrap_or(u64::MAX);
                    let _ = self.finish_job_run(
                        active_run.run_id,
                        JobRunOutcome::Failed,
                        Some(session_id),
                        &err_msg,
                        duration_ms,
                    );
                    self.deliver_job_run_output(
                        &active_run.output_ctx(Some(session_id)),
                        JobRunOutcome::Failed,
                        &err_msg,
                    );
                }
                self.active_turn_text.lock().await.remove(&session_id);
                let _ = self.store.complete_inbox(item.id, false);
                let _ = self.tx.send(DaemonBroadcast::DeliveryFailed {
                    session_id,
                    delivery_id: item.delivery_id,
                    message: err.to_string(),
                });
                // Only this item failed: keep draining the rest of the session's queue.
                let _ = self.pump_tx.send(session_id);
                let session = self.store.get_session(session_id)?;
                let ev = self.store.append_event(
                    session_id,
                    session.bot_id,
                    EventPayload::Error {
                        message: err.to_string(),
                    },
                )?;
                let _ = self.tx.send(DaemonBroadcast::Event(ev));
                let updated = self
                    .store
                    .update_session_status(session_id, SessionStatus::Error)?;
                let _ = self.tx.send(DaemonBroadcast::SessionUpdated(updated));
                return Err(err);
            }
        };

        {
            let mut guard = self.warm.lock().await;
            if let Some(proc) = guard.get_mut(&session_id) {
                proc.running = true;
                proc.active_inbox_id = Some(item.id);
                proc.last_activity = Instant::now();
                proc.turn_output_seen = false;
                proc.turn_saw_task_finish = false;
            }
        }
        // A person continuing a parked job-run session takes the parked run along.
        if let Some(parked) = self.autopilot_on_turn_start(session_id) {
            let superseded = match self.active_job_runs.lock().await.entry(session_id) {
                std::collections::hash_map::Entry::Occupied(_) => Some(parked),
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert(parked);
                    None
                }
            };
            if let Some(old) = superseded {
                let ms = u64::try_from(old.started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
                let _ = self.store.finish_job_run(
                    old.run_id,
                    JobRunOutcome::Failed,
                    Some(session_id),
                    "Superseded by a newer job run while waiting for a rate limit reset.",
                    ms,
                );
            }
        }

        let updated = self
            .store
            .update_session_status(session_id, SessionStatus::Running)?;
        let _ = self
            .tx
            .send(DaemonBroadcast::SessionUpdated(updated.clone()));
        self.fire_hook_event(
            HookEvent::TurnStart,
            Some(updated.bot_id),
            Some(session_id),
            serde_json::json!({
                "delivery_id": item.delivery_id,
                "session_title": updated.title,
            }),
        );

        // Bridges bind the turn's replies to the origin of the message that starts it.
        let started = self.store.append_event(
            session_id,
            updated.bot_id,
            EventPayload::TurnStarted {
                delivery_id: item.delivery_id,
                origin,
            },
        )?;
        let _ = self.tx.send(DaemonBroadcast::Event(started));
        let _ = self.tx.send(DaemonBroadcast::TurnDispatched {
            session_id,
            delivery_id: item.delivery_id,
        });
        // The first message of a "fork from here" thread carries the earlier conversation.
        let fork_context = self.store.fork_context(session_id).ok().flatten();
        let engine_text = fork_context.as_deref().map_or_else(
            || std::borrow::Cow::Borrowed(item.text.as_str()),
            |ctx| std::borrow::Cow::Owned(crate::session_ops::with_fork_context(ctx, &item.text)),
        );
        let sent = handle
            .send_user_message_with_attachments(item.delivery_id, &engine_text, &item.attachments)
            .await;
        if sent.is_ok()
            && fork_context.is_some()
            && let Err(err) = self.store.clear_fork_context(session_id)
        {
            warn!(%session_id, error = %err, "failed clearing the fork context");
        }
        if let Err(err) = sent {
            if is_room_turn {
                self.active_room_turns.lock().await.remove(&session_id);
            }
            if is_loop_turn {
                self.active_loop_turns.lock().await.remove(&session_id);
            }
            if is_job_run
                && let Some(active_run) = self.active_job_runs.lock().await.remove(&session_id)
            {
                let err_msg = err.to_string();
                let duration_ms =
                    u64::try_from(active_run.started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
                let _ = self.finish_job_run(
                    active_run.run_id,
                    JobRunOutcome::Failed,
                    Some(session_id),
                    &err_msg,
                    duration_ms,
                );
                self.deliver_job_run_output(
                    &active_run.output_ctx(Some(session_id)),
                    JobRunOutcome::Failed,
                    &err_msg,
                );
            }
            self.active_turn_text.lock().await.remove(&session_id);
            let _ = self.store.complete_inbox(item.id, false);
            let _ = self.tx.send(DaemonBroadcast::DeliveryFailed {
                session_id,
                delivery_id: item.delivery_id,
                message: err.to_string(),
            });
            // Only this item failed: keep draining the rest of the session's queue.
            let _ = self.pump_tx.send(session_id);
            {
                let mut guard = self.warm.lock().await;
                if let Some(proc) = guard.get_mut(&session_id) {
                    proc.running = false;
                    proc.active_inbox_id = None;
                    for id in std::mem::take(&mut proc.steered_inbox_ids) {
                        let _ = self.store.complete_inbox(id, false);
                    }
                }
            }
            if let Ok(session) = self.store.get_session(session_id)
                && let Ok(ev) = self.store.append_event(
                    session_id,
                    session.bot_id,
                    EventPayload::Error {
                        message: err.to_string(),
                    },
                )
            {
                let _ = self.tx.send(DaemonBroadcast::Event(ev));
            }
            if let Ok(err_sess) = self
                .store
                .update_session_status(session_id, SessionStatus::Error)
            {
                let _ = self.tx.send(DaemonBroadcast::SessionUpdated(err_sess));
            }
            return Err(ManagerError::Engine(err));
        }

        Ok(())
    }

    /// Builds the concise Hespa harness note appended via each engine's official
    /// `append_system_prompt` surface (never replacing engine native prompts).
    pub(crate) fn build_harness_note(&self, bot: &Bot, session: &Session) -> String {
        let tool_list = crate::mcp::harness_tool_names()
            .iter()
            .map(|name| format!("`{name}`"))
            .collect::<Vec<_>>()
            .join(", ");
        let mut note = format!(
            "You are running inside Hespa as bot `{}` (session `{}`). Hespa MCP tools ({tool_list}) are available when needed.\n\n\
             Cognitive Memory:\n\
             - Proactively call `memory_remember` to save durable user preferences, personal or workflow conventions, recurring project/architecture decisions, and corrections as concise `(subject, predicate, object)` triples — without waiting to be asked (never store transient chatter or secrets).\n\
             - Call `memory_recall` when asked about past decisions, user preferences, or prior projects not already listed below.",
            bot.name, session.title
        );

        // Engines without file imports in a git work tree: the persona file only points
        // at the git-excluded profile copy, so the profile travels in the note instead.
        let workspace = session
            .worktree_path
            .as_deref()
            .unwrap_or(&bot.workspace_path);
        // `agy` over the generic ACP engine imports `@[USER.md](…)` like Antigravity.
        if !bot_runs_antigravity(bot)
            && let Some(profile) = self
                .store
                .user_core_for_harness_note(bot.engine, std::path::Path::new(workspace))
        {
            note.push_str("\n\nUser profile (Hespa shared USER.md):\n");
            note.push_str(&profile);
        }

        if bot_runs_antigravity(bot) {
            note.push_str(&format!(
                "\n\nScheduling: for reminders, recurring or delayed work use Hespa `schedule_create` (durable, visible in Hespa). Native `schedule` timers only live as long as this agent process, which Hespa stops after {} idle minutes.",
                super::IDLE_TIMEOUT.as_secs() / 60
            ));
        }

        let top_facts = self
            .memory
            .as_ref()
            .and_then(|mem| {
                mem.top_active_facts(bot.id, ACTIVE_MEMORY_SNAPSHOT_LIMIT)
                    .ok()
            })
            .unwrap_or_default();

        if let Some(snapshot) = format_active_memory_snapshot(&top_facts) {
            note.push_str(&snapshot);
        }

        note
    }
}

/// Whether `bot` runs the Antigravity CLI: the `antigravity` engine, or a generic ACP bot
/// using the `agy` preset.
pub(crate) fn bot_runs_antigravity(bot: &Bot) -> bool {
    match bot.engine {
        EngineKind::Antigravity => true,
        EngineKind::Acp => bot
            .acp
            .as_ref()
            .and_then(|a| a.preset_name())
            .and_then(hespa_engine::acp::presets::find_preset)
            .is_some_and(|p| p.name == "agy"),
        _ => false,
    }
}
