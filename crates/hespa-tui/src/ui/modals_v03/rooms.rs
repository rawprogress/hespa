use super::*;

pub(super) fn draw_rooms_modal(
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
