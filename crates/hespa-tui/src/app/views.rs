use super::*;

impl AppState {
    /// Which top-bar Quick-Nav tab is currently active.
    pub fn active_top_nav_tab(&self) -> Option<TopNavTab> {
        match &self.modal {
            Modal::None => Some(TopNavTab::Chat),
            Modal::Kanban { .. } => Some(TopNavTab::Kanban),
            Modal::Playbooks { .. } => Some(TopNavTab::Playbooks),
            Modal::Memory { .. } => Some(TopNavTab::Memory),
            Modal::Rooms { .. } => Some(TopNavTab::Rooms),
            Modal::Jobs { .. } | Modal::CreateJob { .. } => Some(TopNavTab::Jobs),
            Modal::Postfach { .. } => Some(TopNavTab::Inbox),
            Modal::NeedsYou { .. } => Some(TopNavTab::NeedsYou),
            Modal::Mission { .. } => Some(TopNavTab::Mission),
            Modal::Audit { .. } => Some(TopNavTab::Audit),
            Modal::Hooks { .. } => Some(TopNavTab::Hooks),
            Modal::Hosts { .. } => Some(TopNavTab::Hosts),
            Modal::Evolution { .. } => Some(TopNavTab::Evolution),
            _ => None,
        }
    }

    /// Flattened navigable rows for the `EvolutionTab::Archive` tab (campaigns with nested variants).
    pub fn evolution_archive_rows(&self) -> Vec<EvolutionArchiveRow> {
        let mut rows = Vec::new();
        for camp in &self.evolution_campaigns {
            rows.push(EvolutionArchiveRow::Campaign(camp.id));
            for var in self
                .evolution_variants
                .iter()
                .filter(|v| v.campaign_id == camp.id)
            {
                rows.push(EvolutionArchiveRow::Variant {
                    campaign_id: camp.id,
                    variant_id: var.id,
                });
            }
        }
        rows
    }

    /// Recomputes `evolution_summary` from local `evolution_*` vectors (used in demo mode & incremental updates).
    pub fn recompute_evolution_summary(&mut self) {
        self.evolution_summary = EvolutionSummary {
            open_episodes: self
                .evolution_episodes
                .iter()
                .filter(|e| !e.consumed)
                .count() as u32,
            pending_candidates: self
                .evolution_candidates
                .iter()
                .filter(|c| {
                    matches!(
                        c.status,
                        EvolutionCandidateStatus::Candidate | EvolutionCandidateStatus::Verified
                    )
                })
                .count() as u32,
            active_skills: self
                .evolution_candidates
                .iter()
                .filter(|c| c.status == EvolutionCandidateStatus::Active)
                .count() as u32,
            retired_skills: self
                .evolution_candidates
                .iter()
                .filter(|c| c.status == EvolutionCandidateStatus::Retired)
                .count() as u32,
            campaigns_count: self.evolution_campaigns.len() as u32,
            passed_variants: self
                .evolution_variants
                .iter()
                .filter(|v| {
                    matches!(
                        v.status,
                        EvolutionVariantStatus::Passed | EvolutionVariantStatus::Promoted
                    )
                })
                .count() as u32,
            frontier_variants: self
                .evolution_variants
                .iter()
                .filter(|v| {
                    v.pareto_frontier
                        && matches!(
                            v.status,
                            EvolutionVariantStatus::Passed | EvolutionVariantStatus::Promoted
                        )
                })
                .count() as u32,
        };
    }

    /// Active or paused [`SessionGoal`] attached to the currently viewed session.
    pub fn active_goal(&self) -> Option<&SessionGoal> {
        let sid = self.active_session_id()?;
        self.goals_by_session.get(&sid)
    }

    /// Active or paused [`SessionLoop`] attached to the currently viewed session.
    pub fn active_loop(&self) -> Option<&SessionLoop> {
        let sid = self.active_session_id()?;
        self.loops_by_session.get(&sid)
    }

    /// Open Kanban task count (live task list if loaded, else `HelloAck.kanban_open_count`).
    pub fn effective_kanban_open_count(&self) -> usize {
        if !self.kanban_tasks.is_empty() {
            self.kanban_tasks
                .iter()
                .filter(|t| t.status.is_open())
                .count()
        } else {
            self.kanban_open_count
        }
    }

    /// Distinct sorted board names present in `kanban_tasks`.
    pub fn distinct_kanban_boards(&self) -> Vec<String> {
        let mut boards: Vec<String> = self.kanban_tasks.iter().map(|t| t.board.clone()).collect();
        boards.sort();
        boards.dedup();
        boards
    }

    /// Target board name for creating new Kanban tasks / Epics (active filter or default `kanban_board`).
    pub fn active_kanban_target_board(&self) -> String {
        self.kanban_board_filter
            .clone()
            .unwrap_or_else(|| self.kanban_board.clone())
    }

    /// Cycles `kanban_board_filter`: `None` (all boards) → each sorted distinct board → `None`.
    pub fn cycle_kanban_board_filter(&mut self) {
        let boards = self.distinct_kanban_boards();
        if boards.is_empty() {
            self.kanban_board_filter = None;
            return;
        }
        self.kanban_board_filter = match &self.kanban_board_filter {
            None => Some(boards[0].clone()),
            Some(cur) => match boards.iter().position(|b| b == cur) {
                Some(idx) if idx + 1 < boards.len() => Some(boards[idx + 1].clone()),
                _ => None,
            },
        };
    }

    /// Returns Kanban tasks filtered by active board filter & optional status in canonical workflow order.
    pub fn visible_kanban_tasks(&self, status_filter: Option<KanbanStatus>) -> Vec<&KanbanTask> {
        let mut out: Vec<&KanbanTask> = Vec::new();
        let columns: &[KanbanStatus] = match status_filter {
            Some(s) => match s {
                KanbanStatus::Planned => &[KanbanStatus::Planned],
                KanbanStatus::Todo => &[KanbanStatus::Todo],
                KanbanStatus::Ready => &[KanbanStatus::Ready],
                KanbanStatus::Running => &[KanbanStatus::Running],
                KanbanStatus::Review => &[KanbanStatus::Review],
                KanbanStatus::AwaitingCi => &[KanbanStatus::AwaitingCi],
                KanbanStatus::Blocked => &[KanbanStatus::Blocked],
                KanbanStatus::Done => &[KanbanStatus::Done],
                KanbanStatus::Archived => &[KanbanStatus::Archived],
            },
            None => &[
                KanbanStatus::Running,
                KanbanStatus::Ready,
                KanbanStatus::Todo,
                KanbanStatus::Planned,
                KanbanStatus::Review,
                KanbanStatus::AwaitingCi,
                KanbanStatus::Blocked,
                KanbanStatus::Done,
            ],
        };
        for &col in columns {
            for task in &self.kanban_tasks {
                if task.status == col
                    && self
                        .kanban_board_filter
                        .as_deref()
                        .is_none_or(|b| task.board == b)
                {
                    out.push(task);
                }
            }
        }
        out
    }
}

impl AppState {
    /// Whether a specific tool card is currently expanded.
    pub fn is_tool_expanded(&self, tool_use_id: &str) -> bool {
        self.expand_tools ^ self.expanded_tools.contains(tool_use_id)
    }

    /// Toggles expansion for an individual tool card and returns its new expanded state.
    pub fn toggle_tool_card(&mut self, tool_use_id: &str) -> bool {
        if !self.expanded_tools.remove(tool_use_id) {
            self.expanded_tools.insert(tool_use_id.to_owned());
        }
        self.chat_toggle_rev = self.chat_toggle_rev.wrapping_add(1);
        self.is_tool_expanded(tool_use_id)
    }

    /// Whether a specific `Thought (X.Xs)` block is currently expanded.
    pub fn is_thought_expanded(&self, seq: i64) -> bool {
        (self.expand_thinking || self.expand_tools) ^ self.expanded_thoughts.contains(&seq)
    }

    /// Toggles expansion for an individual thought block and returns its new expanded state.
    pub fn toggle_thought_block(&mut self, seq: i64) -> bool {
        if !self.expanded_thoughts.remove(&seq) {
            self.expanded_thoughts.insert(seq);
        }
        self.chat_toggle_rev = self.chat_toggle_rev.wrapping_add(1);
        self.is_thought_expanded(seq)
    }

    /// Toggles global tool expansion (`Ctrl+O`) and clears per-card overrides.
    pub fn toggle_all_tools(&mut self) {
        self.expand_tools = !self.expand_tools;
        self.expanded_tools.clear();
        self.expanded_thoughts.clear();
        self.chat_toggle_rev = self.chat_toggle_rev.wrapping_add(1);
        self.status_banner = Some(if self.expand_tools {
            "Tool details expanded".to_owned()
        } else {
            "Tool details collapsed".to_owned()
        });
    }

    /// Toggles global thinking expansion (`Ctrl+E`) and clears per-block overrides.
    pub fn toggle_all_thinking(&mut self) {
        self.expand_thinking = !self.expand_thinking;
        self.expanded_thoughts.clear();
        self.chat_toggle_rev = self.chat_toggle_rev.wrapping_add(1);
        self.status_banner = Some(if self.expand_thinking {
            "Thinking expanded".to_owned()
        } else {
            "Thinking collapsed".to_owned()
        });
    }
}

impl AppState {
    /// Returns live `RemoteHostState` entries merged with any configured `HostNode`s
    /// not yet present in `remote_hosts`.
    pub fn effective_remote_hosts(&self) -> Vec<RemoteHostState> {
        let mut merged = self.remote_hosts.clone();
        for node in &self.hosts {
            if !merged.iter().any(|r| r.host.id == node.id) {
                merged.push(RemoteHostState {
                    host: node.clone(),
                    connected: false,
                    bots: Vec::new(),
                    error: None,
                });
            }
        }
        merged
    }

    /// Filters `shared/KNOWLEDGE/` docs by name or content substring.
    pub fn filtered_knowledge_docs(&self, query: &str) -> Vec<&KnowledgeDoc> {
        let needle = query.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return self.knowledge_docs.iter().collect();
        }
        self.knowledge_docs
            .iter()
            .filter(|doc| {
                doc.name.to_ascii_lowercase().contains(&needle)
                    || doc.content.to_ascii_lowercase().contains(&needle)
            })
            .collect()
    }

    /// Queues any local file or image attachment for the next outgoing message.
    /// Handles surrounding quotes, POSIX backslash escapes, `file://` URLs, and `~/` expansion.
    pub fn attach_path(&mut self, raw_path: &str) -> Result<String, &'static str> {
        let Some(path) = expand_single_path(raw_path) else {
            return Err("Usage: /attach <path>");
        };
        let att = attachment_from_disk_path(&path);
        let filename = att.filename().to_owned();
        self.pending_attachments.push(att);
        Ok(filename)
    }

    /// Alias kept for callers/tests that attach a local image or file path.
    pub fn attach_image_path(&mut self, raw_path: &str) -> Result<String, &'static str> {
        self.attach_path(raw_path)
    }

    /// Appends one or more attachments to `pending_attachments` and returns a crisp toast message.
    pub fn queue_attachments(&mut self, attachments: Vec<Attachment>) -> String {
        let count = attachments.len();
        let single_name = attachments.first().map(|a| a.filename().to_owned());
        self.pending_attachments.extend(attachments);
        match (count, single_name) {
            (0, _) => "No files attached".to_owned(),
            (1, Some(name)) => format!("Attached {name}"),
            (n, _) => format!("Attached {n} files"),
        }
    }

    /// Returns the latest `AssistantText` in the currently active session (for `Ctrl+Y` / `/copy`).
    pub fn latest_assistant_text(&self) -> Option<&str> {
        let sid = self.active_session_id()?;
        if let Some(events) = self.events_by_session.get(&sid)
            && let Some(text) = events.iter().rev().find_map(|ev| match &ev.payload {
                EventPayload::AssistantText { text, .. } => Some(text.as_str()),
                _ => None,
            })
        {
            return Some(text);
        }
        self.stream_buffer
            .get(&sid)
            .map(String::as_str)
            .filter(|s| !s.is_empty())
    }

    /// Extracts the last fenced code block from the latest assistant reply (for `/copy code`).
    pub fn latest_assistant_code_block(&self) -> Option<String> {
        let text = self.latest_assistant_text()?;
        extract_last_code_block(text)
    }

    /// Flattened navigable rows for `Modal::Hosts` Browse view.
    pub fn host_browse_rows(&self) -> Vec<HostBrowseRow> {
        let peers = self.effective_remote_hosts();
        let mut rows = Vec::new();
        for (peer_idx, peer) in peers.iter().enumerate() {
            rows.push(HostBrowseRow::Peer(peer_idx));
            for bot_idx in 0..peer.bots.len() {
                rows.push(HostBrowseRow::RemoteBot { peer_idx, bot_idx });
            }
        }
        rows
    }

    /// Returns checkpoints recorded for the active session.
    pub fn active_session_checkpoints(&self) -> &[Checkpoint] {
        self.active_session_id()
            .and_then(|sid| self.checkpoints_by_session.get(&sid))
            .map_or(&[], Vec::as_slice)
    }

    /// Whether a library item is assigned to `bot_id`.
    pub fn is_library_item_assigned(&self, bot_id: Uuid, item_id: Uuid) -> bool {
        self.bot_library
            .get(&bot_id)
            .is_some_and(|ids| ids.contains(&item_id))
    }
}

impl AppState {
    pub fn scroll_up(&mut self, lines: u16) {
        let max_scroll = self.last_max_scroll.get();
        if max_scroll == 0 {
            self.scroll_offset = 0;
        } else {
            self.scroll_offset = self.scroll_offset.saturating_add(lines).min(max_scroll);
        }
        // Scrolling at the top of a paged transcript loads the next older page.
        if self.scroll_offset >= max_scroll {
            self.want_older_history();
        }
    }

    pub fn scroll_down(&mut self, lines: u16) {
        self.scroll_offset = self.scroll_offset.saturating_sub(lines);
        // Scrolling at the bottom of a window around an older message loads newer events.
        if self.scroll_offset == 0 {
            self.want_newer_history();
        }
    }
}
