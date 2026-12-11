use std::path::PathBuf;
use std::sync::Arc;

use hespa_proto::{
    DEFAULT_KANBAN_BOARD, DiffReviewComment, HookEvent, InboxMode, KanbanComment, KanbanStatus,
    KanbanTask, ReviewDraft, Session, WorktreeDiffFile,
};
use serde_json::json;
use tracing::warn;
use uuid::Uuid;

use crate::db::{CreateKanbanSpec, DbError, UpdateKanbanPatch};
use crate::manager::{DaemonBroadcast, ManagerError, SessionManager};

impl SessionManager {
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
            .send(DaemonBroadcast::KanbanTaskUpdated(Box::new(task.clone())));
        Ok(task)
    }

    pub fn update_kanban_task(
        &self,
        task_id: Uuid,
        patch: &UpdateKanbanPatch,
    ) -> Result<KanbanTask, ManagerError> {
        let prev = self.store.get_kanban_task(task_id)?;
        let updated = self.store.update_kanban_task(task_id, patch)?;
        let _ = self.tx.send(DaemonBroadcast::KanbanTaskUpdated(Box::new(
            updated.clone(),
        )));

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
        let _ = self.tx.send(DaemonBroadcast::KanbanTaskUpdated(Box::new(
            updated.clone(),
        )));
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
            let _ = self
                .tx
                .send(DaemonBroadcast::KanbanTaskUpdated(Box::new(task)));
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
                .send(DaemonBroadcast::KanbanTaskUpdated(Box::new(task.clone())));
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

    /// Operator move of a card (Web/TUI/CLI): a card taken out of `Running` stops its
    /// session, so the turn and goal do not keep working (and a re-dispatch does not run a
    /// second copy of the task next to it).
    pub async fn operator_update_kanban_task(
        self: &Arc<Self>,
        task_id: Uuid,
        patch: &UpdateKanbanPatch,
    ) -> Result<KanbanTask, ManagerError> {
        let prev = self.store.get_kanban_task(task_id)?;
        let updated = self.update_kanban_task(task_id, patch)?;
        if prev.status == KanbanStatus::Running && updated.status != KanbanStatus::Running {
            self.stop_kanban_session(&prev).await;
        }
        Ok(updated)
    }

    /// Operator delete of a card: a running card's session is stopped first.
    pub async fn operator_delete_kanban_task(
        self: &Arc<Self>,
        task_id: Uuid,
    ) -> Result<(), ManagerError> {
        let prev = self.store.get_kanban_task(task_id)?;
        self.delete_kanban_task(task_id)?;
        if prev.status == KanbanStatus::Running {
            self.stop_kanban_session(&prev).await;
        }
        Ok(())
    }

    /// Clears the goal of the task's session (no further goal turns) and interrupts a
    /// running turn. The session and its worktree stay, so a later dispatch continues there.
    pub(crate) async fn stop_kanban_session(self: &Arc<Self>, task: &KanbanTask) {
        let Some(session_id) = task.session_id else {
            return;
        };
        if matches!(self.store.get_session_goal(session_id), Ok(Some(_))) {
            let _ = self
                .goal_action(session_id, hespa_proto::GoalActionKind::Clear)
                .await;
        }
        if self.is_session_running(session_id).await
            && let Err(err) = self.interrupt(session_id).await
        {
            warn!(task_id = %task.id, %session_id, error = %err, "failed stopping the session of a moved Kanban task");
        }
    }

    pub fn promote_ready_kanban(
        &self,
        board: Option<&str>,
    ) -> Result<Vec<KanbanTask>, ManagerError> {
        let promoted = self.store.promote_ready_kanban_tasks(board)?;
        for task in &promoted {
            let _ = self
                .tx
                .send(DaemonBroadcast::KanbanTaskUpdated(Box::new(task.clone())));
        }
        Ok(promoted)
    }

    pub async fn dispatch_kanban(
        self: &Arc<Self>,
        board: Option<&str>,
    ) -> Result<Vec<KanbanTask>, ManagerError> {
        crate::kanban::dispatch_ready_tasks(self, board).await
    }

    pub(super) fn on_kanban_task_done(&self, task: &KanbanTask) {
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

    pub(super) async fn on_kanban_goal_achieved(self: &Arc<Self>, session_id: Uuid, summary: &str) {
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
        let task = if task.ship.resume_status.is_some() {
            self.save_ship(task.id, |s| s.resume_status = None)
                .unwrap_or(task)
        } else {
            task
        };
        let verdict = self.check_gate_integrity(&task, false).await;
        if verdict != crate::gate_integrity::IntegrityVerdict::Clear {
            // Flagged tasks wait in review (the caller dispatches the reviewer); failed
            // ones go back to the coder.
            let _ = self.apply_gate_integrity(&task, &verdict).await;
            return;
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
        self.dispatch_internal_turn(session_id, prompt).await?;
        // The review went out: its draft (comments, summary, seen marks) is done.
        if let Err(err) = self.save_review_draft(session_id, &ReviewDraft::default()) {
            warn!(%session_id, error = %err, "failed clearing the sent review draft");
        }
        Ok(())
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
            let _ = self
                .tx
                .send(DaemonBroadcast::KanbanTaskUpdated(Box::new(updated)));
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

    /// A turn of a task's session ended normally while the card is still `Running` and
    /// nothing else will move it (no goal, no queued message, not in the ship pipeline): the
    /// agent stopped without `kanban_complete`, `kanban_request_review` or `kanban_block`.
    /// Without this the card stayed *Running* forever with an idle session and never showed
    /// up in Needs You.
    pub(super) fn on_kanban_turn_ended_idle(&self, session_id: Uuid) {
        let Ok(Some(task)) = self.store.get_kanban_task_by_session(session_id) else {
            return;
        };
        if task.status != KanbanStatus::Running
            || task.ship.is_shipped()
            || task.ship.resolving
            || task.ship.resume_status.is_some()
        {
            return;
        }
        if matches!(self.store.get_session_goal(session_id), Ok(Some(_)))
            || self.store.has_pending_inbox(session_id).unwrap_or(true)
        {
            return;
        }
        let _ = self.store.add_kanban_comment(
            task.id,
            "daemon",
            &format!("Blocked: {}", crate::kanban::KANBAN_IDLE_TURN_REASON),
        );
        let _ = self.set_kanban_runtime_state(
            task.id,
            KanbanStatus::Blocked,
            task.session_id,
            task.worktree_path.as_deref(),
            &task.artifacts,
            task.retries,
            Some(crate::kanban::KANBAN_IDLE_TURN_REASON),
        );
    }

    /// A reviewer turn ended while its task is still in `Review` without a verdict: the
    /// card gets a note (`last_error`) so it shows up in Needs You for the operator instead
    /// of waiting silently for a verdict that never comes.
    pub(super) fn on_review_turn_ended(&self, session_id: Uuid, bot_id: Uuid) {
        let Ok(session) = self.store.get_session(session_id) else {
            return;
        };
        let Some(title) = session
            .title
            .strip_prefix(crate::kanban::REVIEW_THREAD_PREFIX)
        else {
            return;
        };
        let Ok(tasks) = self
            .store
            .list_kanban_tasks_with_status(&[KanbanStatus::Review], 500)
        else {
            return;
        };
        let Some(task) = tasks.into_iter().find(|t| {
            t.reviewer_bot_id == Some(bot_id)
                && t.title == title
                && t.worktree_path == session.worktree_path
                && t.last_error.is_none()
        }) else {
            return;
        };
        let _ = self.store.add_kanban_comment(
            task.id,
            "daemon",
            crate::kanban::KANBAN_NO_VERDICT_REASON,
        );
        let _ = self.set_kanban_runtime_state(
            task.id,
            KanbanStatus::Review,
            task.session_id,
            task.worktree_path.as_deref(),
            &task.artifacts,
            task.retries,
            Some(crate::kanban::KANBAN_NO_VERDICT_REASON),
        );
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

    pub(super) fn on_kanban_task_failed(&self, session_id: Uuid, reason: &str) {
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
}

impl SessionManager {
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
