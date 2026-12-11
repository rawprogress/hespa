//! Modal keyboard handlers for v0.3 overlays: Inbox, Jobs, Create Job, Memory,
//! War-Rooms, Audit, Checkpoints/Rewind, Worktree Diff, Library, Hosts, Knowledge, and Quota.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use hespa_proto::{
    ClientFrame, EpistemicState, HostNode, Job, JobRun, JobRunOutcome, JobTarget, KnowledgeDoc,
    LibraryItem, LibraryItemKind, LibraryItemMeta, MemoryExportFormat, MemoryFact, ProposalStatus,
    QuotaPolicy, RememberFactSpec, RemoteHostState, Room, RoomMessage, SessionKind,
    WorktreeActionKind,
};
use tokio::sync::mpsc;
use uuid::Uuid;

use super::actions::{add_library_item_now, trigger_memory_recall, unsubscribe_if_leaving};
use crate::app::{
    AppState, Focus, HostBrowseRow, HostsModalMode, InboxEntry, JOB_ACTION_CHOICES,
    JOB_DELIVERY_CHOICES, JOB_KIND_CHOICES, JobsModalMode, KnowledgeModalMode,
    LIBRARY_KIND_CHOICES, LibraryModalMode, MemoryModalMode, Modal, ROUTINE_PRESET_NAMES,
    RoomsModalMode,
};

pub(super) async fn handle_v03_modal_key(
    modal_snapshot: Modal,
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    match modal_snapshot {
        Modal::Postfach { selected } => {
            let entries = state.inbox_entries();
            let clamped = if entries.is_empty() {
                0
            } else {
                selected.min(entries.len() - 1)
            };
            match key.code {
                KeyCode::Up | KeyCode::Char('k') => {
                    state.modal = Modal::Postfach {
                        selected: clamped.saturating_sub(1),
                    };
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    let next = if clamped + 1 < entries.len() {
                        clamped + 1
                    } else {
                        clamped
                    };
                    state.modal = Modal::Postfach { selected: next };
                }
                KeyCode::Char('a') => match entries.get(clamped).cloned() {
                    Some(InboxEntry::Pairing(code)) => {
                        if state.demo_mode {
                            state.pairing_codes.retain(|c| c.code != code);
                            state.status_banner = Some(format!("Approved pairing `{code}`"));
                        } else if let Some(tx) = client_tx {
                            let _ = tx.send(ClientFrame::ApprovePairingCode { code }).await;
                        }
                    }
                    Some(InboxEntry::Proposal(pid)) => {
                        if state.demo_mode {
                            if let Some(p) = state.proposals.iter_mut().find(|p| p.id == pid) {
                                p.status = ProposalStatus::Approved;
                            }
                            state.status_banner = Some("Proposal approved".to_owned());
                        } else if let Some(tx) = client_tx {
                            let _ = tx
                                .send(ClientFrame::ResolveProposal {
                                    proposal_id: pid,
                                    approve: true,
                                })
                                .await;
                        }
                    }
                    _ => {}
                },
                KeyCode::Char('r') => match entries.get(clamped).cloned() {
                    Some(InboxEntry::Pairing(code)) => {
                        if state.demo_mode {
                            state.pairing_codes.retain(|c| c.code != code);
                            state.status_banner = Some(format!("Rejected pairing `{code}`"));
                        } else if let Some(tx) = client_tx {
                            let _ = tx.send(ClientFrame::RejectPairingCode { code }).await;
                        }
                    }
                    Some(InboxEntry::Proposal(pid)) => {
                        if state.demo_mode {
                            if let Some(p) = state.proposals.iter_mut().find(|p| p.id == pid) {
                                p.status = ProposalStatus::Rejected;
                            }
                            state.status_banner = Some("Proposal rejected".to_owned());
                        } else if let Some(tx) = client_tx {
                            let _ = tx
                                .send(ClientFrame::ResolveProposal {
                                    proposal_id: pid,
                                    approve: false,
                                })
                                .await;
                        }
                    }
                    _ => {}
                },
                KeyCode::Char('m') => {
                    if let Some(InboxEntry::Digest(did)) = entries.get(clamped).cloned() {
                        if state.demo_mode {
                            if let Some(item) = state.postfach.iter_mut().find(|p| p.id == did) {
                                item.read = true;
                            }
                            state.status_banner = Some("Marked read".to_owned());
                        } else if let Some(tx) = client_tx {
                            let _ = tx
                                .send(ClientFrame::MarkPostfachRead { item_id: did })
                                .await;
                        }
                    }
                }
                KeyCode::Enter => {
                    if let Some(entry) = entries.get(clamped).cloned() {
                        if let InboxEntry::Pairing(code) = entry {
                            state.status_banner = Some(format!(
                                "Pairing `{code}`: press a to approve or r to reject"
                            ));
                            return;
                        }
                        let (target_bot, target_session) = match entry {
                            InboxEntry::Pairing(_) => (Uuid::nil(), None),
                            InboxEntry::Proposal(pid) => state
                                .proposals
                                .iter()
                                .find(|p| p.id == pid)
                                .map(|p| (p.bot_id, p.session_id))
                                .unwrap_or((Uuid::nil(), None)),
                            InboxEntry::Digest(did) => {
                                if state.demo_mode {
                                    if let Some(item) =
                                        state.postfach.iter_mut().find(|p| p.id == did)
                                    {
                                        item.read = true;
                                    }
                                } else if let Some(tx) = client_tx {
                                    let _ = tx
                                        .send(ClientFrame::MarkPostfachRead { item_id: did })
                                        .await;
                                }
                                state
                                    .postfach
                                    .iter()
                                    .find(|p| p.id == did)
                                    .map(|p| (p.bot_id, p.session_id))
                                    .unwrap_or((Uuid::nil(), None))
                            }
                        };
                        let prev_sid = if state.active_remote.is_none() {
                            state.selected_session_id
                        } else {
                            None
                        };
                        state.active_remote = None;
                        state.pending_remote_connect = None;
                        if let Some(pos) = state.bots.iter().position(|b| b.id == target_bot) {
                            state.selected_bot_idx = pos;
                        }
                        if let Some(sid) = target_session {
                            state.selected_session_id = Some(sid);
                            state.scroll_offset = 0;
                            unsubscribe_if_leaving(prev_sid, Some(sid), client_tx).await;
                            if let Some(tx) = client_tx {
                                let after_seq = state.last_seq_for_session(sid);
                                let _ = tx
                                    .send(ClientFrame::Subscribe {
                                        session_id: sid,
                                        after_seq,
                                        tail: Some(hespa_proto::DEFAULT_HISTORY_TAIL),
                                    })
                                    .await;
                                let _ = tx.send(ClientFrame::MarkRead { session_id: sid }).await;
                            }
                        }
                        state.modal = Modal::None;
                    }
                }
                _ => {}
            }
        }
        Modal::Jobs { selected, mode } => match mode {
            JobsModalMode::Browse => {
                let jobs_snapshot: Vec<Job> =
                    state.active_bot_jobs().into_iter().cloned().collect();
                let clamped = if jobs_snapshot.is_empty() {
                    0
                } else {
                    selected.min(jobs_snapshot.len() - 1)
                };
                match key.code {
                    KeyCode::Up | KeyCode::Char('k') => {
                        let next = clamped.saturating_sub(1);
                        state.modal = Modal::Jobs {
                            selected: next,
                            mode: JobsModalMode::Browse,
                        };
                        if next != clamped
                            && !state.demo_mode
                            && let Some(job) = jobs_snapshot.get(next)
                            && let Some(tx) = client_tx
                        {
                            let _ = tx
                                .send(ClientFrame::ListJobRuns {
                                    job_id: Some(job.id),
                                    limit: 20,
                                })
                                .await;
                        }
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        let next = if clamped + 1 < jobs_snapshot.len() {
                            clamped + 1
                        } else {
                            clamped
                        };
                        state.modal = Modal::Jobs {
                            selected: next,
                            mode: JobsModalMode::Browse,
                        };
                        if next != clamped
                            && !state.demo_mode
                            && let Some(job) = jobs_snapshot.get(next)
                            && let Some(tx) = client_tx
                        {
                            let _ = tx
                                .send(ClientFrame::ListJobRuns {
                                    job_id: Some(job.id),
                                    limit: 20,
                                })
                                .await;
                        }
                    }
                    KeyCode::Char('r') | KeyCode::Enter => {
                        if let Some(job) = jobs_snapshot.get(clamped) {
                            let job_id = job.id;
                            let bot_id = job.bot_id;
                            let name = job.name.clone();
                            state.status_banner = Some(format!("Running routine `{name}`..."));
                            if state.demo_mode {
                                let now = chrono::Utc::now();
                                if let Some(j) = state.jobs.iter_mut().find(|j| j.id == job_id) {
                                    j.last_run_at = Some(now);
                                }
                                state.job_runs.insert(
                                    0,
                                    JobRun {
                                        id: Uuid::new_v4(),
                                        job_id,
                                        bot_id,
                                        trigger: "manual".to_owned(),
                                        outcome: JobRunOutcome::Succeeded,
                                        session_id: None,
                                        summary: format!("Manual run of `{name}` succeeded"),
                                        started_at: now,
                                        finished_at: Some(now),
                                        duration_ms: Some(120),
                                    },
                                );
                                state.status_banner =
                                    Some(format!("Running routine `{name}`... ✓ ok (120ms)"));
                            } else if let Some(tx) = client_tx {
                                let _ = tx.send(ClientFrame::RunJobNow { job_id }).await;
                            }
                        }
                    }
                    KeyCode::Char('e') => {
                        if let Some(job) = jobs_snapshot.get(clamped) {
                            state.modal = state.open_edit_job_modal(job);
                        }
                    }
                    KeyCode::Char(' ') | KeyCode::Char('t') => {
                        if let Some(job) = jobs_snapshot.get(clamped) {
                            let job_id = job.id;
                            let name = job.name.clone();
                            let next_enabled = !job.enabled;
                            if state.demo_mode {
                                if let Some(j) = state.jobs.iter_mut().find(|j| j.id == job_id) {
                                    j.enabled = next_enabled;
                                }
                                let lbl = if next_enabled { "enabled" } else { "paused" };
                                state.status_banner = Some(format!("Routine `{name}` {lbl}"));
                            } else if let Some(tx) = client_tx {
                                let _ = tx
                                    .send(ClientFrame::ToggleJob {
                                        job_id,
                                        enabled: next_enabled,
                                    })
                                    .await;
                            }
                        }
                    }
                    KeyCode::Char('s') => {
                        if let Some(job) = jobs_snapshot.get(clamped) {
                            let job_id = job.id;
                            let job_name = job.name.clone();
                            let cached = state.job_scratches.get(&job_id).cloned();
                            let loading = !state.demo_mode && cached.is_none();
                            if !state.demo_mode
                                && let Some(tx) = client_tx
                            {
                                let _ = tx.send(ClientFrame::GetJobScratch { job_id }).await;
                            }
                            state.modal = Modal::Jobs {
                                selected: clamped,
                                mode: JobsModalMode::Scratchpad {
                                    job_id,
                                    job_name,
                                    content: cached.unwrap_or_default(),
                                    loading,
                                },
                            };
                        }
                    }
                    KeyCode::Char('n') => {
                        if state.active_bot().is_none() {
                            state.status_banner = Some("Select a bot first".to_owned());
                        } else {
                            state.modal = state.open_new_job_modal(None);
                        }
                    }
                    KeyCode::Char(d @ '1'..='5') => {
                        if state.active_bot().is_none() {
                            state.status_banner = Some("Select a bot first".to_owned());
                        } else {
                            let preset = (d as u8) - b'0';
                            state.modal = state.open_new_job_modal(Some(preset));
                            state.status_banner = Some(format!("Loaded routine preset #{preset}"));
                        }
                    }
                    KeyCode::Char('d') | KeyCode::Delete => {
                        if let Some(job) = jobs_snapshot.get(clamped) {
                            let job_id = job.id;
                            let name = job.name.clone();
                            if state.demo_mode {
                                state.jobs.retain(|j| j.id != job_id);
                                state.job_runs.retain(|r| r.job_id != job_id);
                                state.job_scratches.remove(&job_id);
                                state.status_banner = Some(format!("Deleted `{name}`"));
                            } else if let Some(tx) = client_tx {
                                let _ = tx.send(ClientFrame::DeleteJob { job_id }).await;
                            }
                        }
                    }
                    _ => {}
                }
            }
            JobsModalMode::Scratchpad {
                job_id,
                job_name,
                mut content,
                loading,
            } => {
                let mut should_save = false;
                match key.code {
                    KeyCode::Char('s') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        should_save = true;
                    }
                    KeyCode::Char('j') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        content.push('\n');
                    }
                    KeyCode::Enter if super::is_newline_enter(&key) => {
                        content.push('\n');
                    }
                    KeyCode::Enter => {
                        should_save = true;
                    }
                    KeyCode::Backspace => {
                        content.pop();
                    }
                    KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                        content.push(c);
                    }
                    _ => {}
                }
                if should_save {
                    state.job_scratches.insert(job_id, content.clone());
                    if !state.demo_mode
                        && let Some(tx) = client_tx
                    {
                        let _ = tx
                            .send(ClientFrame::UpdateJobScratch {
                                job_id,
                                scratch: content,
                            })
                            .await;
                    }
                    state.status_banner = Some(format!("Saved scratchpad for `{job_name}`"));
                    state.modal = Modal::Jobs {
                        selected,
                        mode: JobsModalMode::Browse,
                    };
                } else {
                    state.modal = Modal::Jobs {
                        selected,
                        mode: JobsModalMode::Scratchpad {
                            job_id,
                            job_name,
                            content,
                            loading,
                        },
                    };
                }
            }
        },
        Modal::CreateJob { .. } => {
            const CREATE_JOB_FIELDS: usize = 11;
            let mut should_submit = false;
            let mut apply_preset: Option<u8> = None;
            let first_campaign_id = state.evolution_campaigns.first().map(|c| c.id.to_string());
            let first_playbook_name = state.playbooks.first().map(|p| p.slug.clone());

            if let Modal::CreateJob {
                editing_job_id,
                name,
                kind_idx,
                spec,
                pre_check_cmd,
                prompt,
                action_idx,
                action_arg,
                delivery_idx,
                use_local_tz,
                active_hours,
                deliver_to,
                timezone,
                field,
                ..
            } = &mut state.modal
            {
                let uses_prompt = JOB_ACTION_CHOICES
                    .get(*action_idx)
                    .is_some_and(|c| c.uses_prompt());
                let is_create = editing_job_id.is_none();
                let is_selector = matches!(*field, 1 | 5 | 6 | 7);
                let watch_kind = crate::app::is_watch_kind_idx(*kind_idx);
                let name_accepts_preset = *field == 0
                    && (name.is_empty() || ROUTINE_PRESET_NAMES.contains(&name.as_str()));

                match key.code {
                    KeyCode::Char(d @ '1'..='5')
                        if is_create
                            && (key.modifiers.contains(KeyModifiers::ALT)
                                || is_selector
                                || name_accepts_preset) =>
                    {
                        apply_preset = Some((d as u8) - b'0');
                    }
                    KeyCode::Tab | KeyCode::Down => {
                        *field = (*field + 1) % CREATE_JOB_FIELDS;
                    }
                    KeyCode::BackTab | KeyCode::Up => {
                        *field = (*field + CREATE_JOB_FIELDS - 1) % CREATE_JOB_FIELDS;
                    }
                    KeyCode::Left if *field == 1 => {
                        *kind_idx =
                            (*kind_idx + JOB_KIND_CHOICES.len() - 1) % JOB_KIND_CHOICES.len();
                        *action_idx = crate::app::fit_action_to_kind(*kind_idx, *action_idx);
                    }
                    KeyCode::Right if *field == 1 => {
                        *kind_idx = (*kind_idx + 1) % JOB_KIND_CHOICES.len();
                        *action_idx = crate::app::fit_action_to_kind(*kind_idx, *action_idx);
                    }
                    // Feed / calendar watches only take Bot Prompt or Reminder.
                    KeyCode::Left | KeyCode::Right if *field == 5 && watch_kind => {
                        *action_idx = crate::app::next_watch_action_idx(*action_idx);
                    }
                    KeyCode::Left if *field == 5 => {
                        *action_idx =
                            (*action_idx + JOB_ACTION_CHOICES.len() - 1) % JOB_ACTION_CHOICES.len();
                        if *action_idx == 2
                            && action_arg.is_empty()
                            && let Some(cid) = &first_campaign_id
                        {
                            *action_arg = cid.clone();
                        } else if *action_idx == 4
                            && action_arg.is_empty()
                            && let Some(pb) = &first_playbook_name
                        {
                            *action_arg = pb.clone();
                        }
                    }
                    KeyCode::Right if *field == 5 => {
                        *action_idx = (*action_idx + 1) % JOB_ACTION_CHOICES.len();
                        if *action_idx == 2
                            && action_arg.is_empty()
                            && let Some(cid) = &first_campaign_id
                        {
                            *action_arg = cid.clone();
                        } else if *action_idx == 4
                            && action_arg.is_empty()
                            && let Some(pb) = &first_playbook_name
                        {
                            *action_arg = pb.clone();
                        }
                    }
                    KeyCode::Left if *field == 6 => {
                        *delivery_idx = (*delivery_idx + JOB_DELIVERY_CHOICES.len() - 1)
                            % JOB_DELIVERY_CHOICES.len();
                    }
                    KeyCode::Right if *field == 6 => {
                        *delivery_idx = (*delivery_idx + 1) % JOB_DELIVERY_CHOICES.len();
                    }
                    KeyCode::Left | KeyCode::Right | KeyCode::Char(' ') if *field == 7 => {
                        *use_local_tz = !*use_local_tz;
                    }
                    KeyCode::Enter => {
                        should_submit = true;
                    }
                    KeyCode::Backspace => match *field {
                        0 => {
                            name.pop();
                        }
                        2 => {
                            spec.pop();
                        }
                        3 => {
                            pre_check_cmd.pop();
                        }
                        4 => {
                            if uses_prompt {
                                prompt.pop();
                            } else {
                                action_arg.pop();
                            }
                        }
                        8 => {
                            active_hours.pop();
                        }
                        9 => {
                            deliver_to.pop();
                        }
                        10 => {
                            timezone.pop();
                        }
                        _ => {}
                    },
                    KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                        match *field {
                            0 => name.push(c),
                            2 => spec.push(c),
                            3 => pre_check_cmd.push(c),
                            4 => {
                                if uses_prompt {
                                    prompt.push(c);
                                } else {
                                    action_arg.push(c);
                                }
                            }
                            8 => active_hours.push(c),
                            9 => deliver_to.push(c),
                            10 => timezone.push(c),
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }

            if let Some(preset) = apply_preset {
                let mut modal_copy = state.modal.clone();
                if state.apply_job_preset_to_modal(&mut modal_copy, preset) {
                    state.modal = modal_copy;
                    state.status_banner = Some(format!("Applied routine preset #{preset}"));
                }
            } else if should_submit {
                let is_edit = matches!(
                    state.modal,
                    Modal::CreateJob {
                        editing_job_id: Some(_),
                        ..
                    }
                );
                if is_edit {
                    if let Some((job_id, update_spec)) = state.build_update_job_spec() {
                        let job_name = update_spec.name.clone().unwrap_or_default();
                        if state.demo_mode {
                            if let Some(existing) = state.jobs.iter_mut().find(|j| j.id == job_id) {
                                if let Some(n) = update_spec.name {
                                    existing.name = n;
                                }
                                if let Some(k) = update_spec.kind {
                                    existing.kind = k;
                                }
                                if let Some(s) = update_spec.spec {
                                    existing.spec = s;
                                }
                                if let Some(p) = update_spec.prompt {
                                    existing.prompt = p;
                                }
                                if let Some(ah) = update_spec.active_hours {
                                    existing.active_hours = ah;
                                }
                                if let Some(pc) = update_spec.pre_check_cmd {
                                    existing.pre_check_cmd = pc;
                                }
                                if let Some(act) = update_spec.action {
                                    existing.action = act;
                                }
                                if let Some(del) = update_spec.delivery {
                                    existing.delivery = del;
                                }
                                if let Some(tz) = update_spec.use_local_tz {
                                    existing.use_local_tz = tz;
                                }
                                if let Some(zone) = update_spec.timezone {
                                    existing.timezone = zone;
                                }
                                if let Some(targets) = update_spec.deliver_to {
                                    existing.deliver_to = targets;
                                }
                            }
                            state.status_banner = Some(format!("Updated routine `{job_name}`"));
                        } else if let Some(tx) = client_tx {
                            let _ = tx
                                .send(ClientFrame::UpdateJob {
                                    job_id,
                                    spec: update_spec,
                                })
                                .await;
                            state.status_banner = Some(format!("Updating routine `{job_name}`…"));
                        }
                        let sel_idx = state
                            .active_bot_jobs()
                            .iter()
                            .position(|j| j.id == job_id)
                            .unwrap_or(0);
                        state.modal = Modal::Jobs {
                            selected: sel_idx,
                            mode: JobsModalMode::Browse,
                        };
                    } else {
                        state.status_banner = Some(
                            "Routine name required (and prompt/target for selected action)"
                                .to_owned(),
                        );
                    }
                } else if let Some(job_spec) = state.build_create_job_spec() {
                    let job_name = job_spec.name.clone();
                    if state.demo_mode {
                        let now = chrono::Utc::now();
                        state.jobs.push(Job {
                            id: Uuid::new_v4(),
                            bot_id: job_spec.bot_id,
                            name: job_spec.name,
                            kind: job_spec.kind,
                            spec: job_spec.spec,
                            prompt: job_spec.prompt,
                            target: JobTarget::Thread,
                            active_hours: job_spec.active_hours,
                            idle_only: job_spec.idle_only,
                            pre_check_cmd: job_spec.pre_check_cmd,
                            quota_policy: QuotaPolicy::SkipWhenHigh,
                            action: job_spec.action,
                            delivery: job_spec.delivery,
                            use_local_tz: job_spec.use_local_tz,
                            timezone: job_spec.timezone,
                            deliver_to: job_spec.deliver_to,
                            enabled: true,
                            webhook_secret: None,
                            next_run_at: Some(now),
                            last_run_at: None,
                            created_at: now,
                        });
                        state.status_banner = Some(format!("Routine `{job_name}` created"));
                    } else if let Some(tx) = client_tx {
                        let _ = tx.send(ClientFrame::CreateJob { spec: job_spec }).await;
                        state.status_banner = Some(format!("Creating routine `{job_name}`…"));
                    }
                    state.modal = Modal::Jobs {
                        selected: 0,
                        mode: JobsModalMode::Browse,
                    };
                } else {
                    state.status_banner = Some(
                        "Routine name required (and prompt/target for selected action; \
                         deliver-to like `inbox, telegram:123, matrix, email:me@example.org`)"
                            .to_owned(),
                    );
                }
            }
        }
        Modal::Memory {
            query,
            selected,
            include_invalidated,
            mode,
        } => {
            handle_memory_modal_key(
                query,
                selected,
                include_invalidated,
                mode,
                key,
                state,
                client_tx,
            )
            .await;
        }
        Modal::Rooms {
            selected,
            input,
            mode,
        } => {
            handle_rooms_modal_key(selected, input, mode, key, state, client_tx).await;
        }
        Modal::Audit { selected } => {
            let len = state.audit_entries.len();
            let clamped = if len == 0 { 0 } else { selected.min(len - 1) };
            match key.code {
                KeyCode::Up | KeyCode::Char('k') => {
                    state.modal = Modal::Audit {
                        selected: clamped.saturating_sub(1),
                    };
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    let next = if clamped + 1 < len {
                        clamped + 1
                    } else {
                        clamped
                    };
                    state.modal = Modal::Audit { selected: next };
                }
                KeyCode::PageUp => {
                    state.modal = Modal::Audit {
                        selected: clamped.saturating_sub(10),
                    };
                }
                KeyCode::PageDown => {
                    let next = (clamped + 10).min(len.saturating_sub(1));
                    state.modal = Modal::Audit { selected: next };
                }
                KeyCode::Char('r') => {
                    if let Some(tx) = client_tx {
                        let _ = tx
                            .send(ClientFrame::ListAudit {
                                bot_id: None,
                                kind: None,
                                limit: 100,
                            })
                            .await;
                    }
                    state.status_banner = Some("Refreshed audit log".to_owned());
                }
                KeyCode::Char('q') => {
                    state.modal = Modal::None;
                }
                _ => {}
            }
        }
        Modal::Checkpoints { selected } => {
            let cps: Vec<(Uuid, Uuid, String, String)> = state
                .active_session_checkpoints()
                .iter()
                .map(|c| (c.session_id, c.id, c.label.clone(), c.git_head.clone()))
                .collect();
            let clamped = if cps.is_empty() {
                0
            } else {
                selected.min(cps.len() - 1)
            };
            match key.code {
                KeyCode::Up | KeyCode::Char('k') => {
                    state.modal = Modal::Checkpoints {
                        selected: clamped.saturating_sub(1),
                    };
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    let next = if clamped + 1 < cps.len() {
                        clamped + 1
                    } else {
                        clamped
                    };
                    state.modal = Modal::Checkpoints { selected: next };
                }
                KeyCode::Enter => {
                    if let Some((session_id, checkpoint_id, label, _)) = cps.get(clamped).cloned() {
                        // Confirm first, showing the files the restore changes.
                        super::actions::open_rewind_confirm(
                            session_id,
                            checkpoint_id,
                            label,
                            Some(clamped),
                            state,
                            client_tx,
                        )
                        .await;
                    }
                }
                KeyCode::Char('u') => {
                    super::actions::undo_last_rewind(state, client_tx).await;
                }
                KeyCode::Char('r') => {
                    if let (Some(sid), Some(tx)) = (state.selected_session_id, client_tx) {
                        let _ = tx
                            .send(ClientFrame::ListCheckpoints { session_id: sid })
                            .await;
                    }
                    state.status_banner = Some("Refreshed checkpoints".to_owned());
                }
                KeyCode::Char('q') => {
                    state.modal = Modal::None;
                }
                _ => {}
            }
        }
        Modal::RewindConfirm {
            session_id,
            checkpoint_id,
            label,
            back_selected,
            scroll,
        } => match key.code {
            KeyCode::Enter | KeyCode::Char('y') => {
                let ready = state
                    .rewind_preview
                    .as_ref()
                    .is_some_and(|p| p.checkpoint_id == checkpoint_id && p.result.is_ok());
                if !ready {
                    state.status_banner = Some("The restore preview is not loaded yet".to_owned());
                } else if state.demo_mode {
                    state.rewind_preview = None;
                    state.last_rewind_undo =
                        Some((session_id, "refs/hespa/rewind-backups/demo".to_owned()));
                    state.status_banner =
                        Some(format!("Rewound to `{label}`. Undo with /rewind undo."));
                    state.modal = Modal::None;
                } else if let Some(tx) = client_tx {
                    let _ = tx
                        .send(ClientFrame::RewindCheckpoint {
                            session_id,
                            checkpoint_id,
                        })
                        .await;
                    state.status_banner = Some(format!("Rewinding to `{label}`…"));
                    state.modal = Modal::None;
                }
            }
            KeyCode::Up | KeyCode::Char('k') => {
                state.modal = Modal::RewindConfirm {
                    session_id,
                    checkpoint_id,
                    label,
                    back_selected,
                    scroll: scroll.saturating_sub(1),
                };
            }
            KeyCode::Down | KeyCode::Char('j') => {
                state.modal = Modal::RewindConfirm {
                    session_id,
                    checkpoint_id,
                    label,
                    back_selected,
                    scroll: scroll.saturating_add(1),
                };
            }
            KeyCode::Char('n') | KeyCode::Backspace | KeyCode::Char('q') => {
                state.rewind_preview = None;
                state.modal = match back_selected {
                    Some(selected) => Modal::Checkpoints { selected },
                    None => Modal::None,
                };
            }
            _ => {}
        },
        Modal::DiffView {
            session_id,
            task_id,
            title,
            diff,
            scroll,
            selected_file,
            typing_comment,
            comment_input,
        } => {
            handle_diff_view_key(
                DiffViewState {
                    session_id,
                    task_id,
                    title,
                    diff,
                    scroll,
                    selected_file,
                    typing_comment,
                    comment_input,
                },
                key,
                state,
                client_tx,
            )
            .await;
        }
        Modal::Library { selected, mode } => {
            handle_library_modal_key(selected, mode, key, state, client_tx).await;
        }
        Modal::Hosts { selected, mode } => {
            handle_hosts_modal_key(selected, mode, key, state, client_tx).await;
        }
        Modal::Knowledge {
            query,
            selected,
            scroll,
            mode,
        } => {
            handle_knowledge_modal_key(query, selected, scroll, mode, key, state, client_tx).await;
        }
        Modal::Quota => match key.code {
            KeyCode::Char('r') => {
                if let Some(tx) = client_tx {
                    let _ = tx.send(ClientFrame::RefreshEngineQuotas).await;
                    state.status_banner = Some("Fetching engine limits…".to_owned());
                } else {
                    state.status_banner =
                        Some("Demo mode: engine limits are sample data".to_owned());
                }
            }
            KeyCode::Enter | KeyCode::Char('q') => {
                state.modal = Modal::None;
            }
            _ => {}
        },
        _ => {}
    }
}

async fn handle_memory_modal_key(
    query: String,
    selected: usize,
    include_invalidated: bool,
    mode: MemoryModalMode,
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    match mode {
        MemoryModalMode::Browse => {
            let facts_snap: Vec<Uuid> = state
                .visible_memory_facts(&query, include_invalidated)
                .into_iter()
                .map(|f| f.id)
                .collect();
            let clamped = if facts_snap.is_empty() {
                0
            } else {
                selected.min(facts_snap.len() - 1)
            };
            match key.code {
                KeyCode::Up | KeyCode::Char('k') => {
                    state.modal = Modal::Memory {
                        query,
                        selected: clamped.saturating_sub(1),
                        include_invalidated,
                        mode: MemoryModalMode::Browse,
                    };
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    let next = if clamped + 1 < facts_snap.len() {
                        clamped + 1
                    } else {
                        clamped
                    };
                    state.modal = Modal::Memory {
                        query,
                        selected: next,
                        include_invalidated,
                        mode: MemoryModalMode::Browse,
                    };
                }
                KeyCode::Char('c') => {
                    if let Some(&fact_id) = facts_snap.get(clamped) {
                        if state.demo_mode {
                            if let Some(f) = state.memory_facts.iter_mut().find(|f| f.id == fact_id)
                            {
                                f.epistemic = EpistemicState::Confirmed;
                            }
                            for r in &mut state.memory_recalled {
                                if r.fact.id == fact_id {
                                    r.fact.epistemic = EpistemicState::Confirmed;
                                }
                            }
                            state.recompute_memory_stats();
                            state.status_banner = Some("Memory confirmed".to_owned());
                        } else if let Some(tx) = client_tx {
                            let _ = tx.send(ClientFrame::ConfirmMemory { fact_id }).await;
                        }
                    }
                }
                KeyCode::Char('x') => {
                    if let Some(&fact_id) = facts_snap.get(clamped) {
                        if state.demo_mode {
                            let now = chrono::Utc::now();
                            if let Some(f) = state.memory_facts.iter_mut().find(|f| f.id == fact_id)
                            {
                                f.valid_until = Some(now);
                                f.invalidation_reason = Some("Invalidated by user".to_owned());
                            }
                            state.memory_recalled.retain(|r| r.fact.id != fact_id);
                            state.recompute_memory_stats();
                            state.status_banner = Some("Memory invalidated".to_owned());
                        } else if let Some(tx) = client_tx {
                            let _ = tx
                                .send(ClientFrame::InvalidateMemory {
                                    fact_id,
                                    reason: None,
                                })
                                .await;
                        }
                    }
                }
                KeyCode::Char('h') => {
                    let subject = state
                        .visible_memory_facts(&query, include_invalidated)
                        .get(clamped)
                        .map(|f| f.subject.clone());
                    if let Some(subject) = subject {
                        if state.demo_mode {
                            let hist: Vec<MemoryFact> = state
                                .memory_facts
                                .iter()
                                .filter(|f| f.subject.eq_ignore_ascii_case(&subject))
                                .cloned()
                                .collect();
                            state.memory_history = Some((subject.clone(), hist));
                        } else if let Some(tx) = client_tx {
                            let _ = tx
                                .send(ClientFrame::MemoryHistory {
                                    subject: subject.clone(),
                                    predicate: None,
                                })
                                .await;
                        }
                        state.modal = Modal::Memory {
                            query,
                            selected: clamped,
                            include_invalidated,
                            mode: MemoryModalMode::History { subject, scroll: 0 },
                        };
                    }
                }
                KeyCode::Char('i') => {
                    let next_inc = !include_invalidated;
                    state.modal = Modal::Memory {
                        query,
                        selected: 0,
                        include_invalidated: next_inc,
                        mode: MemoryModalMode::Browse,
                    };
                    if let Some(tx) = client_tx {
                        let _ = tx
                            .send(ClientFrame::ListMemory {
                                bot_id: None,
                                include_invalidated: next_inc,
                                limit: 50,
                            })
                            .await;
                    }
                    state.status_banner = Some(if next_inc {
                        "Showing invalidated history".to_owned()
                    } else {
                        "Active facts only".to_owned()
                    });
                }
                KeyCode::Char('a') => {
                    state.modal = Modal::Memory {
                        query,
                        selected: clamped,
                        include_invalidated,
                        mode: MemoryModalMode::Remember {
                            subject: String::new(),
                            predicate: String::new(),
                            object: String::new(),
                            field: 0,
                            scope: None,
                        },
                    };
                }
                KeyCode::Char('t') => {
                    let next = !state.auto_confirm_memory;
                    state.auto_confirm_memory = next;
                    if !state.demo_mode
                        && let Some(tx) = client_tx
                    {
                        let _ = tx
                            .send(ClientFrame::SetAutoConfirm {
                                memory: next,
                                evolution: state.auto_confirm_evolution,
                            })
                            .await;
                    }
                    state.status_banner = Some(if next {
                        "Memory auto-confirm: ON".to_owned()
                    } else {
                        "Memory auto-confirm: OFF".to_owned()
                    });
                }
                KeyCode::Char('/') => {
                    state.modal = Modal::Memory {
                        query,
                        selected: 0,
                        include_invalidated,
                        mode: MemoryModalMode::Filter,
                    };
                }
                KeyCode::Char('D') => {
                    let target = state
                        .visible_memory_facts(&query, include_invalidated)
                        .get(clamped)
                        .map(|f| {
                            (
                                f.id,
                                format!("{} · {} → {}", f.subject, f.predicate, f.object),
                            )
                        });
                    if let Some((fact_id, label)) = target {
                        state.modal = Modal::Memory {
                            query,
                            selected: clamped,
                            include_invalidated,
                            mode: MemoryModalMode::ConfirmForget {
                                fact_id,
                                label,
                                from_review: false,
                            },
                        };
                    }
                }
                KeyCode::Char(c @ ('e' | 'E')) => {
                    let format = if c == 'e' {
                        MemoryExportFormat::Markdown
                    } else {
                        MemoryExportFormat::Json
                    };
                    if state.demo_mode {
                        let export = state.demo_memory_export(format);
                        state.status_banner = Some(format!(
                            "Demo: would export {} facts to {}",
                            export.fact_count, export.filename
                        ));
                    } else if let Some(tx) = client_tx {
                        let _ = tx
                            .send(ClientFrame::ExportMemory {
                                bot_id: None,
                                include_invalidated: true,
                                format,
                            })
                            .await;
                        state.status_banner =
                            Some(format!("Exporting memory as {}…", format.as_str()));
                    }
                }
                KeyCode::Char('o') => {
                    let source = state
                        .visible_memory_facts(&query, include_invalidated)
                        .get(clamped)
                        .map(|f| (f.source_session_id, f.source_seq));
                    match source {
                        Some((Some(sid), seq)) => match state.find_session(sid).map(|s| s.bot_id) {
                            Some(bot_id) => {
                                super::modals_core::open_session_at(
                                    bot_id,
                                    sid,
                                    seq.unwrap_or(0),
                                    state,
                                    client_tx,
                                )
                                .await;
                                state.status_banner =
                                    Some("Opened the message this fact came from".to_owned());
                            }
                            None => {
                                state.status_banner = Some(
                                    "The thread this fact came from no longer exists".to_owned(),
                                );
                            }
                        },
                        Some((None, _)) => {
                            state.status_banner =
                                Some("This fact was added by hand (no source message)".to_owned());
                        }
                        None => {}
                    }
                }
                KeyCode::Char('R') => {
                    if state.demo_mode {
                        state.memory_review = Some(state.demo_memory_review());
                    } else if let Some(tx) = client_tx {
                        let _ = tx.send(ClientFrame::ReviewMemory { bot_id: None }).await;
                        state.status_banner = Some("Reviewing memory…".to_owned());
                    }
                    state.modal = Modal::Memory {
                        query,
                        selected: clamped,
                        include_invalidated,
                        mode: MemoryModalMode::Review { selected: 0 },
                    };
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    let mut next_q = query;
                    next_q.push(c);
                    state.modal = Modal::Memory {
                        query: next_q.clone(),
                        selected: 0,
                        include_invalidated,
                        mode: MemoryModalMode::Filter,
                    };
                    trigger_memory_recall(next_q, state, client_tx).await;
                }
                KeyCode::Backspace if !query.is_empty() => {
                    let mut next_q = query;
                    next_q.pop();
                    state.modal = Modal::Memory {
                        query: next_q.clone(),
                        selected: 0,
                        include_invalidated,
                        mode: MemoryModalMode::Filter,
                    };
                    trigger_memory_recall(next_q, state, client_tx).await;
                }
                _ => {}
            }
        }
        MemoryModalMode::History { subject, scroll } => match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                state.modal = Modal::Memory {
                    query,
                    selected,
                    include_invalidated,
                    mode: MemoryModalMode::History {
                        subject,
                        scroll: scroll.saturating_sub(1),
                    },
                };
            }
            KeyCode::Down | KeyCode::Char('j') => {
                state.modal = Modal::Memory {
                    query,
                    selected,
                    include_invalidated,
                    mode: MemoryModalMode::History {
                        subject,
                        scroll: scroll.saturating_add(1),
                    },
                };
            }
            KeyCode::PageUp => {
                state.modal = Modal::Memory {
                    query,
                    selected,
                    include_invalidated,
                    mode: MemoryModalMode::History {
                        subject,
                        scroll: scroll.saturating_sub(8),
                    },
                };
            }
            KeyCode::PageDown => {
                state.modal = Modal::Memory {
                    query,
                    selected,
                    include_invalidated,
                    mode: MemoryModalMode::History {
                        subject,
                        scroll: scroll.saturating_add(8),
                    },
                };
            }
            KeyCode::Char('h') => {
                state.modal = Modal::Memory {
                    query,
                    selected,
                    include_invalidated,
                    mode: MemoryModalMode::Browse,
                };
            }
            _ => {}
        },
        MemoryModalMode::Review {
            selected: review_sel,
        } => {
            let items: Vec<(Uuid, String)> = state
                .memory_review
                .as_ref()
                .map(|r| {
                    r.items
                        .iter()
                        .map(|i| {
                            (
                                i.fact.id,
                                format!(
                                    "{} · {} → {}",
                                    i.fact.subject, i.fact.predicate, i.fact.object
                                ),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default();
            let clamped = review_sel.min(items.len().saturating_sub(1));
            let current = items.get(clamped).cloned();
            let mut next_mode = MemoryModalMode::Review { selected: clamped };
            match key.code {
                KeyCode::Up | KeyCode::Char('k') => {
                    next_mode = MemoryModalMode::Review {
                        selected: clamped.saturating_sub(1),
                    };
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    next_mode = MemoryModalMode::Review {
                        selected: (clamped + 1).min(items.len().saturating_sub(1)),
                    };
                }
                KeyCode::Char('c') => {
                    if let Some((fact_id, _)) = current {
                        if !state.demo_mode
                            && let Some(tx) = client_tx
                        {
                            let _ = tx.send(ClientFrame::ConfirmMemory { fact_id }).await;
                        }
                        state.resolve_memory_review_item(fact_id);
                        state.status_banner = Some("Kept and confirmed".to_owned());
                    }
                }
                KeyCode::Char('x') => {
                    if let Some((fact_id, _)) = current {
                        if !state.demo_mode
                            && let Some(tx) = client_tx
                        {
                            let _ = tx
                                .send(ClientFrame::InvalidateMemory {
                                    fact_id,
                                    reason: Some("outdated (memory review)".to_owned()),
                                })
                                .await;
                        }
                        state.resolve_memory_review_item(fact_id);
                        state.status_banner = Some("Marked outdated (history kept)".to_owned());
                    }
                }
                KeyCode::Char('D') => {
                    if let Some((fact_id, label)) = current {
                        next_mode = MemoryModalMode::ConfirmForget {
                            fact_id,
                            label,
                            from_review: true,
                        };
                    }
                }
                KeyCode::Char('r') => {
                    if state.demo_mode {
                        state.memory_review = Some(state.demo_memory_review());
                    } else if let Some(tx) = client_tx {
                        let _ = tx.send(ClientFrame::ReviewMemory { bot_id: None }).await;
                    }
                }
                _ => {}
            }
            state.modal = Modal::Memory {
                query,
                selected,
                include_invalidated,
                mode: next_mode,
            };
        }
        MemoryModalMode::ConfirmForget {
            fact_id,
            from_review,
            ..
        } => {
            if matches!(key.code, KeyCode::Char('y')) {
                if state.demo_mode {
                    let mut chain = vec![fact_id];
                    if let Some(f) = state.memory_facts.iter().find(|f| f.id == fact_id) {
                        let (subject, predicate) = (f.subject.clone(), f.predicate.clone());
                        chain = state
                            .memory_facts
                            .iter()
                            .filter(|g| g.subject == subject && g.predicate == predicate)
                            .map(|g| g.id)
                            .collect();
                    }
                    state.forget_memory_facts(&chain);
                } else if let Some(tx) = client_tx {
                    let _ = tx
                        .send(ClientFrame::ForgetMemory {
                            fact_id,
                            confirm: true,
                        })
                        .await;
                    state.status_banner = Some("Deleting permanently…".to_owned());
                }
            } else {
                state.status_banner = Some("Kept; nothing was deleted".to_owned());
            }
            state.modal = Modal::Memory {
                query,
                selected,
                include_invalidated,
                mode: if from_review {
                    MemoryModalMode::Review { selected: 0 }
                } else {
                    MemoryModalMode::Browse
                },
            };
        }
        MemoryModalMode::Filter => {
            let mut next_q = query;
            let mut next_sel = selected;
            let mut query_changed = false;
            let mut back_to_browse = false;
            let count = state
                .visible_memory_facts(&next_q, include_invalidated)
                .len();
            match key.code {
                KeyCode::Up => next_sel = next_sel.saturating_sub(1),
                KeyCode::Down => {
                    if next_sel + 1 < count {
                        next_sel += 1;
                    }
                }
                KeyCode::Enter => {
                    back_to_browse = true;
                    if !next_q.trim().is_empty() {
                        query_changed = true;
                    }
                }
                KeyCode::Backspace => {
                    next_q.pop();
                    next_sel = 0;
                    query_changed = true;
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    next_q.push(c);
                    next_sel = 0;
                    query_changed = true;
                }
                _ => {}
            }
            state.modal = Modal::Memory {
                query: next_q.clone(),
                selected: next_sel,
                include_invalidated,
                mode: if back_to_browse {
                    MemoryModalMode::Browse
                } else {
                    MemoryModalMode::Filter
                },
            };
            if query_changed {
                trigger_memory_recall(next_q, state, client_tx).await;
            }
        }
        MemoryModalMode::Remember { .. } => {
            let mut submitted: Option<(String, String, String, Option<Uuid>)> = None;
            let bot_ids: Vec<Uuid> = state.bots.iter().map(|b| b.id).collect();
            if let Modal::Memory {
                mode:
                    MemoryModalMode::Remember {
                        subject,
                        predicate,
                        object,
                        field,
                        scope,
                    },
                ..
            } = &mut state.modal
            {
                match key.code {
                    KeyCode::Tab | KeyCode::Down => *field = (*field + 1) % 4,
                    KeyCode::BackTab | KeyCode::Up => *field = (*field + 3) % 4,
                    KeyCode::Left | KeyCode::Right | KeyCode::Char(' ') if *field == 3 => {
                        *scope = cycle_scope(*scope, &bot_ids, key.code == KeyCode::Left);
                    }
                    KeyCode::Enter => {
                        let s = subject.trim().to_owned();
                        let p = predicate.trim().to_owned();
                        let o = object.trim().to_owned();
                        if !s.is_empty() && !p.is_empty() && !o.is_empty() {
                            submitted = Some((s, p, o, *scope));
                        }
                    }
                    KeyCode::Backspace => match *field {
                        0 => {
                            subject.pop();
                        }
                        1 => {
                            predicate.pop();
                        }
                        2 => {
                            object.pop();
                        }
                        _ => {}
                    },
                    KeyCode::Char(c) => match *field {
                        0 => subject.push(c),
                        1 => predicate.push(c),
                        2 => object.push(c),
                        _ => {}
                    },
                    _ => {}
                }
            }
            if let Some((subject, predicate, object, bot_id)) = submitted {
                let spec = RememberFactSpec {
                    bot_id,
                    subject: subject.clone(),
                    predicate: predicate.clone(),
                    object: object.clone(),
                    valid_from: None,
                    source_session_id: state.selected_session_id,
                    source_seq: None,
                    epistemic: EpistemicState::Confirmed,
                    base_salience: None,
                };
                if state.demo_mode {
                    let now = chrono::Utc::now();
                    state.memory_facts.insert(
                        0,
                        MemoryFact {
                            id: Uuid::new_v4(),
                            bot_id,
                            subject: subject.clone(),
                            predicate,
                            object,
                            valid_from: now,
                            valid_until: None,
                            observed_at: now,
                            source_session_id: state.selected_session_id,
                            source_seq: None,
                            epistemic: EpistemicState::Confirmed,
                            base_salience: 0.8,
                            access_count: 1,
                            superseded_by: None,
                            invalidation_reason: None,
                        },
                    );
                    state.recompute_memory_stats();
                    state.status_banner = Some(format!("Remembered `{subject}`"));
                } else if let Some(tx) = client_tx {
                    let _ = tx.send(ClientFrame::RememberMemory { spec }).await;
                    state.status_banner = Some(format!("Remembering `{subject}`…"));
                }
                state.modal = Modal::Memory {
                    query,
                    selected: 0,
                    include_invalidated,
                    mode: MemoryModalMode::Browse,
                };
            }
        }
    }
}

/// Next scope of a new fact: shared → each bot in turn → shared (`back` goes the other way).
pub(super) fn cycle_scope(scope: Option<Uuid>, bots: &[Uuid], back: bool) -> Option<Uuid> {
    let mut order: Vec<Option<Uuid>> = vec![None];
    order.extend(bots.iter().copied().map(Some));
    let pos = order.iter().position(|s| *s == scope).unwrap_or(0);
    let next = if back {
        (pos + order.len() - 1) % order.len()
    } else {
        (pos + 1) % order.len()
    };
    order[next]
}

async fn handle_rooms_modal_key(
    selected: usize,
    input: String,
    mode: RoomsModalMode,
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    match mode {
        RoomsModalMode::Chat => {
            let room_count = state.rooms.len();
            let clamped = if room_count == 0 {
                0
            } else {
                selected.min(room_count - 1)
            };
            match key.code {
                KeyCode::Up | KeyCode::BackTab => {
                    let next = clamped.saturating_sub(1);
                    state.room_scroll = 0;
                    state.modal = Modal::Rooms {
                        selected: next,
                        input,
                        mode: RoomsModalMode::Chat,
                    };
                    if let (Some(room), Some(tx)) = (state.rooms.get(next), client_tx) {
                        let _ = tx
                            .send(ClientFrame::ListRoomMessages { room_id: room.id })
                            .await;
                    }
                }
                KeyCode::Down | KeyCode::Tab => {
                    let next = if clamped + 1 < room_count {
                        clamped + 1
                    } else {
                        clamped
                    };
                    state.room_scroll = 0;
                    state.modal = Modal::Rooms {
                        selected: next,
                        input,
                        mode: RoomsModalMode::Chat,
                    };
                    if let (Some(room), Some(tx)) = (state.rooms.get(next), client_tx) {
                        let _ = tx
                            .send(ClientFrame::ListRoomMessages { room_id: room.id })
                            .await;
                    }
                }
                KeyCode::PageUp => {
                    state.room_scroll = state.room_scroll.saturating_add(6);
                }
                KeyCode::PageDown => {
                    state.room_scroll = state.room_scroll.saturating_sub(6);
                }
                KeyCode::Char('d') | KeyCode::Delete
                    if input.is_empty() || key.modifiers.contains(KeyModifiers::CONTROL) =>
                {
                    if let Some(room) = state.rooms.get(clamped).cloned() {
                        if state.demo_mode {
                            state.rooms.retain(|r| r.id != room.id);
                            state.room_messages.remove(&room.id);
                            state.status_banner = Some(format!("Deleted room #{}", room.name));
                        } else if let Some(tx) = client_tx {
                            let _ = tx.send(ClientFrame::DeleteRoom { room_id: room.id }).await;
                            state.status_banner = Some(format!("Deleting room #{}…", room.name));
                        }
                        state.room_scroll = 0;
                        let next_sel = clamped.min(state.rooms.len().saturating_sub(1));
                        state.modal = Modal::Rooms {
                            selected: next_sel,
                            input,
                            mode: RoomsModalMode::Chat,
                        };
                    }
                }
                KeyCode::Char('n')
                    if input.is_empty() || key.modifiers.contains(KeyModifiers::CONTROL) =>
                {
                    state.modal = Modal::Rooms {
                        selected: clamped,
                        input,
                        mode: RoomsModalMode::Create {
                            name: String::new(),
                            selected_bots: Vec::new(),
                            bot_cursor: 0,
                            focus_bots: false,
                        },
                    };
                }
                KeyCode::Enter => {
                    let text = input.trim().to_owned();
                    if !text.is_empty()
                        && let Some(room) = state.rooms.get(clamped).cloned()
                    {
                        if state.demo_mode {
                            let list = state.room_messages.entry(room.id).or_default();
                            let next_id = list.iter().map(|m| m.id).max().unwrap_or(0) + 1;
                            list.push(RoomMessage {
                                id: next_id,
                                room_id: room.id,
                                sender: "user".to_owned(),
                                sender_bot_id: None,
                                text,
                                ts: chrono::Utc::now(),
                            });
                            state.status_banner = Some(format!("Sent to #{}", room.name));
                        } else if let Some(tx) = client_tx {
                            let _ = tx
                                .send(ClientFrame::SendRoomMessage {
                                    room_id: room.id,
                                    text,
                                })
                                .await;
                        }
                        state.room_scroll = 0;
                        state.modal = Modal::Rooms {
                            selected: clamped,
                            input: String::new(),
                            mode: RoomsModalMode::Chat,
                        };
                    }
                }
                KeyCode::Backspace => {
                    let mut next_input = input;
                    next_input.pop();
                    state.modal = Modal::Rooms {
                        selected: clamped,
                        input: next_input,
                        mode: RoomsModalMode::Chat,
                    };
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    let mut next_input = input;
                    next_input.push(c);
                    state.modal = Modal::Rooms {
                        selected: clamped,
                        input: next_input,
                        mode: RoomsModalMode::Chat,
                    };
                }
                _ => {}
            }
        }
        RoomsModalMode::Create { .. } => {
            let bot_ids: Vec<Uuid> = state.bots.iter().map(|b| b.id).collect();
            let mut submitted: Option<(String, Vec<Uuid>)> = None;
            if let Modal::Rooms {
                mode:
                    RoomsModalMode::Create {
                        name,
                        selected_bots,
                        bot_cursor,
                        focus_bots,
                    },
                ..
            } = &mut state.modal
            {
                match key.code {
                    KeyCode::Tab | KeyCode::BackTab => {
                        *focus_bots = !*focus_bots;
                    }
                    KeyCode::Down => {
                        if !*focus_bots {
                            *focus_bots = true;
                        } else if *bot_cursor + 1 < bot_ids.len() {
                            *bot_cursor += 1;
                        }
                    }
                    KeyCode::Up => {
                        if *focus_bots {
                            if *bot_cursor == 0 {
                                *focus_bots = false;
                            } else {
                                *bot_cursor -= 1;
                            }
                        }
                    }
                    KeyCode::Char(' ') if *focus_bots || name.is_empty() => {
                        if let Some(&bid) = bot_ids.get(*bot_cursor) {
                            if let Some(pos) = selected_bots.iter().position(|id| *id == bid) {
                                selected_bots.remove(pos);
                            } else {
                                selected_bots.push(bid);
                            }
                        }
                    }
                    KeyCode::Enter => {
                        let trimmed = name.trim().to_owned();
                        if !trimmed.is_empty() {
                            let bots_to_use = if selected_bots.is_empty() {
                                bot_ids.iter().copied().take(1).collect()
                            } else {
                                selected_bots.clone()
                            };
                            submitted = Some((trimmed, bots_to_use));
                        }
                    }
                    KeyCode::Backspace if !*focus_bots => {
                        name.pop();
                    }
                    KeyCode::Char(c) if !*focus_bots => {
                        name.push(c);
                    }
                    _ => {}
                }
            }
            if let Some((room_name, room_bot_ids)) = submitted {
                let next_selected = if state.demo_mode {
                    let now = chrono::Utc::now();
                    let rid = Uuid::new_v4();
                    state.rooms.push(Room {
                        id: rid,
                        name: room_name.clone(),
                        bot_ids: room_bot_ids,
                        created_at: now,
                        updated_at: now,
                    });
                    state.room_messages.entry(rid).or_default();
                    state.status_banner = Some(format!("Room `{room_name}` ready"));
                    state.rooms.len().saturating_sub(1)
                } else {
                    if let Some(tx) = client_tx {
                        let _ = tx
                            .send(ClientFrame::CreateRoom {
                                name: room_name.clone(),
                                bot_ids: room_bot_ids,
                            })
                            .await;
                    }
                    state.status_banner = Some(format!("Creating room `{room_name}`…"));
                    selected
                };
                state.modal = Modal::Rooms {
                    selected: next_selected,
                    input: String::new(),
                    mode: RoomsModalMode::Chat,
                };
            }
        }
    }
}

async fn handle_library_modal_key(
    selected: usize,
    mode: LibraryModalMode,
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    match mode {
        LibraryModalMode::Browse => {
            let len = state.library_items.len();
            let clamped = if len == 0 { 0 } else { selected.min(len - 1) };
            match key.code {
                KeyCode::Up | KeyCode::Char('k') => {
                    state.modal = Modal::Library {
                        selected: clamped.saturating_sub(1),
                        mode: LibraryModalMode::Browse,
                    };
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    let next = if clamped + 1 < len {
                        clamped + 1
                    } else {
                        clamped
                    };
                    state.modal = Modal::Library {
                        selected: next,
                        mode: LibraryModalMode::Browse,
                    };
                }
                KeyCode::Char(' ') => {
                    if let (Some(bot), Some(item)) = (
                        state.active_bot().cloned(),
                        state.library_items.get(clamped).cloned(),
                    ) {
                        let currently_assigned = state.is_library_item_assigned(bot.id, item.id);
                        let next_assigned = !currently_assigned;
                        let entry = state.bot_library.entry(bot.id).or_default();
                        if next_assigned {
                            if !entry.contains(&item.id) {
                                entry.push(item.id);
                            }
                        } else {
                            entry.retain(|id| *id != item.id);
                        }
                        if let Some(tx) = client_tx {
                            let _ = tx
                                .send(ClientFrame::AssignLibraryItem {
                                    bot_id: bot.id,
                                    item_id: item.id,
                                    assigned: next_assigned,
                                })
                                .await;
                        }
                        let verb = if next_assigned {
                            "Assigned"
                        } else {
                            "Unassigned"
                        };
                        state.status_banner = Some(format!("{verb} `{}`", item.name));
                    }
                }
                KeyCode::Char('c') => {
                    super::modals_catalog::open_catalog(state, client_tx).await;
                    if let Modal::Library { selected, .. } = &mut state.modal {
                        *selected = clamped;
                    }
                }
                KeyCode::Char('n') => {
                    state.modal = Modal::Library {
                        selected: clamped,
                        mode: LibraryModalMode::Create {
                            kind_idx: 0,
                            name: String::new(),
                            description: String::new(),
                            content: String::new(),
                            field: 0,
                        },
                    };
                }
                KeyCode::Char('i') => {
                    state.modal = Modal::Library {
                        selected: clamped,
                        mode: LibraryModalMode::Install {
                            source_url: String::new(),
                            pinned_sha: String::new(),
                            field: 0,
                        },
                    };
                }
                KeyCode::Char('p') => {
                    if let Some(item) = state.library_items.get(clamped).cloned() {
                        let meta =
                            state
                                .library_meta
                                .entry(item.id)
                                .or_insert_with(|| LibraryItemMeta {
                                    item_id: item.id,
                                    source_url: None,
                                    pinned_sha: None,
                                    requires_bins: Vec::new(),
                                    requires_env: Vec::new(),
                                    requires_os: Vec::new(),
                                    pinned: false,
                                    archived: false,
                                    use_count: 0,
                                    last_used_at: None,
                                    eligible: true,
                                    missing_requirements: Vec::new(),
                                });
                        meta.pinned = !meta.pinned;
                        let next_pinned = meta.pinned;
                        if !state.demo_mode
                            && let Some(tx) = client_tx
                        {
                            let _ = tx
                                .send(ClientFrame::CurateLibraryItem {
                                    item_id: item.id,
                                    pinned: Some(next_pinned),
                                    archived: None,
                                })
                                .await;
                        }
                        let verb = if next_pinned { "Pinned" } else { "Unpinned" };
                        state.status_banner = Some(format!("{verb} `{}`", item.name));
                    }
                }
                KeyCode::Char('x') => {
                    if let Some(item) = state.library_items.get(clamped).cloned() {
                        let meta =
                            state
                                .library_meta
                                .entry(item.id)
                                .or_insert_with(|| LibraryItemMeta {
                                    item_id: item.id,
                                    source_url: None,
                                    pinned_sha: None,
                                    requires_bins: Vec::new(),
                                    requires_env: Vec::new(),
                                    requires_os: Vec::new(),
                                    pinned: false,
                                    archived: false,
                                    use_count: 0,
                                    last_used_at: None,
                                    eligible: true,
                                    missing_requirements: Vec::new(),
                                });
                        meta.archived = !meta.archived;
                        let next_archived = meta.archived;
                        if !state.demo_mode
                            && let Some(tx) = client_tx
                        {
                            let _ = tx
                                .send(ClientFrame::CurateLibraryItem {
                                    item_id: item.id,
                                    pinned: None,
                                    archived: Some(next_archived),
                                })
                                .await;
                        }
                        let verb = if next_archived {
                            "Archived"
                        } else {
                            "Restored"
                        };
                        state.status_banner = Some(format!("{verb} `{}`", item.name));
                    }
                }
                KeyCode::Char('d') | KeyCode::Delete => {
                    if let Some(item) = state.library_items.get(clamped).cloned() {
                        if state.demo_mode {
                            state.library_items.retain(|i| i.id != item.id);
                            state.library_meta.remove(&item.id);
                            for ids in state.bot_library.values_mut() {
                                ids.retain(|id| *id != item.id);
                            }
                            state.status_banner = Some(format!("Deleted `{}`", item.name));
                        } else if let Some(tx) = client_tx {
                            let _ = tx
                                .send(ClientFrame::DeleteLibraryItem { item_id: item.id })
                                .await;
                        }
                    }
                }
                _ => {}
            }
        }
        LibraryModalMode::Catalog {
            selected: catalog_selected,
        } => {
            super::modals_catalog::handle_catalog_key(
                selected,
                catalog_selected,
                key,
                state,
                client_tx,
            )
            .await;
        }
        LibraryModalMode::Create { .. } => {
            let mut should_submit = false;
            if let Modal::Library {
                mode:
                    LibraryModalMode::Create {
                        kind_idx,
                        name,
                        description,
                        content,
                        field,
                    },
                ..
            } = &mut state.modal
            {
                match key.code {
                    KeyCode::Tab | KeyCode::Down => *field = (*field + 1) % 4,
                    KeyCode::BackTab | KeyCode::Up => *field = (*field + 3) % 4,
                    KeyCode::Left if *field == 0 => {
                        *kind_idx = (*kind_idx + LIBRARY_KIND_CHOICES.len() - 1)
                            % LIBRARY_KIND_CHOICES.len();
                    }
                    KeyCode::Right if *field == 0 => {
                        *kind_idx = (*kind_idx + 1) % LIBRARY_KIND_CHOICES.len();
                    }
                    KeyCode::Enter => {
                        should_submit = true;
                    }
                    KeyCode::Backspace => match *field {
                        1 => {
                            name.pop();
                        }
                        2 => {
                            description.pop();
                        }
                        3 => {
                            content.pop();
                        }
                        _ => {}
                    },
                    KeyCode::Char(c) => match *field {
                        1 => name.push(c),
                        2 => description.push(c),
                        3 => content.push(c),
                        _ => {}
                    },
                    _ => {}
                }
            }
            if should_submit {
                if let Some(spec) = state.build_create_library_item_spec() {
                    let label = spec.name.clone();
                    add_library_item_now(spec, &label, state, client_tx).await;
                    state.modal = Modal::Library {
                        selected,
                        mode: LibraryModalMode::Browse,
                    };
                } else {
                    state.status_banner = Some("Name and content required".to_owned());
                }
            }
        }
        LibraryModalMode::Install { .. } => {
            let mut submitted: Option<(String, Option<String>)> = None;
            if let Modal::Library {
                mode:
                    LibraryModalMode::Install {
                        source_url,
                        pinned_sha,
                        field,
                    },
                ..
            } = &mut state.modal
            {
                match key.code {
                    KeyCode::Tab | KeyCode::Down | KeyCode::BackTab | KeyCode::Up => {
                        *field = (*field + 1) % 2;
                    }
                    KeyCode::Enter => {
                        let url = source_url.trim().to_owned();
                        let sha = pinned_sha.trim().to_owned();
                        if !url.is_empty() {
                            submitted = Some((url, (!sha.is_empty()).then_some(sha)));
                        }
                    }
                    KeyCode::Backspace => match *field {
                        0 => {
                            source_url.pop();
                        }
                        1 => {
                            pinned_sha.pop();
                        }
                        _ => {}
                    },
                    KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                        match *field {
                            0 => source_url.push(c),
                            1 => pinned_sha.push(c),
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
            if let Some((source_url, pinned_sha)) = submitted {
                if state.demo_mode {
                    let item_id = Uuid::new_v4();
                    let derived_name = source_url
                        .trim_end_matches('/')
                        .rsplit('/')
                        .find(|seg| !seg.is_empty() && !seg.eq_ignore_ascii_case("skill.md"))
                        .unwrap_or("portable-skill")
                        .trim_end_matches(".git")
                        .to_owned();
                    state.library_items.push(LibraryItem {
                        id: item_id,
                        kind: LibraryItemKind::Skill,
                        name: derived_name.clone(),
                        description: format!("Installed from {source_url}"),
                        content: format!("Source: {source_url}"),
                        created_at: chrono::Utc::now(),
                    });
                    state.library_meta.insert(
                        item_id,
                        LibraryItemMeta {
                            item_id,
                            source_url: Some(source_url.clone()),
                            pinned_sha,
                            requires_bins: Vec::new(),
                            requires_env: Vec::new(),
                            requires_os: Vec::new(),
                            pinned: false,
                            archived: false,
                            use_count: 0,
                            last_used_at: None,
                            eligible: true,
                            missing_requirements: Vec::new(),
                        },
                    );
                    state.status_banner = Some(format!("Installed skill `{derived_name}`"));
                } else if let Some(tx) = client_tx {
                    let _ = tx
                        .send(ClientFrame::InstallLibrarySkill {
                            source_url: source_url.clone(),
                            pinned_sha,
                        })
                        .await;
                    state.status_banner = Some(format!("Installing skill from {source_url}…"));
                }
                state.modal = Modal::Library {
                    selected,
                    mode: LibraryModalMode::Browse,
                };
            }
        }
    }
}

async fn handle_hosts_modal_key(
    selected: usize,
    mode: HostsModalMode,
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    match mode {
        HostsModalMode::Browse => {
            let peers = state.effective_remote_hosts();
            let rows = state.host_browse_rows();
            let clamped = if rows.is_empty() {
                0
            } else {
                selected.min(rows.len() - 1)
            };
            match key.code {
                KeyCode::Up | KeyCode::Char('k') => {
                    state.modal = Modal::Hosts {
                        selected: clamped.saturating_sub(1),
                        mode: HostsModalMode::Browse,
                    };
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    let next = if clamped + 1 < rows.len() {
                        clamped + 1
                    } else {
                        clamped
                    };
                    state.modal = Modal::Hosts {
                        selected: next,
                        mode: HostsModalMode::Browse,
                    };
                }
                KeyCode::Char('a') => {
                    state.modal = Modal::Hosts {
                        selected: clamped,
                        mode: HostsModalMode::AddHost {
                            name: String::new(),
                            ws_url: "ws://".to_owned(),
                            tailscale_name: String::new(),
                            auth_token_env: String::new(),
                            field: 0,
                        },
                    };
                }
                KeyCode::Char('t') => {
                    if let Some(row) = rows.get(clamped).copied() {
                        let peer_idx = match row {
                            HostBrowseRow::Peer(p) => p,
                            HostBrowseRow::RemoteBot { peer_idx, .. } => peer_idx,
                        };
                        if let Some(peer) = peers.get(peer_idx) {
                            let existing = state
                                .host_auth_envs
                                .get(&peer.host.id)
                                .cloned()
                                .unwrap_or_default();
                            state.modal = Modal::Hosts {
                                selected: clamped,
                                mode: HostsModalMode::SetAuth {
                                    host_id: peer.host.id,
                                    host_name: peer.host.name.clone(),
                                    auth_token_env: existing,
                                },
                            };
                        }
                    }
                }
                KeyCode::Enter => {
                    if let Some(row) = rows.get(clamped).copied() {
                        let (peer_idx, bot_idx) = match row {
                            HostBrowseRow::Peer(p) => (p, 0),
                            HostBrowseRow::RemoteBot { peer_idx, bot_idx } => (peer_idx, bot_idx),
                        };
                        if let Some(peer) = peers.get(peer_idx) {
                            if !peer.connected {
                                state.status_banner =
                                    Some(format!("Host `{}` is offline", peer.host.name));
                            } else if let Some(bot) = peer.bots.get(bot_idx) {
                                let host_name = peer.host.name.clone();
                                let bot_id = bot.id;
                                let bot_name = bot.name.clone();
                                if let Some(tx) = client_tx {
                                    let _ = tx
                                        .send(ClientFrame::RemoteListSessions {
                                            host_name: host_name.clone(),
                                            bot_id,
                                        })
                                        .await;
                                }
                                let cached_sid = state
                                    .remote_sessions
                                    .get(&(host_name.clone(), bot_id))
                                    .and_then(|list| {
                                        list.iter()
                                            .find(|s| s.kind == SessionKind::Main)
                                            .or_else(|| list.first())
                                            .map(|s| s.id)
                                    });
                                if let Some(sid) = cached_sid {
                                    state.active_remote =
                                        Some((host_name.clone(), bot_name.clone(), sid));
                                    state.pending_remote_connect = None;
                                    state.scroll_offset = 0;
                                    if let Some(tx) = client_tx {
                                        let after_seq = state.last_seq_for_session(sid);
                                        let _ = tx
                                            .send(ClientFrame::RemoteSubscribe {
                                                host_name: host_name.clone(),
                                                session_id: sid,
                                                after_seq,
                                                tail: Some(hespa_proto::DEFAULT_HISTORY_TAIL),
                                            })
                                            .await;
                                    }
                                    state.status_banner =
                                        Some(format!("Streaming {bot_name}@{host_name}"));
                                } else {
                                    state.pending_remote_connect =
                                        Some((host_name.clone(), bot_id, bot_name.clone()));
                                    state.status_banner =
                                        Some(format!("Connecting to {bot_name}@{host_name}…"));
                                }
                                state.modal = Modal::None;
                                state.focus = Focus::Composer;
                            } else {
                                state.status_banner =
                                    Some(format!("No bots on `{}`", peer.host.name));
                            }
                        }
                    }
                }
                KeyCode::Char('s') => {
                    if let Some(row) = rows.get(clamped).copied() {
                        let (peer_idx, bot_idx) = match row {
                            HostBrowseRow::Peer(p) => (p, 0),
                            HostBrowseRow::RemoteBot { peer_idx, bot_idx } => (peer_idx, bot_idx),
                        };
                        if let Some(peer) = peers.get(peer_idx) {
                            let target_bot = peer
                                .bots
                                .get(bot_idx)
                                .or_else(|| peer.bots.first())
                                .map(|b| b.name.clone())
                                .unwrap_or_default();
                            let start_field = usize::from(!target_bot.is_empty());
                            state.modal = Modal::Hosts {
                                selected: clamped,
                                mode: HostsModalMode::SendMessage {
                                    host_name: peer.host.name.clone(),
                                    bot_name: target_bot,
                                    text: String::new(),
                                    field: start_field,
                                },
                            };
                        }
                    }
                }
                KeyCode::Char('d') | KeyCode::Delete => {
                    if let Some(row) = rows.get(clamped).copied() {
                        let peer_idx = match row {
                            HostBrowseRow::Peer(p) => p,
                            HostBrowseRow::RemoteBot { peer_idx, .. } => peer_idx,
                        };
                        if let Some(peer) = peers.get(peer_idx) {
                            let host_id = peer.host.id;
                            let host_name = peer.host.name.clone();
                            if state.demo_mode {
                                state.hosts.retain(|h| h.id != host_id);
                                state.remote_hosts.retain(|h| h.host.id != host_id);
                                state.status_banner = Some(format!("Removed `{host_name}`"));
                            } else if let Some(tx) = client_tx {
                                let _ = tx.send(ClientFrame::RemoveHost { host_id }).await;
                                let _ = tx.send(ClientFrame::ListRemoteBots).await;
                            }
                        }
                    }
                }
                KeyCode::Char('r') => {
                    if let Some(tx) = client_tx {
                        let _ = tx.send(ClientFrame::ListHosts).await;
                        let _ = tx.send(ClientFrame::ListRemoteBots).await;
                    }
                    state.status_banner = Some("Refreshed hosts".to_owned());
                }
                _ => {}
            }
        }
        HostsModalMode::AddHost { .. } => {
            let mut submitted: Option<(String, String, Option<String>, Option<String>)> = None;
            if let Modal::Hosts {
                mode:
                    HostsModalMode::AddHost {
                        name,
                        ws_url,
                        tailscale_name,
                        auth_token_env,
                        field,
                    },
                ..
            } = &mut state.modal
            {
                match key.code {
                    KeyCode::Tab | KeyCode::Down => *field = (*field + 1) % 4,
                    KeyCode::BackTab | KeyCode::Up => *field = (*field + 3) % 4,
                    KeyCode::Enter => {
                        let n = name.trim().to_owned();
                        let u = ws_url.trim().to_owned();
                        let ts = tailscale_name.trim().to_owned();
                        let env_var = auth_token_env.trim().to_owned();
                        if !n.is_empty() && !u.is_empty() {
                            submitted = Some((
                                n,
                                u,
                                (!ts.is_empty()).then_some(ts),
                                (!env_var.is_empty()).then_some(env_var),
                            ));
                        }
                    }
                    KeyCode::Backspace => match *field {
                        0 => {
                            name.pop();
                        }
                        1 => {
                            ws_url.pop();
                        }
                        2 => {
                            tailscale_name.pop();
                        }
                        3 => {
                            auth_token_env.pop();
                        }
                        _ => {}
                    },
                    KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                        match *field {
                            0 => name.push(c),
                            1 => ws_url.push(c),
                            2 => tailscale_name.push(c),
                            3 => auth_token_env.push(c),
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
            if let Some((name, ws_url, tailscale_name, auth_token_env)) = submitted {
                if state.demo_mode {
                    let host_id = Uuid::new_v4();
                    let node = HostNode {
                        id: host_id,
                        name: name.clone(),
                        ws_url,
                        tailscale_name,
                        created_at: chrono::Utc::now(),
                        auth_token_env: auth_token_env.clone(),
                    };
                    if let Some(env_var) = auth_token_env {
                        state.host_auth_envs.insert(host_id, env_var);
                    }
                    state.hosts.push(node.clone());
                    state.remote_hosts.push(RemoteHostState {
                        host: node,
                        connected: false,
                        bots: Vec::new(),
                        error: None,
                    });
                    state.status_banner = Some(format!("Added host `{name}`"));
                } else if let Some(tx) = client_tx {
                    if let Some(env_var) = auth_token_env {
                        state.pending_host_auth = Some((name.clone(), env_var));
                    }
                    let _ = tx
                        .send(ClientFrame::AddHost {
                            name: name.clone(),
                            ws_url,
                            tailscale_name,
                        })
                        .await;
                    let _ = tx.send(ClientFrame::ListRemoteBots).await;
                    state.status_banner = Some(format!("Added host `{name}`"));
                }
                state.modal = Modal::Hosts {
                    selected,
                    mode: HostsModalMode::Browse,
                };
            }
        }
        HostsModalMode::SetAuth { .. } => {
            let mut submitted: Option<(Uuid, String, Option<String>)> = None;
            if let Modal::Hosts {
                mode:
                    HostsModalMode::SetAuth {
                        host_id,
                        host_name,
                        auth_token_env,
                    },
                ..
            } = &mut state.modal
            {
                match key.code {
                    KeyCode::Enter => {
                        let env_var = auth_token_env.trim().to_owned();
                        submitted = Some((
                            *host_id,
                            host_name.clone(),
                            (!env_var.is_empty()).then_some(env_var),
                        ));
                    }
                    KeyCode::Backspace => {
                        auth_token_env.pop();
                    }
                    KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                        auth_token_env.push(c);
                    }
                    _ => {}
                }
            }
            if let Some((host_id, host_name, auth_token_env)) = submitted {
                if let Some(env_var) = auth_token_env.clone() {
                    state.host_auth_envs.insert(host_id, env_var.clone());
                    state.status_banner = Some(format!("Auth env for `{host_name}` → {env_var}"));
                } else {
                    state.host_auth_envs.remove(&host_id);
                    state.status_banner = Some(format!("Cleared auth env for `{host_name}`"));
                }
                if !state.demo_mode
                    && let Some(tx) = client_tx
                {
                    let _ = tx
                        .send(ClientFrame::SetHostAuth {
                            host_id,
                            auth_token_env,
                        })
                        .await;
                }
                state.modal = Modal::Hosts {
                    selected,
                    mode: HostsModalMode::Browse,
                };
            }
        }
        HostsModalMode::SendMessage { .. } => {
            let mut submitted: Option<(String, String, String)> = None;
            if let Modal::Hosts {
                mode:
                    HostsModalMode::SendMessage {
                        host_name,
                        bot_name,
                        text,
                        field,
                    },
                ..
            } = &mut state.modal
            {
                match key.code {
                    KeyCode::Tab | KeyCode::Down | KeyCode::BackTab | KeyCode::Up => {
                        *field = (*field + 1) % 2;
                    }
                    KeyCode::Enter => {
                        let b = bot_name.trim().to_owned();
                        let t = text.trim().to_owned();
                        if !b.is_empty() && !t.is_empty() {
                            submitted = Some((host_name.clone(), b, t));
                        }
                    }
                    KeyCode::Backspace => match *field {
                        0 => {
                            bot_name.pop();
                        }
                        1 => {
                            text.pop();
                        }
                        _ => {}
                    },
                    KeyCode::Char(c) => match *field {
                        0 => bot_name.push(c),
                        1 => text.push(c),
                        _ => {}
                    },
                    _ => {}
                }
            }
            if let Some((host_name, bot_name, text)) = submitted {
                if let Some(tx) = client_tx {
                    let _ = tx
                        .send(ClientFrame::SendRemoteMessage {
                            host_name: host_name.clone(),
                            bot_name: bot_name.clone(),
                            text,
                        })
                        .await;
                }
                state.status_banner = Some(format!("Sent to {bot_name}@{host_name}"));
                state.modal = Modal::Hosts {
                    selected,
                    mode: HostsModalMode::Browse,
                };
            }
        }
    }
}

async fn handle_knowledge_modal_key(
    query: String,
    selected: usize,
    scroll: u16,
    mode: KnowledgeModalMode,
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    handle_knowledge_modal_key_inner(query, selected, scroll, mode, key, state, client_tx).await;
    request_selected_knowledge(state, client_tx).await;
}

/// Vault notes are listed without their text: fetch the selected one once.
async fn request_selected_knowledge(
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let Modal::Knowledge {
        query, selected, ..
    } = &state.modal
    else {
        return;
    };
    let name = {
        let docs = state.filtered_knowledge_docs(query);
        let idx = (*selected).min(docs.len().saturating_sub(1));
        match docs.get(idx) {
            Some(doc) if doc.truncated => doc.name.clone(),
            _ => return,
        }
    };
    if let Some(tx) = client_tx
        && state.knowledge_reads_requested.insert(name.clone())
    {
        let _ = tx.send(ClientFrame::ReadKnowledge { name }).await;
    }
}

async fn handle_knowledge_modal_key_inner(
    query: String,
    selected: usize,
    scroll: u16,
    mode: KnowledgeModalMode,
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    match mode {
        KnowledgeModalMode::Browse => {
            let docs = state.filtered_knowledge_docs(&query);
            let count = docs.len();
            let clamped = if count == 0 {
                0
            } else {
                selected.min(count - 1)
            };
            let selected_doc = docs
                .get(clamped)
                .map(|d| (d.name.clone(), d.content.clone()));
            let read_only = docs.get(clamped).is_some_and(|d| !d.source.is_shared());
            if !matches!(key.code, KeyCode::Char('d') | KeyCode::Delete) {
                state.knowledge_armed = None;
            }
            match key.code {
                KeyCode::Up | KeyCode::Char('k') => {
                    state.modal = Modal::Knowledge {
                        query,
                        selected: clamped.saturating_sub(1),
                        scroll: 0,
                        mode: KnowledgeModalMode::Browse,
                    };
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    let next = if clamped + 1 < count {
                        clamped + 1
                    } else {
                        clamped
                    };
                    state.modal = Modal::Knowledge {
                        query,
                        selected: next,
                        scroll: 0,
                        mode: KnowledgeModalMode::Browse,
                    };
                }
                KeyCode::PageDown => {
                    state.modal = Modal::Knowledge {
                        query,
                        selected: clamped,
                        scroll: scroll.saturating_add(8),
                        mode: KnowledgeModalMode::Browse,
                    };
                }
                KeyCode::PageUp => {
                    state.modal = Modal::Knowledge {
                        query,
                        selected: clamped,
                        scroll: scroll.saturating_sub(8),
                        mode: KnowledgeModalMode::Browse,
                    };
                }
                KeyCode::Char('/') => {
                    state.modal = Modal::Knowledge {
                        query,
                        selected: clamped,
                        scroll,
                        mode: KnowledgeModalMode::Filter,
                    };
                }
                KeyCode::Char('n') => {
                    state.modal = Modal::Knowledge {
                        query,
                        selected: clamped,
                        scroll,
                        mode: KnowledgeModalMode::Edit {
                            name: String::new(),
                            content: String::new(),
                            field: 0,
                            original: None,
                        },
                    };
                }
                KeyCode::Char('e') if read_only => {
                    state.status_banner =
                        Some("Vault notes are read-only (edit them in your notes app)".to_owned());
                }
                KeyCode::Char('e') => {
                    if let Some((doc_name, doc_content)) = selected_doc {
                        state.modal = Modal::Knowledge {
                            query,
                            selected: clamped,
                            scroll,
                            mode: KnowledgeModalMode::Edit {
                                original: Some(doc_name.clone()),
                                name: doc_name,
                                content: doc_content,
                                field: 1,
                            },
                        };
                    }
                }
                KeyCode::Char('d') | KeyCode::Delete if read_only => {
                    state.status_banner = Some(
                        "Vault notes are read-only (delete them in your notes app)".to_owned(),
                    );
                }
                KeyCode::Char('d') | KeyCode::Delete => {
                    if let Some((doc_name, _)) = selected_doc {
                        delete_knowledge_doc(doc_name, state, client_tx).await;
                    }
                }
                KeyCode::Char('r') => {
                    if let Some(tx) = client_tx {
                        let _ = tx.send(ClientFrame::ListKnowledge).await;
                    }
                    state.status_banner = Some("Refreshed knowledge base".to_owned());
                }
                _ => {}
            }
        }
        KnowledgeModalMode::Filter => {
            let mut next_q = query;
            let mut next_sel = selected;
            let mut run_search: Option<String> = None;
            let mut back_to_browse = false;
            let count = state.filtered_knowledge_docs(&next_q).len();
            match key.code {
                KeyCode::Up => next_sel = next_sel.saturating_sub(1),
                KeyCode::Down => {
                    if next_sel + 1 < count {
                        next_sel += 1;
                    }
                }
                KeyCode::Enter => {
                    back_to_browse = true;
                    let trimmed = next_q.trim().to_owned();
                    if !trimmed.is_empty() {
                        run_search = Some(trimmed);
                    }
                }
                KeyCode::Backspace => {
                    next_q.pop();
                    next_sel = 0;
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    next_q.push(c);
                    next_sel = 0;
                }
                _ => {}
            }
            state.modal = Modal::Knowledge {
                query: next_q,
                selected: next_sel,
                scroll: 0,
                mode: if back_to_browse {
                    KnowledgeModalMode::Browse
                } else {
                    KnowledgeModalMode::Filter
                },
            };
            if let Some(q) = run_search {
                if let Some(tx) = client_tx {
                    let _ = tx.send(ClientFrame::SearchKnowledge { query: q }).await;
                } else {
                    let hits = state.filtered_knowledge_docs(&q).len();
                    state.status_banner = Some(format!("Knowledge `{q}`: {hits} notes"));
                }
            }
        }
        KnowledgeModalMode::Edit {
            mut name,
            mut content,
            mut field,
            original,
        } => {
            let mut should_save = false;
            match key.code {
                KeyCode::Tab | KeyCode::BackTab => {
                    field = (field + 1) % 2;
                }
                KeyCode::Char('s') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    should_save = true;
                }
                KeyCode::Char('j')
                    if field == 1 && key.modifiers.contains(KeyModifiers::CONTROL) =>
                {
                    content.push('\n');
                }
                KeyCode::Enter if field == 1 && super::is_newline_enter(&key) => {
                    content.push('\n');
                }
                KeyCode::Enter => {
                    should_save = true;
                }
                KeyCode::Backspace => {
                    if field == 0 {
                        name.pop();
                    } else {
                        content.pop();
                    }
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    if field == 0 {
                        name.push(c);
                    } else {
                        content.push(c);
                    }
                }
                _ => {}
            }

            if !should_save {
                // Editing after a "save again to replace" warning asks again.
                state.knowledge_armed = None;
            }
            if should_save {
                let raw_name = name.trim();
                if raw_name.is_empty() {
                    state.status_banner = Some("Filename required".to_owned());
                    state.modal = Modal::Knowledge {
                        query,
                        selected,
                        scroll,
                        mode: KnowledgeModalMode::Edit {
                            name,
                            content,
                            field,
                            original,
                        },
                    };
                    return;
                }
                let final_name = if raw_name.ends_with(".md") {
                    raw_name.to_owned()
                } else {
                    format!("{raw_name}.md")
                };
                let overwrite = match knowledge_save_check(state, &final_name, original.as_deref())
                {
                    Ok(overwrite) => overwrite,
                    Err(banner) => {
                        state.status_banner = Some(banner);
                        state.modal = Modal::Knowledge {
                            query,
                            selected,
                            scroll,
                            mode: KnowledgeModalMode::Edit {
                                name,
                                content,
                                field,
                                original,
                            },
                        };
                        return;
                    }
                };
                if state.demo_mode {
                    let now = chrono::Utc::now();
                    let slug = hespa_proto::knowledge_doc_slug(&final_name).ok();
                    if let Some(existing) = state
                        .knowledge_docs
                        .iter_mut()
                        .find(|d| hespa_proto::knowledge_doc_slug(&d.name).ok() == slug)
                    {
                        existing.content = content;
                        existing.updated_at = now;
                    } else {
                        state.knowledge_docs.push(KnowledgeDoc {
                            name: final_name.clone(),
                            content,
                            updated_at: now,
                            source: hespa_proto::KnowledgeSource::Shared,
                            truncated: false,
                        });
                    }
                    state.status_banner = Some(format!("Saved knowledge note `{final_name}`"));
                } else if let Some(tx) = client_tx {
                    let _ = tx
                        .send(ClientFrame::SaveKnowledge {
                            name: final_name.clone(),
                            content,
                            overwrite,
                        })
                        .await;
                    state.status_banner = Some(format!("Saving `{final_name}`…"));
                }
                state.modal = Modal::Knowledge {
                    query,
                    selected,
                    scroll: 0,
                    mode: KnowledgeModalMode::Browse,
                };
            } else {
                state.modal = Modal::Knowledge {
                    query,
                    selected,
                    scroll,
                    mode: KnowledgeModalMode::Edit {
                        name,
                        content,
                        field,
                        original,
                    },
                };
            }
        }
    }
}

/// Whether saving `name` replaces an existing shared doc (`Ok(true)`), creates one
/// (`Ok(false)`), or must be confirmed first (`Err` with the banner): saving over another
/// doc than the one being edited needs a second Ctrl+S / Enter.
pub(super) fn knowledge_save_check(
    state: &mut AppState,
    name: &str,
    original: Option<&str>,
) -> Result<bool, String> {
    let slug = hespa_proto::knowledge_doc_slug(name)?;
    let exists = state.knowledge_docs.iter().any(|d| {
        d.source.is_shared()
            && hespa_proto::knowledge_doc_slug(&d.name).ok().as_deref() == Some(&slug)
    });
    let same_doc =
        original.and_then(|o| hespa_proto::knowledge_doc_slug(o).ok()) == Some(slug.clone());
    if exists && !same_doc && state.knowledge_armed.as_deref() != Some(slug.as_str()) {
        let banner = format!("`{slug}` already exists: save again to replace it");
        state.knowledge_armed = Some(slug);
        return Err(banner);
    }
    state.knowledge_armed = None;
    Ok(exists)
}

/// `d` in the knowledge list: the first press arms, the second deletes.
async fn delete_knowledge_doc(
    name: String,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    if state.knowledge_armed.as_deref() != Some(name.as_str()) {
        state.status_banner = Some(format!("Press d again to delete `{name}`"));
        state.knowledge_armed = Some(name);
        return;
    }
    state.knowledge_armed = None;
    if state.demo_mode {
        state.knowledge_docs.retain(|d| d.name != name);
        state.status_banner = Some(format!("Deleted `{name}`"));
    } else if let Some(tx) = client_tx {
        state.status_banner = Some(format!("Deleting `{name}`…"));
        let _ = tx.send(ClientFrame::DeleteKnowledge { name }).await;
    }
}

/// Fields of `Modal::DiffView` while one key is handled.
struct DiffViewState {
    session_id: Uuid,
    task_id: Option<Uuid>,
    title: String,
    diff: String,
    scroll: u16,
    selected_file: usize,
    typing_comment: bool,
    comment_input: String,
}

impl DiffViewState {
    fn into_modal(self) -> Modal {
        Modal::DiffView {
            session_id: self.session_id,
            task_id: self.task_id,
            title: self.title,
            diff: self.diff,
            scroll: self.scroll,
            selected_file: self.selected_file,
            typing_comment: self.typing_comment,
            comment_input: self.comment_input,
        }
    }
}

/// Changes the session's review draft and stores it in the daemon (kept locally in
/// demo mode).
async fn update_review_draft(
    session_id: Uuid,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
    change: impl FnOnce(&mut hespa_proto::ReviewDraft),
) {
    let draft = state.review_drafts.entry(session_id).or_default();
    change(draft);
    let snapshot = draft.clone();
    if snapshot.is_empty() {
        state.review_drafts.remove(&session_id);
    }
    if !state.demo_mode
        && let Some(tx) = client_tx
    {
        let _ = tx
            .send(ClientFrame::SaveReviewDraft {
                session_id,
                draft: snapshot,
            })
            .await;
    }
}

async fn handle_diff_view_key(
    mut view: DiffViewState,
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let session_id = view.session_id;
    if view.typing_comment {
        match key.code {
            KeyCode::Enter => {
                let body = view.comment_input.trim().to_owned();
                if !body.is_empty() {
                    let file = state
                        .diff_files
                        .get(view.selected_file)
                        .map_or_else(|| "worktree".to_owned(), |f| f.path.clone());
                    let line = Some(u32::from(view.scroll) + 1);
                    update_review_draft(session_id, state, client_tx, |d| {
                        d.comments.push(hespa_proto::ReviewDraftComment {
                            file,
                            line,
                            side: hespa_proto::ReviewSide::New,
                            body,
                        });
                    })
                    .await;
                    let n = state
                        .review_drafts
                        .get(&session_id)
                        .map_or(0, |d| d.comments.len());
                    state.status_banner = Some(format!(
                        "Added review comment ({n} in the draft — x sends them, u removes the last)"
                    ));
                }
                view.typing_comment = false;
                view.comment_input.clear();
            }
            KeyCode::Esc => {
                view.typing_comment = false;
                view.comment_input.clear();
            }
            KeyCode::Backspace => {
                view.comment_input.pop();
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                view.comment_input.push(c);
            }
            _ => {}
        }
        state.modal = view.into_modal();
        return;
    }

    let active_patch = state
        .diff_files
        .get(view.selected_file)
        .map_or(view.diff.as_str(), |f| f.patch.as_str());
    let total_lines = active_patch.lines().count().min(u16::MAX as usize) as u16;
    let file_count = state.diff_files.len();
    match key.code {
        KeyCode::Up | KeyCode::Char('k') => {
            view.scroll = view.scroll.saturating_sub(1);
        }
        KeyCode::Down | KeyCode::Char('j') => {
            view.scroll = view
                .scroll
                .saturating_add(1)
                .min(total_lines.saturating_sub(1));
        }
        KeyCode::PageUp => {
            view.scroll = view.scroll.saturating_sub(12);
        }
        KeyCode::PageDown => {
            view.scroll = view
                .scroll
                .saturating_add(12)
                .min(total_lines.saturating_sub(1));
        }
        KeyCode::Char('[') | KeyCode::Left if file_count > 1 => {
            view.selected_file = (view.selected_file + file_count - 1) % file_count;
            view.scroll = 0;
        }
        KeyCode::Char(']') | KeyCode::Right | KeyCode::Tab if file_count > 1 => {
            view.selected_file = (view.selected_file + 1) % file_count;
            view.scroll = 0;
        }
        KeyCode::Char('c') => {
            view.typing_comment = true;
            view.comment_input.clear();
        }
        // Mark the file seen (or unseen again) and move on to the next unseen file.
        KeyCode::Char('v') => {
            if let Some(file) = state.diff_files.get(view.selected_file).cloned() {
                let fingerprint = hespa_proto::review_patch_fingerprint(&file.patch);
                let mut now_seen = false;
                update_review_draft(session_id, state, client_tx, |d| {
                    now_seen = d.toggle_seen(&file.path, &fingerprint);
                })
                .await;
                if now_seen {
                    let draft = state.review_drafts.get(&session_id);
                    let next_unseen = (1..file_count)
                        .map(|off| (view.selected_file + off) % file_count)
                        .find(|&i| {
                            state.diff_files.get(i).is_some_and(|f| {
                                !draft.is_some_and(|d| {
                                    d.is_seen(
                                        &f.path,
                                        &hespa_proto::review_patch_fingerprint(&f.patch),
                                    )
                                })
                            })
                        });
                    if let Some(next) = next_unseen {
                        view.selected_file = next;
                        view.scroll = 0;
                    }
                }
                state.status_banner = Some(if now_seen {
                    format!("Marked {} as seen", file.path)
                } else {
                    format!("Marked {} as not seen", file.path)
                });
            }
        }
        KeyCode::Char('u') => {
            let had = state
                .review_drafts
                .get(&session_id)
                .is_some_and(|d| !d.comments.is_empty());
            if had {
                update_review_draft(session_id, state, client_tx, |d| {
                    d.comments.pop();
                })
                .await;
                state.status_banner = Some("Removed the last review comment".to_owned());
            }
        }
        KeyCode::Char('x') => {
            let draft = state
                .review_drafts
                .get(&session_id)
                .cloned()
                .unwrap_or_default();
            if draft.comments.is_empty() && draft.summary.trim().is_empty() {
                state.status_banner = Some("Add a review comment first (c on a line)".to_owned());
            } else if state.demo_mode {
                state.status_banner = Some(format!(
                    "Sent {} review comments (demo)",
                    draft.comments.len()
                ));
                state.review_drafts.remove(&session_id);
                state.modal = Modal::None;
                return;
            } else if let Some(tx) = client_tx {
                let n = draft.comments.len();
                let _ = tx
                    .send(ClientFrame::SubmitReviewComments {
                        session_id,
                        task_id: view.task_id,
                        comments: draft.wire_comments(),
                        summary: draft.summary.trim().to_owned(),
                    })
                    .await;
                state.status_banner = Some(format!("Requested changes with {n} review comment(s)"));
                state.modal = Modal::None;
                return;
            }
        }
        KeyCode::Char('p') => {
            if state.demo_mode {
                state.status_banner = Some("Opened GitHub PR (demo)".to_owned());
            } else if let Some(tx) = client_tx {
                let _ = tx
                    .send(ClientFrame::OpenWorktreePr {
                        session_id,
                        task_id: view.task_id,
                        title: None,
                        body: None,
                    })
                    .await;
                state.status_banner = Some("Pushing branch & opening GitHub PR…".to_owned());
            }
        }
        KeyCode::Char(c @ ('r' | 'm' | 'd')) => {
            let (action, demo_msg, live_msg) = match c {
                'r' => (
                    WorktreeActionKind::RebaseMerge,
                    "Worktree rebased & merged (demo)",
                    "Rebasing & merging worktree…",
                ),
                'm' => (
                    WorktreeActionKind::Merge,
                    "Worktree merged",
                    "Merging worktree…",
                ),
                _ => (
                    WorktreeActionKind::Discard,
                    "Worktree discarded",
                    "Discarding worktree…",
                ),
            };
            if state.demo_mode {
                state.status_banner = Some(demo_msg.to_owned());
                state.modal = Modal::None;
                return;
            } else if let Some(tx) = client_tx {
                let _ = tx
                    .send(ClientFrame::WorktreeAction { session_id, action })
                    .await;
                state.status_banner = Some(live_msg.to_owned());
                state.modal = Modal::None;
                return;
            }
        }
        KeyCode::Char('q') => {
            state.modal = Modal::None;
            return;
        }
        _ => {}
    }
    state.modal = view.into_modal();
}
