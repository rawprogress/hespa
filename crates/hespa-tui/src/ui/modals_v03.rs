//! Feature modal overlays: Inbox, Jobs, Create Job, Memory, War-Rooms, Audit,
//! Checkpoints/Rewind, Worktree Diff, Library, Tailscale Hosts, Knowledge, and Quota.

use hespa_proto::{
    EpistemicState, JobAction, JobDelivery, JobKind, JobRunOutcome, LibraryItemKind, ProposalStatus,
};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph, Wrap};
use unicode_width::UnicodeWidthStr;

use super::widgets::{
    draw_hairline_h, draw_hairline_v, fill_surface, render_braille_sparkline, render_mini_gauge,
};
use super::{
    bot_name_for, centered_rect, format_compact_tokens, modal_block, modal_field, modal_hint,
    modal_selector, truncate,
};
use crate::markdown::{render_markdown_with_width, wrap_lines};

fn workspace_canvas_inner(frame: &mut Frame<'_>, area: Rect, t: &crate::theme::Theme) -> Rect {
    fill_surface(frame, area, t.bg);
    Rect {
        x: area.x.saturating_add(1),
        y: area.y.saturating_add(1),
        width: area.width.saturating_sub(2),
        height: area.height.saturating_sub(1),
    }
}
use crate::app::{
    AppState, HostBrowseRow, HostsModalMode, InboxEntry, JOB_ACTION_CHOICES, JOB_DELIVERY_CHOICES,
    JOB_KIND_CHOICES, JobActionChoice, JobsModalMode, KnowledgeModalMode, LIBRARY_KIND_CHOICES,
    LibraryModalMode, MemoryModalMode, Modal, ROUTINE_PRESET_NAMES, RoomsModalMode,
    engine_short_tag,
};

fn job_action_badge(
    action: &JobAction,
    t: &crate::theme::Theme,
) -> (&'static str, ratatui::style::Color) {
    match action {
        JobAction::BotPrompt => ("Bot", t.accent),
        JobAction::EvolveLayerA => ("Evo-A", t.accent_secondary),
        JobAction::EvolveLayerB { .. } => ("Evo-B", t.accent_secondary),
        JobAction::Backup { .. } => ("Backup", t.success),
        JobAction::PlaybookQueue { .. } => ("Playbook", t.warning),
        JobAction::EpicReport { .. } => ("Report", t.accent),
        JobAction::Reminder => ("Remind", t.accent),
        JobAction::Digest { .. } => ("Digest", t.accent_secondary),
        JobAction::MemoryReview => ("Memory", t.accent_secondary),
    }
}

fn job_delivery_badge(delivery: JobDelivery) -> &'static str {
    match delivery {
        JobDelivery::Silent => "silent",
        JobDelivery::InboxOnOutput => "inbox",
        JobDelivery::InboxAlways => "always",
        JobDelivery::ChannelPush => "channel",
        JobDelivery::Digest => "digest",
    }
}

fn job_delivery_label(delivery: JobDelivery) -> &'static str {
    match delivery {
        JobDelivery::InboxOnOutput => "Inbox on Output",
        JobDelivery::InboxAlways => "Inbox Always",
        JobDelivery::ChannelPush => "Channel Push",
        JobDelivery::Silent => "Silent (Log Only)",
        JobDelivery::Digest => "Digest (collect quietly)",
    }
}

fn job_action_subtitle(job: &hespa_proto::Job) -> String {
    let line = match &job.action {
        JobAction::BotPrompt => job.prompt.clone(),
        JobAction::EvolveLayerA => {
            if job.prompt.trim().is_empty() {
                "Layer-A skill & context reflection (0 LLM tokens when no open friction)".to_owned()
            } else {
                job.prompt.clone()
            }
        }
        JobAction::EvolveLayerB { campaign_id } => {
            let s = campaign_id.to_string();
            format!(
                "Layer-B code archive step · campaign {}",
                &s[..s.len().min(8)]
            )
        }
        JobAction::Backup {
            dest_dir,
            keep_last,
        } => {
            let dest = dest_dir.as_deref().unwrap_or("<data_dir>/backups");
            let keep = keep_last.unwrap_or(7);
            format!("SQLite VACUUM INTO snapshot -> {dest} (keep {keep})")
        }
        JobAction::PlaybookQueue { playbook } => {
            format!("Drain queued sources in playbook `{playbook}`")
        }
        JobAction::EpicReport { board } => match board {
            Some(board) => format!("Epic digest for board `{board}` (0 LLM tokens)"),
            None => "Epic digest for all boards (0 LLM tokens)".to_owned(),
        },
        JobAction::Reminder => job.prompt.clone(),
        JobAction::MemoryReview => {
            "Flag contradicting, low-confidence and stale memory facts (0 LLM tokens)".to_owned()
        }
        JobAction::Digest { summarize } => {
            let base = if *summarize {
                "Bot-summarized digest of new Inbox items"
            } else {
                "Digest of new Inbox items (0 LLM tokens)"
            };
            if job.prompt.trim().is_empty() {
                base.to_owned()
            } else {
                format!("{base} · {}", job.prompt.trim())
            }
        }
    };
    if job.deliver_to.is_empty() {
        line
    } else {
        format!(
            "{line}  → {}",
            hespa_proto::DeliveryTarget::join(&job.deliver_to)
        )
    }
}

fn format_job_run_duration(duration_ms: Option<u64>) -> String {
    match duration_ms {
        None => "-".to_owned(),
        Some(ms) if ms < 1_000 => format!("{ms}ms"),
        Some(ms) if ms < 60_000 => format!("{:.1}s", ms as f64 / 1_000.0),
        Some(ms) => {
            let secs = ms / 1_000;
            format!("{}m{}s", secs / 60, secs % 60)
        }
    }
}

pub(super) fn draw_v03_modal(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let t = &state.theme;

    match &state.modal {
        Modal::Postfach { selected } => {
            let inner = workspace_canvas_inner(frame, area, t);

            let layout = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(4), Constraint::Length(1)])
                .split(inner);

            let entries = state.inbox_entries();
            let selected_idx = (*selected).min(entries.len().saturating_sub(1));
            let row_w = usize::from(layout[0].width);
            let title_w = row_w.saturating_sub(36).max(16);
            let sub_w = row_w.saturating_sub(10).max(20);
            let mut lines: Vec<Line<'static>> = Vec::new();
            let mut selected_line = 0usize;

            if entries.is_empty() {
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    "  All caught up.",
                    Style::default().fg(t.text_muted),
                )));
            } else {
                let mut showed_pairing_hdr = false;
                let mut showed_proposals_hdr = false;
                let mut showed_digests_hdr = false;
                let now = chrono::Utc::now();

                for (idx, entry) in entries.iter().enumerate() {
                    let is_sel = idx == selected_idx;
                    let row_bg = if is_sel { t.surface_active } else { t.bg };
                    let cursor = if is_sel { " ▎ " } else { "   " };
                    match entry {
                        InboxEntry::Pairing(code_str) => {
                            if !showed_pairing_hdr {
                                showed_pairing_hdr = true;
                                lines.push(Line::from(Span::styled(
                                    "  PAIRING REQUESTS",
                                    Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
                                )));
                            }
                            if let Some(req) =
                                state.pairing_codes.iter().find(|c| c.code == *code_str)
                            {
                                if is_sel {
                                    selected_line = lines.len();
                                }
                                let mins_left = (req.expires_at - now).num_minutes();
                                let ttl_label = if mins_left <= 0 {
                                    "expired".to_owned()
                                } else {
                                    format!("{mins_left}m left")
                                };
                                let display = if req.display_name.trim().is_empty() {
                                    req.external_id.as_str()
                                } else {
                                    req.display_name.as_str()
                                };
                                lines.push(
                                    Line::from(vec![
                                        Span::styled(
                                            cursor,
                                            Style::default().fg(t.text).bg(row_bg),
                                        ),
                                        Span::styled(
                                            format!("[{}] ", req.channel.as_str()),
                                            Style::default()
                                                .fg(t.accent_secondary)
                                                .bg(row_bg)
                                                .add_modifier(Modifier::BOLD),
                                        ),
                                        Span::styled(
                                            format!("{}  ", req.code),
                                            Style::default()
                                                .fg(t.text)
                                                .bg(row_bg)
                                                .add_modifier(Modifier::BOLD),
                                        ),
                                        Span::styled(
                                            truncate(display, title_w),
                                            Style::default().fg(t.text).bg(row_bg),
                                        ),
                                        Span::styled(
                                            format!("  {ttl_label}"),
                                            Style::default()
                                                .fg(if mins_left <= 5 {
                                                    t.warning
                                                } else {
                                                    t.text_muted
                                                })
                                                .bg(row_bg),
                                        ),
                                    ])
                                    .style(Style::default().bg(row_bg)),
                                );
                                lines.push(
                                    Line::from(vec![
                                        Span::styled(
                                            if is_sel { " ▎     " } else { "       " },
                                            Style::default().fg(t.border_focus).bg(row_bg),
                                        ),
                                        Span::styled(
                                            truncate(
                                                &format!(
                                                    "{} · press a approve or r reject",
                                                    req.external_id
                                                ),
                                                sub_w,
                                            ),
                                            Style::default().fg(t.text_muted).bg(row_bg),
                                        ),
                                    ])
                                    .style(Style::default().bg(row_bg)),
                                );
                            }
                        }
                        InboxEntry::Proposal(pid) => {
                            if !showed_proposals_hdr {
                                if showed_pairing_hdr {
                                    lines.push(Line::from(""));
                                }
                                showed_proposals_hdr = true;
                                lines.push(Line::from(Span::styled(
                                    "  PROPOSALS",
                                    Style::default().fg(t.warning).add_modifier(Modifier::BOLD),
                                )));
                            }
                            if let Some(prop) = state.proposals.iter().find(|p| p.id == *pid) {
                                if is_sel {
                                    selected_line = lines.len();
                                }
                                let bot_name = bot_name_for(state, prop.bot_id);
                                let badge = match prop.status {
                                    ProposalStatus::Pending => ("◆", t.warning),
                                    ProposalStatus::Approved => ("✓", t.success),
                                    ProposalStatus::Rejected => ("✕", t.danger),
                                };
                                lines.push(
                                    Line::from(vec![
                                        Span::styled(
                                            cursor,
                                            Style::default().fg(t.text).bg(row_bg),
                                        ),
                                        Span::styled(
                                            format!("{} ", badge.0),
                                            Style::default().fg(badge.1).bg(row_bg),
                                        ),
                                        Span::styled(
                                            format!("[{bot_name}] "),
                                            Style::default().fg(t.accent_secondary).bg(row_bg),
                                        ),
                                        Span::styled(
                                            truncate(&prop.proposed_text, title_w),
                                            Style::default().fg(t.text).bg(row_bg).add_modifier(
                                                if is_sel {
                                                    Modifier::BOLD
                                                } else {
                                                    Modifier::empty()
                                                },
                                            ),
                                        ),
                                    ])
                                    .style(Style::default().bg(row_bg)),
                                );
                                lines.push(
                                    Line::from(vec![
                                        Span::styled(
                                            if is_sel { " ▎     " } else { "       " },
                                            Style::default().fg(t.border_focus).bg(row_bg),
                                        ),
                                        Span::styled(
                                            truncate(&prop.reason, sub_w),
                                            Style::default().fg(t.text_muted).bg(row_bg),
                                        ),
                                    ])
                                    .style(Style::default().bg(row_bg)),
                                );
                            }
                        }
                        InboxEntry::Digest(did) => {
                            if !showed_digests_hdr {
                                if showed_pairing_hdr || showed_proposals_hdr {
                                    lines.push(Line::from(""));
                                }
                                showed_digests_hdr = true;
                                lines.push(Line::from(Span::styled(
                                    "  POSTFACH",
                                    Style::default()
                                        .fg(t.accent_secondary)
                                        .add_modifier(Modifier::BOLD),
                                )));
                            }
                            if let Some(item) = state.postfach.iter().find(|p| p.id == *did) {
                                if is_sel {
                                    selected_line = lines.len();
                                }
                                let bot_name = bot_name_for(state, item.bot_id);
                                let (dot, dot_color) = if item.read {
                                    ("○", t.text_muted)
                                } else {
                                    ("●", t.accent_secondary)
                                };
                                lines.push(
                                    Line::from(vec![
                                        Span::styled(
                                            cursor,
                                            Style::default().fg(t.text).bg(row_bg),
                                        ),
                                        Span::styled(
                                            format!("{dot} "),
                                            Style::default().fg(dot_color).bg(row_bg),
                                        ),
                                        Span::styled(
                                            format!("[{bot_name}] "),
                                            Style::default().fg(t.text_muted).bg(row_bg),
                                        ),
                                        Span::styled(
                                            truncate(&item.title, title_w),
                                            Style::default()
                                                .fg(if is_sel || !item.read {
                                                    t.text
                                                } else {
                                                    t.text_muted
                                                })
                                                .bg(row_bg)
                                                .add_modifier(if !item.read || is_sel {
                                                    Modifier::BOLD
                                                } else {
                                                    Modifier::empty()
                                                }),
                                        ),
                                        Span::styled(
                                            format!("  {}", item.created_at.format("%m-%d %H:%M")),
                                            Style::default().fg(t.text_muted).bg(row_bg),
                                        ),
                                    ])
                                    .style(Style::default().bg(row_bg)),
                                );
                                lines.push(
                                    Line::from(vec![
                                        Span::styled(
                                            if is_sel { " ▎     " } else { "       " },
                                            Style::default().fg(t.border_focus).bg(row_bg),
                                        ),
                                        Span::styled(
                                            truncate(&item.summary, sub_w),
                                            Style::default().fg(t.text_muted).bg(row_bg),
                                        ),
                                    ])
                                    .style(Style::default().bg(row_bg)),
                                );
                            }
                        }
                    }
                }
            }

            let view_h = layout[0].height as usize;
            let scroll_top = if view_h > 0 && selected_line + 1 >= view_h {
                (selected_line + 2).saturating_sub(view_h)
            } else {
                0
            };
            let visible: Vec<Line<'static>> =
                lines.into_iter().skip(scroll_top).take(view_h).collect();
            frame.render_widget(
                Paragraph::new(visible).style(Style::default().bg(t.bg)),
                layout[0],
            );
            frame.render_widget(
                Paragraph::new(modal_hint(
                    "a approve   r reject   m read   Enter open   Esc close",
                    t,
                )),
                layout[1],
            );
        }
        Modal::Jobs { selected, mode } => {
            let inner = workspace_canvas_inner(frame, area, t);

            match mode {
                JobsModalMode::Browse => {
                    let runs_h = if inner.height >= 20 {
                        8
                    } else if inner.height >= 14 {
                        6
                    } else {
                        4
                    };
                    let layout = Layout::default()
                        .direction(Direction::Vertical)
                        .constraints([
                            Constraint::Min(6),
                            Constraint::Length(1),
                            Constraint::Length(runs_h),
                            Constraint::Length(1),
                        ])
                        .split(inner);

                    let scope = state.active_bot().map_or("All bots", |b| b.name.as_str());
                    let jobs = state.active_bot_jobs();
                    let selected_idx = (*selected).min(jobs.len().saturating_sub(1));
                    let row_w = usize::from(layout[0].width);
                    let name_w = row_w.saturating_sub(74).clamp(14, 22);
                    let spec_w = row_w.saturating_sub(66 + name_w).clamp(6, 12);
                    let prompt_w = row_w.saturating_sub(10).max(20);
                    let mut lines: Vec<Line<'static>> = vec![
                        Line::from(vec![
                            Span::styled(
                                format!("  Routines · {scope}"),
                                Style::default()
                                    .fg(t.text_muted)
                                    .add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(
                                format!("  ({} configured)", jobs.len()),
                                Style::default().fg(t.text_muted),
                            ),
                        ]),
                        Line::from(""),
                    ];
                    let mut selected_line = 0usize;

                    if jobs.is_empty() {
                        lines.push(Line::from(Span::styled(
                            "  No routines configured. Press n to create or 1-5 for a 1-click preset.",
                            Style::default().fg(t.text_muted),
                        )));
                    } else {
                        for (i, job) in jobs.iter().enumerate() {
                            let is_sel = i == selected_idx;
                            if is_sel {
                                selected_line = lines.len();
                            }
                            let row_bg = if is_sel { t.surface_active } else { t.bg };
                            let cursor = if is_sel { " ▎ " } else { "   " };
                            let (dot, dot_color, state_lbl) = if job.enabled {
                                ("●", t.success, "active")
                            } else {
                                ("○", t.text_muted, "paused")
                            };
                            let (action_lbl, action_color) = job_action_badge(&job.action, t);
                            let tz_lbl = job.timezone.as_deref().unwrap_or(if job.use_local_tz {
                                "local"
                            } else {
                                "UTC"
                            });
                            let trigger_tz = format!("{} · {}", job.kind.as_str(), tz_lbl);
                            let delivery_lbl = job_delivery_badge(job.delivery);

                            let mut row = vec![
                                Span::styled(cursor, Style::default().fg(t.text).bg(row_bg)),
                                Span::styled(
                                    format!("{dot} "),
                                    Style::default().fg(dot_color).bg(row_bg),
                                ),
                                Span::styled(
                                    format!("{:<name_w$}", truncate(&job.name, name_w)),
                                    Style::default().fg(t.text).bg(row_bg).add_modifier(
                                        if is_sel {
                                            Modifier::BOLD
                                        } else {
                                            Modifier::empty()
                                        },
                                    ),
                                ),
                                Span::styled(
                                    format!(" [{action_lbl}] "),
                                    Style::default()
                                        .fg(action_color)
                                        .bg(row_bg)
                                        .add_modifier(Modifier::BOLD),
                                ),
                                Span::styled(
                                    format!("{trigger_tz} "),
                                    Style::default().fg(t.accent_secondary).bg(row_bg),
                                ),
                                Span::styled(
                                    format!("{} ", truncate(&job.spec, spec_w)),
                                    Style::default().fg(t.text_muted).bg(row_bg),
                                ),
                                Span::styled(
                                    format!("[{delivery_lbl}] "),
                                    Style::default().fg(t.text_muted).bg(row_bg),
                                ),
                                Span::styled(
                                    format!("[{state_lbl}]"),
                                    Style::default().fg(dot_color).bg(row_bg),
                                ),
                            ];
                            if job.pre_check_cmd.is_some() {
                                row.push(Span::styled(
                                    " pre-check",
                                    Style::default().fg(t.text_muted).bg(row_bg),
                                ));
                            }
                            if state
                                .job_scratches
                                .get(&job.id)
                                .is_some_and(|s| !s.trim().is_empty())
                            {
                                row.push(Span::styled(
                                    " scratch",
                                    Style::default().fg(t.accent_secondary).bg(row_bg),
                                ));
                            }
                            lines.push(Line::from(row).style(Style::default().bg(row_bg)));
                            let subtitle = job_action_subtitle(job);
                            lines.push(
                                Line::from(vec![
                                    Span::styled(
                                        if is_sel { " ▎     " } else { "       " },
                                        Style::default().fg(t.border_focus).bg(row_bg),
                                    ),
                                    Span::styled(
                                        truncate(&subtitle, prompt_w),
                                        Style::default().fg(t.text_muted).bg(row_bg),
                                    ),
                                ])
                                .style(Style::default().bg(row_bg)),
                            );
                        }
                    }

                    let view_h = layout[0].height as usize;
                    let scroll_top = if view_h > 0 && selected_line + 1 >= view_h {
                        (selected_line + 2).saturating_sub(view_h)
                    } else {
                        0
                    };
                    let visible: Vec<Line<'static>> =
                        lines.into_iter().skip(scroll_top).take(view_h).collect();
                    frame.render_widget(
                        Paragraph::new(visible).style(Style::default().bg(t.bg)),
                        layout[0],
                    );

                    draw_hairline_h(frame, layout[1], t.border, t.bg);

                    // Bottom Recent Runs pane for the selected routine.
                    let mut run_lines: Vec<Line<'static>> = Vec::new();
                    if let Some(sel_job) = jobs.get(selected_idx) {
                        let runs = state.runs_for_job(sel_job.id);
                        run_lines.push(Line::from(vec![
                            Span::styled(
                                format!("  Recent Runs · {}", sel_job.name),
                                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(
                                format!("  ({} shown)", runs.len()),
                                Style::default().fg(t.text_muted),
                            ),
                        ]));
                        if runs.is_empty() {
                            run_lines.push(Line::from(Span::styled(
                                "   No runs recorded yet. Press r or Enter to run now.",
                                Style::default().fg(t.text_muted),
                            )));
                        } else {
                            let max_runs = layout[2].height.saturating_sub(1) as usize;
                            let sum_w = usize::from(layout[2].width).saturating_sub(42).max(16);
                            for run in runs.into_iter().take(max_runs) {
                                let (outcome_lbl, outcome_color) = match run.outcome {
                                    JobRunOutcome::Running => ("⋯ run     ", t.accent),
                                    JobRunOutcome::Succeeded => ("✓ ok      ", t.success),
                                    JobRunOutcome::NothingToDo => ("○ nothing ", t.text_muted),
                                    JobRunOutcome::SkippedPreCheck => ("⊘ precheck", t.text_muted),
                                    JobRunOutcome::SkippedQuota => ("⊘ quota   ", t.warning),
                                    JobRunOutcome::SkippedActiveHours => {
                                        ("⊘ hours   ", t.text_muted)
                                    }
                                    JobRunOutcome::SkippedIdleGuard => ("⊘ idle    ", t.text_muted),
                                    JobRunOutcome::Failed => ("✗ fail    ", t.danger),
                                };
                                let dur = format_job_run_duration(run.duration_ms);
                                let ts = run.started_at.format("%m-%d %H:%M");
                                let summary = if run.summary.trim().is_empty() {
                                    "-"
                                } else {
                                    run.summary.trim()
                                };
                                run_lines.push(Line::from(vec![
                                    Span::styled(
                                        format!("   {ts} "),
                                        Style::default().fg(t.text_muted),
                                    ),
                                    Span::styled(
                                        format!("{outcome_lbl} "),
                                        Style::default()
                                            .fg(outcome_color)
                                            .add_modifier(Modifier::BOLD),
                                    ),
                                    Span::styled(
                                        format!("{:<8} ", truncate(&run.trigger, 8)),
                                        Style::default().fg(t.accent_secondary),
                                    ),
                                    Span::styled(
                                        format!("{dur:>6}  "),
                                        Style::default().fg(t.text_muted),
                                    ),
                                    Span::styled(
                                        truncate(summary, sum_w),
                                        Style::default().fg(t.text),
                                    ),
                                ]));
                            }
                        }
                    } else {
                        run_lines.push(Line::from(Span::styled(
                            "  Recent Runs",
                            Style::default()
                                .fg(t.text_muted)
                                .add_modifier(Modifier::BOLD),
                        )));
                        run_lines.push(Line::from(Span::styled(
                            "   Select a routine to inspect its run history.",
                            Style::default().fg(t.text_muted),
                        )));
                    }
                    frame.render_widget(
                        Paragraph::new(run_lines).style(Style::default().bg(t.bg)),
                        layout[2],
                    );

                    frame.render_widget(
                        Paragraph::new(modal_hint(
                            "r/Enter run   e edit   n new   1-5 preset   Space/t toggle   s scratchpad   d delete   Esc close",
                            t,
                        )),
                        layout[3],
                    );
                }
                JobsModalMode::Scratchpad {
                    job_name,
                    content,
                    loading,
                    ..
                } => {
                    let layout = Layout::default()
                        .direction(Direction::Vertical)
                        .constraints([Constraint::Min(4), Constraint::Length(1)])
                        .split(inner);
                    let bytes = content.len();
                    let status = if *loading { " · loading…" } else { "" };
                    let mut lines = vec![
                        Line::from(""),
                        Line::from(vec![
                            Span::styled(
                                format!("  Scratchpad · {job_name}"),
                                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(
                                format!("  ({bytes} / 65536 B{status})"),
                                Style::default().fg(t.text_muted),
                            ),
                        ]),
                        Line::from(""),
                        Line::from(Span::styled(
                            " ▎ Private per-job state persisted across runs (Shift/Opt+Enter or Ctrl+J newline):",
                            Style::default().fg(t.text_muted),
                        )),
                        Line::from(""),
                    ];
                    let raw_lines: Vec<&str> = if content.is_empty() {
                        vec![""]
                    } else {
                        content.split('\n').collect()
                    };
                    let total = raw_lines.len();
                    for (idx, l) in raw_lines.into_iter().enumerate() {
                        let suffix = if idx + 1 == total { "▏" } else { "" };
                        lines.push(
                            Line::from(Span::styled(
                                format!("   {l}{suffix}"),
                                Style::default().fg(t.text).bg(t.surface_elevated),
                            ))
                            .style(Style::default().bg(t.surface_elevated)),
                        );
                    }
                    frame.render_widget(
                        Paragraph::new(lines)
                            .style(Style::default().bg(t.bg))
                            .wrap(Wrap { trim: false }),
                        layout[0],
                    );
                    frame.render_widget(
                        Paragraph::new(modal_hint(
                            "Ctrl+J newline   Ctrl+S / Enter save   Esc back",
                            t,
                        )),
                        layout[1],
                    );
                }
            }
        }
        Modal::CreateJob {
            editing_job_id,
            name,
            kind_idx,
            spec,
            pre_check_cmd,
            prompt,
            action_idx,
            action_arg,
            backup_keep_last,
            delivery_idx,
            use_local_tz,
            active_hours,
            deliver_to,
            timezone,
            field,
        } => {
            let is_edit = editing_job_id.is_some();
            let popup_h = if is_edit { 23 } else { 26 };
            let popup = centered_rect(82, popup_h, area);
            state.last_floating_modal_rect.set(popup);
            frame.render_widget(Clear, popup);
            let title = if is_edit {
                " Edit Routine "
            } else {
                " New Job · Routine "
            };
            let block = modal_block(title, t);

            let kind = JOB_KIND_CHOICES
                .get(*kind_idx)
                .copied()
                .unwrap_or(JobKind::Cron);
            let action_choice = JOB_ACTION_CHOICES
                .get(*action_idx)
                .copied()
                .unwrap_or(JobActionChoice::BotPrompt);
            let delivery = JOB_DELIVERY_CHOICES
                .get(*delivery_idx)
                .copied()
                .unwrap_or(JobDelivery::InboxOnOutput);

            let spec_placeholder = match kind {
                JobKind::Cron => "0 9 * * 1-5",
                JobKind::Heartbeat | JobKind::Every => "1800",
                JobKind::FileWatch => "crates/",
                JobKind::Webhook => "hook-id",
                JobKind::At => "+2h · tomorrow 09:00 · fri 18:00 · ISO",
                JobKind::FeedWatch => "https://example.com/feed.xml every=30m mode=batch",
                JobKind::CalendarWatch => "https://…/calendar.ics lead=60m mode=reminder",
            };
            let spec_display = if spec.is_empty() && *field != 2 {
                format!("({spec_placeholder})")
            } else {
                spec.clone()
            };

            let (field4_label, field4_val) = match action_choice {
                JobActionChoice::BotPrompt => ("Prompt", prompt.clone()),
                JobActionChoice::EvolveLayerA => (
                    "Notes (opt)",
                    if prompt.is_empty() && *field != 4 {
                        "(optional — 0 tokens when no friction)".to_owned()
                    } else {
                        prompt.clone()
                    },
                ),
                JobActionChoice::EvolveLayerB => (
                    "Campaign ID",
                    if action_arg.is_empty() && *field != 4 {
                        "(first evolution campaign UUID)".to_owned()
                    } else {
                        action_arg.clone()
                    },
                ),
                JobActionChoice::Backup => {
                    let keep = backup_keep_last.unwrap_or(7);
                    (
                        "Backup Dir",
                        if action_arg.is_empty() && *field != 4 {
                            format!("(default <data_dir>/backups · keep {keep})")
                        } else {
                            action_arg.clone()
                        },
                    )
                }
                JobActionChoice::PlaybookQueue => (
                    "Playbook",
                    if action_arg.is_empty() && *field != 4 {
                        "(playbook name)".to_owned()
                    } else {
                        action_arg.clone()
                    },
                ),
                JobActionChoice::EpicReport => (
                    "Board (opt)",
                    if action_arg.is_empty() && *field != 4 {
                        "(blank = all boards)".to_owned()
                    } else {
                        action_arg.clone()
                    },
                ),
                JobActionChoice::Reminder => ("Text", prompt.clone()),
                JobActionChoice::Digest | JobActionChoice::DigestSummary => (
                    "Extra (opt)",
                    if prompt.is_empty() && *field != 4 {
                        "(optional instructions for the summary)".to_owned()
                    } else {
                        prompt.clone()
                    },
                ),
                JobActionChoice::MemoryReview => (
                    "Scope",
                    "all memory · stale threshold from [memory] stale_after_days".to_owned(),
                ),
            };
            let deliver_display = if deliver_to.is_empty() && *field != 9 {
                "(inbox · e.g. inbox, telegram:123, email:me@example.org, ntfy)".to_owned()
            } else {
                deliver_to.clone()
            };
            let timezone_display = if timezone.is_empty() && *field != 10 {
                "(host · IANA, e.g. Europe/Berlin)".to_owned()
            } else {
                timezone.clone()
            };

            let tz_label = if *use_local_tz { "Local" } else { "UTC" };
            let active_hours_display = if active_hours.is_empty() && *field != 8 {
                "(optional HH:MM-HH:MM)".to_owned()
            } else {
                active_hours.clone()
            };

            let mut lines: Vec<Line<'static>> = Vec::new();
            if !is_edit {
                let preset_chip = |num: usize, label: &str| {
                    let active = ROUTINE_PRESET_NAMES
                        .get(num - 1)
                        .is_some_and(|p| *p == name.as_str());
                    let style = if active {
                        Style::default().fg(t.accent).add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(t.text_muted)
                    };
                    Span::styled(format!("[{num}] {label}  "), style)
                };
                lines.push(Line::from(vec![
                    Span::styled(
                        "  Presets: ",
                        Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                    ),
                    preset_chip(1, "Nightly Skill Evolution"),
                    preset_chip(2, "Weekly Code Archive"),
                ]));
                lines.push(Line::from(vec![
                    Span::styled("           ", Style::default()),
                    preset_chip(3, "Daily Auto-Backup"),
                    preset_chip(4, "Repo CI Watcher"),
                    preset_chip(5, "Morning Brief"),
                ]));
                lines.push(Line::from(""));
            } else {
                lines.push(Line::from(""));
            }

            lines.push(modal_field("Name", name, *field == 0, t));
            lines.push(modal_selector("Kind", kind.as_str(), *field == 1, t));
            lines.push(modal_field("Spec", &spec_display, *field == 2, t));
            lines.push(modal_field("Pre-Check", pre_check_cmd, *field == 3, t));
            lines.push(modal_field(field4_label, &field4_val, *field == 4, t));
            lines.push(Line::from(""));
            lines.push(modal_selector(
                "Action",
                action_choice.label(),
                *field == 5,
                t,
            ));
            lines.push(modal_selector(
                "Delivery",
                job_delivery_label(delivery),
                *field == 6,
                t,
            ));
            lines.push(modal_selector("Clock", tz_label, *field == 7, t));
            lines.push(modal_field(
                "Active Hrs",
                &active_hours_display,
                *field == 8,
                t,
            ));
            lines.push(modal_field("Deliver To", &deliver_display, *field == 9, t));
            if *field == 9 {
                // Value-aligned help: every delivery target the daemon accepts.
                for help in [
                    "inbox · ntfy · telegram[:chat] · discord[:channel]",
                    "slack[:channel] · matrix[:room] · signal[:number]",
                    "email[:address] · comma-separated, blank = inbox",
                ] {
                    lines.push(modal_hint(&format!("{:16}{help}", ""), t));
                }
            }
            lines.push(modal_field("Time Zone", &timezone_display, *field == 10, t));
            lines.push(Line::from(""));
            lines.push(modal_hint(
                if is_edit {
                    "Tab next   ←/→ cycle   Enter save   Esc back"
                } else {
                    "Tab next   ←/→ cycle   1-5 preset   Enter create   Esc back"
                },
                t,
            ));
            frame.render_widget(Paragraph::new(lines).block(block), popup);
        }
        Modal::Memory {
            query,
            selected,
            include_invalidated,
            mode,
        } => {
            draw_memory_modal(
                frame,
                area,
                state,
                query,
                *selected,
                *include_invalidated,
                mode,
            );
        }
        Modal::Rooms {
            selected,
            input,
            mode,
        } => {
            draw_rooms_modal(frame, area, state, *selected, input, mode);
        }
        Modal::Audit { selected } => {
            let inner = workspace_canvas_inner(frame, area, t);

            let layout = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(4), Constraint::Length(1)])
                .split(inner);

            let entries = &state.audit_entries;
            let selected_idx = (*selected).min(entries.len().saturating_sub(1));
            let view_h = layout[0].height as usize;
            let scroll_top = if view_h > 0 && selected_idx >= view_h {
                selected_idx + 1 - view_h
            } else {
                0
            };

            let mut lines: Vec<Line<'static>> = Vec::new();
            if entries.is_empty() {
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    "  No audit entries recorded.",
                    Style::default().fg(t.text_muted),
                )));
            } else {
                let max_sum = inner.width.saturating_sub(32).max(16) as usize;
                for (i, entry) in entries.iter().enumerate().skip(scroll_top).take(view_h) {
                    let is_sel = i == selected_idx;
                    let row_bg = if is_sel { t.surface_active } else { t.bg };
                    let pill_color = match entry.kind.as_str() {
                        "permission" | "rewind" | "worktree_discard" => t.warning,
                        "tool_call" => t.tool_accent,
                        "memory_write" | "memory_invalidate" => t.accent_secondary,
                        "worktree_merge" | "job_fired" => t.success,
                        "pre_check_skip" | "webhook" => t.accent,
                        _ => t.text_muted,
                    };
                    lines.push(
                        Line::from(vec![
                            Span::styled(
                                if is_sel { " ▎ " } else { "   " },
                                Style::default().fg(t.text).bg(row_bg),
                            ),
                            Span::styled(
                                format!("{} ", entry.ts.format("%H:%M:%S")),
                                Style::default().fg(t.text_muted).bg(row_bg),
                            ),
                            Span::styled(
                                format!("[{:<15}] ", truncate(&entry.kind, 15)),
                                Style::default()
                                    .fg(pill_color)
                                    .bg(row_bg)
                                    .add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(
                                truncate(&entry.summary, max_sum),
                                Style::default()
                                    .fg(t.text)
                                    .bg(row_bg)
                                    .add_modifier(if is_sel {
                                        Modifier::BOLD
                                    } else {
                                        Modifier::empty()
                                    }),
                            ),
                        ])
                        .style(Style::default().bg(row_bg)),
                    );
                }
            }

            frame.render_widget(Paragraph::new(lines), layout[0]);
            frame.render_widget(
                Paragraph::new(modal_hint("↑/↓ scroll   r refresh   Esc close", t)),
                layout[1],
            );
        }
        Modal::Checkpoints { selected } => {
            let popup = centered_rect(76, 20, area);
            state.last_floating_modal_rect.set(popup);
            frame.render_widget(Clear, popup);
            let block = modal_block(" Rewind ", t);
            let inner = block.inner(popup);
            frame.render_widget(block, popup);

            let layout = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(4), Constraint::Length(1)])
                .split(inner);

            let cps = state.active_session_checkpoints();
            let selected_idx = (*selected).min(cps.len().saturating_sub(1));
            let view_h = layout[0].height as usize;
            let scroll_top = if view_h > 0 && selected_idx >= view_h {
                selected_idx + 1 - view_h
            } else {
                0
            };
            let mut lines: Vec<Line<'static>> = Vec::new();
            if cps.is_empty() {
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    "  No git checkpoints for this session.",
                    Style::default().fg(t.text_muted),
                )));
            } else {
                let lbl_w = inner.width.saturating_sub(32).max(16) as usize;
                for (i, cp) in cps.iter().enumerate().skip(scroll_top).take(view_h) {
                    let is_sel = i == selected_idx;
                    let row_bg = if is_sel {
                        t.surface_active
                    } else {
                        t.surface_elevated
                    };
                    let short_head: String = cp.git_head.chars().take(7).collect();
                    let mut spans = vec![
                        Span::styled(
                            if is_sel { " ▎ " } else { "   " },
                            Style::default().fg(t.text).bg(row_bg),
                        ),
                        Span::styled(
                            format!("{} ", cp.created_at.format("%H:%M")),
                            Style::default().fg(t.text_muted).bg(row_bg),
                        ),
                        Span::styled(
                            format!("{short_head} "),
                            Style::default()
                                .fg(t.accent_secondary)
                                .bg(row_bg)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            format!("#{:<3} ", cp.seq),
                            Style::default().fg(t.text_muted).bg(row_bg),
                        ),
                        Span::styled(
                            truncate(&cp.label, lbl_w),
                            Style::default()
                                .fg(t.text)
                                .bg(row_bg)
                                .add_modifier(if is_sel {
                                    Modifier::BOLD
                                } else {
                                    Modifier::empty()
                                }),
                        ),
                    ];
                    if cp.stash_ref.is_some() {
                        spans.push(Span::styled(
                            " [stash]",
                            Style::default().fg(t.warning).bg(row_bg),
                        ));
                    }
                    lines.push(Line::from(spans).style(Style::default().bg(row_bg)));
                }
            }

            frame.render_widget(Paragraph::new(lines), layout[0]);
            frame.render_widget(
                Paragraph::new(modal_hint(
                    "↑/↓ select   Enter rewind   r refresh   Esc close",
                    t,
                )),
                layout[1],
            );
        }
        Modal::DiffView {
            title,
            diff,
            scroll,
            selected_file,
            review_comments,
            typing_comment,
            comment_input,
            ..
        } => {
            let inner = workspace_canvas_inner(frame, area, t);
            state.last_diff_file_hits.borrow_mut().clear();
            let has_files = !state.diff_files.is_empty();
            let active_file = state
                .diff_files
                .get(*selected_file)
                .or_else(|| state.diff_files.first());
            let active_patch = active_file.map_or(diff.as_str(), |f| f.patch.as_str());

            let use_split = has_files && inner.width >= 84;
            let main_rect = if use_split {
                let split = Layout::default()
                    .direction(Direction::Horizontal)
                    .constraints([Constraint::Length(30), Constraint::Min(40)])
                    .split(inner);
                let left = Rect {
                    width: split[0].width.saturating_sub(1),
                    ..split[0]
                };
                fill_surface(frame, left, t.surface);
                draw_hairline_v(
                    frame,
                    split[0].x.saturating_add(split[0].width.saturating_sub(1)),
                    split[0].y,
                    split[0].height,
                    t.border,
                    t.bg,
                );
                let mut tree_lines = vec![
                    Line::from(Span::styled(
                        format!("  FILES ({})", state.diff_files.len()),
                        Style::default()
                            .fg(t.text_muted)
                            .add_modifier(Modifier::BOLD),
                    )),
                    Line::from(""),
                ];
                let mut file_hits: Vec<(Rect, usize)> = Vec::new();
                let tree_view_h = left.height.saturating_sub(2) as usize;
                let file_scroll = if tree_view_h > 0 && *selected_file >= tree_view_h {
                    *selected_file + 1 - tree_view_h
                } else {
                    0
                };
                for (i, f) in state
                    .diff_files
                    .iter()
                    .enumerate()
                    .skip(file_scroll)
                    .take(tree_view_h)
                {
                    let row_y = left.y.saturating_add(tree_lines.len() as u16);
                    file_hits.push((
                        Rect {
                            x: left.x,
                            y: row_y,
                            width: left.width,
                            height: 1,
                        },
                        i,
                    ));
                    let is_sel = i == *selected_file;
                    let bg = if is_sel { t.surface_active } else { t.surface };
                    let short = f.path.rsplit('/').next().unwrap_or(&f.path);
                    tree_lines.push(
                        Line::from(vec![
                            Span::styled(
                                if is_sel { "▎ " } else { "  " },
                                Style::default().fg(t.text).bg(bg),
                            ),
                            Span::styled(
                                format!("[{}] ", f.status),
                                Style::default().fg(t.accent_secondary).bg(bg),
                            ),
                            Span::styled(
                                truncate(short, 14),
                                Style::default()
                                    .fg(if is_sel { t.text } else { t.text_muted })
                                    .bg(bg)
                                    .add_modifier(if is_sel {
                                        Modifier::BOLD
                                    } else {
                                        Modifier::empty()
                                    }),
                            ),
                            Span::styled(
                                format!(" +{}", f.additions),
                                Style::default().fg(t.success).bg(bg),
                            ),
                            Span::styled(
                                format!(" -{}", f.deletions),
                                Style::default().fg(t.danger).bg(bg),
                            ),
                        ])
                        .style(Style::default().bg(bg)),
                    );
                }
                *state.last_diff_file_hits.borrow_mut() = file_hits;
                frame.render_widget(
                    Paragraph::new(tree_lines).style(Style::default().bg(t.surface)),
                    left,
                );
                Rect {
                    x: split[1].x.saturating_add(1),
                    width: split[1].width.saturating_sub(1),
                    ..split[1]
                }
            } else {
                inner
            };

            let layout = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(if has_files && !use_split { 3 } else { 2 }),
                    Constraint::Min(4),
                    Constraint::Length(if *typing_comment { 2 } else { 0 }),
                    Constraint::Length(1),
                ])
                .split(main_rect);

            let line_count = active_patch.lines().count();
            let mut hdr = vec![Line::from(vec![
                Span::styled(
                    format!("  {title}"),
                    Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!(
                        "  ({line_count} lines · {} comments{})",
                        review_comments.len(),
                        state
                            .diff_pr_url
                            .as_deref()
                            .map_or(String::new(), |u| format!(" · PR: {u}"))
                    ),
                    Style::default().fg(t.text_muted),
                ),
            ])];
            if has_files && !use_split {
                let mut file_spans = vec![Span::raw("  ")];
                let mut file_hits: Vec<(Rect, usize)> = Vec::new();
                let mut fx = layout[0].x.saturating_add(2);
                let fy = layout[0].y.saturating_add(1);
                for (i, f) in state.diff_files.iter().take(6).enumerate() {
                    let is_sel = i == *selected_file;
                    let style = if is_sel {
                        Style::default()
                            .fg(t.text)
                            .bg(t.surface_active)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(t.text_muted)
                    };
                    let short = f.path.rsplit('/').next().unwrap_or(&f.path);
                    let chip =
                        format!(" [{}] {short} +{} -{} ", f.status, f.additions, f.deletions);
                    let w = UnicodeWidthStr::width(chip.as_str()) as u16;
                    file_hits.push((
                        Rect {
                            x: fx,
                            y: fy,
                            width: w,
                            height: 1,
                        },
                        i,
                    ));
                    fx = fx.saturating_add(w).saturating_add(1);
                    file_spans.push(Span::styled(chip, style));
                    file_spans.push(Span::raw(" "));
                }
                *state.last_diff_file_hits.borrow_mut() = file_hits;
                hdr.push(Line::from(file_spans));
            }
            frame.render_widget(
                Paragraph::new(hdr).style(Style::default().bg(t.bg)),
                Rect {
                    height: layout[0].height.saturating_sub(1).max(1),
                    ..layout[0]
                },
            );
            draw_hairline_h(
                frame,
                Rect {
                    y: layout[0]
                        .y
                        .saturating_add(layout[0].height.saturating_sub(1)),
                    height: 1,
                    ..layout[0]
                },
                t.border,
                t.bg,
            );

            let view_h = layout[1].height as usize;
            let body: Vec<Line<'static>> = if active_patch.trim().is_empty() {
                vec![Line::from(Span::styled(
                    "  Working tree clean.",
                    Style::default().fg(t.text_muted),
                ))]
            } else {
                active_patch
                    .lines()
                    .skip(*scroll as usize)
                    .take(view_h)
                    .map(|l| {
                        let (fg, bg, bold) = if l.starts_with("+++")
                            || l.starts_with("---")
                            || l.starts_with("diff ")
                        {
                            (t.text, t.surface_elevated, true)
                        } else if l.starts_with("@@") {
                            (t.accent_secondary, t.surface, false)
                        } else if l.starts_with('+') {
                            (t.success, t.diff_add_bg, false)
                        } else if l.starts_with('-') {
                            (t.danger, t.diff_del_bg, false)
                        } else {
                            (t.text_muted, t.bg, false)
                        };
                        let mut st = Style::default().fg(fg).bg(bg);
                        if bold {
                            st = st.add_modifier(Modifier::BOLD);
                        }
                        Line::from(Span::styled(format!("  {l}"), st))
                            .style(Style::default().bg(bg))
                    })
                    .collect()
            };
            frame.render_widget(
                Paragraph::new(body).style(Style::default().bg(t.bg)),
                layout[1],
            );

            if *typing_comment {
                let target_f = active_file.map_or("diff", |f| f.path.as_str());
                let cbox = vec![
                    Line::from(Span::styled(
                        "─".repeat(usize::from(main_rect.width)),
                        Style::default().fg(t.border),
                    )),
                    modal_field(&format!("Note ({target_f})"), comment_input, true, t),
                ];
                frame.render_widget(Paragraph::new(cbox), layout[2]);
            }

            let hint = if *typing_comment {
                "Enter add review comment   Esc cancel"
            } else {
                "[/] file  c note  x req  p open-PR  r rebase-merge  m merge  d discard"
            };
            frame.render_widget(Paragraph::new(modal_hint(hint, t)), layout[3]);
        }
        Modal::Library { selected, mode } => {
            draw_library_modal(frame, area, state, *selected, mode);
        }
        Modal::Hosts { selected, mode } => {
            draw_hosts_modal(frame, area, state, *selected, mode);
        }
        Modal::Knowledge {
            query,
            selected,
            scroll,
            mode,
        } => {
            draw_knowledge_modal(frame, area, state, query, *selected, *scroll, mode);
        }
        Modal::Quota => {
            draw_quota_modal(frame, area, state);
        }
        _ => {}
    }
}

fn draw_memory_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    query: &str,
    selected: usize,
    include_invalidated: bool,
    mode: &MemoryModalMode,
) {
    let t = &state.theme;
    let inner = workspace_canvas_inner(frame, area, t);

    let stats = &state.memory_stats;
    let mut header_spans = vec![
        Span::styled("  active ", Style::default().fg(t.text_muted)),
        Span::styled(
            stats.active_facts.to_string(),
            Style::default().fg(t.text).add_modifier(Modifier::BOLD),
        ),
        Span::styled(" · confirmed ", Style::default().fg(t.text_muted)),
        Span::styled(
            stats.confirmed_facts.to_string(),
            Style::default().fg(t.success).add_modifier(Modifier::BOLD),
        ),
        Span::styled(" · inferred ", Style::default().fg(t.text_muted)),
        Span::styled(
            stats.inferred_facts.to_string(),
            Style::default().fg(t.warning).add_modifier(Modifier::BOLD),
        ),
        Span::styled(" · invalidated ", Style::default().fg(t.text_muted)),
        Span::styled(
            stats.invalidated_facts.to_string(),
            Style::default().fg(t.danger),
        ),
    ];
    if include_invalidated {
        header_spans.push(Span::styled(
            "  [+history]",
            Style::default().fg(t.accent_secondary),
        ));
    }
    if let Some(emb) = stats.embeddings.as_ref().filter(|e| e.enabled) {
        header_spans.push(Span::styled(
            format!(
                " · embeddings {}/{}",
                emb.embedded_facts,
                emb.embedded_facts + emb.pending_facts
            ),
            Style::default().fg(if emb.last_error.is_some() {
                t.warning
            } else {
                t.text_muted
            }),
        ));
    }
    header_spans.push(Span::styled("  │  ", Style::default().fg(t.border)));
    header_spans.push(Span::styled(
        if state.auto_confirm_memory {
            " Auto-confirm: ON "
        } else {
            " Auto-confirm: OFF "
        },
        Style::default()
            .fg(if state.auto_confirm_memory {
                t.success
            } else {
                t.text_muted
            })
            .bg(t.surface_elevated)
            .add_modifier(Modifier::BOLD),
    ));

    match mode {
        MemoryModalMode::Review { selected } => {
            draw_memory_review(frame, inner, state, header_spans, *selected);
        }
        MemoryModalMode::ConfirmForget { label, .. } => {
            let layout = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(2),
                    Constraint::Min(6),
                    Constraint::Length(1),
                ])
                .split(inner);
            let top = vec![
                Line::from(header_spans),
                Line::from(Span::styled(
                    " ".to_owned() + &"─".repeat(inner.width.saturating_sub(2) as usize),
                    Style::default().fg(t.border),
                )),
            ];
            frame.render_widget(Paragraph::new(top), layout[0]);
            let body = vec![
                Line::from(""),
                Line::from(Span::styled(
                    "  Delete permanently?",
                    Style::default().fg(t.danger).add_modifier(Modifier::BOLD),
                )),
                Line::from(""),
                Line::from(Span::styled(
                    format!(
                        "  {}",
                        truncate(label, inner.width.saturating_sub(4) as usize)
                    ),
                    Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                )),
                Line::from(""),
                Line::from(Span::styled(
                    "  Removes the fact, every earlier and later version, its access log,",
                    Style::default().fg(t.text_muted),
                )),
                Line::from(Span::styled(
                    "  embeddings and audit mentions. This cannot be undone.",
                    Style::default().fg(t.text_muted),
                )),
            ];
            frame.render_widget(Paragraph::new(body), layout[1]);
            frame.render_widget(
                Paragraph::new(modal_hint("y delete permanently   n / Esc keep", t)),
                layout[2],
            );
        }
        MemoryModalMode::Remember {
            subject,
            predicate,
            object,
            field,
        } => {
            let layout = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(2),
                    Constraint::Min(6),
                    Constraint::Length(1),
                ])
                .split(inner);

            let top = vec![
                Line::from(header_spans),
                Line::from(Span::styled(
                    " ".to_owned() + &"─".repeat(inner.width.saturating_sub(2) as usize),
                    Style::default().fg(t.border),
                )),
            ];
            frame.render_widget(Paragraph::new(top), layout[0]);

            let form = vec![
                Line::from(""),
                Line::from(Span::styled(
                    "  + Remember",
                    Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
                )),
                Line::from(""),
                modal_field("Subject", subject, *field == 0, t),
                Line::from(""),
                modal_field("Predicate", predicate, *field == 1, t),
                Line::from(""),
                modal_field("Object", object, *field == 2, t),
            ];
            frame.render_widget(Paragraph::new(form), layout[1]);
            frame.render_widget(
                Paragraph::new(modal_hint("Tab next   Enter save   Esc back", t)),
                layout[2],
            );
        }
        MemoryModalMode::Browse | MemoryModalMode::Filter | MemoryModalMode::History { .. } => {
            let show_filter = matches!(mode, MemoryModalMode::Filter) || !query.is_empty();
            let top_h = if show_filter { 3 } else { 2 };
            let layout = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(top_h),
                    Constraint::Min(4),
                    Constraint::Length(1),
                ])
                .split(inner);

            let mut top = vec![Line::from(header_spans)];
            if show_filter {
                top.push(modal_field(
                    "Recall",
                    query,
                    matches!(mode, MemoryModalMode::Filter),
                    t,
                ));
            }
            top.push(Line::from(Span::styled(
                " ".to_owned() + &"─".repeat(inner.width.saturating_sub(2) as usize),
                Style::default().fg(t.border),
            )));
            frame.render_widget(Paragraph::new(top), layout[0]);

            let (list_area, drawer_area) =
                if matches!(mode, MemoryModalMode::History { .. }) && layout[1].width >= 72 {
                    let split = Layout::default()
                        .direction(Direction::Horizontal)
                        .constraints([Constraint::Percentage(55), Constraint::Percentage(45)])
                        .split(layout[1]);
                    (split[0], Some(split[1]))
                } else {
                    (layout[1], None)
                };

            let facts = state.visible_memory_facts(query, include_invalidated);
            let selected_idx = selected.min(facts.len().saturating_sub(1));
            let list_h = list_area.height as usize;
            let scroll_top = if list_h > 0 && selected_idx >= list_h {
                selected_idx + 1 - list_h
            } else {
                0
            };

            let mut lines: Vec<Line<'static>> = Vec::new();
            if facts.is_empty() {
                lines.push(Line::from(Span::styled(
                    "  No memory facts.",
                    Style::default().fg(t.text_muted),
                )));
            } else {
                let max_triple = list_area.width.saturating_sub(24).max(16) as usize;
                for (i, fact) in facts.iter().enumerate().skip(scroll_top).take(list_h) {
                    let is_sel = i == selected_idx;
                    let row_bg = if is_sel { t.surface_active } else { t.bg };
                    let is_inv = fact.valid_until.is_some();
                    let (tag, tag_color) = if is_inv {
                        ("✕", t.danger)
                    } else {
                        match fact.epistemic {
                            EpistemicState::Confirmed => ("✓", t.success),
                            EpistemicState::Inferred => ("~", t.warning),
                        }
                    };
                    let text_style = if is_inv {
                        Style::default()
                            .fg(t.text_muted)
                            .bg(row_bg)
                            .add_modifier(Modifier::CROSSED_OUT)
                    } else if is_sel {
                        Style::default()
                            .fg(t.text)
                            .bg(row_bg)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(t.text).bg(row_bg)
                    };
                    let triple = format!("{} · {} → {}", fact.subject, fact.predicate, fact.object);
                    let mut spans = vec![
                        Span::styled(
                            if is_sel { " ▎ " } else { "   " },
                            Style::default().fg(t.text).bg(row_bg),
                        ),
                        Span::styled(
                            format!("{tag} "),
                            Style::default()
                                .fg(tag_color)
                                .bg(row_bg)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(truncate(&triple, max_triple), text_style),
                        Span::styled(
                            format!("  {}", fact.valid_from.format("%Y-%m-%d")),
                            Style::default().fg(t.text_muted).bg(row_bg),
                        ),
                    ];
                    if is_inv {
                        spans.push(Span::styled(
                            " [old]",
                            Style::default().fg(t.danger).bg(row_bg),
                        ));
                    }
                    lines.push(Line::from(spans).style(Style::default().bg(row_bg)));
                }
            }

            if let MemoryModalMode::History { subject, scroll } = mode {
                let target_area = if let Some(d_area) = drawer_area {
                    frame.render_widget(
                        Paragraph::new(lines).style(Style::default().bg(t.bg)),
                        list_area,
                    );
                    draw_hairline_v(frame, d_area.x, d_area.y, d_area.height, t.border, t.bg);
                    Rect {
                        x: d_area.x.saturating_add(1),
                        y: d_area.y,
                        width: d_area.width.saturating_sub(1),
                        height: d_area.height,
                    }
                } else {
                    layout[1]
                };
                fill_surface(frame, target_area, t.surface);
                let hist_facts: Vec<&hespa_proto::MemoryFact> = match &state.memory_history {
                    Some((sub, list)) if sub.eq_ignore_ascii_case(subject) => list.iter().collect(),
                    _ => state
                        .memory_facts
                        .iter()
                        .filter(|f| f.subject.eq_ignore_ascii_case(subject))
                        .collect(),
                };
                let mut h_lines: Vec<Line<'static>> = vec![
                    Line::from(vec![
                        Span::styled(
                            format!("  HISTORY · {subject}"),
                            Style::default()
                                .fg(t.accent_secondary)
                                .bg(t.surface)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            format!("  ({})", hist_facts.len()),
                            Style::default().fg(t.text_muted).bg(t.surface),
                        ),
                    ]),
                    Line::from(Span::styled(
                        " ".to_owned() + &"─".repeat(target_area.width.saturating_sub(2) as usize),
                        Style::default().fg(t.border).bg(t.surface),
                    )),
                ];
                let content_w = target_area.width.saturating_sub(6).max(16) as usize;
                if hist_facts.is_empty() {
                    h_lines.push(Line::from(Span::styled(
                        "  Loading subject timeline…",
                        Style::default().fg(t.text_muted).bg(t.surface),
                    )));
                } else {
                    for f in hist_facts {
                        let is_inv = f.valid_until.is_some();
                        let (badge, col) = if is_inv {
                            ("✕ superseded", t.danger)
                        } else if f.epistemic == EpistemicState::Confirmed {
                            ("✓ confirmed", t.success)
                        } else {
                            ("~ inferred", t.warning)
                        };
                        let until = f.valid_until.map_or_else(
                            || "present".to_owned(),
                            |dt| dt.format("%Y-%m-%d").to_string(),
                        );
                        h_lines.push(Line::from(vec![
                            Span::styled("  ● ", Style::default().fg(col).bg(t.surface)),
                            Span::styled(
                                format!("{badge}  "),
                                Style::default()
                                    .fg(col)
                                    .bg(t.surface)
                                    .add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(
                                format!("{} → {until}", f.valid_from.format("%Y-%m-%d")),
                                Style::default().fg(t.text_muted).bg(t.surface),
                            ),
                        ]));
                        h_lines.push(Line::from(Span::styled(
                            format!(
                                "    {}",
                                truncate(&format!("{} → {}", f.predicate, f.object), content_w)
                            ),
                            Style::default().fg(t.text).bg(t.surface),
                        )));
                        if let Some(reason) = &f.invalidation_reason {
                            h_lines.push(Line::from(Span::styled(
                                format!("    reason: {}", truncate(reason, content_w)),
                                Style::default().fg(t.text_muted).bg(t.surface),
                            )));
                        }
                        h_lines.push(Line::from("").style(Style::default().bg(t.surface)));
                    }
                }
                frame.render_widget(
                    Paragraph::new(h_lines)
                        .style(Style::default().bg(t.surface))
                        .wrap(Wrap { trim: false })
                        .scroll((*scroll, 0)),
                    target_area,
                );
            } else {
                frame.render_widget(
                    Paragraph::new(lines).style(Style::default().bg(t.bg)),
                    list_area,
                );
            }

            let hint = match mode {
                MemoryModalMode::Filter => "Type to recall   ↑/↓ select   Enter done   Esc back",
                MemoryModalMode::History { .. } => "↑/↓ scroll history   Esc close history drawer",
                _ => {
                    "c confirm  x invalidate  D delete  t auto-confirm  R review  e/E export  h history  a add  i all  / recall"
                }
            };
            frame.render_widget(Paragraph::new(modal_hint(hint, t)), layout[2]);
        }
    }
}

fn draw_memory_review(
    frame: &mut Frame<'_>,
    inner: Rect,
    state: &AppState,
    header_spans: Vec<Span<'static>>,
    selected: usize,
) {
    let t = &state.theme;
    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(4),
            Constraint::Length(1),
        ])
        .split(inner);
    let summary = state.memory_review.as_ref().map_or_else(
        || "Loading memory review…".to_owned(),
        hespa_proto::MemoryReviewReport::summary_line,
    );
    let top = vec![
        Line::from(header_spans),
        Line::from(Span::styled(
            format!("  {summary}"),
            Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            " ".to_owned() + &"─".repeat(inner.width.saturating_sub(2) as usize),
            Style::default().fg(t.border),
        )),
    ];
    frame.render_widget(Paragraph::new(top), layout[0]);

    let items = state
        .memory_review
        .as_ref()
        .map(|r| r.items.as_slice())
        .unwrap_or_default();
    let mut lines: Vec<Line<'static>> = Vec::new();
    if items.is_empty() {
        lines.push(Line::from(Span::styled(
            "  Nothing to review.",
            Style::default().fg(t.text_muted),
        )));
    }
    let list_h = (layout[1].height as usize / 2).max(1);
    let sel = selected.min(items.len().saturating_sub(1));
    let scroll_top = if sel >= list_h { sel + 1 - list_h } else { 0 };
    let width = layout[1].width.saturating_sub(24).max(16) as usize;
    for (i, item) in items.iter().enumerate().skip(scroll_top).take(list_h) {
        let is_sel = i == sel;
        let row_bg = if is_sel { t.surface_active } else { t.bg };
        let color = match item.reason {
            hespa_proto::MemoryReviewReason::Contradiction => t.danger,
            hespa_proto::MemoryReviewReason::LowConfidence => t.warning,
            hespa_proto::MemoryReviewReason::Stale => t.text_muted,
        };
        let triple = format!(
            "{} · {} → {}",
            item.fact.subject, item.fact.predicate, item.fact.object
        );
        lines.push(
            Line::from(vec![
                Span::styled(
                    if is_sel { " ▎ " } else { "   " },
                    Style::default().fg(t.text).bg(row_bg),
                ),
                Span::styled(
                    format!("{:<15}", item.reason.label()),
                    Style::default()
                        .fg(color)
                        .bg(row_bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    truncate(&triple, width),
                    Style::default().fg(t.text).bg(row_bg),
                ),
            ])
            .style(Style::default().bg(row_bg)),
        );
        lines.push(
            Line::from(Span::styled(
                format!("                  {}", truncate(&item.detail, width)),
                Style::default().fg(t.text_muted).bg(row_bg),
            ))
            .style(Style::default().bg(row_bg)),
        );
    }
    frame.render_widget(
        Paragraph::new(lines).style(Style::default().bg(t.bg)),
        layout[1],
    );
    frame.render_widget(
        Paragraph::new(modal_hint(
            "c keep (confirm)  x outdated (invalidate)  D delete permanently  r refresh  Esc back",
            t,
        )),
        layout[2],
    );
}

fn draw_rooms_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    selected: usize,
    input: &str,
    mode: &RoomsModalMode,
) {
    let t = &state.theme;
    let inner = workspace_canvas_inner(frame, area, t);

    match mode {
        RoomsModalMode::Create {
            name,
            selected_bots,
            bot_cursor,
            focus_bots,
        } => {
            let layout = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(6), Constraint::Length(1)])
                .split(inner);

            let mut lines = vec![
                Line::from(""),
                Line::from(Span::styled(
                    "  New War-Room",
                    Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
                )),
                Line::from(""),
                modal_field("Name", name, !*focus_bots, t),
                Line::from(""),
                Line::from(Span::styled(
                    "  Select Bots:",
                    Style::default()
                        .fg(if *focus_bots { t.accent } else { t.text_muted })
                        .add_modifier(Modifier::BOLD),
                )),
            ];
            for (idx, bot) in state.bots.iter().enumerate() {
                let checked = selected_bots.contains(&bot.id);
                let is_cur = *focus_bots && idx == *bot_cursor;
                lines.push(Line::from(vec![
                    Span::styled(
                        if is_cur { "   ▸ " } else { "     " },
                        Style::default().fg(t.accent),
                    ),
                    Span::styled(
                        if checked { "[✓] " } else { "[ ] " },
                        Style::default().fg(if checked { t.success } else { t.text_muted }),
                    ),
                    Span::styled(
                        bot.name.clone(),
                        Style::default().fg(if is_cur { t.accent } else { t.text }),
                    ),
                    Span::styled(
                        format!(" ({})", engine_short_tag(bot.engine)),
                        Style::default().fg(t.text_muted),
                    ),
                ]));
            }
            frame.render_widget(Paragraph::new(lines), layout[0]);
            frame.render_widget(
                Paragraph::new(modal_hint(
                    "Tab switch   Space toggle bot   Enter create   Esc back",
                    t,
                )),
                layout[1],
            );
        }
        RoomsModalMode::Chat => {
            state.last_rooms_rail_hits.borrow_mut().clear();
            let layout = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(6), Constraint::Length(1)])
                .split(inner);

            let rail_w = (layout[0].width / 4).clamp(20, 28);
            let cols = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Length(rail_w), Constraint::Min(30)])
                .split(layout[0]);

            // Borderless `t.surface` left rail + structural vertical hairline.
            let left_rail = Rect {
                width: cols[0].width.saturating_sub(1),
                ..cols[0]
            };
            state.last_rooms_rail_area.set(left_rail);
            fill_surface(frame, left_rail, t.surface);
            draw_hairline_v(
                frame,
                cols[0].x.saturating_add(cols[0].width.saturating_sub(1)),
                cols[0].y,
                cols[0].height,
                t.border,
                t.bg,
            );

            let selected_idx = selected.min(state.rooms.len().saturating_sub(1));
            let rail_view_h = left_rail.height.saturating_sub(2) as usize;
            let rail_scroll = if rail_view_h > 0 && selected_idx >= rail_view_h {
                selected_idx + 1 - rail_view_h
            } else {
                0
            };
            let mut list_lines: Vec<Line<'static>> = vec![
                Line::from(Span::styled(
                    format!("  ROOMS ({})", state.rooms.len()),
                    Style::default()
                        .fg(t.text_muted)
                        .bg(t.surface)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::from("").style(Style::default().bg(t.surface)),
            ];
            let mut rail_hits: Vec<(Rect, usize)> = Vec::new();
            let room_name_w = usize::from(left_rail.width).saturating_sub(10).max(8);
            if state.rooms.is_empty() {
                list_lines.push(Line::from(Span::styled(
                    "  No rooms. Press n.",
                    Style::default().fg(t.text_muted).bg(t.surface),
                )));
            } else {
                for (i, room) in state
                    .rooms
                    .iter()
                    .enumerate()
                    .skip(rail_scroll)
                    .take(rail_view_h)
                {
                    let row_y = left_rail.y.saturating_add(list_lines.len() as u16);
                    rail_hits.push((
                        Rect {
                            x: left_rail.x,
                            y: row_y,
                            width: left_rail.width,
                            height: 1,
                        },
                        i,
                    ));
                    let active = i == selected_idx;
                    let bg = if active { t.surface_active } else { t.surface };
                    list_lines.push(
                        Line::from(vec![
                            Span::styled(
                                if active { "▎ " } else { "  " },
                                Style::default().fg(t.text).bg(bg),
                            ),
                            Span::styled(
                                format!("#{}", truncate(&room.name, room_name_w)),
                                Style::default()
                                    .fg(if active { t.text } else { t.text_muted })
                                    .bg(bg)
                                    .add_modifier(if active {
                                        Modifier::BOLD
                                    } else {
                                        Modifier::empty()
                                    }),
                            ),
                            Span::styled(
                                format!(" ({})", room.bot_ids.len()),
                                Style::default().fg(t.text_muted).bg(bg),
                            ),
                        ])
                        .style(Style::default().bg(bg)),
                    );
                }
            }
            *state.last_rooms_rail_hits.borrow_mut() = rail_hits;
            frame.render_widget(
                Paragraph::new(list_lines).style(Style::default().bg(t.surface)),
                left_rail,
            );

            let right_area = Rect {
                x: cols[1].x.saturating_add(1),
                width: cols[1].width.saturating_sub(1),
                ..cols[1]
            };
            let right = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(2), // Room header + hairline
                    Constraint::Min(3),    // Wrapped multi-line Markdown messages
                    Constraint::Length(2), // Hairline + input
                ])
                .split(right_area);

            if let Some(room) = state.rooms.get(selected_idx) {
                let member_tags: Vec<String> = room
                    .bot_ids
                    .iter()
                    .map(|bid| format!("@{}", bot_name_for(state, *bid)))
                    .collect();
                let hdr = Line::from(vec![
                    Span::raw(" "),
                    Span::styled(
                        format!("#{}", room.name),
                        Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!("  {}", member_tags.join(" ")),
                        Style::default().fg(t.text_muted),
                    ),
                ]);
                frame.render_widget(
                    Paragraph::new(hdr).style(Style::default().bg(t.bg)),
                    Rect {
                        height: 1,
                        ..right[0]
                    },
                );
                draw_hairline_h(
                    frame,
                    Rect {
                        y: right[0].y.saturating_add(1),
                        height: 1,
                        ..right[0]
                    },
                    t.border,
                    t.bg,
                );

                let msgs = state
                    .room_messages
                    .get(&room.id)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let msg_w = usize::from(right[1].width).max(16);
                let mut logical_lines: Vec<Line<'static>> = Vec::new();
                if msgs.is_empty() {
                    logical_lines.push(Line::from(Span::styled(
                        "  No messages yet. Mention @bot to start.",
                        Style::default().fg(t.text_muted),
                    )));
                } else {
                    for m in msgs {
                        let sender_color = if m.sender_bot_id.is_some() {
                            t.accent_secondary
                        } else {
                            t.text
                        };
                        logical_lines.push(Line::from(vec![
                            Span::styled(
                                format!("  {} ", m.sender),
                                Style::default()
                                    .fg(sender_color)
                                    .add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(
                                m.ts.format("%H:%M").to_string(),
                                Style::default().fg(t.text_muted),
                            ),
                        ]));
                        // Full multi-line Markdown rendering (never truncated to 1 line!).
                        let md_lines = render_markdown_with_width(&m.text, t, Some(msg_w));
                        logical_lines.extend(md_lines);
                        logical_lines.push(Line::from(""));
                    }
                }
                let wrapped_msgs = wrap_lines(logical_lines, msg_w);
                let view_h = right[1].height as usize;
                let max_scroll = wrapped_msgs.len().saturating_sub(view_h);
                let eff_scroll = usize::from(state.room_scroll).min(max_scroll);
                let top = max_scroll.saturating_sub(eff_scroll);
                let visible_msgs: Vec<Line<'static>> =
                    wrapped_msgs.into_iter().skip(top).take(view_h).collect();
                frame.render_widget(
                    Paragraph::new(visible_msgs).style(Style::default().bg(t.bg)),
                    right[1],
                );

                draw_hairline_h(
                    frame,
                    Rect {
                        height: 1,
                        ..right[2]
                    },
                    t.border,
                    t.bg,
                );
                let input_line = Line::from(vec![
                    Span::styled(" ▎ ", Style::default().fg(t.text).bg(t.surface_elevated)),
                    Span::styled(
                        "> ",
                        Style::default()
                            .fg(t.accent_secondary)
                            .bg(t.surface_elevated),
                    ),
                    Span::styled(
                        format!("{input}▏"),
                        Style::default().fg(t.text).bg(t.surface_elevated),
                    ),
                ])
                .style(Style::default().bg(t.surface_elevated));
                frame.render_widget(
                    Paragraph::new(input_line).style(Style::default().bg(t.surface_elevated)),
                    Rect {
                        y: right[2].y.saturating_add(1),
                        height: 1,
                        ..right[2]
                    },
                );
            } else {
                frame.render_widget(
                    Paragraph::new(Line::from(Span::styled(
                        "  Select or create a room (n).",
                        Style::default().fg(t.text_muted),
                    ))),
                    right[1],
                );
            }

            frame.render_widget(
                Paragraph::new(modal_hint(
                    "↑/↓ rooms   PgUp/PgDn scroll   n new   d delete   Enter send (@bot)   Esc close",
                    t,
                )),
                layout[1],
            );
        }
    }
}

fn draw_library_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    selected: usize,
    mode: &LibraryModalMode,
) {
    let t = &state.theme;
    let inner = workspace_canvas_inner(frame, area, t);

    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(4), Constraint::Length(1)])
        .split(inner);

    match mode {
        LibraryModalMode::Browse => {
            let active_bot_id = state.active_bot().map(|b| b.id);
            let active_bot_name = state.active_bot().map_or("no bot", |b| b.name.as_str());
            let assigned_count = active_bot_id
                .and_then(|bid| state.bot_library.get(&bid))
                .map_or(0, Vec::len);
            let mut lines = vec![
                Line::from(vec![
                    Span::styled(
                        format!("  {active_bot_name}"),
                        Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!(" · {assigned_count} assigned"),
                        Style::default().fg(t.text_muted),
                    ),
                ]),
                Line::from(""),
            ];

            let items = &state.library_items;
            let selected_idx = selected.min(items.len().saturating_sub(1));
            let mut selected_line = 0usize;
            let row_w = usize::from(layout[0].width);
            let name_w = row_w.saturating_sub(62).clamp(12, 20);
            let desc_w = row_w.saturating_sub(42 + name_w).max(12);
            if items.is_empty() {
                lines.push(Line::from(Span::styled(
                    "  No library items. Press c (catalog), i (install URL), or n (new).",
                    Style::default().fg(t.text_muted),
                )));
            } else {
                for (i, item) in items.iter().enumerate() {
                    let is_sel = i == selected_idx;
                    if is_sel {
                        selected_line = lines.len();
                    }
                    let row_bg = if is_sel { t.surface_active } else { t.bg };
                    let assigned = active_bot_id
                        .is_some_and(|bid| state.is_library_item_assigned(bid, item.id));
                    let meta = state.library_meta.get(&item.id);
                    let is_pinned = meta.is_some_and(|m| m.pinned);
                    let is_archived = meta.is_some_and(|m| m.archived);
                    let is_eligible = meta.is_none_or(|m| m.eligible);
                    let use_count = meta.map_or(0, |m| m.use_count);
                    let kind_color = if is_archived {
                        t.text_muted
                    } else {
                        match item.kind {
                            LibraryItemKind::Skill => t.accent_secondary,
                            LibraryItemKind::Mcp => t.tool_accent,
                        }
                    };
                    let mut name_style = Style::default()
                        .fg(if is_archived { t.text_muted } else { t.text })
                        .bg(row_bg);
                    if is_archived {
                        name_style = name_style.add_modifier(Modifier::DIM);
                    } else {
                        name_style = name_style.add_modifier(Modifier::BOLD);
                    }

                    let mut row_spans = vec![
                        Span::styled(
                            if is_sel { " ▎ " } else { "   " },
                            Style::default().fg(t.text).bg(row_bg),
                        ),
                        Span::styled(
                            if assigned { "[✓] " } else { "[ ] " },
                            Style::default()
                                .fg(if assigned { t.success } else { t.text_muted })
                                .bg(row_bg),
                        ),
                        Span::styled(
                            format!("{:<5} ", item.kind.as_str()),
                            Style::default()
                                .fg(kind_color)
                                .bg(row_bg)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            if is_pinned { "★ " } else { "  " },
                            Style::default().fg(t.warning).bg(row_bg),
                        ),
                        Span::styled(
                            format!("{:<name_w$} ", truncate(&item.name, name_w)),
                            name_style,
                        ),
                    ];
                    if is_archived {
                        row_spans.push(Span::styled(
                            "[archived] ",
                            Style::default()
                                .fg(t.text_muted)
                                .bg(row_bg)
                                .add_modifier(Modifier::DIM),
                        ));
                    } else if is_eligible {
                        row_spans.push(Span::styled(
                            "[eligible] ",
                            Style::default().fg(t.success).bg(row_bg),
                        ));
                    } else {
                        let missing_lbl = meta
                            .filter(|m| !m.missing_requirements.is_empty())
                            .map(|m| format!("[missing: {}] ", m.missing_requirements.join(",")))
                            .unwrap_or_else(|| "[missing] ".to_owned());
                        row_spans.push(Span::styled(
                            missing_lbl,
                            Style::default().fg(t.warning).bg(row_bg),
                        ));
                    }
                    if use_count > 0 {
                        row_spans.push(Span::styled(
                            format!("{use_count}× "),
                            Style::default().fg(t.text_muted).bg(row_bg),
                        ));
                    }
                    row_spans.push(Span::styled(
                        truncate(&item.description, desc_w),
                        Style::default().fg(t.text_muted).bg(row_bg),
                    ));
                    lines.push(Line::from(row_spans).style(Style::default().bg(row_bg)));
                }
            }
            let view_h = layout[0].height as usize;
            let scroll_top = if view_h > 0 && selected_line >= view_h {
                selected_line + 1 - view_h
            } else {
                0
            };
            let visible: Vec<Line<'static>> =
                lines.into_iter().skip(scroll_top).take(view_h).collect();
            frame.render_widget(
                Paragraph::new(visible).style(Style::default().bg(t.bg)),
                layout[0],
            );
            frame.render_widget(
                Paragraph::new(modal_hint(
                    "Space assign  c catalog  i install  p pin  x archive  n new  d del",
                    t,
                )),
                layout[1],
            );
        }
        LibraryModalMode::Catalog { selected } => {
            super::modals_catalog::draw_catalog_tab(frame, layout[0], layout[1], state, *selected);
        }
        LibraryModalMode::Create {
            kind_idx,
            name,
            description,
            content,
            field,
        } => {
            let kind = LIBRARY_KIND_CHOICES
                .get(*kind_idx)
                .copied()
                .unwrap_or(LibraryItemKind::Skill);
            let lines = vec![
                Line::from(""),
                Line::from(Span::styled(
                    "  New Library Item",
                    Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
                )),
                Line::from(""),
                modal_selector("Kind", kind.as_str(), *field == 0, t),
                Line::from(""),
                modal_field("Name", name, *field == 1, t),
                Line::from(""),
                modal_field("Desc", description, *field == 2, t),
                Line::from(""),
                modal_field("Content", content, *field == 3, t),
            ];
            frame.render_widget(Paragraph::new(lines), layout[0]);
            frame.render_widget(
                Paragraph::new(modal_hint("Tab next   ←/→ kind   Enter add   Esc back", t)),
                layout[1],
            );
        }
        LibraryModalMode::Install {
            source_url,
            pinned_sha,
            field,
        } => {
            let lines = vec![
                Line::from(""),
                Line::from(Span::styled(
                    "  Install Portable Skill (agentskills.io)",
                    Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                )),
                Line::from(""),
                modal_field("Source URL", source_url, *field == 0, t),
                Line::from(""),
                modal_field("Pinned SHA", pinned_sha, *field == 1, t),
                Line::from(""),
                Line::from(Span::styled(
                    "  Supports https:// SKILL.md URLs or git repos; optional pin = full SHA-256 / commit id.",
                    Style::default().fg(t.text_muted),
                )),
            ];
            frame.render_widget(Paragraph::new(lines), layout[0]);
            frame.render_widget(
                Paragraph::new(modal_hint("Tab next   Enter install   Esc back", t)),
                layout[1],
            );
        }
    }
}

fn draw_hosts_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    selected: usize,
    mode: &HostsModalMode,
) {
    let t = &state.theme;
    let inner = workspace_canvas_inner(frame, area, t);

    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(4), Constraint::Length(1)])
        .split(inner);

    match mode {
        HostsModalMode::Browse => {
            let peers = state.effective_remote_hosts();
            let rows = state.host_browse_rows();
            let selected_idx = selected.min(rows.len().saturating_sub(1));
            let row_w = usize::from(layout[0].width);
            let addr_w = row_w.saturating_sub(38).max(16);
            let mut lines: Vec<Line<'static>> = Vec::new();
            let mut selected_line = 0usize;
            if rows.is_empty() {
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    "  No remote Tailscale hosts configured.",
                    Style::default().fg(t.text_muted),
                )));
            } else {
                for (row_idx, row) in rows.iter().enumerate() {
                    let is_sel = row_idx == selected_idx;
                    if is_sel {
                        selected_line = lines.len();
                    }
                    let row_bg = if is_sel { t.surface_active } else { t.bg };
                    let cursor = if is_sel { " ▎ " } else { "   " };
                    match *row {
                        HostBrowseRow::Peer(peer_idx) => {
                            let Some(peer) = peers.get(peer_idx) else {
                                continue;
                            };
                            let (badge, badge_color) = if peer.connected {
                                ("[connected]", t.success)
                            } else {
                                ("[offline]", t.text_muted)
                            };
                            let addr = peer
                                .host
                                .tailscale_name
                                .as_deref()
                                .unwrap_or(peer.host.ws_url.as_str());
                            let mut peer_spans = vec![
                                Span::styled(cursor, Style::default().fg(t.text).bg(row_bg)),
                                Span::styled(
                                    format!("{:<16}", truncate(&peer.host.name, 16)),
                                    Style::default()
                                        .fg(t.text)
                                        .bg(row_bg)
                                        .add_modifier(Modifier::BOLD),
                                ),
                                Span::styled(
                                    format!("{badge:<12} "),
                                    Style::default().fg(badge_color).bg(row_bg),
                                ),
                                Span::styled(
                                    truncate(addr, addr_w),
                                    Style::default().fg(t.text_muted).bg(row_bg),
                                ),
                            ];
                            if let Some(auth_env) = state.host_auth_envs.get(&peer.host.id) {
                                peer_spans.push(Span::styled(
                                    format!("  [auth: {auth_env}]"),
                                    Style::default().fg(t.accent_secondary).bg(row_bg),
                                ));
                            }
                            lines.push(Line::from(peer_spans).style(Style::default().bg(row_bg)));
                            if peer.bots.is_empty() {
                                lines.push(Line::from(Span::styled(
                                    "       (no remote bots)",
                                    Style::default().fg(t.text_muted),
                                )));
                            }
                        }
                        HostBrowseRow::RemoteBot { peer_idx, bot_idx } => {
                            let Some(bot) = peers.get(peer_idx).and_then(|p| p.bots.get(bot_idx))
                            else {
                                continue;
                            };
                            lines.push(
                                Line::from(vec![
                                    Span::styled(cursor, Style::default().fg(t.text).bg(row_bg)),
                                    Span::styled(
                                        "   └─ ",
                                        Style::default().fg(t.border_focus).bg(row_bg),
                                    ),
                                    Span::styled(
                                        bot.name.clone(),
                                        Style::default()
                                            .fg(if is_sel { t.text } else { t.accent_secondary })
                                            .bg(row_bg)
                                            .add_modifier(if is_sel {
                                                Modifier::BOLD
                                            } else {
                                                Modifier::empty()
                                            }),
                                    ),
                                    Span::styled(
                                        format!(" ({})", engine_short_tag(bot.engine)),
                                        Style::default().fg(t.text_muted).bg(row_bg),
                                    ),
                                ])
                                .style(Style::default().bg(row_bg)),
                            );
                        }
                    }
                }
            }
            let view_h = layout[0].height as usize;
            let scroll_top = if view_h > 0 && selected_line >= view_h {
                selected_line + 1 - view_h
            } else {
                0
            };
            let visible: Vec<Line<'static>> =
                lines.into_iter().skip(scroll_top).take(view_h).collect();
            frame.render_widget(
                Paragraph::new(visible).style(Style::default().bg(t.bg)),
                layout[0],
            );
            frame.render_widget(
                Paragraph::new(modal_hint(
                    "Enter stream   s message   t auth   a add   d remove   r refresh   Esc close",
                    t,
                )),
                layout[1],
            );
        }
        HostsModalMode::AddHost {
            name,
            ws_url,
            tailscale_name,
            auth_token_env,
            field,
        } => {
            let lines = vec![
                Line::from(""),
                Line::from(Span::styled(
                    "  Add Tailscale Peer",
                    Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                )),
                Line::from(""),
                modal_field("Name", name, *field == 0, t),
                Line::from(""),
                modal_field("WS URL", ws_url, *field == 1, t),
                Line::from(""),
                modal_field("Tailscale", tailscale_name, *field == 2, t),
                Line::from(""),
                modal_field("Auth Env", auth_token_env, *field == 3, t),
                Line::from(""),
                Line::from(Span::styled(
                    "  Optional env var holding Bearer token for remote peer authentication.",
                    Style::default().fg(t.text_muted),
                )),
            ];
            frame.render_widget(Paragraph::new(lines), layout[0]);
            frame.render_widget(
                Paragraph::new(modal_hint("Tab next   Enter add   Esc back", t)),
                layout[1],
            );
        }
        HostsModalMode::SetAuth {
            host_name,
            auth_token_env,
            ..
        } => {
            let lines = vec![
                Line::from(""),
                Line::from(Span::styled(
                    format!("  Remote Host Auth — {host_name}"),
                    Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                )),
                Line::from(""),
                modal_field("Auth Env", auth_token_env, true, t),
                Line::from(""),
                Line::from(Span::styled(
                    "  Env var holding Bearer token (leave empty and press Enter to clear).",
                    Style::default().fg(t.text_muted),
                )),
            ];
            frame.render_widget(Paragraph::new(lines), layout[0]);
            frame.render_widget(
                Paragraph::new(modal_hint("Enter save   Esc back", t)),
                layout[1],
            );
        }
        HostsModalMode::SendMessage {
            host_name,
            bot_name,
            text,
            field,
        } => {
            let lines = vec![
                Line::from(""),
                Line::from(Span::styled(
                    format!("  Send to {host_name}"),
                    Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                )),
                Line::from(""),
                modal_field("Bot", bot_name, *field == 0, t),
                Line::from(""),
                modal_field("Message", text, *field == 1, t),
            ];
            frame.render_widget(Paragraph::new(lines), layout[0]);
            frame.render_widget(
                Paragraph::new(modal_hint("Tab next   Enter send   Esc back", t)),
                layout[1],
            );
        }
    }
}

fn draw_knowledge_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    query: &str,
    selected: usize,
    scroll: u16,
    mode: &KnowledgeModalMode,
) {
    let t = &state.theme;
    let inner = workspace_canvas_inner(frame, area, t);

    if let KnowledgeModalMode::Edit {
        name,
        content,
        field,
        is_new,
    } = mode
    {
        state.last_knowledge_preview_area.set(Rect::default());
        let layout = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(6), Constraint::Length(1)])
            .split(inner);
        let heading = if *is_new {
            "  New Knowledge Note (shared/KNOWLEDGE/)"
        } else {
            "  Edit Knowledge Note"
        };
        let mut lines = vec![
            Line::from(""),
            Line::from(Span::styled(
                heading,
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
            modal_field("Filename", name, *field == 0, t),
            Line::from(""),
            Line::from(Span::styled(
                if *field == 1 {
                    " ▎ Content (Markdown · Shift/Opt+Enter or Ctrl+J newline):"
                } else {
                    "   Content (Markdown):"
                },
                Style::default().fg(if *field == 1 { t.text } else { t.text_muted }),
            )),
        ];
        let content_bg = if *field == 1 {
            t.surface_elevated
        } else {
            t.surface
        };
        let raw_lines: Vec<&str> = if content.is_empty() {
            vec![""]
        } else {
            content.split('\n').collect()
        };
        let total = raw_lines.len();
        for (idx, l) in raw_lines.into_iter().enumerate() {
            let suffix = if *field == 1 && idx + 1 == total {
                "▏"
            } else {
                ""
            };
            lines.push(
                Line::from(Span::styled(
                    format!("   {l}{suffix}"),
                    Style::default().fg(t.text).bg(content_bg),
                ))
                .style(Style::default().bg(content_bg)),
            );
        }
        frame.render_widget(
            Paragraph::new(lines)
                .style(Style::default().bg(t.bg))
                .wrap(Wrap { trim: false }),
            layout[0],
        );
        frame.render_widget(
            Paragraph::new(modal_hint(
                "Tab switch field   Ctrl+J newline   Ctrl+S / Enter save   Esc back",
                t,
            )),
            layout[1],
        );
        return;
    }

    let show_filter = matches!(mode, KnowledgeModalMode::Filter) || !query.is_empty();
    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(if show_filter { 2 } else { 0 }), // Filter bar
            Constraint::Min(6),                                  // Split doc rail + Markdown reader
            Constraint::Length(1),                               // Hint
        ])
        .split(inner);

    if show_filter {
        let filter_lines = vec![
            modal_field(
                "Search",
                query,
                matches!(mode, KnowledgeModalMode::Filter),
                t,
            ),
            Line::from(Span::styled(
                " ".to_owned() + &"─".repeat(inner.width.saturating_sub(2) as usize),
                Style::default().fg(t.border),
            )),
        ];
        frame.render_widget(Paragraph::new(filter_lines), layout[0]);
    }

    let docs = state.filtered_knowledge_docs(query);
    let selected_idx = selected.min(docs.len().saturating_sub(1));

    let rail_w = (layout[1].width / 3).clamp(22, 30);
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(rail_w), Constraint::Min(30)])
        .split(layout[1]);

    // Borderless `t.surface` left rail + hairline.
    let left_rail = Rect {
        width: cols[0].width.saturating_sub(1),
        ..cols[0]
    };
    fill_surface(frame, left_rail, t.surface);
    draw_hairline_v(
        frame,
        cols[0].x.saturating_add(cols[0].width.saturating_sub(1)),
        cols[0].y,
        cols[0].height,
        t.border,
        t.bg,
    );

    let rail_view_h = left_rail.height.saturating_sub(2) as usize;
    let rail_scroll = if rail_view_h > 0 && selected_idx >= rail_view_h {
        selected_idx + 1 - rail_view_h
    } else {
        0
    };
    let name_w = usize::from(left_rail.width).saturating_sub(4).max(10);
    let mut list_lines: Vec<Line<'static>> = vec![
        Line::from(Span::styled(
            format!("  NOTES ({})", docs.len()),
            Style::default()
                .fg(t.text_muted)
                .bg(t.surface)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from("").style(Style::default().bg(t.surface)),
    ];
    if docs.is_empty() {
        list_lines.push(Line::from(Span::styled(
            "  No notes. Press n.",
            Style::default().fg(t.text_muted).bg(t.surface),
        )));
    } else {
        for (i, doc) in docs.iter().enumerate().skip(rail_scroll).take(rail_view_h) {
            let active = i == selected_idx;
            let bg = if active { t.surface_active } else { t.surface };
            list_lines.push(
                Line::from(vec![
                    Span::styled(
                        if active { "▎ " } else { "  " },
                        Style::default().fg(t.text).bg(bg),
                    ),
                    Span::styled(
                        truncate(&doc.name, name_w),
                        Style::default()
                            .fg(if active { t.text } else { t.text_muted })
                            .bg(bg)
                            .add_modifier(if active {
                                Modifier::BOLD
                            } else {
                                Modifier::empty()
                            }),
                    ),
                ])
                .style(Style::default().bg(bg)),
            );
        }
    }
    frame.render_widget(
        Paragraph::new(list_lines).style(Style::default().bg(t.surface)),
        left_rail,
    );

    let preview_area = Rect {
        x: cols[1].x.saturating_add(1),
        width: cols[1].width.saturating_sub(1),
        ..cols[1]
    };
    state.last_knowledge_preview_area.set(preview_area);
    let preview_w = usize::from(preview_area.width).max(16);

    let preview_lines: Vec<Line<'static>> = if let Some(doc) = docs.get(selected_idx) {
        let mut out = vec![
            Line::from(vec![
                Span::raw("  "),
                Span::styled(
                    doc.name.clone(),
                    Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    if doc.source.is_shared() {
                        ""
                    } else {
                        "  · read-only"
                    },
                    Style::default().fg(t.text_muted),
                ),
                Span::styled(
                    format!("  {}", doc.updated_at.format("%Y-%m-%d %H:%M")),
                    Style::default().fg(t.text_muted),
                ),
            ]),
            Line::from(Span::styled(
                " ".to_owned() + &"─".repeat(preview_area.width.saturating_sub(2) as usize),
                Style::default().fg(t.border),
            )),
            Line::from(""),
        ];
        if doc.truncated && doc.content.is_empty() {
            out.push(Line::from(Span::styled(
                "  Loading note…",
                Style::default().fg(t.text_muted),
            )));
        } else {
            let md_lines = render_markdown_with_width(&doc.content, t, Some(preview_w));
            out.extend(wrap_lines(md_lines, preview_w));
        }
        out
    } else if !state.knowledge_hits.is_empty() {
        state
            .knowledge_hits
            .iter()
            .take(12)
            .map(|h| {
                Line::from(vec![
                    Span::styled(
                        format!("  {}: ", h.name),
                        Style::default().fg(t.accent_secondary),
                    ),
                    Span::styled(
                        truncate(
                            &h.snippet,
                            preview_w.saturating_sub(h.name.len() + 6).max(16),
                        ),
                        Style::default().fg(t.text),
                    ),
                ])
            })
            .collect()
    } else {
        vec![Line::from(Span::styled(
            "  shared/KNOWLEDGE/ — press n to create your first note.",
            Style::default().fg(t.text_muted),
        ))]
    };
    frame.render_widget(
        Paragraph::new(preview_lines)
            .style(Style::default().bg(t.bg))
            .scroll((scroll, 0)),
        preview_area,
    );

    let hint = if matches!(mode, KnowledgeModalMode::Filter) {
        "Type to filter   Enter search   ↑/↓ select   Esc back"
    } else {
        "↑/↓ select   PgUp/PgDn scroll   n new   e edit   / search   Esc close"
    };
    frame.render_widget(Paragraph::new(modal_hint(hint, t)), layout[2]);
}

fn draw_quota_modal(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let t = &state.theme;
    let inner = workspace_canvas_inner(frame, area, t);

    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(4), Constraint::Length(1)])
        .split(inner);

    let mut lines: Vec<Line<'static>> = vec![Line::from("")];
    if let Some(stats) = &state.quota_stats {
        let util_color = match stats.utilization_pct {
            Some(p) if p >= stats.throttle_pct => t.danger,
            Some(p) if p >= 60.0 => t.warning,
            _ => t.success,
        };
        let mut util_spans = vec![Span::styled(
            "  Utilization   ",
            Style::default().fg(t.text_muted),
        )];
        match stats.utilization_pct {
            Some(pct) => {
                util_spans.extend(render_mini_gauge(pct / 100.0, 20, util_color, t.border));
                util_spans.push(Span::styled(
                    format!("  {pct:.0}%"),
                    Style::default().fg(util_color).add_modifier(Modifier::BOLD),
                ));
            }
            None => {
                util_spans.push(Span::styled("n/a", Style::default().fg(t.text_muted)));
            }
        }
        util_spans.push(Span::styled(
            format!("   throttle {:.0}%", stats.throttle_pct),
            Style::default().fg(t.text_muted),
        ));
        lines.push(Line::from(util_spans));

        let mut cache_spans = vec![Span::styled(
            "  Cache Hit     ",
            Style::default().fg(t.text_muted),
        )];
        cache_spans.extend(render_mini_gauge(
            stats.cache_hit_ratio,
            14,
            t.accent_secondary,
            t.border,
        ));
        cache_spans.push(Span::styled(
            format!("  {:.1}%", stats.cache_hit_ratio * 100.0),
            Style::default()
                .fg(t.accent_secondary)
                .add_modifier(Modifier::BOLD),
        ));
        cache_spans.push(Span::styled(
            "     Total Spend  ",
            Style::default().fg(t.text_muted),
        ));
        cache_spans.push(Span::styled(
            format!("${:.4}", stats.total_cost_usd),
            Style::default().fg(t.text).add_modifier(Modifier::BOLD),
        ));
        lines.push(Line::from(cache_spans));

        // 2×4 Braille Sparkline visualizing relative bot turn distribution.
        if !stats.bot_costs.is_empty() {
            let max_turns = stats
                .bot_costs
                .iter()
                .map(|r| r.turns)
                .max()
                .unwrap_or(1)
                .max(1) as f64;
            let samples: Vec<f64> = stats
                .bot_costs
                .iter()
                .map(|r| (r.turns as f64) / max_turns)
                .collect();
            let spark = render_braille_sparkline(&samples, 18, t.accent_secondary);
            let mut spark_spans = vec![Span::styled(
                "  Activity      ",
                Style::default().fg(t.text_muted),
            )];
            spark_spans.extend(spark.spans);
            lines.push(Line::from(spark_spans));
        }

        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            format!(
                "  {:<16} {:>6} {:>9} {:>9} {:>10} {:>10}",
                "Bot", "Turns", "Input", "Output", "Cached", "Cost"
            ),
            Style::default()
                .fg(t.text_muted)
                .add_modifier(Modifier::BOLD),
        )));
        lines.push(Line::from(Span::styled(
            "  ──────────────────────────────────────────────────────────────",
            Style::default().fg(t.border),
        )));

        if stats.bot_costs.is_empty() {
            lines.push(Line::from(Span::styled(
                "  No recorded turns yet.",
                Style::default().fg(t.text_muted),
            )));
        } else {
            for row in &stats.bot_costs {
                lines.push(Line::from(vec![
                    Span::styled(
                        format!("  {:<16}", truncate(&row.bot_name, 16)),
                        Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!(
                            " {:>6} {:>9} {:>9} {:>10} ",
                            row.turns,
                            format_compact_tokens(row.input_tokens),
                            format_compact_tokens(row.output_tokens),
                            format_compact_tokens(row.cache_read_tokens),
                        ),
                        Style::default().fg(t.text_muted),
                    ),
                    Span::styled(
                        format!("${:>9.4}", row.cost_usd),
                        Style::default().fg(t.accent_secondary),
                    ),
                ]));
            }
        }
    } else {
        lines.push(Line::from(Span::styled(
            "  Loading quota stats…",
            Style::default().fg(t.text_muted),
        )));
    }

    frame.render_widget(
        Paragraph::new(lines).style(Style::default().bg(t.bg)),
        layout[0],
    );
    frame.render_widget(
        Paragraph::new(modal_hint("r refresh   Esc close", t)),
        layout[1],
    );
}
