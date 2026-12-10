//! Hespa v0.4 modal overlays: Multi-Agent Kanban Board, Event-Hooks & Outbound Webhooks,
//! and the dismissible `/btw` side-answer panel.

use hespa_proto::{
    HookAction, HookEvent, KanbanCiState, KanbanMergeState, KanbanPlanStatus, KanbanStatus,
    KanbanTask, KanbanWorkspaceMode,
};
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
use crate::app::kanban_ship::{
    self, KANBAN_FILTER_TABS, KANBAN_STATUS_CYCLE, integrity_choice_at, integrity_choice_label,
    ship_choice_at, ship_choice_label, tri_bool_at, tri_bool_label,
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
            let browse_area = match state.banner_kanban_plan() {
                Some(plan) if inner.height >= 10 => {
                    draw_kanban_plan_banner(frame, Rect { height: 1, ..inner }, state, plan);
                    Rect {
                        y: inner.y.saturating_add(2),
                        height: inner.height.saturating_sub(2),
                        ..inner
                    }
                }
                _ => inner,
            };
            let layout = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(2), // Filter bar + hairline
                    Constraint::Min(4),    // Multi-column board OR filtered list
                    Constraint::Length(1), // Hint
                ])
                .split(browse_area);

            let filter_tabs = KANBAN_FILTER_TABS;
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
                // True 5-Column Architectural Kanban Board (always rendered even when empty),
                // plus a leading `Planned` column while an epic plan holds tasks.
                let mut board_cols: Vec<KanbanStatus> = Vec::with_capacity(6);
                if tasks.iter().any(|tk| tk.status == KanbanStatus::Planned) {
                    board_cols.push(KanbanStatus::Planned);
                }
                board_cols.extend([
                    KanbanStatus::Todo,
                    KanbanStatus::Ready,
                    KanbanStatus::Running,
                    KanbanStatus::Review,
                    KanbanStatus::Done,
                ]);
                let n_cols = u32::try_from(board_cols.len()).unwrap_or(5);
                let col_constraints: Vec<Constraint> = board_cols
                    .iter()
                    .map(|_| Constraint::Ratio(1, n_cols))
                    .collect();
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
                            AppState::kanban_board_col(tk.status)
                                == AppState::kanban_board_col(col_status)
                                && tk.status != KanbanStatus::Archived
                        })
                        .collect();

                    let (col_lbl, col_color) = kanban_status_style(col_status, t);
                    let count_of = |st: KanbanStatus| {
                        if col_status == KanbanStatus::Review {
                            col_tasks.iter().filter(|tk| tk.status == st).count()
                        } else {
                            0
                        }
                    };
                    let blocked_count = count_of(KanbanStatus::Blocked);
                    let ci_count = count_of(KanbanStatus::AwaitingCi);
                    let col_hdr = if col_status == KanbanStatus::Review
                        && (blocked_count > 0 || ci_count > 0)
                    {
                        let review_count = col_tasks
                            .len()
                            .saturating_sub(blocked_count)
                            .saturating_sub(ci_count);
                        let sep = if inner_col.width >= 15 { " · " } else { "·" };
                        let mut wide_text = format!("● REVIEW {review_count}");
                        if ci_count > 0 {
                            wide_text.push_str(&format!("{sep}CI {ci_count}"));
                        }
                        if blocked_count > 0 {
                            wide_text.push_str(&format!("{sep}BLOCKED {blocked_count}"));
                        }
                        let wide = UnicodeWidthStr::width(wide_text.as_str())
                            <= usize::from(inner_col.width);
                        let mut spans = vec![
                            Span::styled("● ", Style::default().fg(col_color)),
                            Span::styled(
                                if wide {
                                    format!("REVIEW {review_count}")
                                } else {
                                    format!("REV {review_count}")
                                },
                                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                            ),
                        ];
                        if ci_count > 0 {
                            spans.push(Span::styled(sep, Style::default().fg(t.text_muted)));
                            spans.push(Span::styled(
                                format!("CI {ci_count}"),
                                Style::default()
                                    .fg(t.accent_secondary)
                                    .add_modifier(Modifier::BOLD),
                            ));
                        }
                        if blocked_count > 0 {
                            spans.push(Span::styled(sep, Style::default().fg(t.text_muted)));
                            spans.push(Span::styled(
                                if wide {
                                    format!("BLOCKED {blocked_count}")
                                } else {
                                    format!("BLK {blocked_count}")
                                },
                                Style::default().fg(t.warning).add_modifier(Modifier::BOLD),
                            ));
                        }
                        Line::from(spans)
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
                        let planned = tk.status == KanbanStatus::Planned;
                        let rail = if planned { "┆ " } else { "▎ " };
                        let rail_fg = if is_sel {
                            t.text
                        } else if tk.status == KanbanStatus::Blocked
                            || tk.ship.ci == KanbanCiState::Failing
                        {
                            t.danger
                        } else if tk.status == KanbanStatus::AwaitingCi {
                            t.accent_secondary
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
                        if let Some(ship_meta) = card_ship_meta(tk) {
                            meta = if tk.status == KanbanStatus::AwaitingCi {
                                ship_meta
                            } else {
                                format!("{meta} {ship_meta}")
                            };
                        }
                        if planned {
                            meta = format!("planned · {meta}");
                        }
                        let title_fg = if planned && !is_sel {
                            t.text_muted
                        } else {
                            t.text
                        };

                        let card_lines = vec![
                            Line::from(vec![
                                Span::styled(rail, Style::default().fg(rail_fg).bg(card_bg)),
                                Span::styled(
                                    truncate(&tk.title, card_w),
                                    Style::default().fg(title_fg).bg(card_bg).add_modifier(
                                        if is_sel {
                                            Modifier::BOLD
                                        } else {
                                            Modifier::empty()
                                        },
                                    ),
                                ),
                            ]),
                            Line::from(vec![
                                Span::styled(rail, Style::default().fg(rail_fg).bg(card_bg)),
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
                    let ship_summary =
                        kanban_ship::ship_summary(task, 2).map(|summary| truncate(&summary, 64));
                    let ship_extra = ship_summary
                        .as_deref()
                        .map_or(0, |summary| UnicodeWidthStr::width(summary) + 1);
                    let max_title = base_max_title.saturating_sub(ci_extra + ship_extra).max(16);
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
                    if let Some(summary) = ship_summary {
                        let fg = if task.ship.ci == KanbanCiState::Failing {
                            t.danger
                        } else {
                            t.accent_secondary
                        };
                        spans.push(Span::styled(
                            format!(" {summary}"),
                            Style::default().fg(fg).bg(row_bg),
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
                    "←/→/↑/↓ nav  Tab/1-9 filter  b board  Enter detail  a edit  n new  e/E epic  P plans  s status  d dispatch  S ship settings  R report  x del",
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
                if task.status == KanbanStatus::Planned {
                    lines.push(Line::from(vec![
                        Span::styled(
                            "  Planned: ",
                            Style::default()
                                .fg(t.border_focus)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            "waits for epic plan approval (A approve · X reject)",
                            Style::default().fg(t.text_muted),
                        ),
                    ]));
                }
                push_ship_detail_lines(
                    &mut lines,
                    task,
                    kanban_ship::stack_label(task, &state.kanban_tasks),
                    t,
                );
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

            let detail_task = state.kanban_tasks.iter().find(|tk| tk.id == *task_id);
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
                KanbanDetailInputMode::RequestChanges => modal_hint(
                    "Enter send findings to coder   Shift/Opt+Enter next finding   Esc cancel",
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
                    let ship_style = Style::default()
                        .fg(t.accent_secondary)
                        .add_modifier(Modifier::BOLD);
                    let mut spans = vec![Span::raw("  ")];
                    if let Some(task) = detail_task {
                        let mut ship_hints: Vec<&str> = Vec::new();
                        if task.status == KanbanStatus::Planned {
                            ship_hints.push("A approve plan");
                            ship_hints.push("X reject plan");
                        }
                        if kanban_ship::can_review(task) {
                            ship_hints.push("y approve");
                            ship_hints.push("n changes");
                        }
                        if kanban_ship::can_ship(task) {
                            ship_hints.push("p ship PR");
                        }
                        if kanban_ship::can_recheck_ci(task) {
                            ship_hints.push("C recheck CI");
                        }
                        if kanban_ship::can_merge(task) {
                            ship_hints.push("m merge");
                        }
                        if !ship_hints.is_empty() {
                            spans.push(Span::styled(ship_hints.join("  "), ship_style));
                            spans.push(Span::raw("  "));
                        }
                    }
                    spans.push(Span::styled("r reply & resume", reply_style));
                    spans.push(Span::styled(
                        "  c comment  ↑/↓ scroll  a edit  s status  g CI contract  v diff  o live  x del  Esc back",
                        Style::default().fg(t.text_muted),
                    ));
                    Line::from(spans)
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
            ship_idx,
            auto_merge_idx,
            auto_approve_idx,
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
                Line::from(""),
                modal_selector(
                    "Ship",
                    ship_choice_label(ship_choice_at(*ship_idx)),
                    *field == 3,
                    t,
                ),
                Line::from(""),
                modal_selector(
                    "Auto-merge",
                    tri_bool_label(tri_bool_at(*auto_merge_idx)),
                    *field == 4,
                    t,
                ),
                Line::from(""),
                modal_selector(
                    "Auto-approve",
                    tri_bool_label(tri_bool_at(*auto_approve_idx)),
                    *field == 5,
                    t,
                ),
                Line::from(""),
                Line::from(Span::styled(
                    "  Ship / auto-merge / auto-approve are stored as board settings; inherit uses .hespa.toml.",
                    Style::default().fg(t.text_muted),
                )),
                Line::from(Span::styled(
                    "  Without auto-approve the plan waits for your approval before any task starts.",
                    Style::default().fg(t.text_muted),
                )),
            ];
            frame.render_widget(Paragraph::new(lines), layout[0]);
            frame.render_widget(
                Paragraph::new(modal_hint(
                    "Tab next   ←/→ choose   Enter launch architect   Esc back",
                    t,
                )),
                layout[1],
            );
        }
        KanbanModalMode::BoardSettings {
            board,
            ship_idx,
            auto_merge_idx,
            draft_idx,
            labels,
            max_review_rounds,
            max_ci_fix_rounds,
            auto_approve_plan_idx,
            max_conflict_rounds,
            integrity_idx,
            field,
        } => {
            let layout = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(6), Constraint::Length(1)])
                .split(inner);
            let inherit_hint = |v: &str, active: bool| {
                if v.is_empty() && !active {
                    "(inherit)".to_owned()
                } else {
                    v.to_owned()
                }
            };
            let lines = vec![
                Line::from(""),
                Line::from(Span::styled(
                    format!("  Ship Settings · board `{board}`"),
                    Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
                )),
                Line::from(Span::styled(
                    "  Overrides for approved tasks on this board; inherit falls back to .hespa.toml.",
                    Style::default().fg(t.text_muted),
                )),
                Line::from(""),
                modal_selector(
                    "Ship",
                    ship_choice_label(ship_choice_at(*ship_idx)),
                    *field == 0,
                    t,
                ),
                modal_selector(
                    "Auto-merge",
                    tri_bool_label(tri_bool_at(*auto_merge_idx)),
                    *field == 1,
                    t,
                ),
                modal_selector(
                    "Draft PR",
                    tri_bool_label(tri_bool_at(*draft_idx)),
                    *field == 2,
                    t,
                ),
                modal_field("Labels", &inherit_hint(labels, *field == 3), *field == 3, t),
                modal_field(
                    "Max reviews",
                    &inherit_hint(max_review_rounds, *field == 4),
                    *field == 4,
                    t,
                ),
                modal_field(
                    "Max CI fixes",
                    &inherit_hint(max_ci_fix_rounds, *field == 5),
                    *field == 5,
                    t,
                ),
                modal_selector(
                    "Auto-approve",
                    tri_bool_label(tri_bool_at(*auto_approve_plan_idx)),
                    *field == 6,
                    t,
                ),
                modal_field(
                    "Max conflicts",
                    &inherit_hint(max_conflict_rounds, *field == 7),
                    *field == 7,
                    t,
                ),
                modal_selector(
                    "Gate integrity",
                    integrity_choice_label(integrity_choice_at(*integrity_idx)),
                    *field == 8,
                    t,
                ),
                Line::from(""),
                Line::from(Span::styled(
                    "  Labels are comma separated. Round limits: blank = inherit, 0 = never escalate.",
                    Style::default().fg(t.text_muted),
                )),
                Line::from(Span::styled(
                    "  Auto-approve starts epic plans without approval. Max conflicts: resolver turns per rebase (0 = never).",
                    Style::default().fg(t.text_muted),
                )),
                Line::from(Span::styled(
                    "  Gate integrity: deleted tests, new skips or gate/CI config changes hold the task for you (flag) or go back to the coder (fail).",
                    Style::default().fg(t.text_muted),
                )),
            ];
            frame.render_widget(
                Paragraph::new(lines).style(Style::default().bg(t.bg)),
                layout[0],
            );
            frame.render_widget(
                Paragraph::new(modal_hint(
                    "Tab next   ←/→ choose   Enter save   Esc back",
                    t,
                )),
                layout[1],
            );
        }
        KanbanModalMode::EpicReport { board, scroll } => {
            let layout = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(2),
                    Constraint::Min(3),
                    Constraint::Length(1),
                ])
                .split(inner);
            let scope = board
                .as_deref()
                .map_or_else(|| "all boards".to_owned(), |b| format!("board `{b}`"));
            let generated = state
                .kanban_epic_report
                .as_ref()
                .map_or_else(String::new, |r| {
                    format!(
                        "  generated {}",
                        r.generated_at.format("%Y-%m-%d %H:%M UTC")
                    )
                });
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(
                        format!("  Epic Report · {scope}"),
                        Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(generated, Style::default().fg(t.text_muted)),
                ]))
                .style(Style::default().bg(t.bg)),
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
            let body: Vec<Line<'static>> = match &state.kanban_epic_report {
                Some(report) => report
                    .markdown
                    .lines()
                    .map(|l| epic_report_line(l, t))
                    .collect(),
                None => vec![Line::from(Span::styled(
                    "  Loading epic report…",
                    Style::default().fg(t.text_muted),
                ))],
            };
            frame.render_widget(
                Paragraph::new(body)
                    .style(Style::default().bg(t.bg))
                    .wrap(Wrap { trim: false })
                    .scroll((*scroll, 0)),
                layout[1],
            );
            frame.render_widget(
                Paragraph::new(modal_hint("↑/↓ PgUp/PgDn scroll   r refresh   Esc back", t)),
                layout[2],
            );
        }
        KanbanModalMode::Plans { selected } => {
            draw_kanban_plans(frame, inner, state, *selected);
        }
        KanbanModalMode::RejectPlan {
            board, feedback, ..
        } => {
            let layout = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(6), Constraint::Length(1)])
                .split(inner);
            let task_count = state
                .kanban_plans
                .iter()
                .find(|p| p.board == *board)
                .map_or(0, |p| p.task_count);
            let lines = vec![
                Line::from(""),
                Line::from(Span::styled(
                    format!("  Reject epic plan · board `{board}`"),
                    Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                )),
                Line::from(Span::styled(
                    format!("  Removes the {task_count} planned tasks."),
                    Style::default().fg(t.text_muted),
                )),
                Line::from(""),
                modal_field("Feedback", feedback, true, t),
                Line::from(""),
                Line::from(Span::styled(
                    "  With feedback the architect re-plans; leave it blank to discard the plan.",
                    Style::default().fg(t.text_muted),
                )),
            ];
            frame.render_widget(
                Paragraph::new(lines).style(Style::default().bg(t.bg)),
                layout[0],
            );
            frame.render_widget(
                Paragraph::new(modal_hint(
                    if feedback.trim().is_empty() {
                        "Enter discard plan   Ctrl+U clear   Esc back"
                    } else {
                        "Enter reject & re-plan   Ctrl+U clear   Esc back"
                    },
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
            task_id,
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
            let status_label = KANBAN_STATUS_CYCLE.get(*status_idx).map_or_else(
                || {
                    let current = state
                        .kanban_tasks
                        .iter()
                        .find(|tk| tk.id == *task_id)
                        .map_or("unchanged", |tk| tk.status.as_str());
                    format!("{current} (unchanged)")
                },
                |st| st.as_str().to_owned(),
            );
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
                modal_selector("Status", &status_label, *field == 4, t),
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
        KanbanDetailInputMode::RequestChanges => (
            " Request Changes (one finding per line) ",
            t.warning,
            Style::default().fg(t.warning).add_modifier(Modifier::BOLD),
            "Describe each required fix on its own line…",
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

/// One-line banner above the board for an open epic plan (pending approval or drafting).
fn draw_kanban_plan_banner(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    plan: &hespa_proto::KanbanPlan,
) {
    let t = &state.theme;
    let bg = t.surface_elevated;
    let key_style = Style::default()
        .fg(t.text)
        .bg(bg)
        .add_modifier(Modifier::BOLD);
    let muted = Style::default().fg(t.text_muted).bg(bg);
    let others = state.other_open_kanban_plans();
    let mut spans = if plan.status == KanbanPlanStatus::Pending {
        vec![
            Span::styled(" ◆ ", Style::default().fg(t.warning).bg(bg)),
            Span::styled(
                "Plan pending approval",
                Style::default()
                    .fg(t.text)
                    .bg(bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(
                    " · {} · {} task{}",
                    plan.board,
                    plan.task_count,
                    if plan.task_count == 1 { "" } else { "s" }
                ),
                muted,
            ),
        ]
    } else {
        let what = if plan.feedback.is_some() {
            "Architect is re-planning with your feedback…"
        } else {
            "Architect is drafting the plan…"
        };
        vec![
            Span::styled(" ◇ ", Style::default().fg(t.text_muted).bg(bg)),
            Span::styled(what, Style::default().fg(t.text).bg(bg)),
            Span::styled(format!(" · {}", plan.board), muted),
        ]
    };
    if others > 0 {
        spans.push(Span::styled(format!(" · +{others} more"), muted));
    }
    spans.push(Span::styled("   ", muted));
    if plan.status == KanbanPlanStatus::Pending {
        spans.push(Span::styled("A", key_style));
        spans.push(Span::styled(" approve  ", muted));
        spans.push(Span::styled("X", key_style));
        spans.push(Span::styled(" reject  ", muted));
    } else {
        spans.push(Span::styled("X", key_style));
        spans.push(Span::styled(" cancel  ", muted));
    }
    spans.push(Span::styled("P", key_style));
    spans.push(Span::styled(" plans", muted));
    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::default().bg(bg)),
        area,
    );
}

/// Epic plans list (`/epic plans`): status, task count, feedback; approve / reject actions.
fn draw_kanban_plans(frame: &mut Frame<'_>, inner: Rect, state: &AppState, selected: usize) {
    let t = &state.theme;
    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Min(3),
            Constraint::Length(1),
        ])
        .split(inner);
    let plans = kanban_ship::sorted_plans(&state.kanban_plans);
    let open = plans.iter().filter(|p| p.status.is_open()).count();
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                "  Epic Plans",
                Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("  {open} open · {} total", plans.len()),
                Style::default().fg(t.text_muted),
            ),
        ]))
        .style(Style::default().bg(t.bg)),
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
    let mut lines: Vec<Line<'static>> = Vec::new();
    if plans.is_empty() {
        lines.push(Line::from(Span::styled(
            "  No epic plans. Press Esc, then E to plan an epic; the architect's DAG waits here for approval.",
            Style::default().fg(t.text_muted),
        )));
    }
    let sel = selected.min(plans.len().saturating_sub(1));
    let mut selected_line = 0usize;
    for (idx, plan) in plans.iter().enumerate() {
        let is_sel = idx == sel;
        if is_sel {
            selected_line = lines.len();
        }
        let row_bg = if is_sel { t.surface_active } else { t.bg };
        let status_fg = match plan.status {
            KanbanPlanStatus::Pending => t.warning,
            KanbanPlanStatus::Drafting => t.text_muted,
            KanbanPlanStatus::Approved => t.success,
            KanbanPlanStatus::Rejected => t.danger,
        };
        lines.push(
            Line::from(vec![
                Span::styled(
                    if is_sel { " ▎ " } else { "   " },
                    Style::default().fg(t.text).bg(row_bg),
                ),
                Span::styled(
                    format!("{:<24}", truncate(&plan.board, 24)),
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
                    format!("{:<18}", kanban_ship::plan_status_label(plan.status)),
                    Style::default().fg(status_fg).bg(row_bg),
                ),
                Span::styled(
                    format!(
                        "{:>3} task{}",
                        plan.task_count,
                        if plan.task_count == 1 { " " } else { "s" }
                    ),
                    Style::default().fg(t.text).bg(row_bg),
                ),
                Span::styled(
                    format!(
                        "   updated {}",
                        plan.updated_at
                            .with_timezone(&chrono::Local)
                            .format("%Y-%m-%d %H:%M")
                    ),
                    Style::default().fg(t.text_muted).bg(row_bg),
                ),
            ])
            .style(Style::default().bg(row_bg)),
        );
        if let Some(fb) = plan.feedback.as_deref().filter(|f| !f.trim().is_empty()) {
            lines.push(Line::from(Span::styled(
                format!("     feedback: {}", fb.lines().next().unwrap_or_default()),
                Style::default().fg(t.text_muted),
            )));
        }
    }
    let view_h = usize::from(layout[1].height);
    let scroll = if view_h > 0 && selected_line >= view_h {
        selected_line + 1 - view_h
    } else {
        0
    };
    frame.render_widget(
        Paragraph::new(lines)
            .style(Style::default().bg(t.bg))
            .scroll((u16::try_from(scroll).unwrap_or(u16::MAX), 0)),
        layout[1],
    );
    frame.render_widget(
        Paragraph::new(modal_hint(
            "↑/↓ select   a approve   x reject   Enter open board   r refresh   Esc back",
            t,
        )),
        layout[2],
    );
}

/// Compact ship marker for 2-line board cards (`CI failing #42 lint`, `#42 rev 2`).
fn card_ship_meta(task: &KanbanTask) -> Option<String> {
    if task.status == KanbanStatus::AwaitingCi {
        let mut out = format!("CI {}", kanban_ship::ci_state_label(task.ship.ci));
        if let Some(n) = task.ship.pr_number {
            out.push_str(&format!(" #{n}"));
        }
        if task.ship.ci == KanbanCiState::Failing && !task.ship.failing_checks.is_empty() {
            out.push(' ');
            out.push_str(&kanban_ship::summarize_checks(&task.ship.failing_checks, 1));
        }
        if task.ship.merge != KanbanMergeState::None {
            out.push_str(&format!(
                " · {}",
                kanban_ship::merge_state_label(task.ship.merge)
            ));
        }
        return Some(out);
    }
    let mut parts: Vec<String> = Vec::new();
    if let Some(n) = task.ship.pr_number {
        parts.push(format!("#{n}"));
    }
    if task.ship.review_rounds > 0 {
        parts.push(format!("rev {}", task.ship.review_rounds));
    }
    if task.ship.resolving {
        parts.push("resolving".to_owned());
    }
    if task.ship.stack_parent.is_some() {
        parts.push("stacked".to_owned());
    }
    if !task.ship.open_integrity_flags().is_empty() {
        parts.push("integrity".to_owned());
    }
    let feedback = task.ship.pr_feedback.len() + task.ship.pr_feedback_sent.len();
    if feedback > 0 {
        parts.push(format!("fb {feedback}"));
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// Ship pipeline lines in the Kanban detail view (PR, CI, merge, rounds, note).
fn push_ship_detail_lines(
    lines: &mut Vec<Line<'static>>,
    task: &KanbanTask,
    stack: Option<String>,
    t: &crate::theme::Theme,
) {
    let ship = &task.ship;
    if ship.branch.is_some() || stack.is_some() {
        let mut spans = vec![Span::styled(
            "  Branch: ",
            Style::default().fg(t.text_muted),
        )];
        if let Some(branch) = &ship.branch {
            spans.push(Span::styled(branch.clone(), Style::default().fg(t.text)));
        }
        if let Some(stack) = stack {
            spans.push(Span::styled(
                if ship.branch.is_some() {
                    format!("  · {stack}")
                } else {
                    stack
                },
                Style::default().fg(t.accent_secondary),
            ));
        }
        lines.push(Line::from(spans));
    }
    if let Some(conflict) = kanban_ship::conflict_label(task) {
        lines.push(Line::from(vec![
            Span::styled("  Rebase: ", Style::default().fg(t.text_muted)),
            Span::styled(
                conflict,
                Style::default().fg(if ship.resolving { t.warning } else { t.text }),
            ),
        ]));
    }
    if let Some(n) = ship.pr_number {
        let mut spans = vec![
            Span::styled("  Ship: ", Style::default().fg(t.text_muted)),
            Span::styled(
                format!("PR #{n}"),
                Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
            ),
        ];
        if let Some(base) = &ship.base_branch {
            spans.push(Span::styled(
                format!(" → {base}"),
                Style::default().fg(t.text_muted),
            ));
        }
        if let Some(sha) = &ship.head_sha {
            spans.push(Span::styled(
                format!(" @ {}", sha.chars().take(8).collect::<String>()),
                Style::default().fg(t.text_muted),
            ));
        }
        lines.push(Line::from(spans));
    }
    if ship.is_shipped() || ship.ci != KanbanCiState::Unknown {
        let ci_color = match ship.ci {
            KanbanCiState::Passing => t.success,
            KanbanCiState::Failing => t.danger,
            KanbanCiState::Pending => t.warning,
            KanbanCiState::Unknown => t.text_muted,
        };
        let mut spans = vec![
            Span::styled("  CI: ", Style::default().fg(t.text_muted)),
            Span::styled(
                kanban_ship::ci_state_label(ship.ci),
                Style::default().fg(ci_color).add_modifier(Modifier::BOLD),
            ),
        ];
        if !ship.failing_checks.is_empty() {
            spans.push(Span::styled(
                format!(
                    "  failing: {}",
                    kanban_ship::summarize_checks(&ship.failing_checks, 4)
                ),
                Style::default().fg(t.danger),
            ));
        }
        if !ship.pending_checks.is_empty() {
            spans.push(Span::styled(
                format!(
                    "  pending: {}",
                    kanban_ship::summarize_checks(&ship.pending_checks, 4)
                ),
                Style::default().fg(t.text_muted),
            ));
        }
        if let Some(at) = ship.checked_at {
            spans.push(Span::styled(
                format!("  checked {}", at.format("%H:%M")),
                Style::default().fg(t.text_muted),
            ));
        }
        lines.push(Line::from(spans));
    }
    if ship.merge != KanbanMergeState::None {
        let merge_color = match ship.merge {
            KanbanMergeState::Merged => t.success,
            KanbanMergeState::Failed => t.danger,
            _ => t.accent_secondary,
        };
        lines.push(Line::from(vec![
            Span::styled("  Merge: ", Style::default().fg(t.text_muted)),
            Span::styled(
                kanban_ship::merge_state_label(ship.merge),
                Style::default().fg(merge_color),
            ),
        ]));
    }
    if ship.review_rounds > 0 || ship.ci_fix_rounds > 0 {
        let mut parts: Vec<String> = Vec::new();
        if ship.review_rounds > 0 {
            parts.push(format!("review rounds {}", ship.review_rounds));
        }
        if ship.ci_fix_rounds > 0 {
            parts.push(format!("CI-fix rounds {}", ship.ci_fix_rounds));
        }
        lines.push(Line::from(vec![
            Span::styled("  Rounds: ", Style::default().fg(t.text_muted)),
            Span::styled(parts.join(" · "), Style::default().fg(t.text)),
        ]));
    }
    if let Some(batch) = kanban_ship::ci_batch_summary(ship) {
        lines.push(Line::from(vec![
            Span::styled("  CI batch: ", Style::default().fg(t.text_muted)),
            Span::styled(batch, Style::default().fg(t.danger)),
        ]));
    }
    if let Some(feedback) = kanban_ship::feedback_summary(ship) {
        lines.push(Line::from(vec![
            Span::styled("  PR feedback: ", Style::default().fg(t.text_muted)),
            Span::styled(feedback, Style::default().fg(t.text)),
        ]));
        for item in kanban_ship::feedback_items(ship, 6) {
            lines.push(Line::from(Span::styled(
                format!("    {item}"),
                Style::default().fg(t.text_muted),
            )));
        }
    }
    if let Some(integrity) = kanban_ship::integrity_summary(ship) {
        let open = !ship.open_integrity_flags().is_empty();
        lines.push(Line::from(vec![
            Span::styled("  Gate integrity: ", Style::default().fg(t.text_muted)),
            Span::styled(
                integrity,
                Style::default()
                    .fg(if open { t.warning } else { t.text_muted })
                    .add_modifier(if open {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
            ),
        ]));
        for flag in &ship.integrity_flags {
            let accepted = ship.integrity_accepted.contains(flag);
            lines.push(Line::from(Span::styled(
                format!("    {} {flag}", if accepted { "✓" } else { "!" }),
                Style::default().fg(if accepted { t.text_muted } else { t.warning }),
            )));
        }
    }
    if let Some(note) = ship.note.as_deref().filter(|n| !n.trim().is_empty()) {
        lines.push(Line::from(vec![
            Span::styled("  Note: ", Style::default().fg(t.text_muted)),
            Span::styled(note.to_owned(), Style::default().fg(t.text)),
        ]));
    }
}

/// Lightly styles one plain-text / Markdown line of the epic report digest.
fn epic_report_line(line: &str, t: &crate::theme::Theme) -> Line<'static> {
    let trimmed = line.trim_start();
    if let Some(h) = trimmed.strip_prefix("# ") {
        Line::from(Span::styled(
            format!("  {h}"),
            Style::default().fg(t.text).add_modifier(Modifier::BOLD),
        ))
    } else if let Some(h) = trimmed
        .strip_prefix("### ")
        .or_else(|| trimmed.strip_prefix("## "))
    {
        Line::from(Span::styled(
            format!("  {}", h.to_ascii_uppercase()),
            Style::default()
                .fg(t.text_muted)
                .add_modifier(Modifier::BOLD),
        ))
    } else {
        Line::from(Span::styled(
            format!("  {line}"),
            Style::default().fg(t.text),
        ))
    }
}

fn kanban_status_style(
    status: KanbanStatus,
    t: &crate::theme::Theme,
) -> (&'static str, ratatui::style::Color) {
    match status {
        KanbanStatus::Planned => ("Planned", t.border_focus),
        KanbanStatus::Todo => ("Todo", t.text_muted),
        KanbanStatus::Ready => ("Ready", t.accent_secondary),
        KanbanStatus::Running => ("Running", t.accent),
        KanbanStatus::Review => ("Review", t.warning),
        KanbanStatus::AwaitingCi => ("Awaiting CI", t.accent_secondary),
        KanbanStatus::Blocked => ("Blocked", t.danger),
        KanbanStatus::Done => ("Done", t.success),
        KanbanStatus::Archived => ("Archived", t.text_muted),
    }
}
