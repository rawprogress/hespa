use super::*;

pub(super) fn draw_library_modal(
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
            super::super::modals_catalog::draw_catalog_tab(
                frame, layout[0], layout[1], state, *selected,
            );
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
