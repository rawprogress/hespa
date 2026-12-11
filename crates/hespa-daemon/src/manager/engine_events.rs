use super::*;

impl SessionManager {
    pub(super) async fn handle_engine_event(
        self: &Arc<Self>,
        session_id: Uuid,
        bot_id: Uuid,
        payload: EventPayload,
    ) {
        let mut phantom_turn_complete = false;
        let self_started_turn = {
            let mut guard = self.warm.lock().await;
            match guard.get_mut(&session_id) {
                Some(proc) => {
                    proc.last_activity = Instant::now();
                    if let EventPayload::BackgroundTasksChanged { active_count, .. } = payload {
                        proc.background_tasks = active_count;
                    }
                    if proc.running {
                        if opens_engine_turn(&payload) {
                            proc.turn_output_seen = true;
                        } else if matches!(payload, EventPayload::TaskFinished { .. }) {
                            proc.turn_saw_task_finish = true;
                        } else if is_phantom_turn_complete(&payload)
                            && !proc.turn_output_seen
                            && proc.turn_saw_task_finish
                        {
                            // A resumed engine reports tasks that died with the previous
                            // process and closes that report with an empty `result` before it
                            // reads the queued user message. That result is not the answer to
                            // the dispatched turn: drop it and keep waiting for the real one.
                            proc.turn_saw_task_finish = false;
                            phantom_turn_complete = true;
                        }
                    }
                    // A late event of a tool the process already reported belongs to a
                    // turn that is over (see `known_tool_ids`).
                    let late_tool_event = match event_tool_id(&payload) {
                        Some(id) if !id.is_empty() => {
                            if proc.known_tool_ids.len() >= KNOWN_TOOL_IDS_MAX {
                                proc.known_tool_ids.clear();
                            }
                            !proc.known_tool_ids.insert(id.to_owned())
                        }
                        _ => false,
                    };
                    // The engine began a turn on its own (e.g. Claude Code reacting to a
                    // finished background task): track it like a dispatched turn so the
                    // session shows `Running`, queued inbox items wait for it, and the idle
                    // reaper leaves the process alone until its `TurnComplete`.
                    let starts = !proc.running && !late_tool_event && opens_engine_turn(&payload);
                    if starts {
                        proc.running = true;
                        proc.turn_output_seen = true;
                        proc.turn_saw_task_finish = false;
                    }
                    starts
                }
                None => false,
            }
        };
        if phantom_turn_complete {
            debug!(%session_id, "ignoring empty engine result that only closed a stale task report");
            return;
        }
        // Tasks this daemon already closed as `lost` may be reported again by a resumed
        // engine (e.g. "didn't finish before the previous session ended"): keep one record.
        if let EventPayload::TaskFinished { task_id, .. } = &payload {
            let mut lost = self.lost_tasks.lock().await;
            if let Some(ids) = lost.get_mut(&session_id)
                && ids.remove(task_id)
            {
                if ids.is_empty() {
                    lost.remove(&session_id);
                }
                return;
            }
        }
        if self_started_turn {
            self.begin_self_started_turn(session_id, bot_id).await;
        }

        // Context meter: keep the latest context-window fill on the session row.
        match &payload {
            EventPayload::ContextUsage { usage } => {
                self.update_session_context(session_id, *usage);
                // Ephemeral measurement: clients read it from `Session::context`.
                return;
            }
            EventPayload::TurnComplete { usage, .. } => {
                if let Some(context) = usage.context {
                    self.update_session_context(session_id, context);
                }
            }
            EventPayload::ContextCompacted {
                post_tokens: Some(post),
                ..
            } => {
                let window = self
                    .store
                    .get_session(session_id)
                    .ok()
                    .and_then(|s| s.context)
                    .map_or(0, |c| c.window_tokens);
                self.update_session_context(
                    session_id,
                    ContextUsage {
                        used_tokens: *post,
                        window_tokens: window,
                    },
                );
            }
            _ => {}
        }

        // Subagent steps keep their audit/hook side effects, but never count as reply text.
        let step = match &payload {
            EventPayload::SubagentActivity { event, .. } => event.as_ref(),
            other => other,
        };
        let is_subagent_step = matches!(payload, EventPayload::SubagentActivity { .. });

        // Limit reports and error texts decide whether a failed turn is parked.
        self.autopilot_observe_event(session_id, &payload);

        // Track live rate-limit utilization for quota guardrails and analytics.
        if let EventPayload::RateLimit { ref info } = payload
            && let Some(raw_util) = info.utilization
        {
            let pct = crate::scheduler::utilization_to_pct(raw_util);
            *self.last_rate_limit_pct.write().await = Some(pct);
        }
        // Per-engine usage-limit windows (Quota view, scheduler guardrail).
        if let EventPayload::RateLimit { ref info } = payload {
            self.observe_rate_limit(bot_id, info).await;
        }
        if matches!(payload, EventPayload::TurnComplete { .. }) {
            self.maybe_refresh_quota_after_turn(bot_id);
        }

        // Record audit entry on tool calls (including tool calls made inside subagents).
        if let EventPayload::ToolCall { tool_name, .. } = step {
            let detail = if is_subagent_step {
                format!("tool `{tool_name}` invoked by subagent")
            } else {
                format!("tool `{tool_name}` invoked")
            };
            self.record_audit(Some(bot_id), Some(session_id), "tool_call", &detail);
        }

        // Remember tool names until the result arrives (for the `tool_post` hook payload).
        if let EventPayload::ToolCall {
            tool_use_id,
            tool_name,
            ..
        } = step
            && let Some(proc) = self.warm.lock().await.get_mut(&session_id)
        {
            if proc.open_tool_names.len() >= KNOWN_TOOL_IDS_MAX {
                proc.open_tool_names.clear();
            }
            proc.open_tool_names
                .insert(tool_use_id.clone(), tool_name.clone());
        }

        // Fire ToolPost hooks asynchronously on tool completion & count tool retries for Layer-A GEPA telemetry.
        if let &EventPayload::ToolResult {
            ref tool_use_id,
            is_error,
            ..
        } = step
        {
            let tool_name = self
                .warm
                .lock()
                .await
                .get_mut(&session_id)
                .and_then(|proc| proc.open_tool_names.remove(tool_use_id));
            if is_error {
                let mut eguard = self.active_turn_errors.lock().await;
                *eguard.entry(session_id).or_insert(0) += 1;
            }
            self.fire_hook_event(
                HookEvent::ToolPost,
                Some(bot_id),
                Some(session_id),
                serde_json::json!({
                    "tool_use_id": tool_use_id,
                    "tool_name": tool_name,
                    "is_error": is_error,
                }),
            );
        }

        // Capture assistant text for active War-Room turns & v5 goals/loops/deliverables.
        // Only main-thread text counts: `SubagentActivity` never reaches this match.
        if let EventPayload::AssistantText { ref text, .. } = payload {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                {
                    let mut guard = self.active_room_turns.lock().await;
                    if let Some(turn) = guard.get_mut(&session_id) {
                        turn.collected_text.push(trimmed.to_owned());
                    }
                }
                {
                    let mut tguard = self.active_turn_text.lock().await;
                    tguard
                        .entry(session_id)
                        .or_default()
                        .push(trimmed.to_owned());
                }
            }
        }

        // The engine withdrew a prompt (`control_cancel_request`): drop it so it can no
        // longer be answered; the durable event below tells clients to retire its card.
        if let EventPayload::PermissionCancelled { ref request_id, .. } = payload {
            let (was_pending, none_left) = {
                let mut pguard = self.pending_perms.lock().await;
                let map = pguard.entry(session_id).or_default();
                let was_pending = map.remove(request_id).is_some();
                (was_pending, map.is_empty())
            };
            if !was_pending {
                return;
            }
            if none_left
                && let Ok(session) = self.store.get_session(session_id)
                && session.status == SessionStatus::WaitingPermission
                && let Ok(updated) = self
                    .store
                    .update_session_status(session_id, SessionStatus::Running)
            {
                let _ = self.tx.send(DaemonBroadcast::SessionUpdated(updated));
            }
        }

        // Evaluate ToolPre hooks & track pending interactive permissions. Processes with
        // engine-native hook callbacks already ran them before the permission request.
        if let EventPayload::PermissionRequest {
            ref request_id,
            ref tool_use_id,
            ref tool_name,
            ref description,
            ref input,
            ref suggestions,
        } = payload
        {
            let hooks_ran_in_engine = self
                .warm
                .lock()
                .await
                .get(&session_id)
                .is_some_and(|p| p.tool_hooks.is_some());
            let pre_hooks = if hooks_ran_in_engine {
                Ok(())
            } else {
                self.evaluate_tool_pre_hooks(bot_id, session_id, tool_name, input)
                    .await
            };
            if let Err(block_reason) = pre_hooks {
                let deny = PermissionBehavior::Reject {
                    reason: Some(block_reason.clone()),
                };
                // The evaluation already recorded the `hook_block` audit entry.
                let _ = self.record_event_quiet(
                    session_id,
                    bot_id,
                    EventPayload::PermissionDecision {
                        request_id: request_id.clone(),
                        behavior: deny.clone(),
                    },
                );
                let handle = {
                    let guard = self.warm.lock().await;
                    guard.get(&session_id).map(|p| Arc::clone(&p.handle))
                };
                if let Some(h) = handle {
                    let _ = h.respond_permission(request_id, deny, input.clone()).await;
                }
                return;
            }

            if PromptKind::of(tool_name, input) == PromptKind::Question
                && self
                    .auto_answer_unattended_question(session_id, bot_id, request_id, input)
                    .await
            {
                return;
            }

            let perm = PendingPermission {
                request_id: request_id.clone(),
                session_id,
                tool_use_id: tool_use_id.clone(),
                tool_name: tool_name.clone(),
                description: description.clone(),
                input: input.clone(),
                suggestions: suggestions.clone(),
                created_at: Utc::now(),
            };
            {
                let mut pguard = self.pending_perms.lock().await;
                pguard
                    .entry(session_id)
                    .or_default()
                    .insert(request_id.clone(), perm);
            }
            if let Ok(updated) = self
                .store
                .update_session_status(session_id, SessionStatus::WaitingPermission)
            {
                let _ = self.tx.send(DaemonBroadcast::SessionUpdated(updated));
            }
            let bot_name = self
                .store
                .get_bot(bot_id)
                .map(|b| b.name)
                .unwrap_or_else(|_| "bot".to_owned());
            let (kind, title, body) = match PromptKind::of(tool_name, input) {
                PromptKind::Question => {
                    let first = prompts::parse_questions(input)
                        .into_iter()
                        .next()
                        .map(|q| q.question)
                        .unwrap_or_default();
                    (
                        hespa_proto::NotifyKind::Question,
                        format!("Hespa Question ({bot_name})"),
                        format!("Question: {first}"),
                    )
                }
                PromptKind::Plan => (
                    hespa_proto::NotifyKind::Plan,
                    format!("Hespa Plan Review ({bot_name})"),
                    "A plan is ready for review.".to_owned(),
                ),
                PromptKind::Permission => (
                    hespa_proto::NotifyKind::Permission,
                    format!("Hespa Permission ({bot_name})"),
                    description
                        .as_deref()
                        .map(|d| format!("{tool_name}: {d}"))
                        .unwrap_or_else(|| format!("Tool `{tool_name}` requires approval.")),
                ),
            };
            self.notifier
                .send(Notification::new(kind, title, body).prompt(session_id, request_id));
            self.record_audit(
                Some(bot_id),
                Some(session_id),
                "permission",
                &format!("requested permission for `{tool_name}`"),
            );
        }

        let is_turn_complete = matches!(payload, EventPayload::TurnComplete { .. });
        let turn_failed = matches!(payload, EventPayload::TurnComplete { is_error: true, .. });
        let turn_result_text = match &payload {
            EventPayload::TurnComplete { result_text, .. } => result_text.clone(),
            _ => None,
        };
        let turn_duration_ms = match &payload {
            EventPayload::TurnComplete { usage, .. } => usage.duration_ms,
            _ => 0,
        };

        let event = if payload.is_durable() {
            match self.store.append_event(session_id, bot_id, payload) {
                Ok(ev) => ev,
                Err(err) => {
                    error!(%session_id, error = %err, "failed to persist session event");
                    return;
                }
            }
        } else {
            SessionEvent {
                seq: 0,
                session_id,
                ts: Utc::now(),
                payload,
            }
        };

        let _ = self.tx.send(DaemonBroadcast::Event(event));

        if is_turn_complete {
            // A finished turn can no longer use an unanswered prompt.
            self.cancel_pending_prompts(session_id, "Turn ended").await;
            self.unattended_turns.lock().await.remove(&session_id);
            // Autopilot: a turn the watchdog interrupted, or one that hit an engine rate
            // limit during unattended work, is continued by the autopilot instead of
            // consuming a goal turn or a Kanban retry.
            let watchdog = self.autopilot_take_watchdog_mark(session_id, turn_failed);
            let mut parked_job_run = None;
            let parked = if turn_failed && !watchdog {
                let mut job_run = self.active_job_runs.lock().await.remove(&session_id);
                let parked = self.autopilot_park_on_rate_limit(
                    session_id,
                    bot_id,
                    turn_result_text.as_deref(),
                    &mut job_run,
                    Utc::now(),
                );
                parked_job_run = job_run;
                parked
            } else {
                false
            };
            if let Some(run) = parked_job_run {
                // Not parked: finish the job run below as usual.
                self.active_job_runs.lock().await.insert(session_id, run);
            }
            let turn_flags = crate::autopilot::TurnEndFlags { parked, watchdog };
            let collected_turn_text = self
                .active_turn_text
                .lock()
                .await
                .remove(&session_id)
                .unwrap_or_default();
            let final_reply_text = if !collected_turn_text.is_empty() {
                collected_turn_text.join("\n\n")
            } else {
                turn_result_text.clone().unwrap_or_default()
            };

            // If this turn was triggered by a War-Room message, post the bot's reply
            // back to the room (strictly 1 round — no bot-triggered cascades).
            if let Some(room_turn) = self.active_room_turns.lock().await.remove(&session_id) {
                let reply_text = if !room_turn.collected_text.is_empty() {
                    room_turn.collected_text.join("\n\n")
                } else {
                    turn_result_text.clone().unwrap_or_default()
                };
                if !reply_text.trim().is_empty() {
                    match self.store.add_room_message(
                        room_turn.room_id,
                        &room_turn.bot_name,
                        Some(room_turn.bot_id),
                        reply_text.trim(),
                    ) {
                        Ok(msg) => {
                            let _ = self.tx.send(DaemonBroadcast::RoomMessageAdded(msg));
                        }
                        Err(err) => {
                            warn!(room_id = %room_turn.room_id, error = %err, "failed persisting war-room bot reply");
                        }
                    }
                }
            }

            // A hub peer's message: keep the reply for the peer to poll.
            self.hub_turn_finished(
                session_id,
                turn_failed,
                &final_reply_text,
                turn_result_text.as_deref(),
            );

            if turn_failed && !turn_flags.handled() {
                let bot_name = self
                    .store
                    .get_bot(bot_id)
                    .map(|b| b.name)
                    .unwrap_or_else(|_| "bot".to_owned());
                let body = turn_result_text
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("An engine turn finished with an error.");
                self.notifier.send(
                    Notification::new(
                        hespa_proto::NotifyKind::Failure,
                        format!("Hespa Turn Error ({bot_name})"),
                        body,
                    )
                    .session(session_id),
                );
            } else {
                self.notify_long_turn(
                    session_id,
                    bot_id,
                    turn_duration_ms,
                    turn_result_text.as_deref(),
                )
                .await;
            }

            let finished_inbox_ids: Vec<i64> = {
                let mut guard = self.warm.lock().await;
                guard
                    .get_mut(&session_id)
                    .map(|proc| {
                        proc.running = false;
                        proc.last_activity = Instant::now();
                        proc.take_turn_inbox_ids()
                    })
                    .unwrap_or_default()
            };
            for id in finished_inbox_ids {
                let _ = self.store.complete_inbox(id, !turn_failed);
            }

            let next_status = if turn_failed && !turn_flags.handled() {
                SessionStatus::Error
            } else {
                SessionStatus::Idle
            };
            if let Ok(updated) = self.store.update_session_status(session_id, next_status) {
                let _ = self.tx.send(DaemonBroadcast::SessionUpdated(updated));
            }
            if let Ok(unread) = self.store.increment_unread(session_id) {
                let _ = self.tx.send(DaemonBroadcast::SessionUpdated(unread));
            }

            // Finalize any active BotPrompt routine run and apply its JobDelivery policy.
            if let Some(active_run) = self.active_job_runs.lock().await.remove(&session_id) {
                let duration_ms =
                    u64::try_from(active_run.started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
                let (outcome, summary) = if turn_failed {
                    let msg = if final_reply_text.trim().is_empty() {
                        "engine turn failed".to_owned()
                    } else {
                        truncate_run_summary(&final_reply_text, 600)
                    };
                    (JobRunOutcome::Failed, msg)
                } else if active_run.nothing_to_do {
                    (
                        JobRunOutcome::NothingToDo,
                        active_run
                            .nothing_to_do_reason
                            .clone()
                            .unwrap_or_else(|| "nothing to do".to_owned()),
                    )
                } else {
                    let text = active_run
                        .thread_done_summary
                        .as_deref()
                        .unwrap_or(&final_reply_text);
                    (JobRunOutcome::Succeeded, truncate_run_summary(text, 600))
                };

                let _ = self.finish_job_run(
                    active_run.run_id,
                    outcome,
                    Some(session_id),
                    &summary,
                    duration_ms,
                );

                // If `thread_done` already delivered to Postfach for this run, avoid duplicate items.
                let already_delivered = active_run.thread_done_summary.is_some()
                    && active_run.delivery != JobDelivery::Silent;
                if !already_delivered {
                    self.deliver_job_run_output(
                        &active_run.output_ctx(Some(session_id)),
                        outcome,
                        &summary,
                    );
                }
                if outcome == JobRunOutcome::NothingToDo {
                    self.archive_quiet_job_thread(session_id);
                }
            }

            // Fire TurnEnd hooks, scan deliverables, and evaluate Goal / Loop / Kanban state.
            self.on_turn_complete_v5(
                session_id,
                bot_id,
                &final_reply_text,
                turn_failed,
                turn_flags,
            )
            .await;

            // Record deterministic Layer-A GEPA post-deployment telemetry & Pareto gating (0 LLM tokens).
            let turn_retries = self
                .active_turn_errors
                .lock()
                .await
                .remove(&session_id)
                .unwrap_or(0);
            if let Err(err) = self.record_turn_outcome(bot_id, turn_failed, turn_retries) {
                warn!(%bot_id, %session_id, error = %err, "failed recording evolution turn outcome");
            }

            // Dispatch next queued inbox message if any.
            let _ = self.pump_tx.send(session_id);
        }
    }

    /// The session's latest engine background task snapshot (empty when no engine process
    /// is running or it reported no tasks), as sent to clients right after a replay.
    pub async fn background_tasks_snapshot(&self, session_id: Uuid) -> EventPayload {
        self.task_snapshots
            .lock()
            .await
            .get(&session_id)
            .map_or_else(empty_snapshot_payload, TaskSnapshot::to_payload)
    }

    /// After an engine process ended: emits one durable `TaskFinished { status: "lost" }`
    /// per task it left running, then clears the session snapshot it owned with an empty
    /// `BackgroundTasksChanged` (unless a newer process already owns the snapshot).
    pub(super) async fn finish_orphaned_tasks(
        &self,
        session_id: Uuid,
        bot_id: Uuid,
        process_token: Uuid,
        tasks: &mut EngineTaskTracker,
    ) {
        let orphans = tasks.drain_orphans();
        if !orphans.is_empty() {
            let mut lost = self.lost_tasks.lock().await;
            let ids = lost.entry(session_id).or_default();
            for payload in &orphans {
                if let EventPayload::TaskFinished { task_id, .. } = payload {
                    ids.insert(task_id.clone());
                }
            }
            // Bound the set: only recent losses can be re-reported by a resumed engine.
            if ids.len() > 256 {
                ids.clear();
            }
        }
        for payload in &orphans {
            if let Err(err) = self.record_event_quiet(session_id, bot_id, payload.clone()) {
                debug!(%session_id, error = %err, "could not record lost engine task");
            }
        }
        let owned_snapshot = {
            let mut snapshots = self.task_snapshots.lock().await;
            match snapshots.get(&session_id) {
                Some(snap) if snap.process_token == process_token => snapshots
                    .remove(&session_id)
                    .is_some_and(|snap| !snap.tasks.is_empty() || snap.active_count > 0),
                Some(_) => return,
                None => false,
            }
        };
        if !orphans.is_empty() || owned_snapshot {
            let _ = self.tx.send(DaemonBroadcast::Event(SessionEvent {
                seq: 0,
                session_id,
                ts: Utc::now(),
                payload: empty_snapshot_payload(),
            }));
        }
    }

    /// Marks a session `Running` for a turn the engine started without a user message
    /// (the warm process is already flagged `running` by the caller).
    pub(super) async fn begin_self_started_turn(self: &Arc<Self>, session_id: Uuid, bot_id: Uuid) {
        // Fresh reply-text capture for this turn (goals, loops, deliverables).
        self.active_turn_text
            .lock()
            .await
            .insert(session_id, Vec::new());
        match self
            .store
            .update_session_status(session_id, SessionStatus::Running)
        {
            Ok(updated) => {
                self.fire_hook_event(
                    HookEvent::TurnStart,
                    Some(bot_id),
                    Some(session_id),
                    serde_json::json!({
                        "delivery_id": null,
                        "session_title": updated.title,
                        "self_started": true,
                    }),
                );
                let _ = self.tx.send(DaemonBroadcast::SessionUpdated(updated));
            }
            Err(err) => {
                warn!(%session_id, error = %err, "failed marking self-started engine turn as running");
            }
        }
    }
}
