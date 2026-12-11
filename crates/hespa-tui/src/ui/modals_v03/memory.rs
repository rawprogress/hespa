use super::*;

/// "Shared across all bots" or "Bot: <name>" for the scope of a new fact.
fn remember_scope_label(state: &AppState, scope: Option<uuid::Uuid>) -> String {
    match scope {
        None => "Shared across all bots".to_owned(),
        Some(id) => state.bots.iter().find(|b| b.id == id).map_or_else(
            || "Bot: (removed)".to_owned(),
            |b| format!("Bot: {}", b.name),
        ),
    }
}

pub(super) fn draw_memory_modal(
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
            scope,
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
                Line::from(""),
                modal_field(
                    "Scope",
                    &remember_scope_label(state, *scope),
                    *field == 3,
                    t,
                ),
            ];
            frame.render_widget(Paragraph::new(form), layout[1]);
            frame.render_widget(
                Paragraph::new(modal_hint(
                    "Tab next   ←/→ scope   Enter save   Esc back",
                    t,
                )),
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
                    if is_sel && let Some(sid) = fact.source_session_id {
                        let label = state.find_session(sid).map_or_else(
                            || "deleted thread".to_owned(),
                            |s| match fact.source_seq {
                                Some(seq) => format!("{} #{seq}", truncate(&s.title, 24)),
                                None => truncate(&s.title, 24),
                            },
                        );
                        spans.push(Span::styled(
                            format!("  from {label} (o)"),
                            Style::default().fg(t.text_muted).bg(row_bg),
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
                    "c confirm  x invalidate  D delete  o source  t auto-confirm  R review  e/E export  h history  a add  i all  / recall"
                }
            };
            frame.render_widget(Paragraph::new(modal_hint(hint, t)), layout[2]);
        }
    }
}

pub(super) fn draw_memory_review(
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
