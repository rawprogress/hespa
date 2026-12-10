use super::*;

impl SessionManager {
    pub async fn worktree_action(
        &self,
        session_id: Uuid,
        action: WorktreeActionKind,
    ) -> Result<String, ManagerError> {
        let session = self.store.get_session(session_id)?;
        let bot = self.store.get_bot(session.bot_id)?;
        let Some(wt_path) = session.worktree_path.as_deref() else {
            return Err(ManagerError::Worktree(
                "session does not have an attached Git worktree".to_owned(),
            ));
        };

        let repo_dir = Path::new(&bot.workspace_path);
        let wt_dir = Path::new(wt_path);

        match action {
            WorktreeActionKind::Diff => {
                crate::worktree::full_diff_against_base(Some(repo_dir), wt_dir)
                    .await
                    .map_err(ManagerError::Worktree)
            }
            WorktreeActionKind::Merge => {
                self.stop_session_process(session_id).await;
                let output = crate::worktree::merge_worktree(repo_dir, wt_dir)
                    .await
                    .map_err(ManagerError::Worktree)?;
                self.release_worktree_resources(wt_path);
                let updated = self.store.clear_session_worktree(session_id)?;
                let _ = self.tx.send(DaemonBroadcast::SessionUpdated(updated));
                self.record_audit(
                    Some(bot.id),
                    Some(session_id),
                    "worktree_merge",
                    &format!("merged worktree `{}` ({})", session.title, wt_path),
                );
                Ok(output)
            }
            WorktreeActionKind::RebaseMerge => {
                self.stop_session_process(session_id).await;
                let output = crate::worktree::rebase_and_merge_worktree(repo_dir, wt_dir)
                    .await
                    .map_err(ManagerError::Worktree)?;
                self.release_worktree_resources(wt_path);
                let updated = self.store.clear_session_worktree(session_id)?;
                let _ = self.tx.send(DaemonBroadcast::SessionUpdated(updated));
                self.record_audit(
                    Some(bot.id),
                    Some(session_id),
                    "worktree_rebase_merge",
                    &format!(
                        "rebased & merged worktree `{}` ({})",
                        session.title, wt_path
                    ),
                );
                Ok(output)
            }
            WorktreeActionKind::CreatePr => {
                let (pr_url, output) = crate::worktree::create_worktree_pr(
                    repo_dir,
                    wt_dir,
                    Some(&session.title),
                    None,
                )
                .await
                .map_err(ManagerError::Worktree)?;
                if let Ok(Some(task)) = self.store.get_kanban_task_by_session(session_id)
                    && let Ok(updated_task) = self.store.set_kanban_pr_url(task.id, &pr_url)
                {
                    let _ = self
                        .tx
                        .send(DaemonBroadcast::KanbanTaskUpdated(Box::new(updated_task)));
                }
                self.record_audit(
                    Some(bot.id),
                    Some(session_id),
                    "worktree_pr",
                    &format!("opened PR {pr_url} for worktree `{}`", session.title),
                );
                Ok(output)
            }
            WorktreeActionKind::Discard => {
                self.stop_session_process(session_id).await;
                let output = crate::worktree::discard_worktree(repo_dir, wt_dir)
                    .await
                    .map_err(ManagerError::Worktree)?;
                self.release_worktree_resources(wt_path);
                let updated = self.store.clear_session_worktree(session_id)?;
                let _ = self.tx.send(DaemonBroadcast::SessionUpdated(updated));
                self.record_audit(
                    Some(bot.id),
                    Some(session_id),
                    "worktree_discard",
                    &format!("discarded worktree `{}` ({})", session.title, wt_path),
                );
                Ok(output)
            }
        }
    }

    pub fn list_checkpoints(&self, session_id: Uuid) -> Result<Vec<Checkpoint>, ManagerError> {
        Ok(self.store.list_checkpoints(session_id)?)
    }

    pub async fn rewind_checkpoint(
        &self,
        session_id: Uuid,
        checkpoint_id: Uuid,
    ) -> Result<String, ManagerError> {
        let session = self.store.get_session(session_id)?;
        let bot = self.store.get_bot(session.bot_id)?;
        let cp = self.store.get_checkpoint(checkpoint_id)?;
        if cp.session_id != session_id {
            return Err(ManagerError::Worktree(format!(
                "checkpoint `{checkpoint_id}` does not belong to session `{session_id}`"
            )));
        }

        let workspace = session
            .worktree_path
            .as_deref()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(&bot.workspace_path));

        let msg =
            crate::worktree::restore_checkpoint(&workspace, &cp.git_head, cp.stash_ref.as_deref())
                .await
                .map_err(ManagerError::Worktree)?;

        self.record_audit(
            Some(bot.id),
            Some(session_id),
            "rewind",
            &format!(
                "rewound session `{}` to checkpoint {} ({})",
                session.title, cp.id, cp.label
            ),
        );
        let _ = self.record_system_notice(session_id, bot.id, msg.clone());
        Ok(msg)
    }

    // =========================================================================
    // Live Tailscale Multi-Host Federation & Quota Analytics
    // =========================================================================
}
