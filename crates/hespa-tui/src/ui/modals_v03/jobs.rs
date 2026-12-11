use super::*;

pub(super) fn job_action_badge(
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

pub(super) fn job_delivery_badge(delivery: JobDelivery) -> &'static str {
    match delivery {
        JobDelivery::Silent => "silent",
        JobDelivery::InboxOnOutput => "inbox",
        JobDelivery::InboxAlways => "always",
        JobDelivery::ChannelPush => "channel",
        JobDelivery::Digest => "digest",
    }
}

pub(super) fn job_delivery_label(delivery: JobDelivery) -> &'static str {
    match delivery {
        JobDelivery::InboxOnOutput => "Inbox on Output",
        JobDelivery::InboxAlways => "Inbox Always",
        JobDelivery::ChannelPush => "Channel Push",
        JobDelivery::Silent => "Silent (Log Only)",
        JobDelivery::Digest => "Digest (collect quietly)",
    }
}

pub(super) fn job_action_subtitle(job: &hespa_proto::Job) -> String {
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

pub(super) fn format_job_run_duration(duration_ms: Option<u64>) -> String {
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

pub(in crate::ui) fn draw_v03_modal(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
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
                    "↑/↓ select   Enter preview & restore   u undo last restore   r refresh   Esc close",
                    t,
                )),
                layout[1],
            );
        }
        Modal::RewindConfirm {
            checkpoint_id,
            label,
            scroll,
            ..
        } => {
            let popup = centered_rect(96, 28, area);
            state.last_floating_modal_rect.set(popup);
            frame.render_widget(Clear, popup);
            let block = modal_block(" Restore checkpoint ", t);
            let inner = block.inner(popup);
            frame.render_widget(block, popup);
            let layout = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(3),
                    Constraint::Min(3),
                    Constraint::Length(1),
                ])
                .split(inner);

            let preview = state
                .rewind_preview
                .as_ref()
                .filter(|p| p.checkpoint_id == *checkpoint_id);
            let muted = Style::default().fg(t.text_muted);
            let mut header = vec![Line::from(vec![
                Span::styled("Restore ", Style::default().fg(t.text)),
                Span::styled(
                    truncate(label, inner.width.saturating_sub(12) as usize),
                    Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                ),
            ])];
            let mut rows: Vec<Line<'static>> = Vec::new();
            match preview.map(|p| &p.result) {
                None => {
                    header.push(Line::from(Span::styled("Loading the changes…", muted)));
                }
                Some(Err(err)) => {
                    header.push(Line::from(Span::styled(
                        format!("Cannot restore: {err}"),
                        Style::default().fg(t.danger),
                    )));
                }
                Some(Ok((workspace, files))) => {
                    let adds: u32 = files.iter().map(|f| f.additions).sum();
                    let dels: u32 = files.iter().map(|f| f.deletions).sum();
                    header.push(Line::from(Span::styled(
                        format!(
                            "{} file(s) in {} change (+{adds} −{dels}); files created later are removed.",
                            files.len(),
                            truncate(workspace, 48)
                        ),
                        muted,
                    )));
                    header.push(Line::from(Span::styled(
                        "The current state is saved first: undo with /rewind undo.",
                        muted,
                    )));
                    if files.is_empty() {
                        rows.push(Line::from(Span::styled(
                            "  No file changes: the workspace already matches this checkpoint.",
                            muted,
                        )));
                    }
                    let path_w = inner.width.saturating_sub(22).max(12) as usize;
                    for f in files {
                        let color = match f.status.as_str() {
                            "A" => t.success,
                            "D" => t.danger,
                            _ => t.warning,
                        };
                        rows.push(Line::from(vec![
                            Span::styled(format!("  {:<2} ", f.status), Style::default().fg(color)),
                            Span::styled(
                                format!("{:<path_w$} ", truncate(&f.path, path_w)),
                                Style::default().fg(t.text),
                            ),
                            Span::styled(
                                format!("+{}", f.additions),
                                Style::default().fg(t.success),
                            ),
                            Span::styled(
                                format!(" −{}", f.deletions),
                                Style::default().fg(t.danger),
                            ),
                        ]));
                    }
                }
            }
            frame.render_widget(Paragraph::new(header), layout[0]);
            let max_scroll = rows.len().saturating_sub(layout[1].height as usize);
            let top = (*scroll as usize).min(max_scroll);
            let visible: Vec<Line<'static>> = rows.into_iter().skip(top).collect();
            frame.render_widget(Paragraph::new(visible), layout[1]);
            frame.render_widget(
                Paragraph::new(modal_hint(
                    "Enter/y restore   ↑/↓ scroll   n back   Esc close",
                    t,
                )),
                layout[2],
            );
        }
        Modal::DiffView {
            session_id,
            title,
            diff,
            scroll,
            selected_file,
            typing_comment,
            comment_input,
            ..
        } => {
            let inner = workspace_canvas_inner(frame, area, t);
            let draft = state.review_drafts.get(session_id);
            let comment_count = draft.map_or(0, |d| d.comments.len());
            let is_seen = |f: &hespa_proto::WorktreeDiffFile| {
                draft.is_some_and(|d| {
                    d.is_seen(&f.path, &hespa_proto::review_patch_fingerprint(&f.patch))
                })
            };
            let seen_count = state.diff_files.iter().filter(|f| is_seen(f)).count();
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
                    let seen = is_seen(f);
                    tree_lines.push(
                        Line::from(vec![
                            Span::styled(
                                if is_sel { "▎" } else { " " },
                                Style::default().fg(t.text).bg(bg),
                            ),
                            Span::styled(
                                if seen { "✓" } else { " " },
                                Style::default().fg(t.success).bg(bg),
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
                        "  ({line_count} lines · {comment_count} comments · {seen_count}/{} seen{})",
                        state.diff_files.len(),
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
                    let mark = if is_seen(f) { "✓" } else { "" };
                    let chip = format!(
                        " {mark}[{}] {short} +{} -{} ",
                        f.status, f.additions, f.deletions
                    );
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
                "[/] file  v seen  c note  u undo note  x req  p PR  r rebase-merge  m merge  d discard"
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
