use super::*;

pub(super) fn draw_knowledge_modal(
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
        original,
    } = mode
    {
        state.last_knowledge_preview_area.set(Rect::default());
        let layout = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(6), Constraint::Length(1)])
            .split(inner);
        let heading = if original.is_none() {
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
        "↑/↓ select   PgUp/PgDn scroll   n new   e edit   d delete   / search   Esc close"
    };
    frame.render_widget(Paragraph::new(modal_hint(hint, t)), layout[2]);
}
