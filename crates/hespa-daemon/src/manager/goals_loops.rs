use std::path::Path;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use hespa_proto::{
    EventPayload, GoalActionKind, GoalContract, GoalStatus, HookEvent, LoopActionKind, LoopStatus,
    SessionGoal, SessionLoop,
};
use serde_json::json;
use uuid::Uuid;

use crate::db::DbError;
use crate::manager::{DaemonBroadcast, ManagerError, SessionManager};
use crate::shell_exec::{CommandOrigin, ShellExec};

impl SessionManager {
    pub fn list_active_goals(&self) -> Result<Vec<SessionGoal>, ManagerError> {
        Ok(self.store.list_active_goals()?)
    }

    pub fn get_session_goal(&self, session_id: Uuid) -> Result<Option<SessionGoal>, ManagerError> {
        Ok(self.store.get_session_goal(session_id)?)
    }

    /// Persists a `SessionGoal` record without immediately dispatching a prompt
    /// (used when Kanban attaches a goal alongside its own task briefing prompt).
    ///
    /// `gates_from_agent` records whether `quality_gates` were authored by an agent (MCP or
    /// `.hespa.toml`); such gates never run on the host for a tainted session.
    #[allow(clippy::too_many_arguments)]
    pub fn attach_goal_record(
        &self,
        session_id: Uuid,
        objective: String,
        contract: GoalContract,
        subgoals: Vec<String>,
        quality_gates: Vec<String>,
        max_turns: u32,
        gates_from_agent: bool,
    ) -> Result<SessionGoal, ManagerError> {
        let clean_obj = objective.trim();
        if clean_obj.is_empty() {
            return Err(ManagerError::Goal(
                "goal objective cannot be empty".to_owned(),
            ));
        }
        let now = Utc::now();
        let goal = SessionGoal {
            id: Uuid::new_v4(),
            session_id,
            objective: clean_obj.to_owned(),
            contract,
            subgoals: subgoals
                .into_iter()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect(),
            quality_gates: quality_gates
                .into_iter()
                .map(|g| g.trim().to_owned())
                .filter(|g| !g.is_empty())
                .collect(),
            staged_gates: Vec::new(),
            max_turns: max_turns.max(1),
            turns_used: 0,
            status: GoalStatus::Active,
            last_gate_summary: None,
            created_at: now,
            updated_at: now,
        };
        let saved = self.store.upsert_session_goal(&goal)?;
        self.store
            .set_goal_gates_from_agent(session_id, gates_from_agent)?;
        Ok(saved)
    }

    /// Runs `goal`'s quality gates for `session_id`: inside the bot's sandbox container
    /// when it has one, otherwise on the host unless the gates were authored by an agent
    /// and the session is tainted (then they are refused without running).
    ///
    /// Turn-stage gates always run; final-stage gates only when `completing`. Repository
    /// gates (`staged_gates`, from the agent-writable `.hespa.toml`) count as agent-authored.
    pub(crate) async fn run_goal_gates(
        &self,
        session_id: Uuid,
        bot_id: Uuid,
        workspace: &Path,
        goal: &SessionGoal,
        completing: bool,
    ) -> crate::goals::GateRunOutcome {
        let gates = crate::goals::gates_for_stage(&goal.all_gates(), completing);
        if gates.is_empty() {
            return crate::goals::run_quality_gates(&ShellExec::host(), workspace, &[], &[]).await;
        }
        let exec = match self.shell_exec_for_bot(bot_id).await {
            Ok(exec) => exec,
            Err(err) => {
                return crate::goals::GateRunOutcome::refused(format!(
                    "quality gates not run: bot sandbox configuration unavailable ({err})"
                ));
            }
        };
        // Unknown provenance is treated as agent-authored (fail closed).
        let origin = match self.store.goal_gates_from_agent(session_id) {
            Ok(false) if goal.staged_gates.is_empty() => CommandOrigin::Operator,
            Ok(_) | Err(_) => CommandOrigin::Agent,
        };
        let tainted = self.is_session_untrusted(session_id).await;
        if let Err(reason) = exec.authorize(origin, tainted, "the goal's quality gates") {
            return crate::goals::GateRunOutcome::refused(reason);
        }
        let env = self.session_worktree_env(session_id);
        crate::goals::run_quality_gates(&exec, workspace, &gates, &env).await
    }

    pub async fn set_goal(
        self: &Arc<Self>,
        session_id: Uuid,
        objective: String,
        contract: GoalContract,
        subgoals: Vec<String>,
        quality_gates: Vec<String>,
        max_turns: u32,
    ) -> Result<SessionGoal, ManagerError> {
        let sess = self.store.get_session(session_id)?;
        // `set_goal` is operator-only (CLI, TUI `/goal`, Web).
        let goal = self.attach_goal_record(
            session_id,
            objective,
            contract,
            subgoals,
            quality_gates,
            max_turns,
            false,
        )?;

        let _ = self.record_event_quiet(
            session_id,
            sess.bot_id,
            EventPayload::GoalStatusChanged {
                status: GoalStatus::Active,
                turns_used: goal.turns_used,
                max_turns: goal.max_turns,
                detail: format!("Goal started: {}", goal.objective),
            },
        );
        let _ = self
            .tx
            .send(DaemonBroadcast::GoalUpdated(session_id, Some(goal.clone())));

        if !self.is_session_running(session_id).await {
            let prompt = crate::goals::build_initial_goal_prompt(&goal);
            let _ = self.dispatch_internal_turn(session_id, prompt).await;
        }
        Ok(goal)
    }

    pub async fn goal_action(
        self: &Arc<Self>,
        session_id: Uuid,
        action: GoalActionKind,
    ) -> Result<Option<SessionGoal>, ManagerError> {
        let sess = self.store.get_session(session_id)?;
        if matches!(action, GoalActionKind::Status) {
            return Ok(self.store.get_session_goal(session_id)?);
        }
        if matches!(action, GoalActionKind::Clear) {
            if let Some(prev) = self.store.get_session_goal(session_id)? {
                self.store.delete_session_goal(session_id)?;
                let _ = self.record_event_quiet(
                    session_id,
                    sess.bot_id,
                    EventPayload::GoalStatusChanged {
                        status: GoalStatus::Cancelled,
                        turns_used: prev.turns_used,
                        max_turns: prev.max_turns,
                        detail: "Goal cleared".to_owned(),
                    },
                );
            }
            let _ = self.tx.send(DaemonBroadcast::GoalUpdated(session_id, None));
            return Ok(None);
        }

        let Some(mut goal) = self.store.get_session_goal(session_id)? else {
            return Err(ManagerError::Db(DbError::GoalNotFound(session_id)));
        };

        let mut dispatch_resume = false;
        let mut status_detail: Option<String> = None;
        match action {
            GoalActionKind::Pause => {
                goal.status = GoalStatus::Paused;
                status_detail = Some("Goal paused".to_owned());
            }
            GoalActionKind::Resume => {
                goal.status = GoalStatus::Active;
                status_detail = Some("Goal resumed".to_owned());
                dispatch_resume = true;
            }
            GoalActionKind::AddSubgoal { text } => {
                let clean = text.trim();
                if clean.is_empty() {
                    return Err(ManagerError::Goal(
                        "subgoal text cannot be empty".to_owned(),
                    ));
                }
                goal.subgoals.push(clean.to_owned());
            }
            GoalActionKind::RemoveSubgoal { index } => {
                if index < goal.subgoals.len() {
                    goal.subgoals.remove(index);
                }
            }
            GoalActionKind::AddGate { command } => {
                let clean = command.trim();
                if clean.is_empty() {
                    return Err(ManagerError::Goal(
                        "quality gate command cannot be empty".to_owned(),
                    ));
                }
                goal.quality_gates.push(clean.to_owned());
            }
            GoalActionKind::RemoveGate { index } => {
                if index < goal.quality_gates.len() {
                    goal.quality_gates.remove(index);
                }
            }
            GoalActionKind::ClearGates => {
                goal.quality_gates.clear();
            }
            GoalActionKind::Status | GoalActionKind::Clear => {}
        }

        goal.updated_at = Utc::now();
        let saved = self.store.update_session_goal(&goal)?;
        if let Some(detail) = status_detail {
            let _ = self.record_event_quiet(
                session_id,
                sess.bot_id,
                EventPayload::GoalStatusChanged {
                    status: saved.status,
                    turns_used: saved.turns_used,
                    max_turns: saved.max_turns,
                    detail,
                },
            );
        }
        let _ = self.tx.send(DaemonBroadcast::GoalUpdated(
            session_id,
            Some(saved.clone()),
        ));

        if dispatch_resume && !self.is_session_running(session_id).await {
            let prompt = crate::goals::build_continuation_prompt(&saved, None);
            let _ = self.dispatch_internal_turn(session_id, prompt).await;
        }
        Ok(Some(saved))
    }

    /// Invoked by MCP `goal_complete`: runs all configured shell quality gates and
    /// REFUSES completion if any gate fails!
    pub async fn complete_goal_from_mcp(
        self: &Arc<Self>,
        session_id: Uuid,
        summary: &str,
    ) -> Result<SessionGoal, ManagerError> {
        let sess = self.store.get_session(session_id)?;
        let Some(mut goal) = self.store.get_session_goal(session_id)? else {
            return Err(ManagerError::Db(DbError::GoalNotFound(session_id)));
        };

        let workspace = self.session_workspace_path(session_id)?;
        let gate_outcome = self
            .run_goal_gates(session_id, sess.bot_id, &workspace, &goal, true)
            .await;
        goal.last_gate_summary = Some(gate_outcome.summary.clone());
        goal.updated_at = Utc::now();

        if !gate_outcome.all_passed {
            let saved = self.store.update_session_goal(&goal)?;
            let _ = self
                .tx
                .send(DaemonBroadcast::GoalUpdated(session_id, Some(saved)));
            return Err(ManagerError::Goal(format!(
                "Refused goal completion — quality gates failed ({}):\n{}",
                gate_outcome.summary,
                gate_outcome.failure_detail.unwrap_or_default()
            )));
        }

        goal.status = GoalStatus::Achieved;
        let saved = self.store.update_session_goal(&goal)?;
        let detail = if summary.trim().is_empty() {
            format!("Goal achieved ({})", gate_outcome.summary)
        } else {
            format!(
                "Goal achieved ({}): {}",
                gate_outcome.summary,
                summary.trim()
            )
        };
        let _ = self.record_event_quiet(
            session_id,
            sess.bot_id,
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
        self.record_audit(
            Some(sess.bot_id),
            Some(session_id),
            "goal_achieved",
            &detail,
        );
        self.fire_hook_event(
            HookEvent::GoalAchieved,
            Some(sess.bot_id),
            Some(session_id),
            json!({
                "goal_id": saved.id,
                "objective": saved.objective,
                "turns_used": saved.turns_used,
                "summary": summary.trim(),
            }),
        );
        self.on_kanban_goal_achieved(session_id, summary).await;
        Ok(saved)
    }

    pub async fn complete_goal_from_mcp_arc(
        self: &Arc<Self>,
        session_id: Uuid,
        summary: &str,
    ) -> Result<SessionGoal, ManagerError> {
        let saved = self.complete_goal_from_mcp(session_id, summary).await?;
        self.maybe_spawn_cross_engine_review(session_id);
        Ok(saved)
    }

    // =========================================================================
    // Session Loops (`/loop`)
    // =========================================================================

    pub fn list_active_loops(&self) -> Result<Vec<SessionLoop>, ManagerError> {
        Ok(self.store.list_active_loops()?)
    }

    pub fn list_due_loops(&self, now: DateTime<Utc>) -> Result<Vec<SessionLoop>, ManagerError> {
        Ok(self.store.list_due_loops(now)?)
    }

    pub fn update_session_loop_record(
        &self,
        lp: &SessionLoop,
    ) -> Result<SessionLoop, ManagerError> {
        Ok(self.store.update_session_loop(lp)?)
    }

    pub fn set_loop(
        &self,
        session_id: Uuid,
        prompt: String,
        interval_secs: Option<u64>,
        max_ticks: u32,
    ) -> Result<SessionLoop, ManagerError> {
        let sess = self.store.get_session(session_id)?;
        let clean_prompt = prompt.trim();
        if clean_prompt.is_empty() {
            return Err(ManagerError::Db(DbError::InvalidInput(
                "loop prompt cannot be empty".to_owned(),
            )));
        }
        let now = Utc::now();
        let initial_delay = interval_secs.unwrap_or(60).max(5);
        let delay_i64 = i64::try_from(initial_delay).unwrap_or(60);
        let lp = SessionLoop {
            id: Uuid::new_v4(),
            session_id,
            prompt: clean_prompt.to_owned(),
            interval_secs: interval_secs.map(|v| v.max(5)),
            current_delay_secs: initial_delay,
            max_ticks,
            ticks_fired: 0,
            next_run_at: now + chrono::Duration::seconds(delay_i64),
            status: LoopStatus::Active,
            last_reply_hash: None,
            created_at: now,
            updated_at: now,
        };
        let saved = self.store.upsert_session_loop(&lp)?;
        let _ = self.record_event_quiet(
            session_id,
            sess.bot_id,
            EventPayload::LoopTick {
                tick: 0,
                max_ticks: saved.max_ticks,
                detail: format!(
                    "Loop started ({})",
                    saved
                        .interval_secs
                        .map(|s| format!("every {s}s"))
                        .unwrap_or_else(|| "self-paced backoff".to_owned())
                ),
            },
        );
        let _ = self.tx.send(DaemonBroadcast::LoopUpdated(
            session_id,
            Some(saved.clone()),
        ));
        Ok(saved)
    }

    pub fn loop_action(
        &self,
        session_id: Uuid,
        action: LoopActionKind,
    ) -> Result<Option<SessionLoop>, ManagerError> {
        let sess = self.store.get_session(session_id)?;
        if action == LoopActionKind::Status {
            return Ok(self.store.get_session_loop(session_id)?);
        }
        let Some(mut lp) = self.store.get_session_loop(session_id)? else {
            return Err(ManagerError::Db(DbError::LoopNotFound(session_id)));
        };
        let now = Utc::now();
        let detail = match action {
            LoopActionKind::Pause => {
                lp.status = LoopStatus::Paused;
                "Loop paused"
            }
            LoopActionKind::Resume => {
                lp.status = LoopStatus::Active;
                let delay_i64 = i64::try_from(lp.current_delay_secs.max(5)).unwrap_or(60);
                lp.next_run_at = now + chrono::Duration::seconds(delay_i64);
                "Loop resumed"
            }
            LoopActionKind::Stop => {
                lp.status = LoopStatus::Stopped;
                "Loop stopped"
            }
            LoopActionKind::Status => "",
        };
        lp.updated_at = now;
        let saved = self.store.update_session_loop(&lp)?;
        let _ = self.record_event_quiet(
            session_id,
            sess.bot_id,
            EventPayload::LoopTick {
                tick: saved.ticks_fired,
                max_ticks: saved.max_ticks,
                detail: detail.to_owned(),
            },
        );
        let _ = self.tx.send(DaemonBroadcast::LoopUpdated(
            session_id,
            Some(saved.clone()),
        ));
        Ok(Some(saved))
    }

    // =========================================================================
    // Multi-Agent Kanban Board
    // =========================================================================
}
