//! Protocol v5 orchestration methods on [`SessionManager`]:
//! Goals (`/goal`), Session Loops (`/loop`), Multi-Agent Kanban Board,
//! Power Session Ops (`/btw`, `/bg`, `/handoff`, `/save`), `@`-ContextRef,
//! Deliverable Mode registration, and Event-Hooks / Outbound Webhooks.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use hespa_engine::{
    LaunchConfig, ToolHookCall, ToolHookDecision, ToolHookHandler, ToolHookVerdict, ToolHooks,
};
use hespa_proto::{
    Attachment, ContextRefSuggestion, DEFAULT_HOOK_TIMEOUT_SECS, DEFAULT_KANBAN_BOARD,
    DeliverableFile, DiffReviewComment, EngineKind, EventPayload, ExportFormat, GoalActionKind,
    GoalContract, GoalStatus, HandoffTarget, HookAction, HookConfig, HookEvent, InboxMode,
    KanbanComment, KanbanStatus, KanbanTask, LoopActionKind, LoopStatus, Session, SessionGoal,
    SessionLoop, WorktreeDiffFile,
};
use serde_json::{Value, json};
use tokio::time::timeout;
use tracing::warn;
use uuid::Uuid;

use crate::db::{CreateKanbanSpec, DbError, UpdateKanbanPatch};
use crate::manager::{DaemonBroadcast, ManagerError, SessionManager};
use crate::shell_exec::{CommandOrigin, ShellExec};

const BTW_TURN_TIMEOUT: Duration = Duration::from_secs(60);

/// Upper bound for evaluating all `tool_pre` hooks of one engine tool call.
const MAX_TOOL_HOOK_BUDGET_SECS: u64 = 600;

/// `tool_pre` hooks answered for a running engine process through its native hook
/// callbacks (Claude Code `PreToolUse`), so they apply in every permission mode,
/// including `bypassPermissions`. Holds a weak manager reference: the engine process
/// must never keep the daemon alive.
struct DaemonToolHooks {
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

impl SessionManager {
    /// Resolves the effective filesystem workspace directory for `session_id`
    /// (worktree/custom directory override if set, otherwise bot's workspace_path).
    pub fn session_workspace_path(&self, session_id: Uuid) -> Result<PathBuf, ManagerError> {
        let session = self.store.get_session(session_id)?;
        let bot = self.store.get_bot(session.bot_id)?;
        Ok(session
            .worktree_path
            .as_deref()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(bot.workspace_path)))
    }

    /// Creates a thread with a client-chosen id (channel bridges), tainted before it is
    /// announced when `untrusted`. The `session_updated` broadcast carries the id back.
    pub async fn create_thread_with_client_id(
        &self,
        id: Uuid,
        bot_id: Uuid,
        title: &str,
        untrusted: bool,
    ) -> Result<Session, ManagerError> {
        if self.store.get_session(id).is_ok() {
            return Err(ManagerError::Db(crate::db::DbError::InvalidInput(format!(
                "session `{id}` already exists"
            ))));
        }
        let thread = self
            .store
            .create_thread_with_id_and_worktree(id, bot_id, title, None)?;
        // Taint before anyone learns about the thread, so no message can reach it untainted.
        if untrusted {
            self.taint_session(id, crate::manager::TaintSource::Channel)
                .await;
        }
        let _ = self
            .tx
            .send(DaemonBroadcast::SessionUpdated(thread.clone()));
        Ok(thread)
    }

    pub fn create_thread_with_id_and_worktree(
        &self,
        id: Uuid,
        bot_id: Uuid,
        title: &str,
        worktree_path: Option<&str>,
    ) -> Result<Session, ManagerError> {
        let thread =
            self.store
                .create_thread_with_id_and_worktree(id, bot_id, title, worktree_path)?;
        let _ = self
            .tx
            .send(DaemonBroadcast::SessionUpdated(thread.clone()));
        Ok(thread)
    }

    /// User-originated `SendMessage` entry point (called from WS):
    /// 1. Preempts/pauses any `Active` goal on `session_id` cleanly.
    /// 2. Expands inline `@`-context references relative to the session workspace.
    /// 3. Submits durably via `send_message_with_attachments`.
    pub async fn send_user_message_v5(
        self: &Arc<Self>,
        session_id: Uuid,
        delivery_id: Uuid,
        text: String,
        mode: InboxMode,
        attachments: Vec<Attachment>,
    ) -> Result<(), ManagerError> {
        if text.trim().is_empty() && attachments.is_empty() {
            return Err(ManagerError::Db(DbError::InvalidInput(
                "message text or at least one attachment is required".to_owned(),
            )));
        }

        // Audio attachments from the TUI / Web / CLI composer become text (shared voice module).
        let (text, attachments) = self
            .transcribe_composer_audio(session_id, text, attachments)
            .await;

        // Preempt active goal on real user intervention.
        if let Ok(Some(mut goal)) = self.store.get_session_goal(session_id)
            && goal.status == GoalStatus::Active
        {
            goal.status = GoalStatus::Paused;
            goal.updated_at = Utc::now();
            if let Ok(saved) = self.store.update_session_goal(&goal) {
                if let Ok(sess) = self.store.get_session(session_id) {
                    let _ = self.record_event_quiet(
                        session_id,
                        sess.bot_id,
                        EventPayload::GoalStatusChanged {
                            status: GoalStatus::Paused,
                            turns_used: saved.turns_used,
                            max_turns: saved.max_turns,
                            detail: "Goal paused by user message".to_owned(),
                        },
                    );
                }
                let _ = self
                    .tx
                    .send(DaemonBroadcast::GoalUpdated(session_id, Some(saved)));
            }
        }

        let expanded = if text.trim().is_empty() {
            text
        } else {
            let pb_root = self.playbooks_root().await;
            match self.session_workspace_path(session_id) {
                Ok(ws) => {
                    crate::context_refs::expand_context_refs_with_playbooks(
                        &text,
                        &ws,
                        Some(&pb_root),
                    )
                    .await
                }
                Err(_) => text,
            }
        };

        // A connected client sent this: its turn has someone to answer questions.
        self.attended_deliveries.lock().await.insert(delivery_id);
        let result = self
            .send_message_with_attachments(session_id, delivery_id, expanded, mode, attachments)
            .await;
        match &result {
            // Durable for turns that only start after a daemon restart.
            Ok(()) => {
                if let Err(err) = self.store.mark_inbox_attended(delivery_id) {
                    warn!(%delivery_id, error = %err, "failed persisting attended inbox flag");
                }
            }
            Err(_) => {
                self.attended_deliveries.lock().await.remove(&delivery_id);
            }
        }
        result
    }

    /// Transcribes audio attachments sent from a composer (TUI `/attach`, Web upload, CLI)
    /// and appends the transcript to the message text; transcribed audio files are dropped.
    /// Files under `<data_dir>/media/` come from channel bridges, which transcribe (and echo)
    /// themselves. Failures and a missing backend are recorded as session notices and the
    /// file is forwarded unchanged.
    pub(crate) async fn transcribe_composer_audio(
        &self,
        session_id: Uuid,
        text: String,
        attachments: Vec<Attachment>,
    ) -> (String, Vec<Attachment>) {
        let channel_media = self.store.data_dir().join("media");
        let is_composer_audio = |a: &Attachment| match a {
            Attachment::File {
                path, media_type, ..
            } => {
                hespa_voice::is_audio(path, Some(media_type))
                    && !std::path::Path::new(path).starts_with(&channel_media)
            }
            Attachment::Image { .. } => false,
        };
        if !attachments.iter().any(is_composer_audio) {
            return (text, attachments);
        }
        let voice = hespa_voice::shared();
        if !voice.status().enabled {
            return (text, attachments);
        }
        let notice = |message: String| {
            if let Ok(sess) = self.store.get_session(session_id) {
                let _ = self.record_event_quiet(
                    session_id,
                    sess.bot_id,
                    EventPayload::SystemNotice { message },
                );
            }
        };
        if !voice.available() {
            notice(voice.unavailable_message());
            return (text, attachments);
        }
        let mut kept = Vec::with_capacity(attachments.len());
        let mut transcripts = Vec::new();
        for attachment in attachments {
            if !is_composer_audio(&attachment) {
                kept.push(attachment);
                continue;
            }
            let path = std::path::PathBuf::from(attachment.path());
            match voice.transcribe(&path).await {
                Ok(t) => transcripts.push(t.text),
                Err(err) => {
                    let name = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("audio")
                        .to_owned();
                    warn!(%session_id, file = %name, error = %err, "voice transcription failed");
                    notice(format!("Could not transcribe `{name}`: {err}"));
                    kept.push(attachment);
                }
            }
        }
        if transcripts.is_empty() {
            return (text, kept);
        }
        let joined = transcripts.join("\n");
        let text = if text.trim().is_empty() {
            joined
        } else {
            format!("{}\n\n{joined}", text.trim_end())
        };
        (text, kept)
    }

    /// Internal turn dispatch (goal continuation, Kanban dispatch) that does NOT
    /// preempt active goals or expand user `@`-refs.
    pub async fn dispatch_internal_turn(
        self: &Arc<Self>,
        session_id: Uuid,
        prompt: String,
    ) -> Result<(), ManagerError> {
        self.send_message(session_id, Uuid::new_v4(), prompt, InboxMode::Queue)
            .await
    }

    /// Untrusted internal turn dispatch (GitHub events, untrusted Kanban tasks, CI and
    /// review follow-ups). The target session is durably tainted *before* the payload is
    /// enqueued, so the turn (and every later turn that resumes this context) runs with the
    /// untrusted MCP tool allowlist and, unless `[github] trust_tools` is set, without
    /// `bypassPermissions` / `acceptEdits`, even if the daemon restarts while the delivery
    /// is still queued.
    pub async fn dispatch_untrusted_internal_turn(
        self: &Arc<Self>,
        session_id: Uuid,
        prompt: String,
    ) -> Result<(), ManagerError> {
        self.taint_session(session_id, crate::manager::TaintSource::GitHub)
            .await;
        self.send_message(session_id, Uuid::new_v4(), prompt, InboxMode::Queue)
            .await
    }

    /// Synchronous inbox enqueue for autonomous continuations inside `handle_engine_event`,
    /// avoiding async recursion by letting the dedicated `pump_tx` worker dispatch the turn.
    pub(crate) fn enqueue_internal_turn_async(
        &self,
        session_id: Uuid,
        prompt: String,
    ) -> Result<(), ManagerError> {
        let session = self.store.get_session(session_id)?;
        let delivery_id = Uuid::new_v4();
        if self
            .store
            .enqueue_inbox(session_id, delivery_id, &prompt, InboxMode::Queue, &[])?
            .is_some()
        {
            let user_ev = self.store.append_event(
                session_id,
                session.bot_id,
                EventPayload::UserMessage {
                    steered: false,
                    delivery_id,
                    text: prompt,
                    attachments: Vec::new(),
                },
            )?;
            let _ = self.tx.send(DaemonBroadcast::Event(user_ev));
            let _ = self.pump_tx.send(session_id);
        }
        Ok(())
    }

    /// Dispatches a recurring loop tick, tagging the delivery so `TurnComplete`
    /// updates adaptive backoff and checks `LOOP_COMPLETE`.
    pub async fn dispatch_loop_turn(
        self: &Arc<Self>,
        session_id: Uuid,
        prompt: String,
    ) -> Result<(), ManagerError> {
        let delivery_id = Uuid::new_v4();
        self.loop_deliveries.lock().await.insert(delivery_id);
        if let Err(err) = self
            .send_message(session_id, delivery_id, prompt, InboxMode::Queue)
            .await
        {
            self.loop_deliveries.lock().await.remove(&delivery_id);
            return Err(err);
        }
        Ok(())
    }

    // =========================================================================
    // Goals (`/goal` Ralph-Loop + Shell Quality Gates)
    // =========================================================================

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
        &self,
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

    pub fn list_kanban(&self, board: Option<&str>) -> Result<Vec<KanbanTask>, ManagerError> {
        Ok(self.store.list_kanban_tasks(board)?)
    }

    pub fn count_open_kanban_tasks(&self) -> Result<usize, ManagerError> {
        Ok(self.store.count_open_kanban_tasks()?)
    }

    pub fn get_kanban_task_detail(
        &self,
        task_id: Uuid,
    ) -> Result<(KanbanTask, Vec<KanbanComment>), ManagerError> {
        let task = self.store.get_kanban_task(task_id)?;
        let comments = self.store.list_kanban_comments(task_id)?;
        Ok((task, comments))
    }

    pub fn create_kanban_task(&self, spec: &CreateKanbanSpec) -> Result<KanbanTask, ManagerError> {
        let task = self.store.create_kanban_task(spec)?;
        let _ = self
            .tx
            .send(DaemonBroadcast::KanbanTaskUpdated(task.clone()));
        Ok(task)
    }

    pub fn update_kanban_task(
        &self,
        task_id: Uuid,
        patch: &UpdateKanbanPatch,
    ) -> Result<KanbanTask, ManagerError> {
        let prev = self.store.get_kanban_task(task_id)?;
        let updated = self.store.update_kanban_task(task_id, patch)?;
        let _ = self
            .tx
            .send(DaemonBroadcast::KanbanTaskUpdated(updated.clone()));

        if prev.status != KanbanStatus::Done && updated.status == KanbanStatus::Done {
            self.on_kanban_task_done(&updated);
        }
        Ok(updated)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn set_kanban_runtime_state(
        &self,
        task_id: Uuid,
        status: KanbanStatus,
        session_id: Option<Uuid>,
        worktree_path: Option<&str>,
        artifacts: &[String],
        retries: u32,
        last_error: Option<&str>,
    ) -> Result<KanbanTask, ManagerError> {
        let prev = self.store.get_kanban_task(task_id)?;
        let updated = self.store.set_kanban_runtime_state(
            task_id,
            status,
            session_id,
            worktree_path,
            artifacts,
            retries,
            last_error,
        )?;
        let _ = self
            .tx
            .send(DaemonBroadcast::KanbanTaskUpdated(updated.clone()));
        if prev.status != KanbanStatus::Done && updated.status == KanbanStatus::Done {
            self.on_kanban_task_done(&updated);
        }
        Ok(updated)
    }

    pub fn add_kanban_comment(
        &self,
        task_id: Uuid,
        author: &str,
        body: &str,
    ) -> Result<KanbanComment, ManagerError> {
        let comment = self.store.add_kanban_comment(task_id, author, body)?;
        if let Ok(task) = self.store.get_kanban_task(task_id) {
            let _ = self.tx.send(DaemonBroadcast::KanbanTaskUpdated(task));
        }
        Ok(comment)
    }

    /// Posts a human decision/reply onto a Kanban task and (when `resume` is true)
    /// unblocks the card, clears `last_error`, and delivers the decision straight
    /// into the task's live session (or marks it `Ready` & dispatches if no session exists).
    pub async fn reply_kanban_task(
        self: &Arc<Self>,
        task_id: Uuid,
        message: &str,
        resume: bool,
    ) -> Result<(KanbanTask, Vec<KanbanComment>), ManagerError> {
        let trimmed = message.trim();
        if trimmed.is_empty() {
            return Err(ManagerError::Db(DbError::InvalidInput(
                "reply message must not be empty".to_owned(),
            )));
        }

        let _ = self.store.add_kanban_comment(task_id, "human", trimmed)?;
        let mut task = self.store.get_kanban_task(task_id)?;

        if resume {
            let live_session_id = task
                .session_id
                .filter(|&sid| self.store.get_session(sid).is_ok());

            if let Some(sid) = live_session_id {
                let updated = self.set_kanban_runtime_state(
                    task.id,
                    KanbanStatus::Running,
                    Some(sid),
                    task.worktree_path.as_deref(),
                    &task.artifacts,
                    task.retries,
                    None,
                )?;
                let prompt = format!(
                    "[Human decision on Kanban task `{}`]:\n{}\n\n\
                     Proceed accordingly and update the task status when finished (`goal_complete` or `kanban_request_review` to hand off, `kanban_block` if stuck; `kanban_complete` only for tasks without a reviewer or quality gates).",
                    updated.title, trimmed
                );
                self.send_message(sid, Uuid::new_v4(), prompt, InboxMode::Queue)
                    .await?;
                task = updated;
            } else {
                let updated = self.set_kanban_runtime_state(
                    task.id,
                    KanbanStatus::Ready,
                    None,
                    task.worktree_path.as_deref(),
                    &task.artifacts,
                    task.retries,
                    None,
                )?;
                let _ = self.dispatch_kanban(Some(&updated.board)).await;
                task = self.store.get_kanban_task(task_id).unwrap_or(updated);
            }
        } else {
            let _ = self
                .tx
                .send(DaemonBroadcast::KanbanTaskUpdated(task.clone()));
        }

        let comments = self.store.list_kanban_comments(task_id)?;
        Ok((task, comments))
    }

    pub fn list_kanban_comments(&self, task_id: Uuid) -> Result<Vec<KanbanComment>, ManagerError> {
        Ok(self.store.list_kanban_comments(task_id)?)
    }

    pub fn delete_kanban_task(&self, task_id: Uuid) -> Result<(), ManagerError> {
        self.store.delete_kanban_task(task_id)?;
        let _ = self.tx.send(DaemonBroadcast::KanbanTaskDeleted(task_id));
        Ok(())
    }

    pub fn promote_ready_kanban(
        &self,
        board: Option<&str>,
    ) -> Result<Vec<KanbanTask>, ManagerError> {
        let promoted = self.store.promote_ready_kanban_tasks(board)?;
        for task in &promoted {
            let _ = self
                .tx
                .send(DaemonBroadcast::KanbanTaskUpdated(task.clone()));
        }
        Ok(promoted)
    }

    pub async fn dispatch_kanban(
        self: &Arc<Self>,
        board: Option<&str>,
    ) -> Result<Vec<KanbanTask>, ManagerError> {
        crate::kanban::dispatch_ready_tasks(self, board).await
    }

    fn on_kanban_task_done(&self, task: &KanbanTask) {
        if let Some(sid) = task.session_id {
            // Auto-archive completed Kanban worker threads so the sidebar stays calm
            // while preserving full transcript access from Kanban Detail & Archive.
            let _ = self.archive_session(sid, true);
        }
        self.record_audit(
            task.assignee_bot_id,
            task.session_id,
            "kanban_done",
            &format!("kanban task `{}` marked done", task.title),
        );
        self.fire_hook_event(
            HookEvent::KanbanDone,
            task.assignee_bot_id,
            task.session_id,
            json!({
                "task_id": task.id,
                "board": task.board,
                "title": task.title,
                "artifacts": task.artifacts,
            }),
        );
        let _ = self.promote_ready_kanban(Some(&task.board));
    }

    async fn on_kanban_goal_achieved(&self, session_id: Uuid, summary: &str) {
        let Ok(Some(task)) = self.store.get_kanban_task_by_session(session_id) else {
            return;
        };
        if task.status != KanbanStatus::Running {
            return;
        }
        if !summary.trim().is_empty() {
            let _ = self
                .store
                .add_kanban_comment(task.id, "goal", summary.trim());
        }
        let target_status = self.kanban_goal_target(&task).await;
        let note = match target_status {
            KanbanStatus::Review if task.reviewer_bot_id.is_some() => {
                Some("Quality gates passed; dispatching automated cross-engine review.")
            }
            KanbanStatus::Review => {
                Some("Quality gates passed; waiting for the operator to approve shipping.")
            }
            KanbanStatus::AwaitingCi if task.ship.is_shipped() => {
                Some("Quality gates passed; pushing the fix and re-checking CI.")
            }
            KanbanStatus::AwaitingCi => Some("Quality gates passed; shipping pull request."),
            _ => None,
        };
        if let Some(note) = note {
            let _ = self.store.add_kanban_comment(task.id, "daemon", note);
        }
        // Without a reviewer the goal path goes straight to Done, so it must honor the CI
        // completion contract exactly like `kanban_complete` does.
        let mut blocked_reason = None;
        if target_status == KanbanStatus::Done
            && let Err(err) = self.verify_kanban_done_contract(task.id).await
        {
            let _ = self.store.add_kanban_comment(task.id, "daemon", &err);
            blocked_reason = Some(err);
        }
        let (status, reason) = match blocked_reason {
            Some(err) => (KanbanStatus::Blocked, Some(err)),
            None => (target_status, None),
        };
        let _ = self.set_kanban_runtime_state(
            task.id,
            status,
            task.session_id,
            task.worktree_path.as_deref(),
            &task.artifacts,
            task.retries,
            reason.as_deref(),
        );
        if status == KanbanStatus::AwaitingCi {
            self.ship_runtime.poke(task.id).await;
        }
    }

    pub(crate) fn maybe_spawn_cross_engine_review(self: &Arc<Self>, session_id: Uuid) {
        let Ok(Some(task)) = self.store.get_kanban_task_by_session(session_id) else {
            return;
        };
        if task.status != KanbanStatus::Review {
            return;
        }
        let Some(reviewer_bot_id) = task.reviewer_bot_id else {
            return;
        };
        let mgr = Arc::clone(self);
        tokio::spawn(async move {
            if let Err(err) =
                crate::kanban::dispatch_cross_engine_review(&mgr, &task, reviewer_bot_id).await
            {
                warn!(task_id = %task.id, error = %err, "failed dispatching cross-engine review");
                let _ = mgr.add_kanban_comment(
                    task.id,
                    "daemon",
                    &format!("Cross-engine review dispatch failed: {err}"),
                );
            }
        });
    }

    pub fn find_kanban_task_by_branch(
        &self,
        branch: &str,
    ) -> Result<Option<KanbanTask>, ManagerError> {
        Ok(self.store.find_kanban_task_by_branch(branch)?)
    }

    pub fn find_kanban_task_by_pr_url(
        &self,
        pr_url: &str,
    ) -> Result<Option<KanbanTask>, ManagerError> {
        Ok(self.store.find_kanban_task_by_pr_url(pr_url)?)
    }

    /// Returns structured per-file diff entries for a session's worktree (or bot workspace).
    pub async fn worktree_diff_files(
        &self,
        session_id: Uuid,
    ) -> Result<(String, String, Vec<WorktreeDiffFile>, Option<String>), ManagerError> {
        let session = self.store.get_session(session_id)?;
        let bot = self.store.get_bot(session.bot_id)?;
        let repo_dir = PathBuf::from(&bot.workspace_path);
        let target_dir = session
            .worktree_path
            .as_deref()
            .map(PathBuf::from)
            .unwrap_or_else(|| repo_dir.clone());
        let (branch, base_branch, files) =
            crate::worktree::structured_diff_files(&repo_dir, &target_dir)
                .await
                .map_err(ManagerError::Worktree)?;
        let pr_url = self
            .store
            .get_kanban_task_by_session(session_id)
            .ok()
            .flatten()
            .and_then(|t| t.pr_url);
        Ok((branch, base_branch, files, pr_url))
    }

    /// Routes structured inline diff review comments directly back into the active worktree
    /// session and re-opens any linked Kanban task to `Running`.
    pub async fn submit_review_comments(
        self: &Arc<Self>,
        session_id: Uuid,
        task_id: Option<Uuid>,
        comments: &[DiffReviewComment],
        summary: &str,
    ) -> Result<(), ManagerError> {
        if comments.is_empty() && summary.trim().is_empty() {
            return Err(ManagerError::Db(DbError::InvalidInput(
                "at least one review comment or summary is required".to_owned(),
            )));
        }
        let mut prompt = String::from("[Code Review — Requested Changes]\n");
        if !summary.trim().is_empty() {
            prompt.push_str(&format!("\nSummary:\n{}\n", summary.trim()));
        }
        if !comments.is_empty() {
            prompt.push_str("\nInline comments:\n");
            for c in comments {
                match c.line {
                    Some(l) => prompt.push_str(&format!("- `{}:{l}`: {}\n", c.file, c.body.trim())),
                    None => prompt.push_str(&format!("- `{}`: {}\n", c.file, c.body.trim())),
                }
            }
        }
        prompt.push_str(
            "\nAddress every review comment cleanly in this worktree and re-verify tests pass.",
        );

        let linked_task_id = task_id.or_else(|| {
            self.store
                .get_kanban_task_by_session(session_id)
                .ok()
                .flatten()
                .map(|t| t.id)
        });
        if let Some(tid) = linked_task_id {
            let _ = self.add_kanban_comment(tid, "reviewer", &prompt);
            let _ = self.update_kanban_task(
                tid,
                &UpdateKanbanPatch {
                    status: Some(KanbanStatus::Running),
                    ..UpdateKanbanPatch::default()
                },
            );
        }
        self.dispatch_internal_turn(session_id, prompt).await
    }

    /// Commits, pushes, and opens a GitHub PR via `gh pr create` for a worktree session.
    pub async fn open_worktree_pr(
        &self,
        session_id: Uuid,
        task_id: Option<Uuid>,
        title: Option<&str>,
        body: Option<&str>,
    ) -> Result<(String, String), ManagerError> {
        let session = self.store.get_session(session_id)?;
        let bot = self.store.get_bot(session.bot_id)?;
        let Some(wt_path) = session.worktree_path.as_deref() else {
            return Err(ManagerError::Worktree(
                "session does not have an attached Git worktree".to_owned(),
            ));
        };
        let repo_dir = PathBuf::from(&bot.workspace_path);
        let wt_dir = PathBuf::from(wt_path);
        let effective_title = title
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&session.title);
        let (pr_url, output) =
            crate::worktree::create_worktree_pr(&repo_dir, &wt_dir, Some(effective_title), body)
                .await
                .map_err(ManagerError::Worktree)?;

        let linked_tid = task_id.or_else(|| {
            self.store
                .get_kanban_task_by_session(session_id)
                .ok()
                .flatten()
                .map(|t| t.id)
        });
        if let Some(tid) = linked_tid
            && let Ok(updated) = self.store.set_kanban_pr_url(tid, &pr_url)
        {
            let _ = self.store.add_kanban_comment(
                tid,
                "daemon",
                &format!("Opened GitHub PR: {pr_url}"),
            );
            let _ = self.tx.send(DaemonBroadcast::KanbanTaskUpdated(updated));
        }
        self.record_audit(
            Some(bot.id),
            Some(session_id),
            "worktree_pr",
            &format!("opened PR {pr_url} for `{}`", session.title),
        );
        Ok((pr_url, output))
    }

    /// Launches an Architect Epic planning thread that decomposes a spec into a Kanban DAG
    /// with dependencies (`parent_ids`), isolated worktrees, shell quality gates, and optional
    /// cross-engine reviewer assignment.
    pub async fn plan_epic(
        self: &Arc<Self>,
        bot_id: Uuid,
        coder_bot_id: Option<Uuid>,
        reviewer_bot_id: Option<Uuid>,
        board: Option<&str>,
        spec: &str,
    ) -> Result<(Session, String), ManagerError> {
        let clean_spec = spec.trim();
        if clean_spec.is_empty() {
            return Err(ManagerError::Db(DbError::InvalidInput(
                "epic specification cannot be empty".to_owned(),
            )));
        }
        let architect = self.store.get_bot(bot_id)?;
        let board_name = board
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_KANBAN_BOARD)
            .to_owned();
        let coder_name = coder_bot_id
            .and_then(|id| self.store.get_bot(id).ok())
            .map(|b| b.name)
            .unwrap_or_else(|| architect.name.clone());
        let reviewer_name = reviewer_bot_id
            .and_then(|id| self.store.get_bot(id).ok())
            .map(|b| b.name);

        let short_title: String = clean_spec
            .lines()
            .next()
            .unwrap_or("Epic Plan")
            .chars()
            .take(48)
            .collect();
        let session = self.create_thread(bot_id, &format!("epic: {short_title}"))?;

        let reviewer_clause = match reviewer_name {
            Some(ref r) => format!(
                "Set `reviewer_bot_name: \"{r}\"` on every task so `{r}` automatically reviews each worktree diff after tests pass."
            ),
            None => "Leave `reviewer_bot_name` unset unless a separate reviewer bot is needed."
                .to_owned(),
        };

        let prompt = format!(
            "[Epic → Kanban DAG Planning]\n\
             Board: `{board_name}`\n\
             Default Coder Bot: `{coder_name}`\n\
             {reviewer_clause}\n\n\
             Specification:\n{clean_spec}\n\n\
             Instructions:\n\
             1. Inspect the repository structure first so your tasks map cleanly to real files and modules.\n\
             2. Decompose the epic into 2–7 focused, concrete, independently testable Kanban tasks.\n\
             3. Create the whole DAG in ONE `kanban_create_batch` MCP call (`board: \"{board_name}\"`): give every task a short `key` and list the keys it builds on in `depends_on`, so independent tasks run in parallel worktrees while dependent tasks start on their parents' branches.\n\
             4. Set `worktree: true`, `goal_mode: true`, `bot_name: \"{coder_name}\"` and a concrete `quality_gate_cmd` (e.g. `cargo test`, `pnpm build`, etc.) on every task.\n\
             5. The tasks wait as a plan until the operator approves it; nothing starts while you are still planning. Summarize the DAG clearly when done."
        );

        self.begin_kanban_plan(&board_name, session.id)?;
        self.dispatch_internal_turn(session.id, prompt).await?;
        self.record_audit(
            Some(bot_id),
            Some(session.id),
            "epic_planned",
            &format!(
                "started epic planning on `{}` for board `{board_name}`",
                architect.name
            ),
        );
        Ok((session, board_name))
    }

    /// Blocks the running Kanban task bound to `session_id` without consuming retries
    /// (used when retrying cannot help, e.g. refused quality gates).
    pub(crate) fn on_kanban_task_blocked(&self, session_id: Uuid, reason: &str) {
        let Ok(Some(task)) = self.store.get_kanban_task_by_session(session_id) else {
            return;
        };
        if task.status != KanbanStatus::Running {
            return;
        }
        let _ = self
            .store
            .add_kanban_comment(task.id, "daemon", &format!("Blocked: {reason}"));
        let _ = self.set_kanban_runtime_state(
            task.id,
            KanbanStatus::Blocked,
            task.session_id,
            task.worktree_path.as_deref(),
            &task.artifacts,
            task.retries,
            Some(reason),
        );
    }

    fn on_kanban_task_failed(&self, session_id: Uuid, reason: &str) {
        let Ok(Some(task)) = self.store.get_kanban_task_by_session(session_id) else {
            return;
        };
        if task.status != KanbanStatus::Running {
            return;
        }
        let next_retries = task.retries.saturating_add(1);
        let next_status = if next_retries >= task.max_retries {
            KanbanStatus::Blocked
        } else {
            KanbanStatus::Ready
        };
        let _ = self.store.add_kanban_comment(
            task.id,
            "daemon",
            &format!(
                "Execution failed (attempt {next_retries}/{}): {reason}",
                task.max_retries
            ),
        );
        let _ = self.set_kanban_runtime_state(
            task.id,
            next_status,
            task.session_id,
            task.worktree_path.as_deref(),
            &task.artifacts,
            next_retries,
            Some(reason),
        );
    }

    // =========================================================================
    // Power-User Session Commands (`/btw`, `/bg`, `/handoff`, `/save`) & `@`-Ref
    // =========================================================================

    /// Answers a read-only side question using an isolated ephemeral engine turn
    /// without mutating, queuing, or interrupting the active session.
    pub async fn ask_btw(&self, session_id: Uuid, question: &str) -> Result<String, ManagerError> {
        let clean_q = question.trim();
        if clean_q.is_empty() {
            return Err(ManagerError::Db(DbError::InvalidInput(
                "question cannot be empty".to_owned(),
            )));
        }
        let session = self.store.get_session(session_id)?;
        let bot = self.store.get_bot(session.bot_id)?;
        let events = self.store.replay_events(session_id, 0)?;
        let prompt =
            crate::session_ops::build_btw_prompt(&bot.name, &session.title, &events, clean_q);

        let workspace_path = session
            .worktree_path
            .as_deref()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(&bot.workspace_path));

        let bot_sandbox =
            self.store
                .get_bot_sandbox(bot.id)
                .unwrap_or(hespa_proto::BotSandboxConfig {
                    bot_id: bot.id,
                    mode: hespa_proto::SandboxMode::Off,
                    image: None,
                    network_none: false,
                });
        let default_image = self.default_sandbox_image().await;
        let sandbox_image = bot_sandbox.image.or(default_image);

        let config = LaunchConfig {
            acp: bot.acp.clone(),
            extra_env: Vec::new(),
            engine: bot.engine,
            engine_session_id: Uuid::new_v4(),
            resume: false,
            fork_from_session_id: None,
            workspace_path,
            model: bot.model.clone(),
            effort: bot.effort,
            auth_mode: bot.auth_mode.clone(),
            permissions: hespa_proto::PermissionMode::Plan,
            mcp_config_path: None,
            append_system_prompt: Some(
                "Answer this read-only side question concisely without editing files.".to_owned(),
            ),
            sandbox: bot_sandbox.mode,
            sandbox_image,
            sandbox_network_none: bot_sandbox.network_none,
            session_name: None,
            state_dir: None,
            extra_mcp_servers: Default::default(),
        };

        let (handle, mut rx) = self.engine_factory.spawn(config).await?;
        if let Err(err) = handle.send_user_message(Uuid::new_v4(), &prompt).await {
            let _ = handle.stop().await;
            return Err(ManagerError::Engine(err));
        }

        let collected = timeout(BTW_TURN_TIMEOUT, async {
            let mut texts: Vec<String> = Vec::new();
            let mut result_text: Option<String> = None;
            while let Some(ev) = rx.recv().await {
                match ev {
                    EventPayload::AssistantText { text, .. } => {
                        if !text.trim().is_empty() {
                            texts.push(text.trim().to_owned());
                        }
                    }
                    EventPayload::TurnComplete {
                        result_text: rt,
                        is_error,
                        ..
                    } => {
                        result_text = rt;
                        if is_error && texts.is_empty() {
                            return Err(result_text
                                .unwrap_or_else(|| "ephemeral /btw turn failed".to_owned()));
                        }
                        break;
                    }
                    EventPayload::Error { message } => {
                        return Err(message);
                    }
                    _ => {}
                }
            }
            if !texts.is_empty() {
                Ok(texts.join("\n\n"))
            } else {
                Ok(result_text.unwrap_or_else(|| "(no response)".to_owned()))
            }
        })
        .await;

        let _ = handle.stop().await;

        match collected {
            Ok(Ok(answer)) => Ok(answer),
            Ok(Err(err_msg)) => Err(ManagerError::Goal(err_msg)),
            Err(_) => Err(ManagerError::Goal(format!(
                "/btw timed out after {}s",
                BTW_TURN_TIMEOUT.as_secs()
            ))),
        }
    }

    pub async fn run_background(
        self: &Arc<Self>,
        bot_id: Uuid,
        prompt: String,
        title: Option<String>,
    ) -> Result<Session, ManagerError> {
        let clean_prompt = prompt.trim();
        if clean_prompt.is_empty() {
            return Err(ManagerError::Db(DbError::InvalidInput(
                "background prompt cannot be empty".to_owned(),
            )));
        }
        let thread_title = title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                let first = clean_prompt.lines().next().unwrap_or("background").trim();
                let mut s: String = first.chars().take(48).collect();
                if first.chars().count() > 48 {
                    s.push('…');
                }
                format!("bg: {s}")
            });
        let thread = self.create_thread(bot_id, &thread_title)?;
        let ws = self.session_workspace_path(thread.id)?;
        let pb_root = self.playbooks_root().await;
        let expanded = crate::context_refs::expand_context_refs_with_playbooks(
            clean_prompt,
            &ws,
            Some(&pb_root),
        )
        .await;
        self.send_message(thread.id, Uuid::new_v4(), expanded, InboxMode::Queue)
            .await?;
        Ok(thread)
    }

    pub async fn handoff_session(
        &self,
        session_id: Uuid,
        target: HandoffTarget,
        chat_id: Option<&str>,
    ) -> Result<String, ManagerError> {
        let session = self.store.get_session(session_id)?;
        let bot = self.store.get_bot(session.bot_id)?;
        let events = self.store.replay_events(session_id, 0)?;
        let recap = crate::session_ops::build_handoff_recap(&bot, &session, &events);

        let (explicit_tg, explicit_dc, explicit_sl) = self.channel_configs.read().await.clone();
        let (tg, dc, sl) =
            if explicit_tg.is_some() || explicit_dc.is_some() || explicit_sl.is_some() {
                (explicit_tg, explicit_dc, explicit_sl)
            } else {
                let cfg = match self.config_path() {
                    Some(path) => crate::session_ops::load_hespa_config(path)
                        .map_err(|e| ManagerError::Handoff(format!("cannot read config: {e}")))?,
                    None => hespa_proto::HespaConfig::default(),
                };
                (cfg.telegram, cfg.discord, cfg.slack)
            };

        let (detail, chat_id) = crate::session_ops::deliver_handoff(
            &self.http_client,
            target,
            chat_id,
            &recap,
            tg.as_ref(),
            dc.as_ref(),
            sl.as_ref(),
        )
        .await
        .map_err(ManagerError::Handoff)?;

        // The chat now continues this session (bridges re-route it and send replies there).
        let channel = match target {
            HandoffTarget::Telegram => hespa_proto::ChannelKind::Telegram,
            HandoffTarget::Discord => hespa_proto::ChannelKind::Discord,
            HandoffTarget::Slack => hespa_proto::ChannelKind::Slack,
        };
        let _ = self.tx.send(DaemonBroadcast::ChatRetargeted {
            channel,
            chat_id,
            bot_id: bot.id,
            session_id,
        });
        self.record_audit(
            Some(bot.id),
            Some(session_id),
            "handoff",
            &format!(
                "handed off session `{}` to {}",
                session.title,
                target.as_str()
            ),
        );
        Ok(detail)
    }

    /// Every identity link group.
    pub fn list_identity_links(&self) -> Result<Vec<hespa_proto::IdentityGroup>, ManagerError> {
        Ok(self.store.list_identity_groups()?)
    }

    /// Links identities into one group and broadcasts the new link list.
    pub fn link_identities(
        &self,
        identities: &[hespa_proto::IdentityRef],
    ) -> Result<hespa_proto::IdentityGroup, ManagerError> {
        let group = self.store.link_identities(identities)?;
        let names: Vec<String> = group.identities.iter().map(ToString::to_string).collect();
        self.record_audit(None, None, "identity_linked", &names.join(" "));
        let _ = self.tx.send(DaemonBroadcast::IdentityLinks(
            self.store.list_identity_groups()?,
        ));
        Ok(group)
    }

    /// Unlinks one identity and broadcasts the new link list.
    pub fn unlink_identity(
        &self,
        identity: &hespa_proto::IdentityRef,
    ) -> Result<bool, ManagerError> {
        let removed = self.store.unlink_identity(identity)?;
        if removed {
            self.record_audit(None, None, "identity_unlinked", &identity.to_string());
        }
        let _ = self.tx.send(DaemonBroadcast::IdentityLinks(
            self.store.list_identity_groups()?,
        ));
        Ok(removed)
    }

    pub fn export_session(
        &self,
        session_id: Uuid,
        format: ExportFormat,
        redact_secrets: bool,
    ) -> Result<(String, String, usize), ManagerError> {
        let session = self.store.get_session(session_id)?;
        let bot = self.store.get_bot(session.bot_id)?;
        let events = self.store.replay_events(session_id, 0)?;
        Ok(crate::session_ops::export_session_transcript(
            &bot,
            &session,
            &events,
            format,
            redact_secrets,
        ))
    }

    pub async fn complete_context_ref(
        &self,
        session_id: Uuid,
        prefix: &str,
    ) -> Result<Vec<ContextRefSuggestion>, ManagerError> {
        let ws = self.session_workspace_path(session_id)?;
        let pb_root = self.playbooks_root().await;
        Ok(crate::context_refs::complete_context_ref_with_playbooks(
            &ws,
            prefix,
            Some(&pb_root),
        ))
    }

    // =========================================================================
    // Deliverable Registry
    // =========================================================================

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
    }

    // -----------------------------------------------------------------------
    // Native Multi-Media AI Playbooks
    // -----------------------------------------------------------------------

    /// Configures `[playbooks]` settings from `config.toml` at daemon startup.
    pub async fn set_playbooks_config(&self, cfg: hespa_proto::PlaybookConfig) {
        *self.playbooks_config.write().await = cfg;
    }

    /// Resolves the active Playbooks root directory (`HESPA_PLAYBOOKS_DIR` -> `config.playbooks.dir` -> `<data_dir>/playbooks`).
    pub async fn playbooks_root(&self) -> PathBuf {
        let cfg = self.playbooks_config.read().await.clone();
        crate::playbooks::resolve_playbooks_root(self.store.data_dir(), &cfg)
    }

    /// Lists all Playbooks along with auto-detected media & LLM capabilities.
    pub async fn list_playbooks(
        &self,
    ) -> Result<
        (
            Vec<hespa_proto::PlaybookSummary>,
            hespa_proto::PlaybookCapabilities,
        ),
        String,
    > {
        let cfg = self.playbooks_config.read().await.clone();
        let root = crate::playbooks::resolve_playbooks_root(self.store.data_dir(), &cfg);
        let caps = crate::playbooks::detect_capabilities(&root, &cfg);
        let list = crate::playbooks::list_playbooks(&root)?;
        Ok((list, caps))
    }

    /// Creates a new Playbook directory with starter `PLAYBOOK.md`, `queue.txt`, and FTS5 index.
    #[allow(clippy::type_complexity)]
    pub async fn init_playbook(
        &self,
        name: &str,
    ) -> Result<
        (
            hespa_proto::PlaybookSummary,
            String,
            Vec<hespa_proto::PlaybookGuideSummary>,
            Vec<hespa_proto::PlaybookObservationSummary>,
            Vec<String>,
        ),
        String,
    > {
        let root = self.playbooks_root().await;
        let (slug, _) = crate::playbooks::ensure_playbook_dirs(&root, name)?;
        let _ = crate::playbooks::rebuild_index_and_fts(&root, &slug);
        crate::playbooks::get_playbook_detail(&root, &slug)
    }

    /// Returns full structured detail for a single Playbook.
    #[allow(clippy::type_complexity)]
    pub async fn get_playbook(
        &self,
        name: &str,
    ) -> Result<
        (
            hespa_proto::PlaybookSummary,
            String,
            Vec<hespa_proto::PlaybookGuideSummary>,
            Vec<hespa_proto::PlaybookObservationSummary>,
            Vec<String>,
        ),
        String,
    > {
        let root = self.playbooks_root().await;
        crate::playbooks::get_playbook_detail(&root, name)
    }

    /// Safely reads a document inside a Playbook.
    pub async fn read_playbook_doc(
        &self,
        playbook: &str,
        rel_path: &str,
    ) -> Result<String, String> {
        let root = self.playbooks_root().await;
        crate::playbooks::read_playbook_doc(&root, playbook, rel_path)
    }

    /// Runs chapter-level FTS5 BM25 search inside a Playbook.
    pub async fn search_playbook(
        &self,
        playbook: &str,
        query: &str,
        limit: u32,
        context: bool,
    ) -> Result<Vec<hespa_proto::PlaybookSearchHit>, String> {
        let root = self.playbooks_root().await;
        crate::playbooks::search_playbook(&root, playbook, query, limit as usize, context)
    }

    /// Appends unique targets to a Playbook's `queue.txt` and returns updated Playbook detail.
    #[allow(clippy::type_complexity)]
    pub async fn add_playbook_queue(
        &self,
        playbook: &str,
        targets: &[String],
    ) -> Result<
        (
            hespa_proto::PlaybookSummary,
            String,
            Vec<hespa_proto::PlaybookGuideSummary>,
            Vec<hespa_proto::PlaybookObservationSummary>,
            Vec<String>,
        ),
        String,
    > {
        let root = self.playbooks_root().await;
        let _ = crate::playbooks::add_queue_items(&root, playbook, targets)?;
        crate::playbooks::get_playbook_detail(&root, playbook)
    }

    /// Contributes a structured craft observation directly (self-learning from coding sessions / MCP).
    #[allow(clippy::too_many_arguments)]
    pub async fn contribute_playbook(
        &self,
        playbook: &str,
        title: &str,
        creator: &str,
        body: &str,
        tags: &[String],
        stack: &[String],
        skill_level: Option<&str>,
    ) -> Result<String, String> {
        let root = self.playbooks_root().await;
        crate::playbooks::contribute_observation(
            &root,
            playbook,
            title,
            creator,
            body,
            tags,
            stack,
            skill_level,
        )
    }

    async fn resolve_playbook_backend(
        &self,
        bot_id: Option<Uuid>,
    ) -> Result<
        (
            crate::playbooks::llm::PlaybookBackend,
            hespa_proto::PlaybookConfig,
        ),
        String,
    > {
        let cfg = self.playbooks_config.read().await.clone();

        if let Some(bid) = bot_id {
            let bot = self.store.get_bot(bid).map_err(|e| e.to_string())?;
            return Ok((
                crate::playbooks::llm::PlaybookBackend::HespaBot {
                    bot,
                    engine_factory: Arc::clone(&self.engine_factory),
                },
                cfg,
            ));
        }

        if let Some(ref llm_cfg) = cfg.llm
            && !llm_cfg.base_url.trim().is_empty()
            && !llm_cfg.model.trim().is_empty()
        {
            return Ok((
                crate::playbooks::llm::PlaybookBackend::OpenAiCompatible {
                    config: llm_cfg.clone(),
                    http_client: self.http_client.clone(),
                },
                cfg,
            ));
        }

        let bots = self.store.list_bots().map_err(|e| e.to_string())?;
        let chosen = cfg
            .default_bot
            .as_deref()
            .and_then(|name| {
                bots.iter()
                    .find(|b| b.name.eq_ignore_ascii_case(name.trim()))
                    .cloned()
            })
            .or_else(|| bots.into_iter().next())
            .ok_or_else(|| {
                "no playbook LLM configured (`[playbooks.llm]`) and no Hespa bots available — create a bot or configure `[playbooks.llm]` in config.toml"
                    .to_owned()
            })?;

        Ok((
            crate::playbooks::llm::PlaybookBackend::HespaBot {
                bot: chosen,
                engine_factory: Arc::clone(&self.engine_factory),
            },
            cfg,
        ))
    }

    fn playbook_progress_cb(&self) -> crate::playbooks::ProgressCallback {
        let tx = self.tx.clone();
        Arc::new(move |progress| {
            let _ = tx.send(DaemonBroadcast::PlaybookIngestProgress(progress));
        })
    }

    /// Ingests any supported source into a Playbook, streaming progress over `DaemonBroadcast`.
    #[allow(clippy::too_many_arguments)]
    pub async fn ingest_playbook_source(
        &self,
        playbook: &str,
        target: &str,
        bot_id: Option<Uuid>,
        lang: Option<String>,
        vision: Option<bool>,
        text_only: bool,
        max_frames: Option<u32>,
    ) -> Result<String, String> {
        let (backend, cfg) = self.resolve_playbook_backend(bot_id).await?;
        let root = crate::playbooks::resolve_playbooks_root(self.store.data_dir(), &cfg);
        let opts = crate::playbooks::IngestOptions {
            lang: lang
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| cfg.default_lang.clone()),
            vision_enabled: vision.unwrap_or_else(|| backend.supports_vision()),
            text_only,
            max_frames_per_chapter: max_frames
                .or_else(|| cfg.llm.as_ref().map(|l| l.max_frames_per_chapter))
                .unwrap_or(hespa_proto::DEFAULT_PLAYBOOK_MAX_FRAMES),
            max_frame_width: cfg
                .llm
                .as_ref()
                .map_or(hespa_proto::DEFAULT_PLAYBOOK_FRAME_WIDTH, |l| {
                    l.max_frame_width
                }),
        };
        let cb = self.playbook_progress_cb();
        let path = crate::playbooks::ingest_source(
            &root,
            playbook,
            target,
            &backend,
            Some(&self.store),
            &self.http_client,
            &opts,
            Some(&cb),
        )
        .await?;
        Ok(path.to_string_lossy().into_owned())
    }

    /// Processes all pending entries in `<playbook>/queue.txt`.
    pub async fn run_playbook_queue(
        &self,
        playbook: &str,
        bot_id: Option<Uuid>,
        lang: Option<String>,
        synthesize_after: bool,
    ) -> Result<(usize, usize), String> {
        let (backend, cfg) = self.resolve_playbook_backend(bot_id).await?;
        let root = crate::playbooks::resolve_playbooks_root(self.store.data_dir(), &cfg);
        let opts = crate::playbooks::IngestOptions {
            lang: lang
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| cfg.default_lang.clone()),
            vision_enabled: backend.supports_vision(),
            text_only: false,
            max_frames_per_chapter: cfg
                .llm
                .as_ref()
                .map_or(hespa_proto::DEFAULT_PLAYBOOK_MAX_FRAMES, |l| {
                    l.max_frames_per_chapter
                }),
            max_frame_width: cfg
                .llm
                .as_ref()
                .map_or(hespa_proto::DEFAULT_PLAYBOOK_FRAME_WIDTH, |l| {
                    l.max_frame_width
                }),
        };
        let cb = self.playbook_progress_cb();
        crate::playbooks::run_queue(
            &root,
            playbook,
            &backend,
            Some(&self.store),
            &self.http_client,
            &opts,
            synthesize_after,
            Some(&cb),
        )
        .await
    }

    /// Synthesizes `PLAYBOOK.md` and emergent topic guides (or a single `--topic` guide).
    pub async fn synthesize_playbook(
        &self,
        playbook: &str,
        topic: Option<&str>,
        bot_id: Option<Uuid>,
        lang: Option<String>,
        min_guide_sources: Option<u32>,
    ) -> Result<Vec<PathBuf>, String> {
        let (backend, cfg) = self.resolve_playbook_backend(bot_id).await?;
        let root = crate::playbooks::resolve_playbooks_root(self.store.data_dir(), &cfg);
        let eff_lang = lang
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| cfg.default_lang.clone());
        let cb = self.playbook_progress_cb();
        crate::playbooks::synthesize_playbook(
            &root,
            playbook,
            topic,
            min_guide_sources.unwrap_or(2) as usize,
            &backend,
            &eff_lang,
            Some(&cb),
        )
        .await
    }

    /// Grounded Q&A strictly citing retrieved Playbook chapters.
    pub async fn consult_playbook(
        &self,
        playbook: &str,
        question: &str,
        bot_id: Option<Uuid>,
        lang: Option<String>,
        limit: Option<u32>,
    ) -> Result<(String, Vec<hespa_proto::PlaybookSearchHit>), String> {
        let (backend, cfg) = self.resolve_playbook_backend(bot_id).await?;
        let root = crate::playbooks::resolve_playbooks_root(self.store.data_dir(), &cfg);
        let eff_lang = lang
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| cfg.default_lang.clone());
        crate::playbooks::consult_playbook(
            &root,
            playbook,
            question,
            limit.unwrap_or(6) as usize,
            &backend,
            &eff_lang,
        )
        .await
    }

    // =========================================================================
    // v0.4.0 Upgrades: Sandbox, Host Auth, Pairing, Portable Skills, Scratchpad, CI Contracts
    // =========================================================================

    pub fn set_host_auth(
        &self,
        host_id: Uuid,
        auth_token_env: Option<&str>,
    ) -> Result<Option<String>, ManagerError> {
        let updated = self.store.set_host_auth(host_id, auth_token_env)?;
        let _ = self.tx.send(DaemonBroadcast::HostAuthUpdated {
            host_id,
            auth_token_env: updated.clone(),
        });
        Ok(updated)
    }

    pub async fn set_bot_sandbox(
        &self,
        bot_id: Uuid,
        mode: hespa_proto::SandboxMode,
        image: Option<&str>,
        network_none: bool,
    ) -> Result<Vec<hespa_proto::BotSandboxConfig>, ManagerError> {
        let _ = self
            .store
            .set_bot_sandbox(bot_id, mode, image, network_none)?;
        let sandboxes = self.store.list_bot_sandboxes()?;
        let _ = self
            .tx
            .send(DaemonBroadcast::BotSandboxes(sandboxes.clone()));
        self.stop_idle_bot_processes(bot_id).await?;
        self.record_audit(
            Some(bot_id),
            None,
            "bot_sandbox",
            &format!("set sandbox={} network_none={network_none}", mode.as_str()),
        );
        Ok(sandboxes)
    }

    pub fn list_bot_sandboxes(&self) -> Result<Vec<hespa_proto::BotSandboxConfig>, ManagerError> {
        Ok(self.store.list_bot_sandboxes()?)
    }

    pub fn create_pairing_code(
        &self,
        channel: hespa_proto::ChannelKind,
        external_id: &str,
        display_name: &str,
    ) -> Result<
        (
            hespa_proto::ChannelPairingCode,
            Vec<hespa_proto::ChannelPairingCode>,
        ),
        ManagerError,
    > {
        let now = Utc::now();
        let created = self
            .store
            .create_pairing_code(channel, external_id, display_name, now)?;
        let codes = self.store.list_pairing_codes(now)?;
        let _ = self.tx.send(DaemonBroadcast::PairingCodes(codes.clone()));
        self.record_audit(
            None,
            None,
            "pairing_created",
            &format!(
                "issued {} pairing code `{}` for `{}`",
                channel.as_str(),
                created.code,
                created.external_id
            ),
        );
        Ok((created, codes))
    }

    pub fn list_pairing_codes(&self) -> Result<Vec<hespa_proto::ChannelPairingCode>, ManagerError> {
        Ok(self.store.list_pairing_codes(Utc::now())?)
    }

    pub fn resolve_pairing_code(
        &self,
        code: &str,
        approved: bool,
    ) -> Result<hespa_proto::ChannelPairingCode, ManagerError> {
        let now = Utc::now();
        let entry = self.store.resolve_pairing_code(code, now)?;
        // The daemon owns the allowlist write so approvals from any client (TUI, Web, CLI,
        // channel commands) survive a restart. Rejections need no write: unpaired ids are
        // never allowlisted, and the expired/resolved code is already gone.
        let (persisted, persist_error) = if approved {
            self.persist_approved_pairing(entry.channel, &entry.external_id)
        } else {
            (false, None)
        };
        let _ = self.tx.send(DaemonBroadcast::PairingResolved {
            code: entry.code.clone(),
            approved,
            channel: entry.channel,
            external_id: entry.external_id.clone(),
            persisted,
            persist_error,
        });
        if let Ok(remaining) = self.store.list_pairing_codes(now) {
            let _ = self.tx.send(DaemonBroadcast::PairingCodes(remaining));
        }
        self.record_audit(
            None,
            None,
            if approved {
                "pairing_approved"
            } else {
                "pairing_rejected"
            },
            &format!(
                "{} {} pairing `{}` for `{}`",
                if approved { "approved" } else { "rejected" },
                entry.channel.as_str(),
                entry.code,
                entry.external_id
            ),
        );
        Ok(entry)
    }

    /// Saves an approved pairing into the `config.toml` allowlist (when the daemon knows its
    /// config path). Returns `(persisted, error)`.
    fn persist_approved_pairing(
        &self,
        channel: hespa_proto::ChannelKind,
        external_id: &str,
    ) -> (bool, Option<String>) {
        let Some(path) = self.config_path() else {
            return (false, None);
        };
        match crate::config_file::persist_pairing_allowlist(path, channel, external_id) {
            Ok(_) => (true, None),
            Err(err) => {
                warn!(
                    channel = channel.as_str(),
                    external_id,
                    error = %err,
                    "failed persisting approved pairing to config.toml"
                );
                self.record_audit(
                    None,
                    None,
                    "pairing_persist_failed",
                    &format!(
                        "could not save {} `{external_id}` to {}: {err}",
                        channel.as_str(),
                        path.display()
                    ),
                );
                (false, Some(err))
            }
        }
    }

    /// Files a channel bridge's undeliverable outbound message as an Inbox entry (and audit
    /// record) so the operator learns about it in TUI, Web and `hespa inbox`.
    #[allow(clippy::too_many_arguments)]
    pub fn report_outbound_dead_letter(
        &self,
        channel: hespa_proto::ChannelKind,
        target: &str,
        bot: Option<&str>,
        preview: &str,
        error: &str,
        attempts: u32,
        first_failed_at: DateTime<Utc>,
    ) -> Result<hespa_proto::PostfachItem, ManagerError> {
        let channel_label = channel.label();
        let target = crate::session_ops::truncate_chars(target.trim(), 80);
        let preview = crate::session_ops::truncate_chars(preview.trim(), 280);
        let error = crate::session_ops::truncate_chars(error.trim(), 300);
        let title = format!("Undelivered {channel_label} message");
        let summary = format!(
            "Gave up delivering to `{target}` after {attempts} attempts since {} UTC. \
             Last error: {error}\nMessage: {preview}",
            first_failed_at.format("%Y-%m-%d %H:%M")
        );
        self.record_audit(
            None,
            None,
            "channel_dead_letter",
            &format!("{channel_label} → `{target}`: {error}"),
        );

        let by_name = bot
            .map(str::trim)
            .filter(|b| !b.is_empty())
            .map(|b| self.store.get_bot_by_name(b))
            .transpose()?
            .flatten();
        let bot = match by_name {
            Some(bot) => bot,
            None => self.store.list_bots()?.into_iter().next().ok_or_else(|| {
                DbError::InvalidInput("no bot available to file the Inbox entry".to_owned())
            })?,
        };
        self.add_postfach_as(
            bot.id,
            None,
            &title,
            &summary,
            hespa_proto::NotifyKind::Failure,
        )
    }

    /// Computes live `LibraryItemMeta` (with up-to-date `eligible` & `missing_requirements`)
    /// for every item in the central Library.
    pub fn list_library_meta(&self) -> Result<Vec<hespa_proto::LibraryItemMeta>, ManagerError> {
        let items = self.store.list_library()?;
        let stored_map = self.store.list_library_item_meta_rows()?;
        let mut out = Vec::with_capacity(items.len());
        for item in &items {
            out.push(crate::library::resolve_live_meta(
                item,
                stored_map.get(&item.id),
            ));
        }
        Ok(out)
    }

    /// Installs a portable `agentskills.io` `SKILL.md` from a validated HTTPS URL or Git repository,
    /// persisting both `LibraryItem` and `LibraryItemMeta`.
    pub async fn install_library_skill(
        &self,
        source_url: &str,
        pinned_sha: Option<&str>,
    ) -> Result<(hespa_proto::LibraryItem, Vec<hespa_proto::LibraryItemMeta>), ManagerError> {
        let fetched = crate::library::fetch_remote_skill(source_url, pinned_sha)
            .await
            .map_err(|msg| ManagerError::Db(DbError::InvalidInput(msg)))?;

        let spec = hespa_proto::CreateLibraryItemSpec {
            kind: hespa_proto::LibraryItemKind::Skill,
            name: fetched.name,
            description: fetched.description,
            content: fetched.content,
        };
        let item = self.store.create_library_item(&spec)?;
        let mut meta = hespa_proto::LibraryItemMeta {
            item_id: item.id,
            source_url: Some(fetched.source_url),
            pinned_sha: fetched.resolved_sha.or_else(|| {
                pinned_sha
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
            }),
            requires_bins: fetched.frontmatter.requires_bins,
            requires_env: fetched.frontmatter.requires_env,
            requires_os: fetched.frontmatter.requires_os,
            pinned: false,
            archived: false,
            use_count: 0,
            last_used_at: None,
            eligible: true,
            missing_requirements: Vec::new(),
        };
        crate::library::evaluate_skill_eligibility(&mut meta);
        self.store.upsert_library_item_meta(&meta)?;

        let all_meta = self.list_library_meta()?;
        let _ = self.tx.send(DaemonBroadcast::LibraryMeta(all_meta.clone()));
        self.record_audit(
            None,
            None,
            "skill_install",
            &format!(
                "installed library skill `{}` from {}",
                item.name, source_url
            ),
        );
        Ok((item, all_meta))
    }

    /// Updates `pinned` / `archived` curation flags on a Library item and resyncs affected bots.
    pub fn curate_library_item(
        &self,
        item_id: Uuid,
        pinned: Option<bool>,
        archived: Option<bool>,
    ) -> Result<Vec<hespa_proto::LibraryItemMeta>, ManagerError> {
        let _ = self.store.curate_library_item(item_id, pinned, archived)?;
        let affected_bots = self.store.list_bots_with_library_item(item_id)?;
        for bot_id in affected_bots {
            if let Err(err) = self.sync_bot_workspace_library(bot_id) {
                warn!(%bot_id, error = %err, "failed resyncing bot library after curation");
            }
        }
        let all_meta = self.list_library_meta()?;
        let _ = self.tx.send(DaemonBroadcast::LibraryMeta(all_meta.clone()));
        Ok(all_meta)
    }

    /// Proposes an agent-authored skill as `archived = true` in Library + Inbox (`Postfach`)
    /// so a human operator reviews and unarchives it before any bot workspace activates it.
    pub fn propose_library_skill(
        &self,
        bot_id: Uuid,
        session_id: Option<Uuid>,
        name: &str,
        description: &str,
        content: &str,
    ) -> Result<(hespa_proto::LibraryItem, hespa_proto::PostfachItem), ManagerError> {
        let spec = hespa_proto::CreateLibraryItemSpec {
            kind: hespa_proto::LibraryItemKind::Skill,
            name: name.to_owned(),
            description: description.to_owned(),
            content: content.to_owned(),
        };
        let item = self.store.create_library_item(&spec)?;
        let mut meta = crate::library::default_meta_for_item(&item);
        meta.archived = true;
        self.store.upsert_library_item_meta(&meta)?;

        let bot_name = self
            .store
            .get_bot(bot_id)
            .map(|b| b.name)
            .unwrap_or_else(|_| bot_id.to_string());
        let summary = format!(
            "Bot `{bot_name}` proposed skill `{}` (id={}). Stored archived for safety — \
             review and unarchive in Library to activate.\n\n{}",
            item.name,
            item.id,
            if item.description.is_empty() {
                "(no description)"
            } else {
                item.description.as_str()
            }
        );
        let postfach = self.add_postfach(
            bot_id,
            session_id,
            &format!("Skill proposal: {}", item.name),
            &summary,
        )?;
        if let Ok(all_meta) = self.list_library_meta() {
            let _ = self.tx.send(DaemonBroadcast::LibraryMeta(all_meta));
        }
        self.record_audit(
            Some(bot_id),
            session_id,
            "skill_propose",
            &format!("bot `{bot_name}` proposed archived skill `{}`", item.name),
        );
        Ok((item, postfach))
    }

    /// Marks unused non-pinned skills older than 30 days as archived and resyncs affected bots.
    pub fn curate_stale_skills(&self) -> Result<Vec<Uuid>, ManagerError> {
        let archived = self.store.curate_stale_skills(Utc::now(), 30)?;
        for &item_id in &archived {
            if let Ok(bots) = self.store.list_bots_with_library_item(item_id) {
                for bot_id in bots {
                    let _ = self.sync_bot_workspace_library(bot_id);
                }
            }
        }
        if !archived.is_empty()
            && let Ok(all_meta) = self.list_library_meta()
        {
            let _ = self.tx.send(DaemonBroadcast::LibraryMeta(all_meta));
        }
        Ok(archived)
    }

    pub fn get_job_scratch(&self, job_id: Uuid) -> Result<String, ManagerError> {
        Ok(self.store.get_job_scratch(job_id)?)
    }

    pub fn update_job_scratch(&self, job_id: Uuid, scratch: &str) -> Result<String, ManagerError> {
        let saved = self.store.update_job_scratch(job_id, scratch)?;
        let _ = self.tx.send(DaemonBroadcast::JobScratch {
            job_id,
            scratch: saved.clone(),
        });
        Ok(saved)
    }

    pub fn set_kanban_contract(
        &self,
        task_id: Uuid,
        completion_contract: Option<&str>,
    ) -> Result<Vec<(Uuid, String)>, ManagerError> {
        let _ = self
            .store
            .set_kanban_contract(task_id, completion_contract)?;
        let contracts = self.store.list_kanban_contracts()?;
        let _ = self
            .tx
            .send(DaemonBroadcast::KanbanContracts(contracts.clone()));
        Ok(contracts)
    }

    pub fn get_kanban_contract(&self, task_id: Uuid) -> Result<Option<String>, ManagerError> {
        Ok(self.store.get_kanban_contract(task_id)?)
    }

    pub fn list_kanban_contracts(&self) -> Result<Vec<(Uuid, String)>, ManagerError> {
        Ok(self.store.list_kanban_contracts()?)
    }

    /// Enforces a Kanban task's optional GitHub CI `completion_contract` before allowing
    /// transition to `KanbanStatus::Done`. Returns `Ok(())` immediately if no contract is set.
    pub async fn verify_kanban_done_contract(&self, task_id: Uuid) -> Result<(), String> {
        let contract = self
            .store
            .get_kanban_contract(task_id)
            .map_err(|e| e.to_string())?;
        let Some(owner_repo) = contract else {
            return Ok(());
        };
        let task = self
            .store
            .get_kanban_task(task_id)
            .map_err(|e| e.to_string())?;
        crate::kanban::verify_kanban_completion_contract(&task, &owner_repo).await
    }
}
