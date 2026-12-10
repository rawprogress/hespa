//! Hespa v0.4 modal overlays: Multi-Agent Kanban Board, Event-Hooks & Outbound Webhooks,
//! and the dismissible `/btw` side-answer panel.

use hespa_proto::{HookAction, HookEvent, KanbanStatus, KanbanWorkspaceMode};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap};
use unicode_width::UnicodeWidthStr;

use super::widgets::{draw_hairline_h, draw_hairline_v, fill_surface};
use super::{
    bot_name_for, centered_rect, modal_block, modal_field, modal_hint, modal_selector, truncate,
};
use crate::app::{
    AppState, BtwOverlay, ComposerLayout, HooksModalMode, KanbanDetailInputMode, KanbanModalMode,
    Modal, layout_composer,
};
use crate::fx::{apply_backdrop_scrim, apply_shimmer_band};

pub(super) fn draw_v04_modal(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    match &state.modal {
        Modal::Kanban {
            status_filter,
            selected,
            mode,
        } => {
            draw_kanban_modal(frame, area, state, *status_filter, *selected, mode);
        }
        Modal::Hooks { selected, mode } => {
            draw_hooks_modal(frame, area, state, *selected, mode);
        }
        _ => {}
    }
}

/// Renders the dismissible `/btw` side-answer overlay anchored cleanly over the top of the workspace
/// without interrupting or clearing the active chat stream.
pub(super) fn draw_btw_overlay(
    frame: &mut Frame<'_>,
    area: Rect,
    overlay: &BtwOverlay,
    state: &AppState,
) {
    let t = &state.theme;
    apply_backdrop_scrim(
        frame.buffer_mut(),
        area,
        t.bg,
        state.motion.scrim_progress(),
    );
    let body_text = overlay.error.as_deref().unwrap_or(overlay.answer.as_str());
    let estimated_lines = body_text.lines().count().clamp(2, 12) as u16;
    let popup_h = (estimated_lines + 6)
        .min(area.height.saturating_sub(4))
        .max(8);
    let popup = centered_rect(72, popup_h, area);
    state.last_floating_modal_rect.set(popup);
    frame.render_widget(Clear, popup);
    let block = modal_block(" Side Answer (/btw) ", t);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Min(2),
            Constraint::Length(1),
        ])
        .split(inner);

    let q_lines = vec![
        Line::from(vec![
            Span::styled(
                "  Q: ",
                Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                truncate(&overlay.question, inner.width.saturating_sub(8) as usize),
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(Span::styled(
            " ".to_owned() + &"─".repeat(inner.width.saturating_sub(2) as usize),
            Style::default().fg(t.border),
        )),
    ];
    frame.render_widget(Paragraph::new(q_lines), layout[0]);

    let body_color = if overlay.error.is_some() {
        t.danger
    } else {
        t.text
    };
    let ans_lines: Vec<Line<'static>> = body_text
        .lines()
        .map(|l| {
            Line::from(Span::styled(
                format!("  {l}"),
                Style::default().fg(body_color),
            ))
        })
        .collect();
    frame.render_widget(
        Paragraph::new(ans_lines).wrap(Wrap { trim: false }),
        layout[1],
    );
    frame.render_widget(
        Paragraph::new(modal_hint("Esc dismiss (active stream untouched)", t)),
        layout[2],
    );
}

fn draw_kanban_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    status_filter: Option<KanbanStatus>,
    selected: usize,
    mode: &KanbanModalMode,
) {
    let t = &state.theme;
    state.last_kanban_filter_hits.borrow_mut().clear();
    state.last_kanban_card_hits.borrow_mut().clear();
    fill_surface(frame, area, t.bg);
    if area.width < 16 || area.height < 8 {
        return;
    }
    let inner = Rect {
        x: area.x.saturating_add(1),
        y: area.y.saturating_add(1),
        width: area.width.saturating_sub(2),
        height: area.height.saturating_sub(1),
    };

    match mode {
        KanbanModalMode::Browse => {
            let layout = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(2), // Filter bar + hairline
                    Constraint::Min(4),    // Multi-column board OR filtered list
                    Constraint::Length(1), // Hint
                ])
                .split(inner);

            let filter_tabs: &[(Option<KanbanStatus>, &str)] = &[
                (None, "All"),
                (Some(KanbanStatus::Todo), "Todo"),
                (Some(KanbanStatus::Ready), "Ready"),
                (Some(KanbanStatus::Running), "Running"),
                (Some(KanbanStatus::Review), "Review"),
                (Some(KanbanStatus::Blocked), "Blocked"),
                (Some(KanbanStatus::Done), "Done"),
            ];
            let mut tab_spans = vec![Span::raw(" ")];
            let mut filter_hits: Vec<(Rect, Option<KanbanStatus>)> = Vec::new();
            let mut tab_x = layout[0].x.saturating_add(1);
            for &(st, label) in filter_tabs {
                let active = status_filter == st;
                let style = if active {
                    Style::default()
                        .fg(t.text)
                        .bg(t.surface_active)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(t.text_muted)
                };
                let text = format!(" {label} ");
                let w = UnicodeWidthStr::width(text.as_str()) as u16;
                filter_hits.push((
                    Rect {
                        x: tab_x,
                        y: layout[0].y,
                        width: w,
                        height: 1,
                    },
                    st,
                ));
                tab_x = tab_x.saturating_add(w).saturating_add(1);
                tab_spans.push(Span::styled(text, style));
                tab_spans.push(Span::raw(" "));
            }
            *state.last_kanban_filter_hits.borrow_mut() = filter_hits;
            let board_label = state.kanban_board_filter.as_deref().unwrap_or("all boards");
            tab_spans.push(Span::styled("│ ", Style::default().fg(t.border)));
            tab_spans.push(Span::styled(
                format!(" {board_label} "),
                Style::default()
                    .fg(if state.kanban_board_filter.is_some() {
                        t.accent_secondary
                    } else {
                        t.text_muted
                    })
                    .bg(t.surface_elevated)
                    .add_modifier(Modifier::BOLD),
            ));
            frame.render_widget(
                Paragraph::new(Line::from(tab_spans)).style(Style::default().bg(t.bg)),
                Rect {
                    height: 1,
                    ..layout[0]
                },
            );
            draw_hairline_h(
                frame,
                Rect {
                    y: layout[0].y.saturating_add(1),
                    height: 1,
                    ..layout[0]
                },
                t.border,
                t.bg,
            );

            let tasks = state.visible_kanban_tasks(status_filter);
            let selected_idx = selected.min(tasks.len().saturating_sub(1));
            let selected_id = tasks.get(selected_idx).map(|task| task.id);
            let multi_board = state.distinct_kanban_boards().len() > 1;

            if status_filter.is_none() && layout[1].width >= 88 {
                // True 5-Column Architectural Kanban Board (always rendered even when empty)!
                let board_cols: &[KanbanStatus] = &[
                    KanbanStatus::Todo,
                    KanbanStatus::Ready,
                    KanbanStatus::Running,
                    KanbanStatus::Review,
                    KanbanStatus::Done,
                ];
                let col_constraints = [
                    Constraint::Ratio(1, 5),
                    Constraint::Ratio(1, 5),
                    Constraint::Ratio(1, 5),
                    Constraint::Ratio(1, 5),
                    Constraint::Ratio(1, 5),
                ];
                let col_rects = Layout::default()
                    .direction(Direction::Horizontal)
                    .constraints(col_constraints)
                    .split(layout[1]);

                let mut card_hits: Vec<(Rect, uuid::Uuid)> = Vec::new();
                for (ci, &col_status) in board_cols.iter().enumerate() {
                    let col_area = col_rects[ci];
                    if ci > 0 {
                        draw_hairline_v(
                            frame,
                            col_area.x,
                            col_area.y,
                            col_area.height,
                            t.border,
                            t.bg,
                        );
                    }
                    let pad_x = if ci > 0 { 2 } else { 1 };
                    let inner_col = Rect {
                        x: col_area.x.saturating_add(pad_x),
                        y: col_area.y,
                        width: col_area.width.saturating_sub(pad_x + 1),
                        height: col_area.height,
                    };
                    if inner_col.width < 8 || inner_col.height < 3 {
                        continue;
                    }

                    let col_tasks: Vec<_> = tasks
                        .iter()
                        .filter(|tk| {
                            tk.status == col_status
                                || (col_status == KanbanStatus::Review
                                    && tk.status == KanbanStatus::Blocked)
                        })
                        .collect();

                    let (col_lbl, col_color) = kanban_status_style(col_status, t);
                    let blocked_count = if col_status == KanbanStatus::Review {
                        col_tasks
                            .iter()
                            .filter(|tk| tk.status == KanbanStatus::Blocked)
                            .count()
                    } else {
                        0
                    };
                    let col_hdr = if col_status == KanbanStatus::Review && blocked_count > 0 {
                        let review_count = col_tasks.len().saturating_sub(blocked_count);
                        let (rev_lbl, sep, blk_lbl) = if inner_col.width >= 22 {
                            (
                                format!("REVIEW {review_count}"),
                                " · ",
                                format!("BLOCKED {blocked_count}"),
                            )
                        } else if inner_col.width >= 15 {
                            (
                                format!("REV {review_count}"),
                                " · ",
                                format!("BLK {blocked_count}"),
                            )
                        } else {
                            (
                                format!("REV {review_count}"),
                                "·",
                                format!("BLK {blocked_count}"),
                            )
                        };
                        Line::from(vec![
                            Span::styled("● ", Style::default().fg(col_color)),
                            Span::styled(
                                rev_lbl,
                                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(sep, Style::default().fg(t.text_muted)),
                            Span::styled(
                                blk_lbl,
                                Style::default().fg(t.warning).add_modifier(Modifier::BOLD),
                            ),
                        ])
                    } else {
                        Line::from(vec![
                            Span::styled("● ", Style::default().fg(col_color)),
                            Span::styled(
                                col_lbl.to_ascii_uppercase(),
                                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(
                                format!("  {}", col_tasks.len()),
                                Style::default().fg(t.text_muted),
                            ),
                        ])
                    };
                    frame.render_widget(
                        Paragraph::new(col_hdr).style(Style::default().bg(t.bg)),
                        Rect {
                            height: 1,
                            ..inner_col
                        },
                    );

                    // Per-column vertical scrolling around the active selected card + `+N more` indicator.
                    let avail_h = inner_col.height.saturating_sub(2);
                    let full_slots = ((avail_h.saturating_add(1)) / 3) as usize;
                    let needs_overflow = col_tasks.len() > full_slots && full_slots > 0;
                    let visible_cap = if needs_overflow {
                        // Reserve 1 bottom row for `+N more` indicator.
                        ((avail_h.saturating_sub(1).saturating_add(1)) / 3).max(1) as usize
                    } else {
                        full_slots.max(1)
                    };
                    let sel_pos_in_col =
                        selected_id.and_then(|sid| col_tasks.iter().position(|tk| tk.id == sid));
                    let col_scroll = match sel_pos_in_col {
                        Some(pos) if pos >= visible_cap => pos + 1 - visible_cap,
                        _ => 0,
                    };

                    let mut card_y = inner_col.y.saturating_add(2);
                    let max_y = inner_col.y.saturating_add(inner_col.height);
                    let card_w = usize::from(inner_col.width).saturating_sub(3).max(6);
                    let mut rendered_count = 0usize;

                    for tk in col_tasks.iter().skip(col_scroll).take(visible_cap) {
                        if card_y.saturating_add(2) > max_y {
                            break;
                        }
                        let is_sel = selected_id == Some(tk.id);
                        let card_bg = if is_sel {
                            t.surface_active
                        } else {
                            t.surface_elevated
                        };
                        let rail_fg = if is_sel {
                            t.text
                        } else if tk.status == KanbanStatus::Blocked {
                            t.danger
                        } else {
                            col_color
                        };
                        let card_rect = Rect {
                            x: inner_col.x,
                            y: card_y,
                            width: inner_col.width,
                            height: 2,
                        };
                        card_hits.push((card_rect, tk.id));
                        fill_surface(frame, card_rect, card_bg);

                        let assignee = tk
                            .assignee_bot_id
                            .map_or("unassigned", |bid| bot_name_for(state, bid));
                        let show_board_tag =
                            multi_board || tk.board != hespa_proto::DEFAULT_KANBAN_BOARD;
                        let mut meta = if let Some(repo) = state.kanban_contracts.get(&tk.id) {
                            format!("CI: {repo} @{}", truncate(assignee, 8))
                        } else if show_board_tag {
                            format!("[{}] @{}", truncate(&tk.board, 10), truncate(assignee, 8))
                        } else {
                            format!("@{}", truncate(assignee, 9))
                        };
                        if show_board_tag && state.kanban_contracts.contains_key(&tk.id) {
                            meta.push_str(&format!(" [{}]", truncate(&tk.board, 8)));
                        }
                        if matches!(tk.workspace_mode, KanbanWorkspaceMode::Worktree) {
                            meta.push_str(" ⎇");
                        }
                        if tk.goal_mode {
                            meta.push_str(" goal");
                        }
                        if tk.quality_gate_cmd.is_some() {
                            meta.push_str(" gate");
                        }
                        if tk.status == KanbanStatus::Blocked {
                            meta.push_str(" !");
                        }
                        if let Some(park) = tk
                            .session_id
                            .and_then(|sid| state.find_session(sid))
                            .and_then(|s| s.parked.as_ref())
                        {
                            let local = park.until.with_timezone(&chrono::Local);
                            meta.push_str(&format!(" ⏸{}", local.format("%H:%M")));
                        }

                        let card_lines = vec![
                            Line::from(vec![
                                Span::styled("▎ ", Style::default().fg(rail_fg).bg(card_bg)),
                                Span::styled(
                                    truncate(&tk.title, card_w),
                                    Style::default().fg(t.text).bg(card_bg).add_modifier(
                                        if is_sel {
                                            Modifier::BOLD
                                        } else {
                                            Modifier::empty()
                                        },
                                    ),
                                ),
                            ]),
                            Line::from(vec![
                                Span::styled("▎ ", Style::default().fg(rail_fg).bg(card_bg)),
                                Span::styled(
                                    truncate(&meta, card_w),
                                    Style::default().fg(t.text_muted).bg(card_bg),
                                ),
                            ]),
                        ];
                        frame.render_widget(
                            Paragraph::new(card_lines).style(Style::default().bg(card_bg)),
                            card_rect,
                        );

                        if tk.status == KanbanStatus::Running && state.motion.animations_enabled {
                            apply_shimmer_band(
                                frame.buffer_mut(),
                                Rect {
                                    height: 1,
                                    ..card_rect
                                },
                                t.shimmer_peak,
                                state.motion.clock_ms,
                            );
                        }
                        card_y = card_y.saturating_add(3);
                        rendered_count += 1;
                    }

                    let remaining_below =
                        col_tasks.len().saturating_sub(col_scroll + rendered_count);
                    if (remaining_below > 0 || col_scroll > 0) && card_y <= max_y {
                        let more_y = max_y.saturating_sub(1);
                        let indicator = match (col_scroll > 0, remaining_below > 0) {
                            (true, true) => format!(" ↑{col_scroll} · +{remaining_below} more"),
                            (false, true) => format!(" +{remaining_below} more"),
                            (true, false) => format!(" ↑{col_scroll} above"),
                            (false, false) => String::new(),
                        };
                        if !indicator.is_empty() {
                            frame.render_widget(
                                Paragraph::new(Line::from(Span::styled(
                                    truncate(&indicator, usize::from(inner_col.width)),
                                    Style::default().fg(t.text_muted),
                                )))
                                .style(Style::default().bg(t.bg)),
                                Rect {
                                    x: inner_col.x,
                                    y: more_y,
                                    width: inner_col.width,
                                    height: 1,
                                },
                            );
                        }
                    }
                }
                *state.last_kanban_card_hits.borrow_mut() = card_hits;
                if tasks.is_empty() && layout[1].height >= 4 {
                    frame.render_widget(
                        Paragraph::new(Line::from(Span::styled(
                            "  No Kanban tasks yet — press n to create one, E to plan an Epic, or b to switch board.",
                            Style::default().fg(t.text_muted),
                        )))
                        .style(Style::default().bg(t.bg)),
                        Rect {
                            x: layout[1].x,
                            y: layout[1].y.saturating_add(2),
                            width: layout[1].width,
                            height: 1,
                        },
                    );
                }
            } else if tasks.is_empty() {
                let empty = vec![
                    Line::from(""),
                    Line::from(Span::styled(
                        "  No Kanban tasks in this view. Press n to create one or E to plan an Epic.",
                        Style::default().fg(t.text_muted),
                    )),
                ];
                frame.render_widget(
                    Paragraph::new(empty).style(Style::default().bg(t.bg)),
                    layout[1],
                );
            } else {
                let mut body_lines: Vec<(Line<'static>, Option<uuid::Uuid>)> = Vec::new();
                let mut selected_line = 0usize;
                let mut current_group: Option<KanbanStatus> = None;
                let base_max_title = inner.width.saturating_sub(42).max(16) as usize;

                for (idx, task) in tasks.iter().enumerate() {
                    if current_group != Some(task.status) {
                        current_group = Some(task.status);
                        let (lbl, col) = kanban_status_style(task.status, t);
                        body_lines.push((
                            Line::from(Span::styled(
                                format!("  {}", lbl.to_ascii_uppercase()),
                                Style::default().fg(col).add_modifier(Modifier::BOLD),
                            )),
                            None,
                        ));
                    }

                    let is_sel = idx == selected_idx;
                    if is_sel {
                        selected_line = body_lines.len();
                    }
                    let assignee = task
                        .assignee_bot_id
                        .map_or("unassigned", |bid| bot_name_for(state, bid));
                    let row_bg = if is_sel { t.surface_active } else { t.bg };
                    let ci_extra = state
                        .kanban_contracts
                        .get(&task.id)
                        .map_or(0, |repo| repo.len() + 5);
                    let max_title = base_max_title.saturating_sub(ci_extra).max(16);
                    let mut spans = vec![
                        Span::styled(
                            if is_sel { " ▎ " } else { "   " },
                            Style::default().fg(t.text).bg(row_bg),
                        ),
                        Span::styled(
                            format!("{:<max_title$} ", truncate(&task.title, max_title)),
                            Style::default()
                                .fg(t.text)
                                .bg(row_bg)
                                .add_modifier(if is_sel {
                                    Modifier::BOLD
                                } else {
                                    Modifier::empty()
                                }),
                        ),
                        Span::styled(
                            format!("@{:<10}", truncate(assignee, 10)),
                            Style::default().fg(t.accent_secondary).bg(row_bg),
                        ),
                    ];
                    if matches!(task.workspace_mode, KanbanWorkspaceMode::Worktree) {
                        spans.push(Span::styled(
                            " ⎇",
                            Style::default().fg(t.accent_secondary).bg(row_bg),
                        ));
                    }
                    if task.goal_mode {
                        spans.push(Span::styled(
                            " goal",
                            Style::default().fg(t.warning).bg(row_bg),
                        ));
                    }
                    if let Some(park) = task
                        .session_id
                        .and_then(|sid| state.find_session(sid))
                        .and_then(|s| s.parked.as_ref())
                    {
                        spans.push(Span::styled(
                            format!(" ⏸ {}", park.status_line()),
                            Style::default().fg(t.warning).bg(row_bg),
                        ));
                    }
                    if task.quality_gate_cmd.is_some() {
                        spans.push(Span::styled(
                            " gate",
                            Style::default().fg(t.success).bg(row_bg),
                        ));
                    }
                    if let Some(repo) = state.kanban_contracts.get(&task.id) {
                        spans.push(Span::styled(
                            format!(" CI: {repo}"),
                            Style::default().fg(t.accent_secondary).bg(row_bg),
                        ));
                    }
                    if multi_board || task.board != hespa_proto::DEFAULT_KANBAN_BOARD {
                        spans.push(Span::styled(
                            format!(" [{}]", task.board),
                            Style::default().fg(t.accent_secondary).bg(row_bg),
                        ));
                    }
                    body_lines.push((
                        Line::from(spans).style(Style::default().bg(row_bg)),
                        Some(task.id),
                    ));
                }

                let view_h = layout[1].height as usize;
                let scroll_top = if view_h > 0 && selected_line >= view_h {
                    selected_line + 1 - view_h
                } else {
                    0
                };
                let mut card_hits: Vec<(Rect, uuid::Uuid)> = Vec::new();
                let mut visible: Vec<Line<'static>> = Vec::with_capacity(view_h);
                for (row_offset, (line, maybe_tid)) in body_lines
                    .into_iter()
                    .skip(scroll_top)
                    .take(view_h)
                    .enumerate()
                {
                    if let Some(tid) = maybe_tid {
                        card_hits.push((
                            Rect {
                                x: layout[1].x,
                                y: layout[1].y.saturating_add(row_offset as u16),
                                width: layout[1].width,
                                height: 1,
                            },
                            tid,
                        ));
                    }
                    visible.push(line);
                }
                *state.last_kanban_card_hits.borrow_mut() = card_hits;
                frame.render_widget(
                    Paragraph::new(visible).style(Style::default().bg(t.bg)),
                    layout[1],
                );
            }
            frame.render_widget(
                Paragraph::new(modal_hint(
                    "←/→/↑/↓ nav  Tab/1-7 filter  b board  Enter detail  a edit  n new  e/E epic  s status  d dispatch  x del",
                    t,
                )),
                layout[2],
            );
        }
        KanbanModalMode::Detail {
            task_id,
            comment_input,
            input_mode,
            scroll,
        } => {
            let input_layout = (*input_mode != KanbanDetailInputMode::None).then(|| {
                let text_w = kanban_detail_input_text_width(inner.width);
                layout_composer(comment_input, comment_input.chars().count(), text_w)
            });
            let input_h = match &input_layout {
                None => 0,
                Some(lay) => {
                    let desired_lines = lay.lines.len().clamp(1, KANBAN_INPUT_MAX_VISIBLE_LINES);
                    let max_box_h = inner.height.saturating_sub(5).max(3);
                    ((desired_lines as u16) + 2).min(max_box_h).max(3)
                }
            };
            let layout = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Min(3),
                    Constraint::Length(input_h),
                    Constraint::Length(1),
                ])
                .split(inner);

            let mut lines: Vec<Line<'static>> = Vec::new();
            let mut task_status: Option<KanbanStatus> = None;
            if let Some(task) = state.kanban_tasks.iter().find(|tk| tk.id == *task_id) {
                task_status = Some(task.status);
                let (st_lbl, st_col) = kanban_status_style(task.status, t);
                let assignee = task
                    .assignee_bot_id
                    .map_or("unassigned", |bid| bot_name_for(state, bid));
                let ws_str = match &task.workspace_mode {
                    KanbanWorkspaceMode::BotCwd => "bot cwd".to_owned(),
                    KanbanWorkspaceMode::Worktree => "⎇ git worktree".to_owned(),
                    KanbanWorkspaceMode::Dir { path } => format!("dir: {path}"),
                };

                lines.push(Line::from(vec![
                    Span::styled(
                        format!("  {} ", task.title),
                        Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!("[{st_lbl}]"),
                        Style::default().fg(st_col).add_modifier(Modifier::BOLD),
                    ),
                ]));
                lines.push(Line::from(Span::styled(
                    format!(
                        "  @{assignee}{} · {ws_str} · retries {}/{}",
                        task.reviewer_bot_id.map_or(String::new(), |rid| {
                            format!(" · reviewer:@{}", bot_name_for(state, rid))
                        }),
                        task.retries,
                        task.max_retries
                    ),
                    Style::default().fg(t.text_muted),
                )));
                if let Some(pr) = &task.pr_url {
                    lines.push(Line::from(vec![
                        Span::styled("  PR: ", Style::default().fg(t.text_muted)),
                        Span::styled(pr.clone(), Style::default().fg(t.accent)),
                    ]));
                }
                if let Some(park) = task
                    .session_id
                    .and_then(|sid| state.find_session(sid))
                    .and_then(|s| s.parked.as_ref())
                {
                    lines.push(Line::from(vec![
                        Span::styled(
                            format!("  ⏸ {}", park.status_line()),
                            Style::default().fg(t.warning).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            "  (continues automatically)",
                            Style::default().fg(t.text_muted),
                        ),
                    ]));
                }
                if let Some(gate) = &task.quality_gate_cmd {
                    lines.push(Line::from(vec![
                        Span::styled("  Gate: ", Style::default().fg(t.text_muted)),
                        Span::styled(gate.clone(), Style::default().fg(t.success)),
                    ]));
                }
                if let Some(repo) = state.kanban_contracts.get(task_id) {
                    lines.push(Line::from(vec![
                        Span::styled("  CI: ", Style::default().fg(t.text_muted)),
                        Span::styled(
                            repo.clone(),
                            Style::default()
                                .fg(t.accent_secondary)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            "  (GitHub checks required before Done)",
                            Style::default().fg(t.text_muted),
                        ),
                    ]));
                }
                if let Some(err) = &task.last_error {
                    if task.status == KanbanStatus::Blocked {
                        let mut err_lines = err.lines();
                        if let Some(first) = err_lines.next() {
                            lines.push(Line::from(vec![
                                Span::styled(
                                    "  Needs decision / Blocked: ",
                                    Style::default().fg(t.warning).add_modifier(Modifier::BOLD),
                                ),
                                Span::styled(first.to_owned(), Style::default().fg(t.warning)),
                            ]));
                        }
                        for rest in err_lines {
                            lines.push(Line::from(Span::styled(
                                format!("    {rest}"),
                                Style::default().fg(t.warning),
                            )));
                        }
                    } else {
                        for (i, err_line) in err.lines().enumerate() {
                            let prefix = if i == 0 { "  Error: " } else { "    " };
                            lines.push(Line::from(Span::styled(
                                format!("{prefix}{err_line}"),
                                Style::default().fg(t.danger),
                            )));
                        }
                    }
                }
                lines.push(Line::from(""));
                if !task.body.trim().is_empty() {
                    for l in task.body.lines() {
                        lines.push(Line::from(Span::styled(
                            format!("  {l}"),
                            Style::default().fg(t.text),
                        )));
                    }
                    lines.push(Line::from(""));
                }

                let comments = state
                    .kanban_comments
                    .get(task_id)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                lines.push(Line::from(Span::styled(
                    format!("  COMMENTS ({})", comments.len()),
                    Style::default()
                        .fg(t.text_muted)
                        .add_modifier(Modifier::BOLD),
                )));
                if comments.is_empty() {
                    lines.push(Line::from(Span::styled(
                        "  No comments yet. Press r to reply & resume, or c to add a comment.",
                        Style::default().fg(t.text_muted),
                    )));
                } else {
                    for (idx, cm) in comments.iter().enumerate() {
                        lines.push(Line::from(vec![
                            Span::styled(
                                format!("  #{} ", idx + 1),
                                Style::default().fg(t.text_muted),
                            ),
                            Span::styled(
                                format!("{} ", cm.author),
                                Style::default()
                                    .fg(t.accent_secondary)
                                    .add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(
                                cm.created_at.format("%Y-%m-%d %H:%M").to_string(),
                                Style::default().fg(t.text_muted),
                            ),
                        ]));
                        for body_line in cm.body.lines() {
                            lines.push(Line::from(Span::styled(
                                format!("    {body_line}"),
                                Style::default().fg(t.text),
                            )));
                        }
                        lines.push(Line::from(""));
                    }
                }
            } else {
                lines.push(Line::from(Span::styled(
                    "  Task not found.",
                    Style::default().fg(t.text_muted),
                )));
            }
            frame.render_widget(
                Paragraph::new(lines)
                    .style(Style::default().bg(t.bg))
                    .wrap(Wrap { trim: false })
                    .scroll((*scroll, 0)),
                layout[0],
            );

            if let Some(lay) = &input_layout {
                draw_kanban_detail_input(frame, layout[1], state, *input_mode, comment_input, lay);
            }

            let needs_reply = task_status
                .is_some_and(|st| matches!(st, KanbanStatus::Blocked | KanbanStatus::Review));
            let hint_line = match *input_mode {
                KanbanDetailInputMode::Comment => modal_hint(
                    "Enter post comment   Shift/Opt+Enter newline   Esc cancel",
                    t,
                ),
                KanbanDetailInputMode::ReplyAndResume => modal_hint(
                    "Enter send & resume bot   Shift/Opt+Enter newline   Esc cancel",
                    t,
                ),
                KanbanDetailInputMode::None => {
                    let reply_style = if needs_reply {
                        Style::default().fg(t.warning).add_modifier(Modifier::BOLD)
                    } else {
                        Style::default()
                            .fg(t.accent_secondary)
                            .add_modifier(Modifier::BOLD)
                    };
                    Line::from(vec![
                        Span::raw("  "),
                        Span::styled("r reply & resume", reply_style),
                        Span::styled(
                            "  c comment  ↑/↓ scroll  a edit  s status  g CI contract  v diff  o live  x del  Esc back",
                            Style::default().fg(t.text_muted),
                        ),
                    ])
                }
            };
            frame.render_widget(
                Paragraph::new(hint_line).style(Style::default().bg(t.bg)),
                layout[2],
            );
        }
        KanbanModalMode::Contract { task_id, input } => {
            let layout = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(6), Constraint::Length(1)])
                .split(inner);
            let task_title = state
                .kanban_tasks
                .iter()
                .find(|tk| tk.id == *task_id)
                .map_or("Task", |tk| tk.title.as_str());
            let current = state
                .kanban_contracts
                .get(task_id)
                .map_or("none", String::as_str);
            let lines = vec![
                Line::from(""),
                Line::from(Span::styled(
                    format!("  CI Completion Contract — {task_title}"),
                    Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                )),
                Line::from(Span::styled(
                    format!("  Current: {current}"),
                    Style::default().fg(t.text_muted),
                )),
                Line::from(""),
                modal_field("CI Repo", input, true, t),
                Line::from(""),
                Line::from(Span::styled(
                    "  GitHub OWNER/REPO whose branch-protection CI checks must pass before Done (empty clears).",
                    Style::default().fg(t.text_muted),
                )),
            ];
            frame.render_widget(
                Paragraph::new(lines).style(Style::default().bg(t.bg)),
                layout[0],
            );
            frame.render_widget(
                Paragraph::new(modal_hint("Enter save   Esc back", t)),
                layout[1],
            );
        }
        KanbanModalMode::Create {
            title,
            body,
            assignee_idx,
            reviewer_idx,
            worktree,
            goal_mode,
            quality_gate_cmd,
            field,
        } => {
            let layout = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(6), Constraint::Length(1)])
                .split(inner);

            let assignee_label = if *assignee_idx == 0 {
                "unassigned"
            } else {
                state
                    .bots
                    .get(*assignee_idx - 1)
                    .map_or("unassigned", |b| b.name.as_str())
            };
            let reviewer_label = if *reviewer_idx == 0 {
                "none"
            } else {
                state
                    .bots
                    .get(*reviewer_idx - 1)
                    .map_or("none", |b| b.name.as_str())
            };
            let wt_label = if *worktree {
                "⎇ git worktree"
            } else {
                "bot cwd"
            };
            let goal_label = if *goal_mode { "on (Ralph loop)" } else { "off" };

            let lines = vec![
                Line::from(""),
                Line::from(Span::styled(
                    "  New Kanban Task",
                    Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
                )),
                Line::from(""),
                modal_field("Title", title, *field == 0, t),
                modal_field("Details", body, *field == 1, t),
                modal_selector("Assignee", assignee_label, *field == 2, t),
                modal_selector("Reviewer", reviewer_label, *field == 3, t),
                modal_selector("Workspace", wt_label, *field == 4, t),
                modal_selector("Goal Mode", goal_label, *field == 5, t),
                modal_field("Gate Cmd", quality_gate_cmd, *field == 6, t),
            ];
            frame.render_widget(Paragraph::new(lines), layout[0]);
            frame.render_widget(
                Paragraph::new(modal_hint(
                    "Tab next   ←/→ toggle   Enter create   Esc back",
                    t,
                )),
                layout[1],
            );
        }
        KanbanModalMode::PlanEpic {
            spec,
            coder_idx,
            reviewer_idx,
            field,
        } => {
            let layout = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(6), Constraint::Length(1)])
                .split(inner);
            let coder_label = if *coder_idx == 0 {
                "auto"
            } else {
                state
                    .bots
                    .get(*coder_idx - 1)
                    .map_or("auto", |b| b.name.as_str())
            };
            let reviewer_label = if *reviewer_idx == 0 {
                "none"
            } else {
                state
                    .bots
                    .get(*reviewer_idx - 1)
                    .map_or("none", |b| b.name.as_str())
            };
            let lines = vec![
                Line::from(""),
                Line::from(Span::styled(
                    "  Plan Epic → Parallel Kanban DAG",
                    Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
                )),
                Line::from(""),
                modal_field("Epic Spec", spec, *field == 0, t),
                Line::from(""),
                modal_selector("Coder Bot", coder_label, *field == 1, t),
                Line::from(""),
                modal_selector("Reviewer", reviewer_label, *field == 2, t),
            ];
            frame.render_widget(Paragraph::new(lines), layout[0]);
            frame.render_widget(
                Paragraph::new(modal_hint(
                    "Tab next   ←/→ bot   Enter launch architect   Esc back",
                    t,
                )),
                layout[1],
            );
        }
        KanbanModalMode::Edit {
            title,
            body,
            assignee_idx,
            reviewer_idx,
            status_idx,
            field,
            ..
        } => {
            let layout = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(6), Constraint::Length(1)])
                .split(inner);
            let assignee_label = if *assignee_idx == 0 {
                "unassigned"
            } else {
                state
                    .bots
                    .get(*assignee_idx - 1)
                    .map_or("unassigned", |b| b.name.as_str())
            };
            let reviewer_label = if *reviewer_idx == 0 {
                "none"
            } else {
                state
                    .bots
                    .get(*reviewer_idx - 1)
                    .map_or("none", |b| b.name.as_str())
            };
            const STATUSES: &[KanbanStatus] = &[
                KanbanStatus::Todo,
                KanbanStatus::Ready,
                KanbanStatus::Running,
                KanbanStatus::Review,
                KanbanStatus::Blocked,
                KanbanStatus::Done,
            ];
            let status_label = STATUSES
                .get(*status_idx)
                .copied()
                .unwrap_or(KanbanStatus::Todo)
                .as_str();
            let lines = vec![
                Line::from(""),
                Line::from(Span::styled(
                    "  Edit / Reassign Kanban Task",
                    Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
                )),
                Line::from(""),
                modal_field("Title", title, *field == 0, t),
                modal_field("Details", body, *field == 1, t),
                modal_selector("Assignee", assignee_label, *field == 2, t),
                modal_selector("Reviewer", reviewer_label, *field == 3, t),
                modal_selector("Status", status_label, *field == 4, t),
            ];
            frame.render_widget(Paragraph::new(lines), layout[0]);
            frame.render_widget(
                Paragraph::new(modal_hint(
                    "Tab next   ←/→ select   Enter save   Esc back",
                    t,
                )),
                layout[1],
            );
        }
    }
}

fn draw_hooks_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    selected: usize,
    mode: &HooksModalMode,
) {
    let t = &state.theme;
    state.last_kanban_filter_hits.borrow_mut().clear();
    state.last_kanban_card_hits.borrow_mut().clear();
    fill_surface(frame, area, t.bg);
    if area.width < 12 || area.height < 6 {
        return;
    }
    let inner = Rect {
        x: area.x.saturating_add(1),
        y: area.y.saturating_add(1),
        width: area.width.saturating_sub(2),
        height: area.height.saturating_sub(1),
    };

    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(6), Constraint::Length(1)])
        .split(inner);

    match mode {
        HooksModalMode::Browse => {
            let mut lines: Vec<Line<'static>> = Vec::new();
            let mut selected_line = 0usize;
            let row_w = usize::from(layout[0].width);
            let target_w = row_w.saturating_sub(10).max(20);
            let events_w = row_w.saturating_sub(50).clamp(14, 34);
            let name_w = row_w.saturating_sub(36 + events_w).clamp(14, 24);

            if state.hooks.is_empty() {
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    "  No event hooks configured. Press n to add a shell or webhook hook.",
                    Style::default().fg(t.text_muted),
                )));
            } else {
                let selected_idx = selected.min(state.hooks.len().saturating_sub(1));
                for (i, hook) in state.hooks.iter().enumerate() {
                    let is_sel = i == selected_idx;
                    if is_sel {
                        selected_line = lines.len();
                    }
                    let row_bg = if is_sel { t.surface_active } else { t.bg };
                    let (dot, dot_col, state_lbl) = if hook.enabled {
                        ("●", t.success, "on ")
                    } else {
                        ("○", t.text_muted, "off")
                    };
                    let fail_open = matches!(
                        hook.action,
                        HookAction::Shell {
                            fail_open: true,
                            ..
                        }
                    );
                    let (kind_tag, kind_col, target) = match &hook.action {
                        HookAction::Shell { command, .. } => {
                            ("shell  ", t.tool_accent, command.as_str())
                        }
                        HookAction::Webhook { url, .. } => {
                            ("webhook", t.accent_secondary, url.as_str())
                        }
                    };
                    let events_str: String = hook
                        .events
                        .iter()
                        .map(|e| e.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");

                    lines.push(
                        Line::from(vec![
                            Span::styled(
                                if is_sel { " ▎ " } else { "   " },
                                Style::default().fg(t.text).bg(row_bg),
                            ),
                            Span::styled(
                                format!("{dot} "),
                                Style::default().fg(dot_col).bg(row_bg),
                            ),
                            Span::styled(
                                format!("{kind_tag} "),
                                Style::default()
                                    .fg(kind_col)
                                    .bg(row_bg)
                                    .add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(
                                format!("{:<name_w$} ", truncate(&hook.name, name_w)),
                                Style::default()
                                    .fg(t.text)
                                    .bg(row_bg)
                                    .add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(
                                format!("[{state_lbl}] "),
                                Style::default().fg(dot_col).bg(row_bg),
                            ),
                            Span::styled(
                                if fail_open { "fail-open " } else { "" },
                                Style::default().fg(t.warning).bg(row_bg),
                            ),
                            Span::styled(
                                truncate(&events_str, events_w),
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
                                truncate(target, target_w),
                                Style::default().fg(t.text_muted).bg(row_bg),
                            ),
                        ])
                        .style(Style::default().bg(row_bg)),
                    );
                }
            }

            if let Some((id, ok, detail)) = &state.last_hook_test {
                lines.push(Line::from(""));
                let col = if *ok { t.success } else { t.danger };
                lines.push(Line::from(vec![
                    Span::styled("  Last test ", Style::default().fg(t.text_muted)),
                    Span::styled(
                        format!("[{id}] "),
                        Style::default().fg(col).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        truncate(detail, row_w.saturating_sub(24).max(20)),
                        Style::default().fg(col),
                    ),
                ]));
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
                    "n new   Space toggle   t test   x delete   Esc close",
                    t,
                )),
                layout[1],
            );
        }
        HooksModalMode::Create {
            name,
            is_webhook,
            command_or_url,
            secret_env,
            events,
            event_cursor,
            field,
            fail_open,
        } => {
            let kind_lbl = if *is_webhook { "webhook" } else { "shell" };
            let target_lbl = if *is_webhook { "URL" } else { "Command" };

            let mut lines = vec![
                Line::from(""),
                Line::from(Span::styled(
                    "  New Event Hook",
                    Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
                )),
                Line::from(""),
                modal_field("Name", name, *field == 0, t),
                Line::from(""),
                modal_selector("Action", kind_lbl, *field == 1, t),
                Line::from(""),
                modal_field(target_lbl, command_or_url, *field == 2, t),
            ];
            lines.push(Line::from(""));
            if *is_webhook {
                lines.push(modal_field("Secret Env", secret_env, *field == 3, t));
            } else {
                let policy = if *fail_open {
                    "continue the tool call (fail-open)"
                } else {
                    "deny the tool call (default)"
                };
                lines.push(modal_selector("On hook error", policy, *field == 3, t));
            }
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                "  Events (Space to toggle):",
                Style::default()
                    .fg(if *field == 4 { t.accent } else { t.text_muted })
                    .add_modifier(Modifier::BOLD),
            )));

            let mut ev_spans = vec![Span::raw("  ")];
            for (idx, &ev) in HookEvent::ALL.iter().enumerate() {
                let checked = events.contains(&ev);
                let cur = *field == 4 && idx == *event_cursor;
                let mark = if checked { "✓" } else { " " };
                let style = if cur {
                    Style::default()
                        .fg(t.accent)
                        .bg(t.surface)
                        .add_modifier(Modifier::BOLD)
                } else if checked {
                    Style::default().fg(t.success)
                } else {
                    Style::default().fg(t.text_muted)
                };
                ev_spans.push(Span::styled(format!("[{mark}] {} ", ev.as_str()), style));
                if idx == 3 {
                    lines.push(Line::from(ev_spans));
                    ev_spans = vec![Span::raw("  ")];
                }
            }
            if ev_spans.len() > 1 {
                lines.push(Line::from(ev_spans));
            }

            frame.render_widget(Paragraph::new(lines), layout[0]);
            frame.render_widget(
                Paragraph::new(modal_hint(
                    "Tab next   ←/→ select   Space toggle event   Enter save   Esc back",
                    t,
                )),
                layout[1],
            );
        }
    }
}

const KANBAN_INPUT_MAX_VISIBLE_LINES: usize = 6;

fn kanban_detail_input_text_width(box_width: u16) -> usize {
    let inner_w = box_width.saturating_sub(2);
    let pad_x = if inner_w >= 4 { 1 } else { 0 };
    usize::from(inner_w.saturating_sub(pad_x * 2).max(1))
}

fn draw_kanban_detail_input(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    input_mode: KanbanDetailInputMode,
    comment_input: &str,
    input_layout: &ComposerLayout,
) {
    if area.width < 4 || area.height < 3 {
        return;
    }
    let t = &state.theme;
    let (title, border_color, title_style, placeholder) = match input_mode {
        KanbanDetailInputMode::ReplyAndResume => (
            " Reply & Resume (wakes bot immediately) ",
            t.warning,
            Style::default().fg(t.warning).add_modifier(Modifier::BOLD),
            "Type decision to unblock & resume the bot…",
        ),
        KanbanDetailInputMode::Comment => (
            " Add Comment ",
            t.border_focus,
            Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            "Write a comment…",
        ),
        KanbanDetailInputMode::None => return,
    };

    let mut block = Block::default()
        .title(Span::styled(title, title_style))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border_color))
        .style(Style::default().bg(t.surface_elevated));

    let box_inner = block.inner(area);
    let visible_h = usize::from(box_inner.height).max(1);
    let total_lines = input_layout.lines.len().max(1);
    let scroll_top = total_lines.saturating_sub(visible_h);

    if total_lines > visible_h && area.width >= 36 {
        let scroll_badge = format!(" ↑ {}/{} ", input_layout.cursor_row + 1, total_lines);
        block = block.title_top(
            Line::from(Span::styled(
                scroll_badge,
                Style::default().fg(t.text_muted),
            ))
            .right_aligned(),
        );
    }

    frame.render_widget(block, area);

    let pad_x = if box_inner.width >= 4 { 1 } else { 0 };
    let text_rect = Rect {
        x: box_inner.x.saturating_add(pad_x),
        y: box_inner.y,
        width: box_inner.width.saturating_sub(pad_x * 2).max(1),
        height: box_inner.height,
    };

    let content_lines: Vec<Line<'static>> = if comment_input.is_empty() {
        vec![Line::from(vec![
            Span::styled("▏", Style::default().fg(border_color)),
            Span::styled(placeholder, Style::default().fg(t.text_muted)),
        ])]
    } else {
        input_layout
            .lines
            .iter()
            .skip(scroll_top)
            .take(visible_h)
            .enumerate()
            .map(|(offset, vline)| {
                let row_idx = scroll_top + offset;
                if row_idx == input_layout.cursor_row {
                    Line::from(vec![
                        Span::styled(vline.text.clone(), Style::default().fg(t.text)),
                        Span::styled("▏", Style::default().fg(border_color)),
                    ])
                } else {
                    Line::from(Span::styled(
                        vline.text.clone(),
                        Style::default().fg(t.text),
                    ))
                }
            })
            .collect()
    };

    frame.render_widget(
        Paragraph::new(content_lines).style(Style::default().bg(t.surface_elevated)),
        text_rect,
    );

    if state.motion.intro.is_none() && text_rect.width > 0 {
        let visible_row = input_layout.cursor_row.saturating_sub(scroll_top) as u16;
        if visible_row < text_rect.height {
            let cx = text_rect.x.saturating_add(
                input_layout
                    .cursor_col
                    .min(text_rect.width.saturating_sub(1)),
            );
            let cy = text_rect.y.saturating_add(visible_row);
            frame.set_cursor_position((cx, cy));
        }
    }
}

fn kanban_status_style(
    status: KanbanStatus,
    t: &crate::theme::Theme,
) -> (&'static str, ratatui::style::Color) {
    match status {
        KanbanStatus::Todo => ("Todo", t.text_muted),
        KanbanStatus::Ready => ("Ready", t.accent_secondary),
        KanbanStatus::Running => ("Running", t.accent),
        KanbanStatus::Review => ("Review", t.warning),
        KanbanStatus::Blocked => ("Blocked", t.danger),
        KanbanStatus::Done => ("Done", t.success),
        KanbanStatus::Archived => ("Archived", t.text_muted),
    }
}
