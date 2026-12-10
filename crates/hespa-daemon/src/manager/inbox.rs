use super::*;

impl SessionManager {
    pub fn list_postfach(&self, unread_only: bool) -> Result<Vec<PostfachItem>, ManagerError> {
        Ok(self.store.list_postfach(unread_only)?)
    }

    pub fn add_postfach(
        &self,
        bot_id: Uuid,
        session_id: Option<Uuid>,
        title: &str,
        summary: &str,
    ) -> Result<PostfachItem, ManagerError> {
        self.add_postfach_as(
            bot_id,
            session_id,
            title,
            summary,
            hespa_proto::NotifyKind::Inbox,
        )
    }

    /// Like [`Self::add_postfach`], notifying with `kind` (e.g. failures).
    pub(crate) fn add_postfach_as(
        &self,
        bot_id: Uuid,
        session_id: Option<Uuid>,
        title: &str,
        summary: &str,
        kind: hespa_proto::NotifyKind,
    ) -> Result<PostfachItem, ManagerError> {
        self.add_postfach_trusting(bot_id, session_id, title, summary, kind, false)
    }

    /// Like [`Self::add_postfach_as`]; `untrusted` marks the item (items of tainted
    /// sessions are marked either way).
    pub(crate) fn add_postfach_trusting(
        &self,
        bot_id: Uuid,
        session_id: Option<Uuid>,
        title: &str,
        summary: &str,
        kind: hespa_proto::NotifyKind,
        untrusted: bool,
    ) -> Result<PostfachItem, ManagerError> {
        let item = self
            .store
            .add_postfach_with_trust(bot_id, session_id, title, summary, untrusted)?;
        let priority = self.notifier.priority_hint(kind);
        let _ = self
            .tx
            .send(DaemonBroadcast::PostfachAdded(item.clone(), priority));
        let mut notification = Notification::new(kind, format!("Hespa Inbox: {title}"), summary);
        if let Some(sid) = session_id {
            notification = notification.session(sid);
        }
        self.notifier.send(notification);
        Ok(item)
    }

    /// Records an Inbox item without pushing it to channels or notifications (digest
    /// input, or output already delivered to explicit targets).
    pub(crate) fn record_postfach_quietly_trusting(
        &self,
        bot_id: Uuid,
        session_id: Option<Uuid>,
        title: &str,
        summary: &str,
        untrusted: bool,
    ) -> Result<PostfachItem, ManagerError> {
        let item = self
            .store
            .add_postfach_with_trust(bot_id, session_id, title, summary, untrusted)?;
        let _ = self
            .tx
            .send(DaemonBroadcast::PostfachRecorded(item.clone()));
        Ok(item)
    }

    pub fn mark_postfach_read(&self, item_id: Uuid) -> Result<PostfachItem, ManagerError> {
        Ok(self.store.mark_postfach_read(item_id)?)
    }

    pub fn list_proposals(&self) -> Result<Vec<UserCoreProposal>, ManagerError> {
        Ok(self.store.list_proposals()?)
    }

    pub fn create_proposal(
        &self,
        bot_id: Uuid,
        session_id: Option<Uuid>,
        proposed_text: &str,
        reason: &str,
    ) -> Result<UserCoreProposal, ManagerError> {
        let proposal = self
            .store
            .create_proposal(bot_id, session_id, proposed_text, reason)?;
        let _ = self
            .tx
            .send(DaemonBroadcast::ProposalUpdated(proposal.clone()));
        Ok(proposal)
    }

    pub fn resolve_proposal(
        &self,
        proposal_id: Uuid,
        approve: bool,
    ) -> Result<UserCoreProposal, ManagerError> {
        let proposal = self.store.resolve_proposal(proposal_id, approve)?;
        let _ = self
            .tx
            .send(DaemonBroadcast::ProposalUpdated(proposal.clone()));
        Ok(proposal)
    }
}
