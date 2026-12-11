use super::*;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use hespa_proto::{Attachment, EventPayload, GoalStatus, InboxMode, MessageOrigin, Session};
use serde_json::Value;
use tracing::warn;
use uuid::Uuid;

use crate::db::DbError;
use crate::manager::{DaemonBroadcast, ManagerError, SessionManager};

impl SessionManager {
    /// Durable message submission without attachments.
    pub async fn send_message(
        self: &Arc<Self>,
        session_id: Uuid,
        delivery_id: Uuid,
        text: String,
        mode: InboxMode,
    ) -> Result<(), ManagerError> {
        self.send_message_with_attachments(session_id, delivery_id, text, mode, Vec::new(), None)
            .await
    }

    /// Durable message submission with optional multimodal attachments: saves to
    /// SQLite inbox first, records the user event, and dispatches or queues. `origin` is
    /// where the message came from (`None` for messages the daemon queues itself).
    pub async fn send_message_with_attachments(
        self: &Arc<Self>,
        session_id: Uuid,
        delivery_id: Uuid,
        text: String,
        mode: InboxMode,
        attachments: Vec<Attachment>,
        origin: Option<MessageOrigin>,
    ) -> Result<(), ManagerError> {
        let session = self.store.get_session(session_id)?;
        let inserted =
            self.store
                .enqueue_inbox(session_id, delivery_id, &text, mode, &attachments)?;
        let Some(item) = inserted else {
            // Idempotent duplicate — already accepted.
            return Ok(());
        };

        // If steer mode is requested and the session is already running, hand the
        // message to the warm process ONLY when its engine can join it to the running
        // turn (Claude Code stream-json stdin, Codex app-server `turn/steer`). Per-turn
        // subprocess engines (Codex `exec`, Gemini, Antigravity) queue steer messages
        // cleanly so mid-flight turns and `proc.running` state are never corrupted. The
        // decision is made before the user event is recorded, so the event tells clients
        // whether the message was steered or queued.
        let claim = if mode == InboxMode::Steer {
            self.claim_steer(session_id, &item).await?
        } else {
            SteerClaim::NotSteerable
        };

        let steered = matches!(claim, SteerClaim::Steer(_));
        if !steered && let Some(origin) = &origin {
            self.note_queued_origin(delivery_id, origin.clone());
        }
        if let Some(MessageOrigin::Channel { channel, chat }) = &origin
            && let Err(err) =
                self.store
                    .record_channel_chat(*channel, chat, session_id, session.bot_id)
        {
            tracing::warn!(%session_id, error = %err, "failed recording the session's chat");
        }
        let user_ev = self.store.append_event(
            session_id,
            session.bot_id,
            EventPayload::UserMessage {
                delivery_id,
                text: text.clone(),
                attachments: attachments.clone(),
                steered,
                origin,
            },
        )?;
        let _ = self.tx.send(DaemonBroadcast::Event(user_ev));

        match claim {
            SteerClaim::Steer(handle) => self.deliver_steer(session_id, &item, handle).await,
            SteerClaim::AlreadyClaimed => Ok(()),
            SteerClaim::NotSteerable => self.pump_inbox(session_id).await,
        }
    }

    /// Remembers where a queued message came from until its turn starts.
    fn note_queued_origin(&self, delivery_id: Uuid, origin: MessageOrigin) {
        if let Ok(mut map) = self.queued_origins.lock() {
            // Messages removed from the queue never start a turn: keep the map bounded.
            if map.len() >= 4096 {
                map.clear();
            }
            map.insert(delivery_id, origin);
        }
    }

    /// The origin of the queued message `delivery_id` (taken when its turn starts).
    pub(super) fn take_queued_origin(&self, delivery_id: Uuid) -> Option<MessageOrigin> {
        self.queued_origins
            .lock()
            .ok()
            .and_then(|mut map| map.remove(&delivery_id))
    }

    /// Steers `item` into the session's running turn. Returns `false` when no turn is
    /// running or the engine cannot join messages to a running turn (the caller queues
    /// it instead).
    #[cfg(test)]
    pub(super) async fn try_steer(
        self: &Arc<Self>,
        session_id: Uuid,
        item: &crate::db::InboxItem,
    ) -> Result<bool, ManagerError> {
        match self.claim_steer(session_id, item).await? {
            SteerClaim::Steer(handle) => {
                self.deliver_steer(session_id, item, handle).await?;
                Ok(true)
            }
            SteerClaim::AlreadyClaimed => Ok(true),
            SteerClaim::NotSteerable => Ok(false),
        }
    }

    /// Claims `item` for the session's running turn when its engine can join messages
    /// to a running turn.
    ///
    /// The exact inbox row is claimed while the warm-process lock is held, so it is
    /// delivered at most once: either by [`Self::deliver_steer`] or by the inbox pump as
    /// its own turn, never both. A steered row stays `running` and is finished together
    /// with the turn it joined (or failed if the engine process exits first).
    pub(super) async fn claim_steer(
        self: &Arc<Self>,
        session_id: Uuid,
        item: &crate::db::InboxItem,
    ) -> Result<SteerClaim, ManagerError> {
        let mut guard = self.warm.lock().await;
        match guard.get_mut(&session_id) {
            Some(proc) if proc.running && proc.handle.supports_mid_turn_steer() => {
                if !self.store.claim_inbox_item(item.id)? {
                    // Already claimed (and delivered) by the pump: nothing left to do.
                    return Ok(SteerClaim::AlreadyClaimed);
                }
                proc.last_activity = Instant::now();
                proc.steered_inbox_ids.push(item.id);
                Ok(SteerClaim::Steer(Arc::clone(&proc.handle)))
            }
            _ => Ok(SteerClaim::NotSteerable),
        }
    }

    /// Sends a claimed steer message to the running turn.
    pub(super) async fn deliver_steer(
        self: &Arc<Self>,
        session_id: Uuid,
        item: &crate::db::InboxItem,
        handle: Arc<dyn EngineHandle>,
    ) -> Result<(), ManagerError> {
        // A person steering into a running turn can answer its questions from now on.
        if self.is_attended_delivery(item).await {
            self.unattended_turns.lock().await.remove(&session_id);
        }
        if let Err(err) = handle
            .send_user_message_with_attachments(item.delivery_id, &item.text, &item.attachments)
            .await
        {
            if let Some(proc) = self.warm.lock().await.get_mut(&session_id) {
                proc.steered_inbox_ids.retain(|id| *id != item.id);
            }
            let _ = self.store.complete_inbox(item.id, false);
            return Err(ManagerError::Engine(err));
        }
        Ok(())
    }

    /// Sends an interrupt control request to an active session, with a 3-second
    /// force-stop watchdog fallback and stale-DB recovery when no warm process exists.
    pub async fn interrupt(self: &Arc<Self>, session_id: Uuid) -> Result<(), ManagerError> {
        let warm_target = {
            let guard = self.warm.lock().await;
            guard
                .get(&session_id)
                .map(|p| (Arc::clone(&p.handle), p.active_inbox_id, p.running))
        };

        if let Some((handle, active_inbox_id, was_running)) = warm_target {
            let _ = handle.interrupt().await;

            if was_running {
                let mgr = Arc::clone(self);
                let handle_ref = Arc::clone(&handle);
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_secs(3)).await;
                    let still_wedged = {
                        let guard = mgr.warm.lock().await;
                        guard.get(&session_id).is_some_and(|p| {
                            Arc::ptr_eq(&p.handle, &handle_ref)
                                && p.running
                                && p.active_inbox_id == active_inbox_id
                        })
                    };
                    if !still_wedged {
                        return;
                    }

                    warn!(
                        %session_id,
                        "engine did not respond to interrupt within 3s; force-stopping wedged process"
                    );
                    mgr.stop_session_process(session_id).await;
                    mgr.cancel_pending_prompts(session_id, "Turn interrupted")
                        .await;
                    if let Some(inbox_id) = active_inbox_id {
                        let _ = mgr.store.complete_inbox(inbox_id, false);
                    }
                    let _ = mgr.store.fail_running_inbox_for_session(session_id);
                    if let Ok(session) = mgr.store.get_session(session_id)
                        && let Ok(ev) = mgr.store.append_event(
                            session_id,
                            session.bot_id,
                            EventPayload::SystemNotice {
                                message: "Turn force-interrupted after unresponsive engine."
                                    .to_owned(),
                            },
                        )
                    {
                        let _ = mgr.tx.send(DaemonBroadcast::Event(ev));
                    }
                    if let Ok(updated) = mgr
                        .store
                        .update_session_status(session_id, SessionStatus::Idle)
                    {
                        let _ = mgr.tx.send(DaemonBroadcast::SessionUpdated(updated));
                    }
                    let _ = mgr.pump_tx.send(session_id);
                });
            }
            return Ok(());
        }

        // No warm process exists for this session: clear any phantom 'running' /
        // 'waiting_permission' DB state and stranded 'running' inbox rows.
        let session = self.store.get_session(session_id)?;
        let failed_rows = self.store.fail_running_inbox_for_session(session_id)?;
        if failed_rows > 0
            || matches!(
                session.status,
                SessionStatus::Running | SessionStatus::WaitingPermission
            )
        {
            self.cancel_pending_prompts(session_id, "Turn interrupted")
                .await;
            let updated = self
                .store
                .update_session_status(session_id, SessionStatus::Idle)?;
            let _ = self.tx.send(DaemonBroadcast::SessionUpdated(updated));
            if let Ok(ev) = self.store.append_event(
                session_id,
                session.bot_id,
                EventPayload::SystemNotice {
                    message: "Cleared stale running state.".to_owned(),
                },
            ) {
                let _ = self.tx.send(DaemonBroadcast::Event(ev));
            }
            let _ = self.pump_tx.send(session_id);
        }
        Ok(())
    }

    /// Answers a pending `can_use_tool` permission prompt from Claude Code.
    pub async fn respond_permission(
        &self,
        session_id: Uuid,
        request_id: &str,
        behavior: PermissionBehavior,
    ) -> Result<(), ManagerError> {
        self.resolve_permission(session_id, request_id, behavior, None)
            .await
    }

    /// Resolves a pending prompt; `updated_input` replaces the tool input on allow
    /// (answers merged into an `AskUserQuestion` input).
    pub(super) async fn resolve_permission(
        &self,
        session_id: Uuid,
        request_id: &str,
        behavior: PermissionBehavior,
        updated_input: Option<Value>,
    ) -> Result<(), ManagerError> {
        let pending = {
            let mut guard = self.pending_perms.lock().await;
            guard
                .get_mut(&session_id)
                .and_then(|map| map.remove(request_id))
        };
        let Some(perm) = pending else {
            return Err(ManagerError::PermissionNotFound(request_id.to_owned()));
        };

        let session = self.store.get_session(session_id)?;
        self.record_audit(
            Some(session.bot_id),
            Some(session_id),
            "permission",
            &format!(
                "permission decision for `{}`: {:?}",
                perm.tool_name, behavior
            ),
        );
        let decision_ev = self.store.append_event(
            session_id,
            session.bot_id,
            EventPayload::PermissionDecision {
                request_id: request_id.to_owned(),
                behavior: behavior.clone(),
            },
        )?;
        let _ = self.tx.send(DaemonBroadcast::Event(decision_ev));

        let handle = {
            let guard = self.warm.lock().await;
            guard.get(&session_id).map(|p| Arc::clone(&p.handle))
        };
        if let Some(h) = handle {
            h.respond_permission(request_id, behavior, updated_input.unwrap_or(perm.input))
                .await?;
            let updated = self
                .store
                .update_session_status(session_id, SessionStatus::Running)?;
            let _ = self.tx.send(DaemonBroadcast::SessionUpdated(updated));
        }
        Ok(())
    }

    /// Answers a pending `AskUserQuestion` prompt: validates `answers` (question text ->
    /// answer) against the asked questions and allows the tool with the answers merged
    /// into its input, the format Claude Code reads back.
    pub async fn answer_question(
        &self,
        session_id: Uuid,
        request_id: &str,
        answers: std::collections::BTreeMap<String, String>,
    ) -> Result<(), ManagerError> {
        let input = {
            let guard = self.pending_perms.lock().await;
            let perm = guard
                .get(&session_id)
                .and_then(|map| map.get(request_id))
                .ok_or_else(|| ManagerError::PermissionNotFound(request_id.to_owned()))?;
            if PromptKind::of(&perm.tool_name, &perm.input) != PromptKind::Question {
                return Err(ManagerError::InvalidAnswer(format!(
                    "`{}` is not a question prompt",
                    perm.tool_name
                )));
            }
            let questions = prompts::parse_questions(&perm.input);
            let answers: std::collections::BTreeMap<String, String> = answers
                .into_iter()
                .map(|(q, a)| (q, a.trim().to_owned()))
                .collect();
            prompts::validate_answers(&questions, &answers).map_err(ManagerError::InvalidAnswer)?;
            prompts::input_with_answers(&perm.input, &answers)
        };
        self.resolve_permission(
            session_id,
            request_id,
            PermissionBehavior::AllowOnce,
            Some(input),
        )
        .await
    }

    /// Whether inbox row `item` was sent by a connected client: the in-memory mark covers
    /// rows claimed before the durable flag is written, the durable flag rows queued
    /// before a daemon restart.
    pub(super) async fn is_attended_delivery(&self, item: &crate::db::InboxItem) -> bool {
        let in_memory = self
            .attended_deliveries
            .lock()
            .await
            .remove(&item.delivery_id);
        in_memory || self.store.is_inbox_attended(item.id).unwrap_or(false)
    }

    /// Records whether the turn starting from inbox row `item` has a person who can answer.
    pub(super) async fn mark_turn_attendance(&self, session_id: Uuid, item: &crate::db::InboxItem) {
        let attended = self.is_attended_delivery(item).await;
        let mut unattended = self.unattended_turns.lock().await;
        if attended {
            unattended.remove(&session_id);
        } else {
            unattended.insert(session_id);
        }
    }

    /// Human-readable origin of the unattended turn running in `session_id`.
    pub(super) async fn unattended_origin(&self, session_id: Uuid) -> &'static str {
        if self.active_job_runs.lock().await.contains_key(&session_id) {
            "a scheduled job"
        } else if self
            .active_room_turns
            .lock()
            .await
            .contains_key(&session_id)
        {
            "a War-Room turn"
        } else if self.active_loop_turns.lock().await.contains(&session_id) {
            "a session loop"
        } else {
            "an automated run"
        }
    }

    /// In a turn nobody attends, answers an `AskUserQuestion` prompt right away with a
    /// deny the model can act on, and leaves a visible notice in the session history, so
    /// autonomous runs never hang on a question. Returns `true` when it answered.
    pub(super) async fn auto_answer_unattended_question(
        &self,
        session_id: Uuid,
        bot_id: Uuid,
        request_id: &str,
        input: &Value,
    ) -> bool {
        if !self.unattended_turns.lock().await.contains(&session_id) {
            return false;
        }
        let origin = self.unattended_origin(session_id).await;
        let deny = PermissionBehavior::Reject {
            reason: Some(UNATTENDED_QUESTION_REPLY.to_owned()),
        };
        let first = prompts::parse_questions(input)
            .into_iter()
            .next()
            .map(|q| q.question)
            .unwrap_or_default();
        self.record_audit(
            Some(bot_id),
            Some(session_id),
            "permission",
            &format!("question auto-answered in {origin} (no user attached): {first}"),
        );
        let _ = self.record_event_quiet(
            session_id,
            bot_id,
            EventPayload::PermissionDecision {
                request_id: request_id.to_owned(),
                behavior: deny.clone(),
            },
        );
        let _ = self.record_event_quiet(
            session_id,
            bot_id,
            EventPayload::SystemNotice {
                message: format!(
                    "No user is attached to {origin}: the question \"{first}\" was answered automatically and the bot continues with its best judgment."
                ),
            },
        );
        let handle = {
            let guard = self.warm.lock().await;
            guard.get(&session_id).map(|p| Arc::clone(&p.handle))
        };
        if let Some(h) = handle {
            let _ = h.respond_permission(request_id, deny, input.clone()).await;
        }
        true
    }

    /// Withdraws every pending prompt of `session_id` (interrupt, turn end, process exit)
    /// and tells clients with a durable `PermissionCancelled` event per prompt.
    pub(super) async fn cancel_pending_prompts(&self, session_id: Uuid, reason: &str) {
        let removed = self.pending_perms.lock().await.remove(&session_id);
        let Some(removed) = removed.filter(|m| !m.is_empty()) else {
            return;
        };
        let Ok(session) = self.store.get_session(session_id) else {
            return;
        };
        for request_id in removed.into_keys() {
            let _ = self.record_event_quiet(
                session_id,
                session.bot_id,
                EventPayload::PermissionCancelled {
                    request_id,
                    reason: reason.to_owned(),
                },
            );
        }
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
        origin: Option<MessageOrigin>,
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
            .send_message_with_attachments(
                session_id,
                delivery_id,
                expanded,
                mode,
                attachments,
                origin,
            )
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
                    origin: None,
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
}
