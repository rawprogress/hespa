//! Incoming daemon `ServerFrame` / `SessionEvent` reducers and local search helpers.

use hespa_proto::{
    EpistemicState, EventPayload, JobRunOutcome, MemoryFact, PendingPermission, RecalledFact,
    SearchHit, ServerFrame, SessionEvent, SessionKind, WorktreeActionKind,
};
use uuid::Uuid;

use super::{AppState, BtwOverlay, Focus, KanbanModalMode, Modal};

impl AppState {
    /// Stores board ship settings and refreshes an open settings form for the same board.
    pub fn apply_kanban_board_settings(&mut self, settings: hespa_proto::KanbanBoardSettings) {
        if let Modal::Kanban { mode, .. } = &mut self.modal
            && let KanbanModalMode::BoardSettings { board, field, .. } = mode
            && *board == settings.board
        {
            let keep_field = *field;
            *mode = super::kanban_ship::board_settings_mode(&settings);
            if let KanbanModalMode::BoardSettings { field, .. } = mode {
                *field = keep_field;
            }
        } else {
            self.status_banner = Some(format!("Board `{}` ship settings updated", settings.board));
        }
        self.kanban_board_settings
            .insert(settings.board.clone(), settings);
    }

    /// Last persisted sequence number seen for `session_id` (used for lossless reconnect).
    pub fn last_seq_for_session(&self, session_id: Uuid) -> i64 {
        self.events_by_session
            .get(&session_id)
            .and_then(|v| v.iter().map(|e| e.seq).max())
            .unwrap_or(0)
    }

    /// Facts currently visible in `Modal::Memory`, honoring live recall query and history toggle.
    pub fn visible_memory_facts(&self, query: &str, include_invalidated: bool) -> Vec<&MemoryFact> {
        let trimmed = query.trim();
        if !trimmed.is_empty() {
            if !self.memory_recalled.is_empty() {
                return self.memory_recalled.iter().map(|r| &r.fact).collect();
            }
            let needle = trimmed.to_ascii_lowercase();
            return self
                .memory_facts
                .iter()
                .filter(|f| {
                    (include_invalidated || f.valid_until.is_none())
                        && (f.subject.to_ascii_lowercase().contains(&needle)
                            || f.predicate.to_ascii_lowercase().contains(&needle)
                            || f.object.to_ascii_lowercase().contains(&needle))
                })
                .collect();
        }
        self.memory_facts
            .iter()
            .filter(|f| include_invalidated || f.valid_until.is_none())
            .collect()
    }

    /// Local demo recall for `/memory` filter typing.
    pub fn run_demo_memory_recall(&mut self, query: &str) {
        let needle = query.trim().to_ascii_lowercase();
        self.memory_recalled.clear();
        if needle.is_empty() {
            return;
        }
        for fact in &self.memory_facts {
            if fact.valid_until.is_some() {
                continue;
            }
            let hay =
                format!("{} {} {}", fact.subject, fact.predicate, fact.object).to_ascii_lowercase();
            if hay.contains(&needle) {
                self.memory_recalled.push(RecalledFact {
                    fact: fact.clone(),
                    score: if fact.epistemic == EpistemicState::Confirmed {
                        1.0
                    } else {
                        0.7
                    },
                    activation: fact.base_salience,
                    hop_distance: 0,
                });
            }
        }
        self.memory_stats.total_recalls = self.memory_stats.total_recalls.saturating_add(1);
    }

    /// Recomputes `memory_stats` counts from `self.memory_facts`.
    pub fn recompute_memory_stats(&mut self) {
        let mut active = 0u64;
        let mut invalidated = 0u64;
        let mut confirmed = 0u64;
        let mut inferred = 0u64;
        for f in &self.memory_facts {
            if f.valid_until.is_some() {
                invalidated += 1;
            } else {
                active += 1;
                match f.epistemic {
                    EpistemicState::Confirmed => confirmed += 1,
                    EpistemicState::Inferred => inferred += 1,
                }
            }
        }
        self.memory_stats.active_facts = active;
        self.memory_stats.invalidated_facts = invalidated;
        self.memory_stats.confirmed_facts = confirmed;
        self.memory_stats.inferred_facts = inferred;
    }

    /// Runs a lightweight local search in `--demo` mode so `/search` and `Ctrl+F` work offline.
    pub fn run_demo_search(&mut self, query: &str) {
        let needle = query.trim().to_ascii_lowercase();
        self.search_hits.clear();
        if needle.is_empty() {
            return;
        }
        for (bot_id, sessions) in &self.sessions_by_bot {
            for sess in sessions {
                if let Some(events) = self.events_by_session.get(&sess.id) {
                    for ev in events {
                        if let Some(text) = ev.payload.searchable_text()
                            && text.to_ascii_lowercase().contains(&needle)
                        {
                            self.search_hits.push(SearchHit {
                                session_id: sess.id,
                                bot_id: *bot_id,
                                seq: ev.seq,
                                ts: ev.ts,
                                snippet: text,
                            });
                        }
                    }
                }
            }
        }
        let count = self.search_hits.len();
        self.status_banner = Some(format!("Search `{query}`: {count} hits"));
    }

    /// Applies an incoming `ServerFrame` from the daemon.
    pub fn apply_server_frame(&mut self, frame: ServerFrame) {
        match frame {
            ServerFrame::HelloAck {
                daemon_version,
                claude_version,
                host_name,
                engines,
                active_goals,
                active_loops,
                kanban_open_count,
                hooks_count,
                config_issues,
                ..
            } => {
                self.connected = true;
                self.daemon_version = daemon_version;
                self.claude_version = claude_version;
                self.host_name = host_name;
                if !engines.is_empty() {
                    self.engines = engines;
                }
                for g in active_goals {
                    self.goals_by_session.insert(g.session_id, g);
                }
                for l in active_loops {
                    self.loops_by_session.insert(l.session_id, l);
                }
                self.kanban_open_count = kanban_open_count;
                self.hooks_count = hooks_count;
                self.status_banner = (!config_issues.is_empty()).then(|| {
                    format!(
                        "{} — /config-issues to review",
                        super::config_issues::count_label(config_issues.len())
                    )
                });
                self.config_issues = config_issues;
            }
            // The TUI does not send tagged requests.
            ServerFrame::Pong | ServerFrame::Reply { .. } | ServerFrame::RequestDone { .. } => {}
            ServerFrame::EndpointModels {
                base_url,
                models,
                cached,
                error,
                ..
            } => self.apply_endpoint_models(base_url, models, cached, error),
            ServerFrame::Bots { bots } => {
                let first_load = !self.initial_bots_loaded;
                self.initial_bots_loaded = true;
                self.bots = bots;
                if self.selected_bot_idx >= self.bots.len() {
                    self.selected_bot_idx = 0;
                }
                if first_load && self.bots.is_empty() && !self.demo_mode {
                    self.open_onboarding();
                }
            }
            ServerFrame::BotCreated { bot, main_session } => {
                let bid = bot.id;
                let sid = main_session.id;
                let name = bot.name.clone();
                let bot_idx = if let Some(idx) = self.bots.iter().position(|b| b.id == bid) {
                    self.bots[idx] = bot;
                    idx
                } else {
                    self.bots.push(bot);
                    self.bots.len().saturating_sub(1)
                };
                let sessions = self.sessions_by_bot.entry(bid).or_default();
                if let Some(existing) = sessions.iter_mut().find(|s| s.id == sid) {
                    *existing = main_session;
                } else {
                    sessions.push(main_session);
                }
                let has_active_session =
                    self.selected_session_id.is_some() && self.active_bot().is_some();
                if has_active_session {
                    self.status_banner = Some(format!("New bot `{name}` created"));
                } else {
                    self.selected_bot_idx = bot_idx;
                    self.selected_session_id = Some(sid);
                    self.focus = Focus::Composer;
                    self.status_banner = Some(format!("Bot `{name}` ready"));
                }
            }
            ServerFrame::BotUpdated { bot, persona_sync } => {
                let name = bot.name.clone();
                if let Some(existing) = self.bots.iter_mut().find(|b| b.id == bot.id) {
                    *existing = bot;
                } else {
                    self.bots.push(bot);
                }
                self.status_banner = Some(match persona_sync {
                    Some(report) => persona_sync_banner(&name, &report),
                    None => format!("Updated `{name}`"),
                });
            }
            ServerFrame::BotDeleted { bot_id } => {
                let prev_active_bot_id = self.active_bot().map(|b| b.id);
                self.bots.retain(|b| b.id != bot_id);
                self.sessions_by_bot.remove(&bot_id);
                self.jobs.retain(|j| j.bot_id != bot_id);
                if prev_active_bot_id == Some(bot_id) {
                    if self.selected_bot_idx >= self.bots.len() {
                        self.selected_bot_idx = 0;
                    }
                    self.selected_session_id = self
                        .active_bot()
                        .and_then(|b| self.sessions_by_bot.get(&b.id))
                        .and_then(|s| s.first())
                        .map(|s| s.id);
                } else if let Some(active_id) = prev_active_bot_id
                    && let Some(new_idx) = self.bots.iter().position(|b| b.id == active_id)
                {
                    self.selected_bot_idx = new_idx;
                }
                self.status_banner = Some("Bot deleted".to_owned());
            }
            ServerFrame::Sessions {
                bot_id,
                mut sessions,
            } => {
                super::sort_sessions_in_place(&mut sessions);
                let first_id = sessions
                    .iter()
                    .find(|s| !s.archived)
                    .or_else(|| sessions.first())
                    .map(|s| s.id);
                let current_valid = self
                    .selected_session_id
                    .is_some_and(|sid| sessions.iter().any(|s| s.id == sid));
                self.sessions_by_bot.insert(bot_id, sessions);
                if self.active_bot().is_some_and(|b| b.id == bot_id) && !current_valid {
                    self.selected_session_id = first_id;
                }
            }
            ServerFrame::SessionUpdated { session } => {
                let prev = self
                    .sessions_by_bot
                    .get(&session.bot_id)
                    .and_then(|list| list.iter().find(|s| s.id == session.id))
                    .cloned();
                let is_new_thread = session.kind == SessionKind::Thread && prev.is_none();
                let newly_archived = prev.as_ref().is_some_and(|p| !p.archived) && session.archived;
                let sid = session.id;
                let bid = session.bot_id;
                let title = session.title.clone();
                let is_wt = session.worktree_path.is_some();
                let list = self.sessions_by_bot.entry(bid).or_default();
                if let Some(existing) = list.iter_mut().find(|s| s.id == sid) {
                    *existing = session;
                } else {
                    list.push(session);
                }
                super::sort_sessions_in_place(list);
                if newly_archived && self.selected_session_id == Some(sid) {
                    let fallback = list
                        .iter()
                        .find(|s| s.kind == SessionKind::Main)
                        .or_else(|| list.iter().find(|s| !s.archived))
                        .map(|s| s.id);
                    if let Some(next_sid) = fallback {
                        self.selected_session_id = Some(next_sid);
                        self.scroll_offset = 0;
                    }
                }
                let is_requested_fork = is_new_thread
                    && self.pending_fork_parent.is_some()
                    && self
                        .sessions_by_bot
                        .get(&bid)
                        .and_then(|l| l.iter().find(|s| s.id == sid))
                        .is_some_and(|s| s.parent_id == self.pending_fork_parent);
                if is_requested_fork {
                    self.pending_fork_parent = None;
                    if let Some(pos) = self.bots.iter().position(|b| b.id == bid) {
                        self.selected_bot_idx = pos;
                    }
                    self.selected_session_id = Some(sid);
                    self.scroll_offset = 0;
                    self.reveal_session_in_sidebar(bid, sid);
                    self.status_banner = Some(format!("Opened fork `{title}`"));
                } else if is_new_thread {
                    if self.selected_session_id.is_none()
                        && self.active_bot().is_some_and(|b| b.id == bid)
                    {
                        self.selected_session_id = Some(sid);
                        self.scroll_offset = 0;
                    }
                    self.status_banner = Some(if is_wt {
                        format!("Worktree thread `{title}` created")
                    } else {
                        format!("New thread `{title}` created")
                    });
                }
            }
            ServerFrame::SessionDeleted { bot_id, session_id } => {
                if let Some(list) = self.sessions_by_bot.get_mut(&bot_id) {
                    list.retain(|s| s.id != session_id);
                }
                self.events_by_session.remove(&session_id);
                self.stream_buffer.remove(&session_id);
                self.thinking_buffer.remove(&session_id);
                self.pending_permissions.remove(&session_id);
                self.reconcile_prompt_ui(None);
                self.goals_by_session.remove(&session_id);
                self.loops_by_session.remove(&session_id);
                self.checkpoints_by_session.remove(&session_id);
                if self.selected_session_id == Some(session_id) {
                    self.selected_session_id = self
                        .sessions_by_bot
                        .get(&bot_id)
                        .and_then(|list| {
                            list.iter()
                                .find(|s| s.kind == SessionKind::Main)
                                .or_else(|| list.iter().find(|s| !s.archived))
                                .or_else(|| list.first())
                        })
                        .map(|s| s.id);
                    self.scroll_offset = 0;
                }
                self.status_banner = Some("Thread deleted".to_owned());
            }
            ServerFrame::Replay {
                session_id,
                events,
                pending_permissions,
                window,
            } => {
                self.apply_replay(session_id, events, pending_permissions, window);
            }
            ServerFrame::OlderEvents {
                session_id,
                before_seq,
                events,
                has_older,
            } => {
                self.apply_older_events(session_id, before_seq, events, has_older);
            }
            ServerFrame::NewerEvents {
                session_id,
                after_seq,
                events,
                has_newer,
            } => {
                self.apply_newer_events(session_id, after_seq, events, has_newer);
            }
            ServerFrame::EventsAround {
                session_id,
                events,
                start_seq,
                has_older,
                has_newer,
                context,
                ..
            } => {
                self.apply_events_around(
                    session_id, events, start_seq, has_older, has_newer, &context,
                );
            }
            ServerFrame::Event { event } => {
                self.apply_session_event(event);
            }
            ServerFrame::SearchResults { query, hits } => {
                let count = hits.len();
                self.search_hits = hits;
                if let Modal::Search { selected, .. } = &mut self.modal {
                    *selected = 0;
                }
                self.status_banner = Some(format!("Search `{query}`: {count} hits"));
            }
            ServerFrame::Jobs { jobs } => {
                self.jobs = jobs;
            }
            ServerFrame::JobUpdated { job } => {
                let label = job.name.clone();
                let enabled = job.enabled;
                if let Some(existing) = self.jobs.iter_mut().find(|j| j.id == job.id) {
                    *existing = job;
                } else {
                    self.jobs.push(job);
                }
                let state_str = if enabled { "enabled" } else { "paused" };
                self.status_banner = Some(format!("Job `{label}` {state_str}"));
            }
            ServerFrame::JobDeleted { job_id } => {
                self.jobs.retain(|j| j.id != job_id);
                self.job_runs.retain(|r| r.job_id != job_id);
                self.job_scratches.remove(&job_id);
                self.status_banner = Some("Routine deleted".to_owned());
            }
            ServerFrame::JobRuns { job_id, runs } => {
                if let Some(jid) = job_id {
                    self.job_runs.retain(|r| r.job_id != jid);
                    self.job_runs.extend(runs);
                } else {
                    self.job_runs = runs;
                }
                self.job_runs
                    .sort_by_key(|r| std::cmp::Reverse(r.started_at));
                if self.job_runs.len() > 200 {
                    self.job_runs.truncate(200);
                }
            }
            ServerFrame::JobRunUpdated { run } => {
                let job_id = run.job_id;
                let outcome = run.outcome;
                let summary = run.summary.clone();
                if let Some(existing) = self.job_runs.iter_mut().find(|r| r.id == run.id) {
                    *existing = run;
                } else {
                    self.job_runs.insert(0, run);
                }
                self.job_runs
                    .sort_by_key(|r| std::cmp::Reverse(r.started_at));
                if self.job_runs.len() > 200 {
                    self.job_runs.truncate(200);
                }
                if outcome != JobRunOutcome::Running {
                    let job_name = self
                        .jobs
                        .iter()
                        .find(|j| j.id == job_id)
                        .map_or("routine", |j| j.name.as_str());
                    let outcome_lbl = match outcome {
                        JobRunOutcome::Succeeded => "ok",
                        JobRunOutcome::NothingToDo => "nothing to do",
                        JobRunOutcome::SkippedPreCheck => "skipped (precheck)",
                        JobRunOutcome::SkippedQuota => "skipped (quota)",
                        JobRunOutcome::SkippedActiveHours => "skipped (hours)",
                        JobRunOutcome::SkippedIdleGuard => "skipped (idle)",
                        JobRunOutcome::Failed => "failed",
                        JobRunOutcome::Running => "running",
                    };
                    let trimmed = summary.trim();
                    if trimmed.is_empty() {
                        self.status_banner = Some(format!("Routine `{job_name}`: {outcome_lbl}"));
                    } else {
                        let snippet: String = trimmed.chars().take(52).collect();
                        self.status_banner =
                            Some(format!("Routine `{job_name}` ({outcome_lbl}): {snippet}"));
                    }
                }
            }
            ServerFrame::Postfach { items } => {
                self.postfach = items;
            }
            ServerFrame::PostfachAdded { item, push, .. } => {
                let title = item.title.clone();
                if let Some(existing) = self.postfach.iter_mut().find(|p| p.id == item.id) {
                    *existing = item;
                } else {
                    self.postfach.insert(0, item);
                }
                if push {
                    self.status_banner = Some(format!("Inbox: {title}"));
                }
            }
            ServerFrame::Proposals { proposals } => {
                self.proposals = proposals;
            }
            ServerFrame::ProposalUpdated { proposal } => {
                let status = proposal.status.as_str();
                if let Some(existing) = self.proposals.iter_mut().find(|p| p.id == proposal.id) {
                    *existing = proposal;
                } else {
                    self.proposals.insert(0, proposal);
                }
                self.status_banner = Some(format!("Proposal {status}"));
            }
            ServerFrame::KnowledgeList { docs } => {
                self.knowledge_docs = docs;
                self.knowledge_reads_requested.clear();
            }
            ServerFrame::KnowledgeDocument { doc } => {
                if let Some(slot) = self.knowledge_docs.iter_mut().find(|d| d.name == doc.name) {
                    *slot = doc;
                } else {
                    self.knowledge_docs.push(doc);
                }
            }
            ServerFrame::KnowledgeSearchResults { query, hits } => {
                let count = hits.len();
                self.knowledge_hits = hits;
                self.status_banner = Some(format!("Knowledge `{query}`: {count} hits"));
            }
            ServerFrame::MemoryList { facts, stats } => {
                self.memory_facts = facts;
                self.memory_stats = stats;
            }
            ServerFrame::MemoryExported { export } => self.save_memory_export(&export),
            ServerFrame::MemoryForgotten { fact_ids } => self.forget_memory_facts(&fact_ids),
            ServerFrame::MemoryReview { report } => {
                self.status_banner = Some(report.summary_line());
                self.memory_review = Some(report);
            }
            ServerFrame::MemoryCompacted { report } => {
                self.status_banner = Some(format!(
                    "Memory access log compacted: {} rows folded",
                    report.rows_removed
                ));
            }
            ServerFrame::MemoryRecalled { query, hits } => {
                let count = hits.len();
                self.memory_recalled = hits;
                self.status_banner = Some(format!("Recalled `{query}`: {count} facts"));
            }
            ServerFrame::MemoryUpdated { fact } => {
                let banner = if fact.valid_until.is_some() {
                    format!("Memory invalidated: {} {}", fact.subject, fact.predicate)
                } else {
                    format!("Memory saved: {} {}", fact.subject, fact.predicate)
                };
                if let Some(existing) = self.memory_facts.iter_mut().find(|f| f.id == fact.id) {
                    *existing = fact.clone();
                } else {
                    self.memory_facts.insert(0, fact.clone());
                }
                for rec in &mut self.memory_recalled {
                    if rec.fact.id == fact.id {
                        rec.fact = fact.clone();
                    }
                }
                self.recompute_memory_stats();
                self.status_banner = Some(banner);
            }
            ServerFrame::MemoryHistoryResult { subject, facts } => {
                let count = facts.len();
                self.memory_history = Some((subject.clone(), facts));
                self.status_banner = Some(format!("History `{subject}`: {count} facts"));
            }
            ServerFrame::Rooms { rooms } => {
                self.rooms = rooms;
            }
            ServerFrame::RoomUpdated { room } => {
                let name = room.name.clone();
                if let Some(existing) = self.rooms.iter_mut().find(|r| r.id == room.id) {
                    *existing = room;
                } else {
                    self.rooms.push(room);
                }
                self.status_banner = Some(format!("Room `{name}` ready"));
            }
            ServerFrame::RoomDeleted { room_id } => {
                self.rooms.retain(|r| r.id != room_id);
                self.room_messages.remove(&room_id);
                self.status_banner = Some("Room deleted".to_owned());
            }
            ServerFrame::RoomMessages { room_id, messages } => {
                self.room_messages.insert(room_id, messages);
            }
            ServerFrame::RoomMessageAdded { message } => {
                let list = self.room_messages.entry(message.room_id).or_default();
                if !list.iter().any(|m| m.id == message.id) {
                    list.push(message);
                }
            }
            ServerFrame::WorktreeActionResult {
                session_id,
                action,
                output,
            } => match action {
                WorktreeActionKind::Diff => {
                    let title = self
                        .sessions_by_bot
                        .values()
                        .flat_map(|l| l.iter())
                        .find(|s| s.id == session_id)
                        .map_or_else(|| "Worktree Diff".to_owned(), |s| s.title.clone());
                    self.modal = Modal::DiffView {
                        session_id,
                        task_id: None,
                        title,
                        diff: output,
                        scroll: 0,
                        selected_file: 0,
                        typing_comment: false,
                        comment_input: String::new(),
                    };
                    self.status_banner = None;
                }
                WorktreeActionKind::Merge | WorktreeActionKind::RebaseMerge => {
                    if matches!(self.modal, Modal::DiffView { .. }) {
                        self.modal = Modal::None;
                    }
                    let msg = output.trim();
                    self.status_banner = Some(if msg.is_empty() {
                        "Worktree merged".to_owned()
                    } else {
                        msg.to_owned()
                    });
                }
                WorktreeActionKind::CreatePr => {
                    let msg = output.trim();
                    self.status_banner = Some(if msg.is_empty() {
                        "GitHub PR created".to_owned()
                    } else {
                        msg.to_owned()
                    });
                }
                WorktreeActionKind::Discard => {
                    if matches!(self.modal, Modal::DiffView { .. }) {
                        self.modal = Modal::None;
                    }
                    let msg = output.trim();
                    self.status_banner = Some(if msg.is_empty() {
                        "Worktree discarded".to_owned()
                    } else {
                        msg.to_owned()
                    });
                }
            },
            ServerFrame::Checkpoints {
                session_id,
                checkpoints,
            } => {
                self.checkpoints_by_session.insert(session_id, checkpoints);
            }
            ServerFrame::RewindResult {
                session_id,
                message,
                undo_ref,
                ..
            } => {
                if matches!(
                    self.modal,
                    Modal::Checkpoints { .. } | Modal::RewindConfirm { .. }
                ) {
                    self.modal = Modal::None;
                }
                self.rewind_preview = None;
                self.last_rewind_undo = undo_ref.map(|r| (session_id, r));
                self.status_banner = Some(if self.last_rewind_undo.is_some() {
                    format!("{} Undo with /rewind undo.", message.trim_end())
                } else {
                    message
                });
            }
            ServerFrame::RewindPreview {
                checkpoint_id,
                workspace,
                files,
                ..
            } => {
                if matches!(&self.modal, Modal::RewindConfirm { checkpoint_id: c, .. } if *c == checkpoint_id)
                {
                    self.rewind_preview = Some(super::RewindPreviewState {
                        checkpoint_id,
                        result: Ok((workspace, files)),
                    });
                }
            }
            ServerFrame::RewindUndone { message, .. } => {
                self.last_rewind_undo = None;
                self.status_banner = Some(message);
            }
            ServerFrame::AuditLog { entries } => {
                self.audit_entries = entries;
            }
            ServerFrame::Library { items } => {
                self.library_items = items;
            }
            ServerFrame::Catalog { entries, gallery } => {
                self.catalog_entries = entries;
                if let Modal::RecipeGallery { picked, .. } = &mut self.modal
                    && picked.len() != gallery.len()
                {
                    picked.resize(gallery.len(), false);
                }
                self.gallery_entries = gallery;
            }
            ServerFrame::BotLibrary { bot_id, item_ids } => {
                self.bot_library.insert(bot_id, item_ids);
            }
            ServerFrame::Hosts { hosts } => {
                // The daemon reports each host's configured token variable, so the auth
                // field shows it after a restart (and saving the dialog keeps it).
                for host in &hosts {
                    match &host.auth_token_env {
                        Some(env) => {
                            self.host_auth_envs.insert(host.id, env.clone());
                        }
                        None => {
                            self.host_auth_envs.remove(&host.id);
                        }
                    }
                }
                self.hosts = hosts;
            }
            ServerFrame::RemoteBots { hosts } => {
                self.remote_hosts = hosts;
            }
            ServerFrame::RemoteSessions {
                host_name,
                bot_id,
                sessions,
            } => {
                let target_sid = sessions
                    .iter()
                    .find(|s| s.kind == SessionKind::Main)
                    .or_else(|| sessions.first())
                    .map(|s| s.id);
                self.remote_sessions
                    .insert((host_name.clone(), bot_id), sessions);
                if let Some((ref p_host, p_bot_id, ref p_bot_name)) = self.pending_remote_connect
                    && p_host == &host_name
                    && p_bot_id == bot_id
                    && let Some(sid) = target_sid
                {
                    let bot_name = p_bot_name.clone();
                    self.active_remote = Some((host_name.clone(), bot_name.clone(), sid));
                    self.pending_remote_connect = None;
                    self.scroll_offset = 0;
                    self.status_banner = Some(format!("Streaming {bot_name}@{host_name}"));
                }
            }
            ServerFrame::RemoteReplay {
                session_id,
                events,
                pending_permissions,
                window,
                ..
            } => {
                self.apply_replay(session_id, events, pending_permissions, window);
            }
            ServerFrame::RemoteOlderEvents {
                session_id,
                before_seq,
                events,
                has_older,
                ..
            } => {
                self.apply_older_events(session_id, before_seq, events, has_older);
            }
            ServerFrame::RemoteEvent { event, .. } => {
                self.apply_session_event(event);
            }
            ServerFrame::QuotaStats { stats } => {
                self.quota_stats = Some(stats);
                if self.status_banner.as_deref() == Some("Fetching engine limits…") {
                    self.status_banner = Some("Engine limits updated".to_owned());
                }
            }
            ServerFrame::GoalUpdated { session_id, goal } => {
                if let Some(g) = goal {
                    let status = g.status.as_str();
                    let turns = format!("{}/{}", g.turns_used, g.max_turns);
                    self.goals_by_session.insert(session_id, g);
                    self.status_banner = Some(format!("Goal {status} ({turns})"));
                } else {
                    self.goals_by_session.remove(&session_id);
                    self.status_banner = Some("Goal cleared".to_owned());
                }
            }
            ServerFrame::LoopUpdated {
                session_id,
                session_loop,
            } => {
                if let Some(l) = session_loop {
                    let status = l.status.as_str();
                    self.loops_by_session.insert(session_id, l);
                    self.status_banner = Some(format!("Loop {status}"));
                } else {
                    self.loops_by_session.remove(&session_id);
                    self.status_banner = Some("Loop stopped".to_owned());
                }
            }
            ServerFrame::KanbanBoard { board, tasks } => {
                self.kanban_board = board;
                self.kanban_open_count = tasks.iter().filter(|t| t.status.is_open()).count();
                self.kanban_tasks = tasks;
            }
            ServerFrame::KanbanTaskDetail { task, comments } => {
                let tid = task.id;
                if let Some(existing) = self.kanban_tasks.iter_mut().find(|t| t.id == tid) {
                    *existing = task;
                } else {
                    self.kanban_tasks.push(task);
                }
                self.kanban_comments.insert(tid, comments);
                self.kanban_open_count = self
                    .kanban_tasks
                    .iter()
                    .filter(|t| t.status.is_open())
                    .count();
            }
            ServerFrame::KanbanTaskUpdated { task } => {
                let title = task.title.clone();
                let status = task.status.as_str();
                if let Some(existing) = self.kanban_tasks.iter_mut().find(|t| t.id == task.id) {
                    *existing = task;
                } else {
                    self.kanban_tasks.push(task);
                }
                self.kanban_open_count = self
                    .kanban_tasks
                    .iter()
                    .filter(|t| t.status.is_open())
                    .count();
                self.status_banner = Some(format!("Kanban `{title}` → {status}"));
            }
            ServerFrame::KanbanTaskDeleted { task_id } => {
                self.kanban_tasks.retain(|t| t.id != task_id);
                self.kanban_comments.remove(&task_id);
                self.kanban_open_count = self
                    .kanban_tasks
                    .iter()
                    .filter(|t| t.status.is_open())
                    .count();
                self.status_banner = Some("Kanban task deleted".to_owned());
            }
            ServerFrame::BtwReply {
                question,
                answer,
                error,
                ..
            } => {
                self.btw_overlay = Some(BtwOverlay {
                    question,
                    answer,
                    error,
                });
                self.status_banner = Some("Side answer ready (Esc to dismiss)".to_owned());
            }
            ServerFrame::BackgroundStarted { session } => {
                let title = session.title.clone();
                let bid = session.bot_id;
                let list = self.sessions_by_bot.entry(bid).or_default();
                if !list.iter().any(|s| s.id == session.id) {
                    list.push(session);
                }
                self.status_banner = Some(format!("Background thread `{title}` started"));
            }
            ServerFrame::ChannelSent { report } => {
                self.status_banner = Some(report.summary());
            }
            ServerFrame::HandoffResult {
                target, ok, detail, ..
            } => {
                if ok {
                    self.status_banner = Some(format!("Handoff → {}: {detail}", target.as_str()));
                } else {
                    self.status_banner =
                        Some(format!("Handoff {} failed: {detail}", target.as_str()));
                }
            }
            ServerFrame::SessionExported {
                filename,
                content,
                redacted_count,
                ..
            } => {
                let target_path = self.pending_export_filename.take().unwrap_or(filename);
                match std::fs::write(&target_path, content) {
                    Ok(()) => {
                        let redact_note = if redacted_count > 0 {
                            format!(" ({redacted_count} secrets redacted)")
                        } else {
                            String::new()
                        };
                        self.status_banner = Some(format!("Saved {target_path}{redact_note}"));
                    }
                    Err(err) => {
                        self.status_banner = Some(format!("Export write failed: {err}"));
                    }
                }
            }
            ServerFrame::ContextRefCompletions { prefix, items } => {
                self.last_context_ref_prefix = prefix;
                self.context_ref_suggestions = items;
            }
            ServerFrame::ConfigIssues { issues } => {
                self.status_banner = Some(if issues.is_empty() {
                    "Config re-checked: no problems".to_owned()
                } else {
                    format!(
                        "Config re-checked: {}",
                        super::config_issues::count_label(issues.len())
                    )
                });
                self.config_issues = issues;
                if let Modal::ConfigIssues { selected } = &mut self.modal {
                    *selected = (*selected).min(self.config_issues.len().saturating_sub(1));
                }
            }
            ServerFrame::MaintenanceStatus { status } => {
                if let Some(report) = &status.report {
                    self.maintenance_busy = false;
                    let prefix = if report.dry_run {
                        "Maintenance dry run"
                    } else {
                        "Maintenance"
                    };
                    let errors = if report.errors.is_empty() {
                        String::new()
                    } else {
                        format!(" ({} step(s) failed)", report.errors.len())
                    };
                    self.status_banner = Some(format!("{prefix}: {}{errors}", report.summary()));
                }
                self.maintenance = Some(status);
            }
            ServerFrame::HooksList { hooks } => {
                self.hooks_count = hooks.len();
                self.hooks = hooks;
            }
            ServerFrame::HookTested { id, ok, detail } => {
                let status = if ok { "ok" } else { "failed" };
                self.status_banner = Some(format!("Hook `{id}` {status}: {detail}"));
                self.last_hook_test = Some((id, ok, detail));
            }
            ServerFrame::ReviewDraft { session_id, draft } => {
                if draft.is_empty() {
                    self.review_drafts.remove(&session_id);
                } else {
                    self.review_drafts.insert(session_id, draft);
                }
            }
            ServerFrame::WorktreeDiffFiles {
                session_id,
                branch,
                base_branch,
                files,
                pr_url,
            } => {
                let title = format!("Diff · {branch} vs {base_branch}");
                let combined_diff = files
                    .iter()
                    .map(|f| f.patch.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                let existing_task_id = match &self.modal {
                    Modal::DiffView { task_id, .. } => *task_id,
                    Modal::Kanban {
                        mode: crate::app::KanbanModalMode::Detail { task_id, .. },
                        ..
                    } => Some(*task_id),
                    _ => None,
                };
                self.diff_files = files;
                self.diff_branch = branch;
                self.diff_base_branch = base_branch;
                self.diff_pr_url = pr_url;
                self.modal = Modal::DiffView {
                    session_id,
                    task_id: existing_task_id,
                    title,
                    diff: combined_diff,
                    scroll: 0,
                    selected_file: 0,
                    typing_comment: false,
                    comment_input: String::new(),
                };
                self.status_banner =
                    Some(format!("Loaded {} changed files", self.diff_files.len()));
            }
            ServerFrame::WorktreePrOpened { pr_url, .. } => {
                self.diff_pr_url = Some(pr_url.clone());
                self.status_banner = Some(format!("PR opened: {pr_url}"));
            }
            ServerFrame::EpicPlanned { session, board } => {
                self.status_banner = Some(format!(
                    "Epic planning started on `{board}` ({})",
                    session.title
                ));
            }
            ServerFrame::PlaybooksList {
                playbooks,
                capabilities,
            } => {
                self.playbook_capabilities = Some(capabilities);
                let keep_active = self
                    .active_playbook
                    .as_deref()
                    .is_some_and(|cur| playbooks.iter().any(|p| p.slug == cur));
                if !keep_active {
                    self.active_playbook = playbooks.first().map(|p| p.slug.clone());
                }
                self.playbooks = playbooks;
            }
            ServerFrame::PlaybookDetail {
                summary,
                handbook_md,
                guides,
                observations,
                queue_lines,
            } => {
                let slug = summary.slug.clone();
                self.active_playbook = Some(slug.clone());
                self.playbook_handbook_md = handbook_md;
                self.playbook_guides = guides;
                self.playbook_observations = observations;
                self.playbook_queue_lines = queue_lines;
                if let Some(pos) = self.playbooks.iter().position(|p| p.slug == slug) {
                    self.playbooks[pos] = summary;
                } else {
                    self.playbooks.push(summary);
                    self.playbooks.sort_by(|a, b| a.slug.cmp(&b.slug));
                }
            }
            ServerFrame::PlaybookDoc {
                playbook,
                rel_path,
                content,
            } => {
                self.playbook_doc = Some((playbook, rel_path.clone(), content));
                if let Modal::Playbooks {
                    tab,
                    selected_row,
                    scroll,
                    ..
                } = &self.modal
                {
                    self.modal = Modal::Playbooks {
                        tab: *tab,
                        selected_row: *selected_row,
                        scroll: *scroll,
                        mode: crate::app::PlaybookModalMode::Reader {
                            rel_path,
                            scroll: 0,
                        },
                    };
                }
            }
            ServerFrame::PlaybookSearchResults { playbook, hits, .. } => {
                let n = hits.len();
                self.playbook_search_hits = hits;
                self.status_banner = Some(format!("Playbook `{playbook}` search: {n} hits"));
            }
            ServerFrame::PlaybookIngestProgress { progress } => {
                self.status_banner = Some(format!(
                    "Playbook `{}` [{} {}/{}]: {}",
                    progress.playbook,
                    progress.stage,
                    progress.chapter_current,
                    progress.chapter_total,
                    progress.message
                ));
                if progress.stage == "done" || progress.stage == "error" {
                    self.playbook_progress = None;
                } else {
                    self.playbook_progress = Some(progress);
                }
            }
            ServerFrame::PlaybookConsultResult {
                playbook,
                question,
                answer,
                citations,
            } => {
                self.playbook_consult = Some((playbook.clone(), question, answer, citations));
                self.status_banner = Some(format!("Playbook `{playbook}` consult ready"));
            }
            ServerFrame::BotSandboxes { sandboxes } => {
                self.bot_sandboxes = sandboxes.into_iter().map(|s| (s.bot_id, s)).collect();
            }
            ServerFrame::HostAuthUpdated {
                host_id,
                auth_token_env,
            } => {
                if let Some(env_var) = auth_token_env.filter(|s| !s.trim().is_empty()) {
                    self.host_auth_envs.insert(host_id, env_var.clone());
                    self.status_banner = Some(format!("Host auth env → {env_var}"));
                } else {
                    self.host_auth_envs.remove(&host_id);
                    self.status_banner = Some("Host auth env cleared".to_owned());
                }
            }
            ServerFrame::PairingCodes { codes } => {
                self.pairing_codes = codes;
            }
            ServerFrame::IdentityLinks { groups } => {
                self.identity_groups = groups;
                self.clamp_identity_selection();
            }
            ServerFrame::ChatRetargeted {
                channel, chat_id, ..
            } => {
                self.status_banner = Some(format!(
                    "Handed off: {} chat {chat_id} now continues the session",
                    channel.as_str()
                ));
            }
            ServerFrame::PairingResolved {
                code,
                approved,
                channel,
                external_id,
                persisted,
                persist_error,
            } => {
                self.pairing_codes.retain(|c| c.code != code);
                let verb = if approved { "Approved" } else { "Rejected" };
                let saved = match (approved, persisted, persist_error) {
                    (true, _, Some(err)) => format!(" · not saved to config.toml: {err}"),
                    (true, true, None) => " · saved to config.toml".to_owned(),
                    _ => String::new(),
                };
                self.status_banner = Some(format!(
                    "{verb} {} pairing `{code}` ({external_id}){saved}",
                    channel.as_str()
                ));
            }
            ServerFrame::LibraryMeta { items } => {
                self.library_meta = items.into_iter().map(|m| (m.item_id, m)).collect();
            }
            ServerFrame::JobScratch { job_id, scratch } => {
                self.job_scratches.insert(job_id, scratch.clone());
                if let Modal::Jobs {
                    mode:
                        crate::app::JobsModalMode::Scratchpad {
                            job_id: cur_id,
                            content,
                            loading,
                            ..
                        },
                    ..
                } = &mut self.modal
                    && *cur_id == job_id
                {
                    *content = scratch;
                    *loading = false;
                }
            }
            ServerFrame::KanbanContracts { contracts } => {
                self.kanban_contracts = contracts.into_iter().collect();
            }
            ServerFrame::KanbanBoardSettings { settings } => {
                self.apply_kanban_board_settings(settings);
            }
            ServerFrame::KanbanPlans { plans } => {
                self.apply_kanban_plans(plans);
            }
            ServerFrame::EpicReport { report } => {
                let scope = report.board.clone();
                self.kanban_epic_report = Some(report);
                if let Modal::Kanban {
                    mode: KanbanModalMode::EpicReport { board, .. },
                    ..
                } = &mut self.modal
                {
                    *board = scope;
                }
                self.status_banner = Some("Epic report ready".to_owned());
            }
            ServerFrame::EvolutionSnapshot {
                episodes,
                candidates,
                campaigns,
                variants,
                summary,
            } => {
                self.evolution_episodes = episodes;
                self.evolution_candidates = candidates;
                self.evolution_campaigns = campaigns;
                self.evolution_variants = variants;
                self.evolution_summary = summary;
            }
            ServerFrame::EvolutionCandidateUpdated { candidate } => {
                let title = candidate.title.clone();
                let status = candidate.status.as_str();
                if let Some(existing) = self
                    .evolution_candidates
                    .iter_mut()
                    .find(|c| c.id == candidate.id)
                {
                    *existing = candidate;
                } else {
                    self.evolution_candidates.insert(0, candidate);
                }
                self.recompute_evolution_summary();
                self.status_banner = Some(format!("Evolution `{title}` → {status}"));
            }
            ServerFrame::EvolutionVariantUpdated { variant } => {
                let branch = variant.branch_name.clone();
                let status = variant.status.as_str();
                let frontier_note = if variant.pareto_frontier {
                    " · FRONTIER"
                } else {
                    ""
                };
                if let Some(existing) = self
                    .evolution_variants
                    .iter_mut()
                    .find(|v| v.id == variant.id)
                {
                    *existing = variant;
                } else {
                    self.evolution_variants.insert(0, variant);
                }
                self.recompute_evolution_summary();
                self.status_banner = Some(format!("Variant `{branch}` → {status}{frontier_note}"));
            }
            ServerFrame::EvolutionSummaryUpdated { summary } => {
                self.evolution_summary = summary;
            }
            ServerFrame::AutoConfirmSettings { memory, evolution } => {
                self.auto_confirm_memory = memory;
                self.auto_confirm_evolution = evolution;
            }
            ServerFrame::UpdateStatus { status } => {
                self.apply_update_status(status);
            }
            ServerFrame::PairingCreated { pairing } => {
                self.apply_pairing_created(pairing);
            }
            ServerFrame::WebSessions { sessions, notify } => {
                self.apply_web_sessions(sessions, notify);
            }
            ServerFrame::HubOverview { overview } => {
                self.apply_hub_overview(overview);
                if matches!(self.modal, Modal::Hub { .. })
                    && self.status_banner.as_deref() == Some("Asking the hub's peers…")
                {
                    self.status_banner = None;
                }
            }
            ServerFrame::HubRequestUpdated { request } => self.apply_hub_request(request),
            ServerFrame::PeerTokens { tokens } => self.apply_peer_tokens(tokens),
            ServerFrame::PeerTokenCreated { token, secret } => {
                self.apply_peer_token_created(token, secret);
            }
            // Peer-to-peer and channel-bridge replies; never addressed to the TUI.
            ServerFrame::HubSubmitted { .. }
            | ServerFrame::HubReplies { .. }
            | ServerFrame::BridgeClaims { .. }
            | ServerFrame::ChannelChats { .. } => {}
            ServerFrame::TestNotificationSent { channels } => {
                self.apply_test_notification_sent(&channels);
            }
            ServerFrame::NeedsYou { snapshot } => {
                self.apply_needs_you_snapshot(snapshot, true);
            }
            // Targeted job output is for channel bridges only.
            ServerFrame::ChannelDelivery { .. } => {}
            ServerFrame::ChannelStatuses { channels } => self.apply_channel_statuses(channels),
            ServerFrame::NeedsYouUpdated { snapshot } => {
                self.apply_needs_you_snapshot(snapshot, false);
            }
            ServerFrame::NeedsYouActed {
                item_id,
                host,
                detail,
            } => {
                self.apply_needs_you_acted(&item_id, host.as_deref(), &detail);
            }
            ServerFrame::MissionControl { snapshot } => {
                self.mission = snapshot;
                self.mission_loaded = true;
            }
            ServerFrame::ParkActed {
                session_id, detail, ..
            } => {
                self.apply_park_acted(session_id, &detail);
            }
            ServerFrame::DatabasesBackedUp { dir, files } => {
                self.status_banner = Some(format!(
                    "Database snapshot ({}) written to {dir}",
                    files.join(", ")
                ));
            }
            ServerFrame::Error { code, message } => {
                // A failed restore preview would otherwise leave the dialog loading forever.
                if let Modal::RewindConfirm { checkpoint_id, .. } = &self.modal
                    && self.rewind_preview.is_none()
                {
                    self.rewind_preview = Some(super::RewindPreviewState {
                        checkpoint_id: *checkpoint_id,
                        result: Err(message.clone()),
                    });
                }
                self.status_banner = Some(format!("Error ({code}): {message}"));
            }
        }
    }

    fn apply_session_event(&mut self, event: SessionEvent) {
        let sid = event.session_id;
        if self.apply_task_event(&event) {
            return;
        }
        if let EventPayload::UserMessage {
            delivery_id,
            steered,
            ..
        } = &event.payload
            && self.pending_steers.remove(delivery_id)
        {
            self.status_banner = Some(steer_outcome_toast(*steered).to_owned());
        }
        match &event.payload {
            EventPayload::TextDelta { text } => {
                self.stream_buffer.entry(sid).or_default().push_str(text);
                return;
            }
            EventPayload::ThinkingDelta { text } => {
                self.thinking_buffer.entry(sid).or_default().push_str(text);
                return;
            }
            EventPayload::RateLimit { info } => {
                self.last_rate_limit = Some(info.clone());
                return;
            }
            EventPayload::SessionInit {
                model,
                slash_commands,
                ..
            } => {
                self.active_model = Some(model.clone());
                if !slash_commands.is_empty() {
                    self.engine_slash_commands = slash_commands.clone();
                }
            }
            EventPayload::AssistantThinking { .. } => {
                self.thinking_buffer.remove(&sid);
            }
            EventPayload::AssistantText { .. } => {
                self.stream_buffer.remove(&sid);
                self.thinking_buffer.remove(&sid);
            }
            EventPayload::PermissionRequest {
                request_id,
                tool_use_id,
                tool_name,
                description,
                input,
                suggestions,
            } => {
                self.pending_permissions
                    .entry(sid)
                    .or_default()
                    .push(PendingPermission {
                        request_id: request_id.clone(),
                        session_id: sid,
                        tool_use_id: tool_use_id.clone(),
                        tool_name: tool_name.clone(),
                        description: description.clone(),
                        input: input.clone(),
                        suggestions: suggestions.clone(),
                        created_at: event.ts,
                    });
            }
            EventPayload::PermissionDecision { request_id, .. } => {
                if let Some(list) = self.pending_permissions.get_mut(&sid) {
                    list.retain(|p| &p.request_id != request_id);
                }
                self.reconcile_prompt_ui(None);
            }
            EventPayload::PermissionCancelled { request_id, reason } => {
                if let Some(list) = self.pending_permissions.get_mut(&sid) {
                    list.retain(|p| &p.request_id != request_id);
                }
                self.reconcile_prompt_ui(Some(reason));
            }
            EventPayload::TurnComplete { .. } => {
                self.stream_buffer.remove(&sid);
                self.thinking_buffer.remove(&sid);
            }
            _ => {}
        }

        if self.hold_live_event(&event) {
            return;
        }
        let list = self.events_by_session.entry(sid).or_default();
        if event.seq == 0 || !list.iter().any(|e| e.seq == event.seq) {
            list.push(event);
        }
    }
}

/// Toast for a steer-mode message sent while a turn ran, once the daemon recorded it.
pub(crate) fn steer_outcome_toast(steered: bool) -> &'static str {
    if steered {
        "Steered active turn"
    } else {
        "Queued for next turn"
    }
}

/// Status banner after a bot update that touched its persona files: the files the new
/// persona could not be written to come first (with the `/persona overwrite` fix for
/// hand-edited ones), else when it applies.
pub(crate) fn persona_sync_banner(
    bot_name: &str,
    report: &hespa_proto::PersonaSyncReport,
) -> String {
    let skipped = report.skipped_messages();
    if let Some(first) = skipped.first() {
        let more = match skipped.len() {
            1 => String::new(),
            n => format!(" (+{} more)", n - 1),
        };
        let fix = if report.has_hand_edited() {
            " · /persona overwrite"
        } else {
            ""
        };
        return format!("{first}{more}{fix}");
    }
    if report.changed() {
        format!(
            "Updated `{bot_name}` · {}",
            hespa_proto::PERSONA_NEXT_CONVERSATION_NOTE
        )
    } else {
        format!("Updated `{bot_name}`")
    }
}
