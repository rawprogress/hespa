use super::*;

impl AppState {
    /// Total unread Postfach digests + pending `USER.md` proposals + pending DM pairing codes.
    pub fn unread_inbox_count(&self) -> usize {
        let unread_digests = self.postfach.iter().filter(|p| !p.read).count();
        let pending_proposals = self
            .proposals
            .iter()
            .filter(|p| p.status == ProposalStatus::Pending)
            .count();
        unread_digests + pending_proposals + self.pairing_codes.len()
    }

    /// Flattened navigable list for the Inbox overlay:
    /// pending DM pairing codes first, then pending proposals, then unread digests, then read digests.
    pub fn inbox_entries(&self) -> Vec<InboxEntry> {
        let mut entries = Vec::new();
        for code in &self.pairing_codes {
            entries.push(InboxEntry::Pairing(code.code.clone()));
        }
        for p in &self.proposals {
            if p.status == ProposalStatus::Pending {
                entries.push(InboxEntry::Proposal(p.id));
            }
        }
        for item in &self.postfach {
            if !item.read {
                entries.push(InboxEntry::Digest(item.id));
            }
        }
        for item in &self.postfach {
            if item.read {
                entries.push(InboxEntry::Digest(item.id));
            }
        }
        entries
    }

    /// Returns the container sandbox configuration for the currently active bot, if any.
    pub fn active_bot_sandbox(&self) -> Option<&BotSandboxConfig> {
        let bot = self.active_bot()?;
        self.bot_sandboxes.get(&bot.id)
    }

    /// Jobs scoped to the active bot (or all jobs if no bot is selected).
    pub fn active_bot_jobs(&self) -> Vec<&Job> {
        if let Some(bot) = self.active_bot() {
            self.jobs.iter().filter(|j| j.bot_id == bot.id).collect()
        } else {
            self.jobs.iter().collect()
        }
    }

    /// Returns the flattened list of navigable rows in the sidebar.
    pub fn sidebar_entries(&self) -> Vec<SidebarEntry> {
        let mut entries = Vec::new();
        for (idx, bot) in self.bots.iter().enumerate() {
            entries.push(SidebarEntry::BotHeader {
                bot_id: bot.id,
                bot_idx: idx,
            });
            if idx == self.selected_bot_idx
                && let Some(sessions) = self.sessions_by_bot.get(&bot.id)
            {
                let mut regular_active: Vec<&Session> = Vec::new();
                let mut kanban_active: Vec<&Session> = Vec::new();
                let mut archived: Vec<&Session> = Vec::new();

                for sess in sessions {
                    if sess.kind == hespa_proto::SessionKind::Main {
                        regular_active.push(sess);
                    } else if sess.archived {
                        archived.push(sess);
                    } else if is_kanban_session_title(&sess.title) {
                        kanban_active.push(sess);
                    } else {
                        regular_active.push(sess);
                    }
                }

                regular_active.sort_by(|a, b| compare_sessions(a, b));
                kanban_active.sort_by(|a, b| compare_sessions(a, b));
                archived.sort_by(|a, b| compare_sessions(a, b));

                for sess in regular_active {
                    entries.push(SidebarEntry::SessionRow {
                        bot_id: bot.id,
                        session_id: sess.id,
                        in_kanban_group: false,
                    });
                }

                if !kanban_active.is_empty() {
                    let unread: u32 = kanban_active.iter().map(|s| s.unread_count).sum();
                    let running = kanban_active
                        .iter()
                        .filter(|s| {
                            matches!(
                                s.status,
                                hespa_proto::SessionStatus::Running
                                    | hespa_proto::SessionStatus::WaitingPermission
                            )
                        })
                        .count();
                    let expanded = self.expanded_kanban_groups.contains(&bot.id);
                    entries.push(SidebarEntry::KanbanGroup {
                        bot_id: bot.id,
                        count: kanban_active.len(),
                        unread,
                        running,
                        expanded,
                    });
                    if expanded {
                        for sess in kanban_active {
                            entries.push(SidebarEntry::SessionRow {
                                bot_id: bot.id,
                                session_id: sess.id,
                                in_kanban_group: true,
                            });
                        }
                    }
                }

                if !archived.is_empty() {
                    let expanded = self.expanded_archive_groups.contains(&bot.id);
                    entries.push(SidebarEntry::ArchiveGroup {
                        bot_id: bot.id,
                        count: archived.len(),
                        expanded,
                    });
                    if expanded {
                        for sess in archived {
                            entries.push(SidebarEntry::SessionRow {
                                bot_id: bot.id,
                                session_id: sess.id,
                                in_kanban_group: is_kanban_session_title(&sess.title),
                            });
                        }
                    }
                }
            }
        }
        entries
    }

    /// Ensures the collapsible sidebar group containing `session_id` (if Kanban or Archive)
    /// is expanded so the user can see the active thread in the tree.
    pub fn reveal_session_in_sidebar(&mut self, bot_id: Uuid, session_id: Uuid) {
        let Some(sess) = self
            .sessions_by_bot
            .get(&bot_id)
            .and_then(|list| list.iter().find(|s| s.id == session_id))
        else {
            return;
        };
        if sess.kind == hespa_proto::SessionKind::Main {
            return;
        }
        if sess.archived {
            self.expanded_archive_groups.insert(bot_id);
        } else if is_kanban_session_title(&sess.title) {
            self.expanded_kanban_groups.insert(bot_id);
        }
    }
}
