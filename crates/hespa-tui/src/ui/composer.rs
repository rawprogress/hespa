//! Permission bar, attachment pills, clickable composer status strip, composer box,
//! live grouped `/` slash-command popup with scroll counter, and quiet footer.

use chrono::Utc;
use hespa_proto::{GoalStatus, InboxMode, LoopStatus, PermissionMode, SessionStatus};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, List, ListItem, Paragraph};
use unicode_width::UnicodeWidthStr;

use super::widgets::{fill_surface, render_mini_gauge};
use super::{attachment_chip_label, truncate};
use crate::app::{
    AppState, COMPOSER_MAX_VISIBLE_LINES, Focus, Modal, format_compact_duration, layout_composer,
    permission_short_label,
};

/// Returns the number of rows (0, 1, or 2) needed for the live Goal & Loop dock.
pub(super) fn goal_loop_dock_height(state: &AppState) -> u16 {
    let goal_row = usize::from(state.active_goal().is_some_and(|g| !g.status.is_terminal()));
    let loop_row = usize::from(state.active_loop().is_some_and(|l| !l.status.is_terminal()));
    (goal_row + loop_row) as u16
}

/// Renders the compact Goal & Loop live dock right above the composer status strip.
pub(super) fn draw_goal_loop_dock(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let t = &state.theme;
    let mut lines: Vec<Line<'static>> = Vec::new();
    let max_obj = (area.width as usize).saturating_sub(54).clamp(16, 48);

    if let Some(goal) = state.active_goal()
        && !goal.status.is_terminal()
    {
        let (badge, color) = match goal.status {
            GoalStatus::Active => ("GOAL", t.accent),
            GoalStatus::Paused => ("GOAL PAUSED", t.warning),
            GoalStatus::Achieved => ("GOAL DONE", t.success),
            GoalStatus::Failed | GoalStatus::Cancelled => ("GOAL", t.danger),
        };
        let gates_part = if goal.quality_gates.is_empty() {
            String::new()
        } else {
            format!(" · {} gates", goal.quality_gates.len())
        };
        let ratio = if goal.max_turns == 0 {
            0.0
        } else {
            (goal.turns_used as f64) / (goal.max_turns as f64)
        };
        let mut spans = vec![
            Span::raw("  "),
            Span::styled(
                format!(" {badge} "),
                Style::default()
                    .fg(t.bg)
                    .bg(color)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(" "),
            Span::styled(
                truncate(&goal.objective, max_obj),
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            ),
            Span::raw("  "),
        ];
        spans.extend(render_mini_gauge(ratio, 8, color, t.border));
        spans.push(Span::styled(
            format!(" {}/{}{gates_part}", goal.turns_used, goal.max_turns),
            Style::default().fg(t.accent_secondary),
        ));
        if area.width >= 76 {
            spans.push(Span::styled(
                "   /goal pause|clear",
                Style::default().fg(t.text_muted),
            ));
        }
        lines.push(Line::from(spans));
    }

    if let Some(lp) = state.active_loop()
        && !lp.status.is_terminal()
    {
        let (badge, color) = match lp.status {
            LoopStatus::Active => ("LOOP", t.accent_secondary),
            LoopStatus::Paused => ("LOOP PAUSED", t.warning),
            LoopStatus::Completed | LoopStatus::Stopped => ("LOOP", t.text_muted),
        };
        let cadence = match lp.interval_secs {
            Some(secs) => format!("every {}", format_compact_duration(secs)),
            None => "self-paced".to_owned(),
        };
        let ticks = if lp.max_ticks == 0 {
            format!("{}/∞", lp.ticks_fired)
        } else {
            format!("{}/{}", lp.ticks_fired, lp.max_ticks)
        };
        let secs_left = (lp.next_run_at - Utc::now()).num_seconds().max(0) as u64;
        let next_str = if lp.status == LoopStatus::Paused {
            "paused".to_owned()
        } else {
            format!("in {}", format_compact_duration(secs_left))
        };
        let mut spans = vec![
            Span::raw(" "),
            Span::styled(
                format!(" {badge} "),
                Style::default()
                    .fg(t.bg)
                    .bg(color)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(" "),
            Span::styled(truncate(&lp.prompt, max_obj), Style::default().fg(t.text)),
            Span::styled(
                format!("  {cadence} · {ticks} · {next_str}"),
                Style::default().fg(t.accent_secondary),
            ),
        ];
        if area.width >= 82 {
            spans.push(Span::styled(
                "   /loop pause|stop",
                Style::default().fg(t.text_muted),
            ));
        }
        lines.push(Line::from(spans));
    }

    if !lines.is_empty() {
        frame.render_widget(
            Paragraph::new(lines).style(Style::default().bg(t.surface)),
            area,
        );
    }
}

/// Renders the floating inline `@`-ContextRef autocomplete popup above the composer.
pub(super) fn draw_context_ref_popup(
    frame: &mut Frame<'_>,
    pane_area: Rect,
    anchor_y: u16,
    state: &AppState,
) {
    let matches = state.context_ref_popup_matches();
    if matches.is_empty() {
        return;
    }

    let t = &state.theme;
    let max_avail_height = anchor_y.saturating_sub(pane_area.y);
    if max_avail_height < 3 {
        return;
    }

    let max_visible = (max_avail_height.saturating_sub(2) as usize).min(10);
    let visible_rows = matches.len().min(max_visible);
    let popup_height = (visible_rows as u16) + 2;
    let popup_width = pane_area.width.saturating_sub(2).min(74);
    if popup_width < 18 {
        return;
    }
    let popup = Rect {
        x: pane_area.x + 1,
        y: anchor_y.saturating_sub(popup_height),
        width: popup_width,
        height: popup_height,
    };

    frame.render_widget(Clear, popup);

    let selected = state
        .context_ref_selected
        .min(matches.len().saturating_sub(1));
    let scroll_start = if selected >= visible_rows {
        selected + 1 - visible_rows
    } else {
        0
    };
    let scroll_end = (scroll_start + visible_rows).min(matches.len());

    let title = if matches.len() > max_visible {
        format!(
            " Context (@) · {}–{} of {} ",
            scroll_start + 1,
            scroll_end,
            matches.len()
        )
    } else {
        " Context (@) ".to_owned()
    };

    let block = Block::default()
        .title(Span::styled(
            title,
            Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(t.border_focus))
        .style(Style::default().bg(t.surface_elevated));

    let label_max = (popup_width as usize).saturating_sub(36).clamp(10, 32);
    let mut items: Vec<ListItem<'_>> = Vec::with_capacity(visible_rows);
    for (offset, item) in matches
        .iter()
        .skip(scroll_start)
        .take(visible_rows)
        .enumerate()
    {
        let idx = scroll_start + offset;
        let is_sel = idx == selected;
        let kind_color = match item.kind.as_str() {
            "git" => t.warning,
            "file" | "folder" => t.accent_secondary,
            _ => t.text_muted,
        };
        let label = truncate(&item.label, label_max);
        let spans = vec![
            Span::styled(
                if is_sel { " ▸ " } else { "   " },
                Style::default().fg(t.accent),
            ),
            Span::styled(
                format!("{:<20}", truncate(&item.token, 20)),
                Style::default()
                    .fg(if is_sel { t.accent } else { t.text })
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("— ", Style::default().fg(t.border)),
            Span::styled(
                format!("{label:<label_max$}"),
                Style::default().fg(if is_sel { t.text } else { t.text_muted }),
            ),
            Span::raw(" "),
            Span::styled(truncate(&item.kind, 6), Style::default().fg(kind_color)),
        ];
        let style = if is_sel {
            Style::default().bg(t.surface)
        } else {
            Style::default().bg(t.surface_elevated)
        };
        items.push(ListItem::new(Line::from(spans)).style(style));
    }

    frame.render_widget(List::new(items).block(block), popup);
}

pub(super) fn draw_permission_bar(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let t = &state.theme;
    let Some(perm) = state.active_pending_permission() else {
        return;
    };
    let desc = perm.description.as_deref().unwrap_or("(no description)");
    let block = Block::default()
        .title(Span::styled(
            format!(" Permission · {} ", perm.tool_name),
            Style::default()
                .fg(t.bg)
                .bg(t.warning)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(t.warning))
        .style(Style::default().bg(t.surface_elevated));

    let action_y = area.y.saturating_add(2);
    let inner_x = area.x.saturating_add(1);

    let action_line = if let Some(draft) = &state.permission_reject
        && draft.request_id == perm.request_id
    {
        state.last_permission_action_rects.set([Rect::default(); 3]);
        Line::from(vec![
            Span::styled(
                " Reject reason: ",
                Style::default().fg(t.danger).add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!("{}▏", draft.reason), Style::default().fg(t.text)),
            Span::styled(
                "   Enter send · Esc cancel",
                Style::default().fg(t.text_muted),
            ),
        ])
    } else {
        // Compute exact clickable hit rects for `[y] Allow once`, `[a] Allow session`, `[n] Reject`.
        let y_x = inner_x.saturating_add(1);
        let y_w = UnicodeWidthStr::width("[y] Allow once") as u16;
        let a_x = y_x.saturating_add(y_w).saturating_add(3);
        let a_w = UnicodeWidthStr::width("[a] Allow session") as u16;
        let n_x = a_x.saturating_add(a_w).saturating_add(3);
        let n_w = UnicodeWidthStr::width("[n] Reject") as u16;
        state.last_permission_action_rects.set([
            Rect {
                x: y_x,
                y: action_y,
                width: y_w,
                height: 1,
            },
            Rect {
                x: a_x,
                y: action_y,
                width: a_w,
                height: 1,
            },
            Rect {
                x: n_x,
                y: action_y,
                width: n_w,
                height: 1,
            },
        ]);
        Line::from(vec![
            Span::styled(
                " [y]",
                Style::default().fg(t.success).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" Allow once   ", Style::default().fg(t.text_muted)),
            Span::styled(
                "[a]",
                Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" Allow session   ", Style::default().fg(t.text_muted)),
            Span::styled(
                "[n]",
                Style::default().fg(t.danger).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" Reject", Style::default().fg(t.text_muted)),
        ])
    };

    let text = vec![
        Line::from(Span::styled(
            format!(" {desc}"),
            Style::default().fg(t.text),
        )),
        action_line,
    ];

    frame.render_widget(Paragraph::new(text).block(block), area);
}

pub(super) fn draw_attachment_pills(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    state.last_attachment_strip_area.set(area);
    let mut remove_bounds = Vec::with_capacity(state.pending_attachments.len());
    let t = &state.theme;
    let mut spans = vec![Span::raw(" ")];
    let mut cursor = 1u16;

    for (idx, att) in state.pending_attachments.iter().enumerate() {
        let label = format!(" {} ", attachment_chip_label(att));
        let close = "[×] ";
        let label_w = UnicodeWidthStr::width(label.as_str()) as u16;
        let close_w = UnicodeWidthStr::width(close) as u16;

        let chip_start = cursor;
        let close_start = chip_start.saturating_add(label_w);
        let close_end = close_start.saturating_add(close_w);
        remove_bounds.push((close_start, close_end, idx));

        spans.push(Span::styled(
            label,
            Style::default()
                .fg(t.bg)
                .bg(t.accent_secondary)
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(
            close,
            Style::default()
                .fg(t.bg)
                .bg(t.accent_secondary)
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::raw("  "));
        cursor = close_end.saturating_add(2);
    }

    if cursor.saturating_add(16) < area.width {
        spans.push(Span::styled(
            "Backspace or × remove",
            Style::default().fg(t.text_muted),
        ));
    }

    *state.last_attachment_remove_bounds.borrow_mut() = remove_bounds;
    let bar = Paragraph::new(Line::from(spans)).style(Style::default().bg(t.bg));
    frame.render_widget(bar, area);
}

pub(super) fn draw_composer_status_strip(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let Some(bot) = state.active_bot() else {
        state.last_status_strip_area.set(Rect::default());
        state.last_status_pill_bounds.set([(0, 0); 4]);
        state.last_status_tasks_bounds.set((0, 0));
        return;
    };
    state.last_status_strip_area.set(area);
    let t = &state.theme;
    let model_text = format!(" {} ", bot.model.as_deref().unwrap_or("default"));
    let effort_text = format!(" effort: {} ", bot.effort.as_str());
    let mode_text = format!(" {} ", permission_short_label(bot.permissions));
    let mode_color = match bot.permissions {
        PermissionMode::BypassPermissions => t.warning,
        PermissionMode::AcceptEdits => t.success,
        PermissionMode::Plan => t.accent,
        PermissionMode::Manual => t.text,
        PermissionMode::DontAsk => t.text_muted,
        PermissionMode::Auto => t.accent_secondary,
    };
    let (inbox_text, inbox_style) = match state.inbox_mode {
        InboxMode::Queue => (
            " queue ",
            Style::default().fg(t.text_muted).bg(t.surface_elevated),
        ),
        InboxMode::Steer => (
            " steer ",
            Style::default()
                .fg(t.bg)
                .bg(t.warning)
                .add_modifier(Modifier::BOLD),
        ),
    };

    let mut cursor = 1u16; // leading space
    let model_start = cursor;
    let model_end = model_start.saturating_add(UnicodeWidthStr::width(model_text.as_str()) as u16);
    cursor = model_end.saturating_add(3); // " · "

    let effort_start = cursor;
    let effort_end =
        effort_start.saturating_add(UnicodeWidthStr::width(effort_text.as_str()) as u16);
    cursor = effort_end.saturating_add(3); // " · "

    let mode_start = cursor;
    let mode_end = mode_start.saturating_add(UnicodeWidthStr::width(mode_text.as_str()) as u16);
    cursor = mode_end.saturating_add(3); // " · "

    let inbox_start = cursor;
    let inbox_end = inbox_start.saturating_add(UnicodeWidthStr::width(inbox_text) as u16);

    state.last_status_pill_bounds.set([
        (model_start, model_end),
        (effort_start, effort_end),
        (mode_start, mode_end),
        (inbox_start, inbox_end),
    ]);

    let mut spans = vec![
        Span::raw(" "),
        Span::styled(
            model_text,
            Style::default()
                .fg(t.accent_secondary)
                .bg(t.surface_elevated)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" · ", Style::default().fg(t.border)),
        Span::styled(
            effort_text,
            Style::default().fg(t.text).bg(t.surface_elevated),
        ),
        Span::styled(" · ", Style::default().fg(t.border)),
        Span::styled(
            mode_text,
            Style::default()
                .fg(mode_color)
                .bg(t.surface_elevated)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" · ", Style::default().fg(t.border)),
        Span::styled(inbox_text, inbox_style),
    ];

    // Live subagent / background task indicator (click or `/tasks` for details).
    let mut strip_end = inbox_end;
    let tasks_text = state
        .active_session_id()
        .map(|sid| state.running_task_counts(sid))
        .and_then(|(agents, background)| crate::app::running_indicator_text(agents, background))
        .map(|text| format!(" ⏵ {text} "));
    let mut tasks_bounds = (0, 0);
    if let Some(text) = tasks_text {
        let text_w = UnicodeWidthStr::width(text.as_str()) as u16;
        let start = inbox_end.saturating_add(3);
        if area.width.saturating_sub(start) >= text_w {
            spans.push(Span::styled(" · ", Style::default().fg(t.border)));
            spans.push(Span::styled(
                text,
                Style::default()
                    .fg(t.accent_secondary)
                    .bg(t.surface_elevated),
            ));
            tasks_bounds = (start, start.saturating_add(text_w));
            strip_end = tasks_bounds.1;
        }
    }
    state.last_status_tasks_bounds.set(tasks_bounds);

    let remaining = area.width.saturating_sub(strip_end);
    let is_running = state
        .active_session()
        .is_some_and(|s| s.status == SessionStatus::Running);
    if is_running {
        let spinner = super::SPINNER_FRAMES[(state.tick as usize) % super::SPINNER_FRAMES.len()];
        if remaining >= 24 {
            spans.push(Span::raw("   "));
            spans.push(Span::styled(
                format!("{spinner} running"),
                Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
            ));
            spans.push(Span::styled(" · ", Style::default().fg(t.border)));
            spans.push(Span::styled(
                "Esc",
                Style::default().fg(t.warning).add_modifier(Modifier::BOLD),
            ));
            spans.push(Span::styled(" stop", Style::default().fg(t.text_muted)));
        } else if remaining >= 14 {
            spans.push(Span::raw("  "));
            spans.push(Span::styled(
                spinner,
                Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
            ));
            spans.push(Span::styled(" · ", Style::default().fg(t.border)));
            spans.push(Span::styled(
                "Esc",
                Style::default().fg(t.warning).add_modifier(Modifier::BOLD),
            ));
            spans.push(Span::styled(" stop", Style::default().fg(t.text_muted)));
        } else if remaining >= 8 {
            spans.push(Span::raw("  "));
            spans.push(Span::styled(
                format!("{spinner} "),
                Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
            ));
            spans.push(Span::styled(
                "Esc",
                Style::default().fg(t.warning).add_modifier(Modifier::BOLD),
            ));
        }
    } else if remaining >= 46 {
        spans.push(Span::raw("   "));
        spans.push(Span::styled(
            "Ctrl+L",
            Style::default()
                .fg(t.text_muted)
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(" model  ", Style::default().fg(t.text_muted)));
        spans.push(Span::styled(
            "Ctrl+G",
            Style::default()
                .fg(t.text_muted)
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(" effort  ", Style::default().fg(t.text_muted)));
        spans.push(Span::styled(
            "Shift+Tab",
            Style::default()
                .fg(t.text_muted)
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(" mode", Style::default().fg(t.text_muted)));
    } else if remaining >= 32 {
        spans.push(Span::raw("  "));
        spans.push(Span::styled(
            "Ctrl+L",
            Style::default()
                .fg(t.text_muted)
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(" · ", Style::default().fg(t.border)));
        spans.push(Span::styled(
            "Ctrl+G",
            Style::default()
                .fg(t.text_muted)
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(" · ", Style::default().fg(t.border)));
        spans.push(Span::styled(
            "Shift+Tab",
            Style::default()
                .fg(t.text_muted)
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(" · ", Style::default().fg(t.border)));
        spans.push(Span::styled(
            "Ctrl+V",
            Style::default()
                .fg(t.text_muted)
                .add_modifier(Modifier::BOLD),
        ));
    }

    let bar = Paragraph::new(Line::from(spans)).style(Style::default().bg(t.bg));
    frame.render_widget(bar, area);
}

pub(super) fn draw_composer(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let t = &state.theme;
    let focused = state.focus == Focus::Composer;
    fill_surface(frame, area, t.bg);

    if area.width < 8 || area.height < 3 {
        return;
    }

    // Elevated borderless card inset 1 cell horizontally with a crisp left focus rail `▎`.
    let card = Rect {
        x: area.x.saturating_add(1),
        y: area.y,
        width: area.width.saturating_sub(2),
        height: area.height,
    };
    fill_surface(frame, card, t.surface_elevated);

    // Subtle top accent hairline across the composer card.
    let top_bar_color = if focused { t.border_focus } else { t.border };
    let top_line = "─".repeat(usize::from(card.width));
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            top_line,
            Style::default().fg(top_bar_color).bg(t.bg),
        ))),
        Rect { height: 1, ..card },
    );

    let inner = Rect {
        x: card.x.saturating_add(2),
        y: card.y.saturating_add(1),
        width: card.width.saturating_sub(4).max(1),
        height: card.height.saturating_sub(2).max(1),
    };
    let inner_width = inner.width;
    let inner_height = usize::from(inner.height);
    state.last_composer_inner_width.set(inner_width);

    let layout = layout_composer(&state.composer, state.composer_cursor, inner_width as usize);
    let total_lines = layout.lines.len();
    let max_scroll = total_lines.saturating_sub(inner_height);
    let mut scroll = state.composer_scroll.min(max_scroll);
    if layout.cursor_row < scroll {
        scroll = layout.cursor_row;
    } else if layout.cursor_row >= scroll + inner_height {
        scroll = layout.cursor_row + 1 - inner_height;
    }

    // Right-aligned scroll counter pill on the composer top hairline when >5 visual lines.
    if total_lines > COMPOSER_MAX_VISIBLE_LINES {
        let up = if scroll > 0 { "↑ " } else { "" };
        let down = if scroll + inner_height < total_lines {
            " ↓"
        } else {
            ""
        };
        let indicator = format!(" {up}{}/{}{down} ", layout.cursor_row + 1, total_lines);
        let ind_w = UnicodeWidthStr::width(indicator.as_str()) as u16;
        if ind_w < card.width {
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    indicator,
                    Style::default().fg(t.text_muted).bg(t.bg),
                ))),
                Rect {
                    x: card.x.saturating_add(card.width.saturating_sub(ind_w + 1)),
                    y: card.y,
                    width: ind_w,
                    height: 1,
                },
            );
        }
    }

    // Draw crisp left focus rail `▎` along the elevated composer rows.
    let rail_color = if focused { t.text } else { t.border };
    for r in 0..inner.height {
        if let Some(cell) = frame
            .buffer_mut()
            .cell_mut((card.x, inner.y.saturating_add(r)))
        {
            cell.set_symbol("▎");
            cell.set_fg(rail_color);
            cell.set_bg(t.surface_elevated);
        }
    }

    let content_lines: Vec<Line<'static>> = if state.composer.is_empty() {
        if focused {
            vec![Line::from(vec![
                Span::styled("▏", Style::default().fg(t.text)),
                Span::styled(
                    "Type a message, / for commands, or @ for context…",
                    Style::default().fg(t.text_muted),
                ),
            ])]
        } else {
            vec![Line::from(Span::styled(
                "Type a message, / for commands, or @ for context…",
                Style::default().fg(t.text_muted),
            ))]
        }
    } else {
        let mut rendered: Vec<Line<'static>> = Vec::with_capacity(inner_height);
        for (offset, vline) in layout
            .lines
            .iter()
            .skip(scroll)
            .take(inner_height)
            .enumerate()
        {
            let row_idx = scroll + offset;
            if focused && row_idx == layout.cursor_row {
                let local_char = state
                    .composer_cursor
                    .saturating_sub(vline.start_char)
                    .min(vline.text.chars().count());
                let mut with_cursor = String::with_capacity(vline.text.len() + 3);
                let mut inserted = false;
                for (ci, ch) in vline.text.chars().enumerate() {
                    if ci == local_char {
                        with_cursor.push('▏');
                        inserted = true;
                    }
                    with_cursor.push(ch);
                }
                if !inserted {
                    with_cursor.push('▏');
                }
                rendered.push(Line::from(Span::styled(
                    with_cursor,
                    Style::default().fg(t.text),
                )));
            } else {
                rendered.push(Line::from(Span::styled(
                    vline.text.clone(),
                    Style::default().fg(t.text),
                )));
            }
        }
        rendered
    };

    frame.render_widget(
        Paragraph::new(content_lines).style(Style::default().bg(t.surface_elevated)),
        inner,
    );

    // Keep hardware terminal cursor aligned inside the visible composer viewport.
    if focused
        && state.modal == Modal::None
        && state.btw_overlay.is_none()
        && state.motion.intro.is_none()
        && inner.width > 0
    {
        let visible_row = layout.cursor_row.saturating_sub(scroll) as u16;
        if visible_row < inner.height {
            let cx = inner
                .x
                .saturating_add(layout.cursor_col.min(inner.width.saturating_sub(1)));
            let cy = inner.y.saturating_add(visible_row);
            frame.set_cursor_position((cx, cy));
        }
    }
}

pub(super) fn draw_slash_popup(
    frame: &mut Frame<'_>,
    pane_area: Rect,
    anchor_y: u16,
    state: &AppState,
) {
    let matches = state.slash_popup_matches();
    if matches.is_empty() {
        return;
    }

    let t = &state.theme;
    let max_avail_height = anchor_y.saturating_sub(pane_area.y);
    if max_avail_height < 3 {
        return;
    }

    let max_visible = (max_avail_height.saturating_sub(2) as usize).min(10);
    let visible_rows = matches.len().min(max_visible);
    let popup_height = (visible_rows as u16) + 2;
    let popup_width = pane_area.width.saturating_sub(2).min(74);
    if popup_width < 16 {
        return;
    }
    let popup = Rect {
        x: pane_area.x + 1,
        y: anchor_y.saturating_sub(popup_height),
        width: popup_width,
        height: popup_height,
    };

    frame.render_widget(Clear, popup);

    let selected = state.slash_selected.min(matches.len().saturating_sub(1));
    let scroll_start = if selected >= visible_rows {
        selected + 1 - visible_rows
    } else {
        0
    };
    let scroll_end = (scroll_start + visible_rows).min(matches.len());

    let title = if matches.len() > max_visible {
        format!(
            " Commands · {}–{} of {} ",
            scroll_start + 1,
            scroll_end,
            matches.len()
        )
    } else {
        " Commands ".to_owned()
    };

    let block = Block::default()
        .title(Span::styled(
            title,
            Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(t.border_focus))
        .style(Style::default().bg(t.surface_elevated));

    let engine_tag = state
        .active_bot()
        .map_or("claude", |b| crate::app::engine_short_tag(b.engine));
    let engine_tag_padded = format!("{engine_tag:<6}");

    let tooltip_max = (popup_width as usize).saturating_sub(32).clamp(12, 34);
    let mut items: Vec<ListItem<'_>> = Vec::with_capacity(visible_rows);
    for (offset, cmd) in matches
        .iter()
        .skip(scroll_start)
        .take(visible_rows)
        .enumerate()
    {
        let idx = scroll_start + offset;
        let is_sel = idx == selected;
        let (tag_label, tag_style) = if cmd.from_engine {
            (
                engine_tag_padded.as_str(),
                Style::default()
                    .fg(t.accent_secondary)
                    .add_modifier(Modifier::BOLD),
            )
        } else {
            ("hespa ", Style::default().fg(t.text_muted))
        };

        let tooltip = truncate(&cmd.tooltip, tooltip_max);
        let spans = vec![
            Span::styled(
                if is_sel { " ▸ " } else { "   " },
                Style::default().fg(t.accent),
            ),
            Span::styled(
                format!("{:<15}", truncate(&cmd.name, 15)),
                Style::default()
                    .fg(if is_sel { t.accent } else { t.text })
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("— ", Style::default().fg(t.border)),
            Span::styled(
                format!("{tooltip:<tooltip_max$}"),
                Style::default().fg(if is_sel { t.text } else { t.text_muted }),
            ),
            Span::raw("  "),
            Span::styled(tag_label, tag_style),
        ];
        let line = Line::from(spans);
        let style = if is_sel {
            Style::default().bg(t.surface)
        } else {
            Style::default().bg(t.surface_elevated)
        };
        items.push(ListItem::new(line).style(style));
    }

    frame.render_widget(List::new(items).block(block), popup);
}

pub(super) fn draw_footer(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let t = &state.theme;
    let mut spans = if state.focus == Focus::Sidebar {
        vec![
            Span::raw(" "),
            Span::styled(
                "Enter",
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" open/toggle  ", Style::default().fg(t.text_muted)),
            Span::styled(
                "p",
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" pin  ", Style::default().fg(t.text_muted)),
            Span::styled(
                "a",
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" archive  ", Style::default().fg(t.text_muted)),
            Span::styled(
                "r",
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" rename  ", Style::default().fg(t.text_muted)),
            Span::styled(
                "x",
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" del  ", Style::default().fg(t.text_muted)),
            Span::styled(
                "Tab",
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" chat", Style::default().fg(t.text_muted)),
        ]
    } else {
        vec![
            Span::raw(" "),
            Span::styled(
                "/",
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" commands   ", Style::default().fg(t.text_muted)),
            Span::styled(
                "Ctrl+K",
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" menu   ", Style::default().fg(t.text_muted)),
            Span::styled(
                "Ctrl+P",
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" inbox   ", Style::default().fg(t.text_muted)),
            Span::styled(
                "Tab",
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" focus", Style::default().fg(t.text_muted)),
        ]
    };
    if let Some(banner) = &state.status_banner {
        spans.push(Span::styled("   ·   ", Style::default().fg(t.border)));
        spans.push(Span::styled(
            banner.clone(),
            Style::default().fg(t.accent_secondary),
        ));
    }
    let bar = Paragraph::new(Line::from(spans)).style(Style::default().bg(t.surface));
    frame.render_widget(bar, area);
}
