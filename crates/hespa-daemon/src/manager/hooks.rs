use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use hespa_engine::{ToolHookCall, ToolHookDecision, ToolHookHandler, ToolHookVerdict, ToolHooks};
use hespa_proto::{
    DEFAULT_HOOK_TIMEOUT_SECS, DeliverableFile, EngineKind, EventPayload, GoalStatus, HookAction,
    HookConfig, HookEvent, LoopStatus,
};
use serde_json::{Value, json};
use tracing::warn;
use uuid::Uuid;

use crate::manager::{DaemonBroadcast, ManagerError, SessionManager};

impl SessionManager {
    pub fn get_deliverable(&self, id: &str) -> Result<DeliverableFile, ManagerError> {
        Ok(self.store.get_deliverable(id)?)
    }

    // =========================================================================
    // Event-Hooks & Outbound Webhooks
    // =========================================================================

    pub fn list_hooks(&self) -> Result<Vec<HookConfig>, ManagerError> {
        Ok(self.store.list_hooks()?)
    }

    pub fn count_hooks(&self) -> Result<usize, ManagerError> {
        Ok(self.store.count_hooks()?)
    }

    /// Stores a hook; warm engine processes pick up changed `tool_pre` hook
    /// registrations at their next idle point.
    pub async fn upsert_hook(
        self: &Arc<Self>,
        hook: &HookConfig,
    ) -> Result<HookConfig, ManagerError> {
        let saved = self.store.upsert_hook(hook)?;
        self.refresh_tool_hook_registrations().await;
        Ok(saved)
    }

    pub async fn delete_hook(self: &Arc<Self>, id: &str) -> Result<(), ManagerError> {
        self.store.delete_hook(id)?;
        self.refresh_tool_hook_registrations().await;
        Ok(())
    }

    pub async fn test_hook(&self, id: &str) -> Result<(bool, String), ManagerError> {
        let hook = self.store.get_hook(id)?;
        let ev = hook.events.first().copied().unwrap_or(HookEvent::TurnEnd);
        let payload = crate::hooks::build_hook_envelope(
            ev,
            None,
            None,
            json!({ "test": true, "hook_id": hook.id, "hook_name": hook.name }),
        );
        let (ok, detail) =
            crate::hooks::run_hook_once(&self.http_client, &hook, ev, &payload).await;
        self.record_audit(
            None,
            None,
            "hook_test",
            &format!(
                "tested hook `{}` ({}): ok={ok} ({detail})",
                hook.name, hook.id
            ),
        );
        Ok((ok, detail))
    }

    /// Fires all enabled hooks listening to `event` asynchronously without blocking turns.
    pub fn fire_hook_event(
        &self,
        event: HookEvent,
        bot_id: Option<Uuid>,
        session_id: Option<Uuid>,
        data: Value,
    ) {
        let Ok(hooks) = self.store.list_hooks() else {
            return;
        };
        let matching: Vec<HookConfig> = hooks
            .into_iter()
            .filter(|h| h.enabled && h.events.contains(&event))
            .collect();
        if matching.is_empty() {
            return;
        }
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };

        let payload = crate::hooks::build_hook_envelope(event, bot_id, session_id, data);
        let client = self.http_client.clone();
        let store = Arc::clone(&self.store);
        rt.spawn(async move {
            for hook in matching {
                let (ok, detail) =
                    crate::hooks::run_hook_once(&client, &hook, event, &payload).await;
                let _ = store.record_audit(
                    bot_id,
                    session_id,
                    "hook_fired",
                    &format!(
                        "hook `{}` on {} -> ok={ok} ({detail})",
                        hook.name,
                        event.as_str()
                    ),
                );
            }
        });
    }

    /// Enabled `tool_pre` shell hooks, in configuration order. A database error fails
    /// closed (`Err`), because hooks may enforce policy.
    pub(crate) fn tool_pre_shell_hooks(&self) -> Result<Vec<HookConfig>, String> {
        match self.store.list_hooks() {
            Ok(hooks) => Ok(hooks
                .into_iter()
                .filter(|h| {
                    h.enabled
                        && h.events.contains(&HookEvent::ToolPre)
                        && matches!(h.action, HookAction::Shell { .. })
                })
                .collect()),
            Err(err) => {
                warn!(error = %err, "failed loading ToolPre hooks from SQLite; failing closed");
                Err(format!("ToolPre hook evaluation failed (DB error): {err}"))
            }
        }
    }

    /// Evaluates all enabled `tool_pre` shell hooks for one tool call, in order.
    ///
    /// - An explicit deny (`exit 2`, JSON `deny`/`block`) stops evaluation and denies.
    /// - A hook *failure* (spawn error, timeout, other non-zero exit) denies the call,
    ///   unless that hook is `fail_open`: then it is recorded in the audit log and skipped.
    /// - `ask` outranks `allow`; `additional_context` of all hooks is joined.
    pub async fn evaluate_tool_pre_decision(
        &self,
        bot_id: Uuid,
        session_id: Uuid,
        tool_name: &str,
        input: &Value,
    ) -> ToolHookDecision {
        let deny = |reason: String| ToolHookDecision {
            verdict: Some(ToolHookVerdict::Deny),
            reason: Some(reason),
            additional_context: None,
        };
        let pre_hooks = match self.tool_pre_shell_hooks() {
            Ok(hooks) => hooks,
            Err(reason) => return deny(reason),
        };
        if pre_hooks.is_empty() {
            return ToolHookDecision::default();
        }

        let payload = crate::hooks::build_hook_envelope(
            HookEvent::ToolPre,
            Some(bot_id),
            Some(session_id),
            json!({
                "tool_name": tool_name,
                "input": input,
            }),
        );

        let mut decision = ToolHookDecision::default();
        let mut contexts: Vec<String> = Vec::new();
        for hook in pre_hooks {
            let HookAction::Shell {
                command,
                timeout_secs,
                fail_open,
            } = hook.action
            else {
                continue;
            };
            let res =
                crate::hooks::run_shell_hook(&command, timeout_secs, HookEvent::ToolPre, &payload)
                    .await;
            if res.blocked {
                let reason = res.reason.unwrap_or(res.detail);
                self.record_audit(
                    Some(bot_id),
                    Some(session_id),
                    "hook_block",
                    &format!(
                        "ToolPre hook `{}` blocked `{tool_name}`: {reason}",
                        hook.name
                    ),
                );
                return deny(reason);
            }
            if res.failed {
                if !fail_open {
                    let reason = format!("ToolPre hook `{}` failed: {}", hook.name, res.detail);
                    self.record_audit(Some(bot_id), Some(session_id), "hook_block", &reason);
                    return deny(reason);
                }
                self.record_audit(
                    Some(bot_id),
                    Some(session_id),
                    "hook_error",
                    &format!(
                        "ToolPre hook `{}` failed on `{tool_name}`, continuing: {}",
                        hook.name, res.detail
                    ),
                );
                continue;
            }
            match res.verdict {
                Some(ToolHookVerdict::Ask) => {
                    decision.verdict = Some(ToolHookVerdict::Ask);
                    decision.reason = res.reason.or(decision.reason);
                }
                Some(ToolHookVerdict::Allow) if decision.verdict.is_none() => {
                    decision.verdict = Some(ToolHookVerdict::Allow);
                    decision.reason = res.reason;
                }
                _ => {}
            }
            if let Some(context) = res.additional_context {
                contexts.push(context);
            }
        }
        if !contexts.is_empty() {
            decision.additional_context = Some(contexts.join("\n"));
        }
        decision
    }

    /// `tool_pre` evaluation for the interactive permission path: `Err(reason)` when a
    /// hook denies the call.
    pub async fn evaluate_tool_pre_hooks(
        &self,
        bot_id: Uuid,
        session_id: Uuid,
        tool_name: &str,
        input: &Value,
    ) -> Result<(), String> {
        let decision = self
            .evaluate_tool_pre_decision(bot_id, session_id, tool_name, input)
            .await;
        match decision.verdict {
            Some(ToolHookVerdict::Deny) => Err(decision
                .reason
                .unwrap_or_else(|| "blocked by ToolPre hook".to_owned())),
            _ => Ok(()),
        }
    }

    /// Tool hooks to register with a new engine process, or `None` when the engine has
    /// no hook callbacks or no `tool_pre` shell hook is enabled (zero overhead then).
    pub(crate) fn engine_tool_hooks(
        self: &Arc<Self>,
        engine: EngineKind,
        bot_id: Uuid,
        session_id: Uuid,
    ) -> Option<ToolHooks> {
        if !self.engine_factory.supports_tool_hooks(engine) {
            return None;
        }
        let (budget_secs, fail_open): (u64, bool) = match self.tool_pre_shell_hooks() {
            Ok(hooks) if hooks.is_empty() => return None,
            Ok(hooks) => (
                hooks
                    .iter()
                    .map(|h| match h.action {
                        HookAction::Shell { timeout_secs, .. } => {
                            timeout_secs.clamp(1, crate::hooks::MAX_HOOK_TIMEOUT_SECS)
                        }
                        HookAction::Webhook { .. } => 0,
                    })
                    .sum(),
                // A missed answer only continues when every hook tolerates failures.
                hooks.iter().all(|h| {
                    matches!(
                        h.action,
                        HookAction::Shell {
                            fail_open: true,
                            ..
                        }
                    )
                }),
            ),
            // Register anyway: the evaluation itself then denies on the DB error.
            Err(_) => (DEFAULT_HOOK_TIMEOUT_SECS, false),
        };
        Some(ToolHooks {
            handler: Arc::new(DaemonToolHooks {
                manager: Arc::downgrade(self),
                bot_id,
                session_id,
            }),
            timeout: Duration::from_secs(
                budget_secs.saturating_add(5).min(MAX_TOOL_HOOK_BUDGET_SECS),
            ),
            fail_open,
        })
    }

    // =========================================================================
    // TurnComplete v5 Post-Processing (Hooks, Deliverables, Goals, Loops, Kanban)
    // =========================================================================

    pub(crate) async fn on_turn_complete_v5(
        self: &Arc<Self>,
        session_id: Uuid,
        bot_id: Uuid,
        reply_text: &str,
        turn_failed: bool,
        autopilot: crate::autopilot::TurnEndFlags,
    ) {
        // 1. Fire TurnEnd hooks asynchronously.
        self.fire_hook_event(
            HookEvent::TurnEnd,
            Some(bot_id),
            Some(session_id),
            json!({
                "is_error": turn_failed,
                "reply_len": reply_text.len(),
            }),
        );

        // 2. Deliverable Mode: scan final assistant prose for real local artifact files.
        if !turn_failed
            && !reply_text.trim().is_empty()
            && let Ok(ws) = self.session_workspace_path(session_id)
        {
            let scanned = crate::deliverables::scan_deliverables(reply_text, &ws);
            if !scanned.is_empty() {
                let mut registered = Vec::with_capacity(scanned.len());
                for item in scanned {
                    let path_str = item.path.to_string_lossy().into_owned();
                    match self.store.register_deliverable(
                        Some(session_id),
                        &path_str,
                        &item.filename,
                        item.kind,
                        item.mime_type,
                        item.size_bytes,
                    ) {
                        Ok(file) => registered.push(file),
                        Err(err) => warn!(error = %err, "failed registering deliverable"),
                    }
                }
                if !registered.is_empty() {
                    let _ = self.record_event_quiet(
                        session_id,
                        bot_id,
                        EventPayload::Deliverables { files: registered },
                    );
                }
            }
        }

        // 3. Autonomous Goal Ralph-Loop evaluation. A turn the autopilot parked (rate
        // limit) or interrupted (watchdog) is continued by the autopilot and costs no
        // goal turn.
        let mut goal_handled_failure = autopilot.handled();
        if !autopilot.handled()
            && let Ok(Some(mut goal)) = self.store.get_session_goal(session_id)
            && goal.status == GoalStatus::Active
        {
            goal.turns_used = goal.turns_used.saturating_add(1);
            goal.updated_at = Utc::now();

            let ws = self
                .session_workspace_path(session_id)
                .unwrap_or_else(|_| PathBuf::from("."));
            let has_marker = !turn_failed && crate::goals::has_goal_complete_marker(reply_text);
            let gate_outcome = self
                .run_goal_gates(session_id, bot_id, &ws, &goal, has_marker)
                .await;
            goal.last_gate_summary = Some(gate_outcome.summary.clone());

            if goal.has_gates() {
                let gate_log = if gate_outcome.all_passed {
                    format!(
                        "Quality gates passed ({}, {}ms)",
                        gate_outcome.summary, gate_outcome.duration_ms
                    )
                } else {
                    format!(
                        "Quality gates failed ({}, {}ms)\n{}",
                        gate_outcome.summary,
                        gate_outcome.duration_ms,
                        gate_outcome.failure_detail.as_deref().unwrap_or_default()
                    )
                };
                let _ = self.record_event_quiet(
                    session_id,
                    bot_id,
                    EventPayload::SystemNotice { message: gate_log },
                );
            }

            if gate_outcome.refused {
                // Retrying cannot help: pause until the operator sets the gates or a sandbox.
                self.gate_failure_streaks.lock().await.remove(&session_id);
                goal.status = GoalStatus::Paused;
                if let Ok(saved) = self.store.update_session_goal(&goal) {
                    let detail = gate_outcome
                        .failure_detail
                        .clone()
                        .unwrap_or_else(|| gate_outcome.summary.clone());
                    let _ = self.record_event_quiet(
                        session_id,
                        bot_id,
                        EventPayload::GoalStatusChanged {
                            status: GoalStatus::Paused,
                            turns_used: saved.turns_used,
                            max_turns: saved.max_turns,
                            detail: detail.clone(),
                        },
                    );
                    let _ = self
                        .tx
                        .send(DaemonBroadcast::GoalUpdated(session_id, Some(saved)));
                    self.record_audit(
                        Some(bot_id),
                        Some(session_id),
                        "goal_gates_refused",
                        &detail,
                    );
                    self.on_kanban_task_blocked(session_id, &detail);
                    goal_handled_failure = true;
                }
            } else if gate_outcome.all_passed && has_marker {
                self.gate_failure_streaks.lock().await.remove(&session_id);
                goal.status = GoalStatus::Achieved;
                if let Ok(saved) = self.store.update_session_goal(&goal) {
                    let detail = format!("Goal achieved ({})", gate_outcome.summary);
                    let _ = self.record_event_quiet(
                        session_id,
                        bot_id,
                        EventPayload::GoalStatusChanged {
                            status: GoalStatus::Achieved,
                            turns_used: saved.turns_used,
                            max_turns: saved.max_turns,
                            detail: detail.clone(),
                        },
                    );
                    let _ = self.tx.send(DaemonBroadcast::GoalUpdated(
                        session_id,
                        Some(saved.clone()),
                    ));
                    self.record_audit(Some(bot_id), Some(session_id), "goal_achieved", &detail);
                    self.fire_hook_event(
                        HookEvent::GoalAchieved,
                        Some(bot_id),
                        Some(session_id),
                        json!({
                            "goal_id": saved.id,
                            "objective": saved.objective,
                            "turns_used": saved.turns_used,
                        }),
                    );
                    self.on_kanban_goal_achieved(session_id, "Goal achieved")
                        .await;
                    self.maybe_spawn_cross_engine_review(session_id);
                }
            } else if goal.max_turns > 0 && goal.turns_used >= goal.max_turns {
                self.gate_failure_streaks.lock().await.remove(&session_id);
                goal.status = GoalStatus::Failed;
                if let Ok(saved) = self.store.update_session_goal(&goal) {
                    let detail = format!(
                        "Goal reached max_turns ({}/{}) — {}",
                        saved.turns_used, saved.max_turns, gate_outcome.summary
                    );
                    let _ = self.record_event_quiet(
                        session_id,
                        bot_id,
                        EventPayload::GoalStatusChanged {
                            status: GoalStatus::Failed,
                            turns_used: saved.turns_used,
                            max_turns: saved.max_turns,
                            detail: detail.clone(),
                        },
                    );
                    let _ = self
                        .tx
                        .send(DaemonBroadcast::GoalUpdated(session_id, Some(saved)));
                    self.on_kanban_task_failed(session_id, &detail);
                    goal_handled_failure = true;
                }
            } else if let Ok(saved) = self.store.update_session_goal(&goal) {
                let mut stuck_streak = 0u32;
                if let Some(ref fail_detail) = gate_outcome.failure_detail {
                    let h = crate::goals::hash_gate_failure(fail_detail);
                    let mut streaks = self.gate_failure_streaks.lock().await;
                    let entry = streaks.entry(session_id).or_insert((h.clone(), 0));
                    if entry.0 == h {
                        entry.1 = entry.1.saturating_add(1);
                    } else {
                        entry.0 = h;
                        entry.1 = 1;
                    }
                    stuck_streak = entry.1;
                } else {
                    self.gate_failure_streaks.lock().await.remove(&session_id);
                }

                let detail = if gate_outcome.all_passed {
                    format!(
                        "Auto-continuing turn {}/{}",
                        saved.turns_used + 1,
                        saved.max_turns
                    )
                } else if stuck_streak >= 3 {
                    format!(
                        "Same gate error repeated {stuck_streak}× — injecting strategy pivot (turn {}/{})",
                        saved.turns_used + 1,
                        saved.max_turns
                    )
                } else {
                    format!(
                        "Quality gate failed ({}); retrying turn {}/{}",
                        gate_outcome.summary,
                        saved.turns_used + 1,
                        saved.max_turns
                    )
                };
                let _ = self.record_event_quiet(
                    session_id,
                    bot_id,
                    EventPayload::GoalStatusChanged {
                        status: GoalStatus::Active,
                        turns_used: saved.turns_used,
                        max_turns: saved.max_turns,
                        detail,
                    },
                );
                let _ = self.tx.send(DaemonBroadcast::GoalUpdated(
                    session_id,
                    Some(saved.clone()),
                ));
                let next_prompt = if stuck_streak >= 3
                    && let Some(ref fail_detail) = gate_outcome.failure_detail
                {
                    crate::goals::build_stuck_pivot_prompt(&saved, fail_detail, stuck_streak)
                } else {
                    crate::goals::build_continuation_prompt(
                        &saved,
                        gate_outcome.failure_detail.as_deref(),
                    )
                };
                let _ = self.enqueue_internal_turn_async(session_id, next_prompt);
                goal_handled_failure = true;
            }
        }

        // 4. Recurring Session Loop evaluation.
        if self.active_loop_turns.lock().await.remove(&session_id)
            && let Ok(Some(mut lp)) = self.store.get_session_loop(session_id)
            && lp.status == LoopStatus::Active
        {
            let now = Utc::now();
            if crate::loops::has_loop_complete_marker(reply_text) {
                lp.status = LoopStatus::Completed;
                lp.updated_at = now;
                if let Ok(saved) = self.store.update_session_loop(&lp) {
                    let _ = self.record_event_quiet(
                        session_id,
                        bot_id,
                        EventPayload::LoopTick {
                            tick: saved.ticks_fired,
                            max_ticks: saved.max_ticks,
                            detail: "Loop completed via LOOP_COMPLETE marker".to_owned(),
                        },
                    );
                    let _ = self
                        .tx
                        .send(DaemonBroadcast::LoopUpdated(session_id, Some(saved)));
                }
            } else {
                let new_hash = crate::loops::hash_loop_reply(reply_text);
                let changed = lp
                    .last_reply_hash
                    .as_deref()
                    .is_none_or(|prev| prev != new_hash);
                lp.last_reply_hash = Some(new_hash);

                if lp.interval_secs.is_none() {
                    lp.current_delay_secs =
                        crate::loops::next_adaptive_delay(lp.current_delay_secs, changed);
                    let delay_i64 = i64::try_from(lp.current_delay_secs).unwrap_or(60);
                    lp.next_run_at = now + chrono::Duration::seconds(delay_i64);
                }

                if lp.max_ticks > 0 && lp.ticks_fired >= lp.max_ticks {
                    lp.status = LoopStatus::Completed;
                }
                lp.updated_at = now;
                if let Ok(saved) = self.store.update_session_loop(&lp) {
                    let _ = self
                        .tx
                        .send(DaemonBroadcast::LoopUpdated(session_id, Some(saved)));
                }
            }
        }

        // 5. Kanban failure retry/block handling when turn failed without an active goal handling it.
        if turn_failed && !goal_handled_failure {
            self.on_kanban_task_failed(session_id, "engine turn exited with error");
        }

        // 6. Ship pipeline: a CI/review fix turn on a shipped task goes back to CI.
        self.on_kanban_turn_finished(session_id, turn_failed).await;
        self.on_plan_turn_finished(session_id, turn_failed).await;

        // 7. Cards nobody would move any more: a coder that stopped without updating its
        // task, a reviewer that stopped without a verdict.
        if !turn_failed && !autopilot.handled() {
            self.on_kanban_turn_ended_idle(session_id);
            self.on_review_turn_ended(session_id, bot_id);
        }
    }

    // -----------------------------------------------------------------------
    // Native Multi-Media AI Playbooks
    // -----------------------------------------------------------------------
}

/// Upper bound for evaluating all `tool_pre` hooks of one engine tool call.
pub(super) const MAX_TOOL_HOOK_BUDGET_SECS: u64 = 600;

/// `tool_pre` hooks answered for a running engine process through its native hook
/// callbacks (Claude Code `PreToolUse`), so they apply in every permission mode,
/// including `bypassPermissions`. Holds a weak manager reference: the engine process
/// must never keep the daemon alive.
pub(super) struct DaemonToolHooks {
    manager: std::sync::Weak<SessionManager>,
    bot_id: Uuid,
    session_id: Uuid,
}

#[async_trait]
impl ToolHookHandler for DaemonToolHooks {
    async fn on_tool_hook(&self, call: ToolHookCall) -> ToolHookDecision {
        let Some(manager) = self.manager.upgrade() else {
            return ToolHookDecision::default();
        };
        manager
            .evaluate_tool_pre_decision(self.bot_id, self.session_id, &call.tool_name, &call.input)
            .await
    }
}
