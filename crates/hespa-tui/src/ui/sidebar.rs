//! Borderless surface-elevated left sidebar with brand header, quick-action buttons,
//! scrollable Agents & Threads tree, Rooms preview, and pinned 2-column Workspace Dock.

use hespa_proto::{SessionKind, SessionStatus};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{List, ListItem, Paragraph};
use unicode_width::UnicodeWidthStr;

use super::widgets::{draw_hairline_h, draw_hairline_v, fill_surface, section_label_line};
use super::{SPINNER_FRAMES, truncate};
use crate::app::{
    AppState, Focus, NavPillHit, SidebarEntry, TopNavTab, engine_short_tag, strip_kanban_prefix,
};
use crate::fx::pulse_color;

/// Fixed column width of the architectural sidebar rail (including 1-cell right hairline).
pub const SIDEBAR_WIDTH: u16 = 30;

/// Two-column grid ordering for the pinned Sidebar Workspace Dock (1:1 with the Web PWA).
const DOCK_ROWS: &[(TopNavTab, Option<TopNavTab>)] = &[
    (TopNavTab::NeedsYou, Some(TopNavTab::Mission)),
    (TopNavTab::Chat, Some(TopNavTab::Kanban)),
    (TopNavTab::Playbooks, Some(TopNavTab::Memory)),
    (TopNavTab::Rooms, Some(TopNavTab::Jobs)),
    (TopNavTab::Inbox, Some(TopNavTab::Hooks)),
    (TopNavTab::Audit, Some(TopNavTab::Hosts)),
    (TopNavTab::Evolution, None),
];

/// Renders the borderless elevated Sidebar rail (`#101014` surface + 1-cell right hairline).
pub(super) fn draw_sidebar(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let t = &state.theme;
    if area.width < 12 || area.height < 10 {
        return;
    }

    // Reserve rightmost column for a single subtle structural hairline `│`.
    let content_area = Rect {
        x: area.x,
        y: area.y,
        width: area.width.saturating_sub(1),
        height: area.height,
    };
    fill_surface(frame, content_area, t.surface);
    draw_hairline_v(
        frame,
        area.x.saturating_add(area.width.saturating_sub(1)),
        area.y,
        area.height,
        if state.focus == Focus::Sidebar {
            t.border_focus
        } else {
            t.border
        },
        t.bg,
    );

    let dock_h = if area.height >= 18 { 9 } else { 0 };
    let zones = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),      // Brand + quick actions + hairline
            Constraint::Min(4),         // Agents / Threads tree (+ Rooms preview)
            Constraint::Length(dock_h), // Pinned 2-column Workspace Dock
        ])
        .split(content_area);

    draw_brand_zone(frame, zones[0], state);
    draw_agents_zone(frame, zones[1], state);
    if dock_h > 0 {
        draw_workspace_dock(frame, zones[2], state);
    } else {
        state.last_nav_pills.borrow_mut().clear();
    }
}

fn draw_brand_zone(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let t = &state.theme;
    let conn_color = pulse_color(
        if state.connected { t.success } else { t.danger },
        t.surface,
        state.motion.clock_ms,
        state.motion.animations_enabled && state.connected,
    );
    let conn_dot = if state.connected { "●" } else { "○" };
    let host_label = truncate(&state.host_name, 10);

    // Row 0: ◆ HESPA          ● local
    let left_brand = "  ◆ HESPA";
    let right_status = format!("{conn_dot} {host_label} ");
    let lw = UnicodeWidthStr::width(left_brand) as u16;
    let rw = UnicodeWidthStr::width(right_status.as_str()) as u16;
    let pad = area.width.saturating_sub(lw.saturating_add(rw));

    let row0 = Line::from(vec![
        Span::styled(
            "  ◆ ",
            Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            "HESPA",
            Style::default().fg(t.text).add_modifier(Modifier::BOLD),
        ),
        Span::raw(" ".repeat(usize::from(pad))),
        Span::styled(conn_dot, Style::default().fg(conn_color)),
        Span::styled(format!(" {host_label} "), Style::default().fg(t.text_muted)),
    ]);
    frame.render_widget(
        Paragraph::new(row0).style(Style::default().bg(t.surface)),
        Rect { height: 1, ..area },
    );

    // Row 1: Clickable [+ Bot] [+ Worktree] subtle pills.
    let btn_y = area.y.saturating_add(1);
    let new_bot_label = " + Bot ";
    let new_wt_label = " + Worktree ";
    let bot_x = area.x.saturating_add(2);
    let bot_w = UnicodeWidthStr::width(new_bot_label) as u16;
    let wt_x = bot_x.saturating_add(bot_w).saturating_add(1);
    let wt_w = UnicodeWidthStr::width(new_wt_label) as u16;

    state.last_sidebar_new_bot_rect.set(Rect {
        x: bot_x,
        y: btn_y,
        width: bot_w,
        height: 1,
    });
    state.last_sidebar_new_wt_rect.set(Rect {
        x: wt_x,
        y: btn_y,
        width: wt_w,
        height: 1,
    });

    let row1 = Line::from(vec![
        Span::raw("  "),
        Span::styled(
            new_bot_label,
            Style::default()
                .fg(t.text)
                .bg(t.surface_elevated)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        Span::styled(
            new_wt_label,
            Style::default().fg(t.text_muted).bg(t.surface_elevated),
        ),
    ]);
    frame.render_widget(
        Paragraph::new(row1).style(Style::default().bg(t.surface)),
        Rect {
            y: btn_y,
            height: 1,
            ..area
        },
    );

    // Row 2: Hairline divider.
    draw_hairline_h(
        frame,
        Rect {
            y: area.y.saturating_add(2),
            height: 1,
            ..area
        },
        t.border,
        t.surface,
    );
}

fn draw_agents_zone(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let t = &state.theme;
    let focused = state.focus == Focus::Sidebar;
    if area.height < 2 {
        state.last_sidebar_agents_area.set(Rect::default());
        state.last_sidebar_scroll.set(0);
        return;
    }

    let entries = state.sidebar_entries();
    let list_area = Rect {
        x: area.x,
        y: area.y.saturating_add(1),
        width: area.width,
        height: area.height.saturating_sub(1),
    };
    state.last_sidebar_agents_area.set(list_area);

    let visible_rows = usize::from(list_area.height).max(1);
    let active_row = if entries.is_empty() {
        0
    } else if focused {
        state.sidebar_cursor.min(entries.len().saturating_sub(1))
    } else {
        entries
            .iter()
            .position(|e| match e {
                SidebarEntry::SessionRow { session_id, .. } => {
                    state.selected_session_id == Some(*session_id)
                }
                SidebarEntry::BotHeader { bot_idx, .. } => {
                    state.selected_session_id.is_none() && *bot_idx == state.selected_bot_idx
                }
                SidebarEntry::KanbanGroup { .. } | SidebarEntry::ArchiveGroup { .. } => false,
            })
            .unwrap_or_else(|| state.sidebar_cursor.min(entries.len().saturating_sub(1)))
    };
    let scroll_top = if entries.len() <= visible_rows {
        0
    } else {
        let prev_scroll = state
            .last_sidebar_scroll
            .get()
            .min(entries.len().saturating_sub(visible_rows));
        if active_row < prev_scroll {
            active_row
        } else if active_row >= prev_scroll + visible_rows {
            active_row + 1 - visible_rows
        } else {
            prev_scroll
        }
    };
    state.last_sidebar_scroll.set(scroll_top);

    // Section title row: `AGENTS` with optional scroll indicator when clipped.
    let header_area = Rect {
        x: area.x,
        y: area.y,
        width: area.width,
        height: 1,
    };
    let mut header_spans = vec![
        Span::styled(
            "  AGENTS",
            Style::default()
                .fg(if focused { t.text } else { t.text_muted })
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("  {}", state.bots.len()),
            Style::default().fg(t.text_muted),
        ),
    ];
    if entries.len() > visible_rows {
        let up = if scroll_top > 0 { "↑" } else { "" };
        let dn = if scroll_top + visible_rows < entries.len() {
            "↓"
        } else {
            ""
        };
        header_spans.push(Span::styled(
            format!("  {up}{dn}"),
            Style::default().fg(t.accent_secondary),
        ));
    }
    frame.render_widget(
        Paragraph::new(Line::from(header_spans)).style(Style::default().bg(t.surface)),
        header_area,
    );

    let mut items: Vec<ListItem<'_>> = Vec::new();
    let inner_w = usize::from(list_area.width);

    if entries.is_empty() {
        items.push(ListItem::new(Line::from(Span::styled(
            "  No bots yet",
            Style::default().fg(t.text_muted),
        ))));
        items.push(ListItem::new(Line::from(Span::styled(
            "  Click + Bot or /new",
            Style::default().fg(t.accent_secondary),
        ))));
    } else {
        let spinner = SPINNER_FRAMES[(state.tick as usize) % SPINNER_FRAMES.len()];
        for (row_idx, entry) in entries
            .iter()
            .enumerate()
            .skip(scroll_top)
            .take(visible_rows)
        {
            let is_cursor = focused && row_idx == state.sidebar_cursor;
            match entry {
                SidebarEntry::BotHeader { bot_id, bot_idx } => {
                    let Some(bot) = state.bots.get(*bot_idx) else {
                        continue;
                    };
                    let is_selected_bot = *bot_idx == state.selected_bot_idx;
                    let sessions = state.sessions_by_bot.get(bot_id);
                    let main_status = sessions
                        .and_then(|s| s.first())
                        .map_or(SessionStatus::Idle, |s| s.status);
                    let total_unread: u32 = sessions
                        .map(|list| {
                            list.iter()
                                .filter(|s| !s.archived)
                                .map(|s| s.unread_count)
                                .sum()
                        })
                        .unwrap_or(0);

                    let (glyph, glyph_color) = match main_status {
                        SessionStatus::Running => (spinner, t.accent_secondary),
                        SessionStatus::WaitingPermission => ("◆", t.warning),
                        SessionStatus::Error => ("✕", t.danger),
                        SessionStatus::Idle | SessionStatus::Done => (
                            "●",
                            pulse_color(
                                t.success,
                                t.surface,
                                state.motion.clock_ms,
                                state.motion.animations_enabled && is_selected_bot,
                            ),
                        ),
                    };

                    let engine_tag = engine_short_tag(bot.engine);
                    let rail = if is_cursor {
                        Span::styled("▎ ", Style::default().fg(t.text))
                    } else if is_selected_bot {
                        Span::styled("▎ ", Style::default().fg(t.border_focus))
                    } else {
                        Span::raw("  ")
                    };

                    let name_text = truncate(&bot.name, 13);
                    let right_text = if total_unread > 0 {
                        format!("{engine_tag} {total_unread} ")
                    } else {
                        format!("{engine_tag} ")
                    };
                    let left_used = 2 + 2 + UnicodeWidthStr::width(name_text.as_str());
                    let right_w = UnicodeWidthStr::width(right_text.as_str());
                    let pad = inner_w.saturating_sub(left_used + right_w).max(1);

                    let mut spans = vec![
                        rail,
                        Span::styled(format!("{glyph} "), Style::default().fg(glyph_color)),
                        Span::styled(
                            name_text,
                            Style::default()
                                .fg(if is_selected_bot || is_cursor {
                                    t.text
                                } else {
                                    t.text_muted
                                })
                                .add_modifier(if is_selected_bot || is_cursor {
                                    Modifier::BOLD
                                } else {
                                    Modifier::empty()
                                }),
                        ),
                        Span::raw(" ".repeat(pad)),
                        Span::styled(engine_tag, Style::default().fg(t.text_muted)),
                    ];
                    if total_unread > 0 {
                        spans.push(Span::raw(" "));
                        spans.push(Span::styled(
                            format!("{total_unread}"),
                            Style::default()
                                .fg(t.bg)
                                .bg(t.accent_secondary)
                                .add_modifier(Modifier::BOLD),
                        ));
                    }
                    let row_bg = if is_cursor {
                        t.surface_active
                    } else if is_selected_bot {
                        t.surface_elevated
                    } else {
                        t.surface
                    };
                    items.push(ListItem::new(Line::from(spans)).style(Style::default().bg(row_bg)));
                }
                SidebarEntry::SessionRow {
                    bot_id,
                    session_id,
                    in_kanban_group,
                } => {
                    let Some(sess) = state
                        .sessions_by_bot
                        .get(bot_id)
                        .and_then(|l| l.iter().find(|s| s.id == *session_id))
                    else {
                        continue;
                    };
                    let is_active_sess = state.selected_session_id == Some(sess.id);
                    let guide = if *in_kanban_group {
                        "    ▪ "
                    } else if sess.archived {
                        "    · "
                    } else {
                        match sess.kind {
                            SessionKind::Main => "   │ ",
                            SessionKind::Thread => "   └ ",
                        }
                    };
                    let status_suffix = match sess.status {
                        _ if sess.parked.is_some() => " ⏸".to_owned(),
                        SessionStatus::Running => format!(" {spinner}"),
                        SessionStatus::Done => " ✓".to_owned(),
                        SessionStatus::WaitingPermission => " ◆".to_owned(),
                        _ => String::new(),
                    };
                    let unread_str = if sess.unread_count > 0 {
                        format!(" {}", sess.unread_count)
                    } else {
                        String::new()
                    };
                    let task_count = state.sidebar_task_count(sess.id);
                    let tasks_str = if task_count > 0 {
                        format!(" ⏵{task_count}")
                    } else {
                        String::new()
                    };
                    let mut s_spans = vec![Span::styled(
                        guide,
                        Style::default().fg(if is_active_sess {
                            t.border_focus
                        } else if *in_kanban_group {
                            t.accent_secondary
                        } else {
                            t.border
                        }),
                    )];
                    let mut prefix_w = UnicodeWidthStr::width(guide);
                    if sess.pinned {
                        s_spans.push(Span::styled("★ ", Style::default().fg(t.warning)));
                        prefix_w += 2;
                    }
                    if sess.worktree_path.is_some() {
                        s_spans.push(Span::styled("⎇ ", Style::default().fg(t.accent_secondary)));
                        prefix_w += 2;
                    }
                    let suffix_w = UnicodeWidthStr::width(status_suffix.as_str())
                        + UnicodeWidthStr::width(tasks_str.as_str())
                        + UnicodeWidthStr::width(unread_str.as_str());
                    let title_cap = inner_w.saturating_sub(prefix_w + suffix_w + 1).max(8);
                    let display_title = if *in_kanban_group {
                        strip_kanban_prefix(&sess.title)
                    } else {
                        sess.title.as_str()
                    };
                    s_spans.push(Span::styled(
                        truncate(display_title, title_cap),
                        Style::default()
                            .fg(if is_active_sess || is_cursor {
                                t.text
                            } else {
                                t.text_muted
                            })
                            .add_modifier(if is_active_sess {
                                Modifier::BOLD
                            } else {
                                Modifier::empty()
                            }),
                    ));
                    if !status_suffix.is_empty() {
                        s_spans.push(Span::styled(
                            status_suffix,
                            Style::default().fg(t.accent_secondary),
                        ));
                    }
                    if !tasks_str.is_empty() {
                        s_spans.push(Span::styled(tasks_str, Style::default().fg(t.text_muted)));
                    }
                    if !unread_str.is_empty() {
                        s_spans.push(Span::styled(
                            unread_str,
                            Style::default()
                                .fg(t.accent_secondary)
                                .add_modifier(Modifier::BOLD),
                        ));
                    }
                    let row_bg = if is_cursor || is_active_sess {
                        t.surface_active
                    } else {
                        t.surface
                    };
                    items.push(
                        ListItem::new(Line::from(s_spans)).style(Style::default().bg(row_bg)),
                    );
                }
                SidebarEntry::KanbanGroup {
                    count,
                    unread,
                    running,
                    expanded,
                    ..
                } => {
                    let arrow = if *expanded { "▾" } else { "▸" };
                    let mut g_spans = vec![
                        Span::styled(
                            format!("   {arrow} "),
                            Style::default().fg(if is_cursor { t.accent } else { t.text_muted }),
                        ),
                        Span::styled(
                            format!("Kanban ({count})"),
                            Style::default()
                                .fg(if is_cursor || *running > 0 || *unread > 0 {
                                    t.text
                                } else {
                                    t.text_muted
                                })
                                .add_modifier(if is_cursor || *running > 0 {
                                    Modifier::BOLD
                                } else {
                                    Modifier::empty()
                                }),
                        ),
                    ];
                    if *running > 0 {
                        g_spans.push(Span::styled(
                            format!(" {spinner}"),
                            Style::default().fg(t.accent_secondary),
                        ));
                    }
                    if *unread > 0 {
                        g_spans.push(Span::styled(
                            format!(" {unread}"),
                            Style::default()
                                .fg(t.accent_secondary)
                                .add_modifier(Modifier::BOLD),
                        ));
                    }
                    let row_bg = if is_cursor {
                        t.surface_active
                    } else {
                        t.surface
                    };
                    items.push(
                        ListItem::new(Line::from(g_spans)).style(Style::default().bg(row_bg)),
                    );
                }
                SidebarEntry::ArchiveGroup {
                    count, expanded, ..
                } => {
                    let arrow = if *expanded { "▾" } else { "▸" };
                    let g_spans = vec![
                        Span::styled(
                            format!("   {arrow} "),
                            Style::default().fg(if is_cursor { t.accent } else { t.border_focus }),
                        ),
                        Span::styled(
                            format!("Archive ({count})"),
                            Style::default().fg(if is_cursor { t.text } else { t.text_muted }),
                        ),
                    ];
                    let row_bg = if is_cursor {
                        t.surface_active
                    } else {
                        t.surface
                    };
                    items.push(
                        ListItem::new(Line::from(g_spans)).style(Style::default().bg(row_bg)),
                    );
                }
            }
        }
    }

    frame.render_widget(
        List::new(items).style(Style::default().bg(t.surface)),
        list_area,
    );
}

fn draw_workspace_dock(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let t = &state.theme;
    if area.height < 8 {
        return;
    }

    draw_hairline_h(frame, Rect { height: 1, ..area }, t.border, t.surface);
    frame.render_widget(
        Paragraph::new(section_label_line("WORKSPACE", t)).style(Style::default().bg(t.surface)),
        Rect {
            y: area.y.saturating_add(1),
            height: 1,
            ..area
        },
    );

    let active_tab = state.active_top_nav_tab();
    let unread_inbox = state.unread_inbox_count();
    let kanban_open = state.effective_kanban_open_count();
    let evo_pending = state.evolution_summary.pending_candidates as usize;
    let badges = DockBadges {
        unread_inbox,
        kanban_open,
        evo_pending,
        needs_you: state.needs_you_count(),
        running: state.running_count(),
    };

    let col_w = area.width / 2;
    let right_w = area.width.saturating_sub(col_w);
    let mut hits: Vec<NavPillHit> = Vec::with_capacity(TopNavTab::ALL.len());

    for (idx, &(left_tab, maybe_right_tab)) in DOCK_ROWS.iter().enumerate() {
        let y = area.y.saturating_add(2).saturating_add(idx as u16);
        if y >= area.y.saturating_add(area.height) {
            break;
        }

        let left_rect = Rect {
            x: area.x,
            y,
            width: if maybe_right_tab.is_some() {
                col_w
            } else {
                area.width
            },
            height: 1,
        };
        render_dock_cell(
            frame,
            left_rect,
            left_tab,
            active_tab == Some(left_tab),
            dock_badge(left_tab, &badges),
            t,
        );
        hits.push(NavPillHit {
            rect: left_rect,
            tab: left_tab,
        });

        if let Some(right_tab) = maybe_right_tab {
            let right_rect = Rect {
                x: area.x.saturating_add(col_w),
                y,
                width: right_w,
                height: 1,
            };
            render_dock_cell(
                frame,
                right_rect,
                right_tab,
                active_tab == Some(right_tab),
                dock_badge(right_tab, &badges),
                t,
            );
            hits.push(NavPillHit {
                rect: right_rect,
                tab: right_tab,
            });
        }
    }

    *state.last_nav_pills.borrow_mut() = hits;
}

/// Live counts shown next to Workspace Dock entries.
struct DockBadges {
    unread_inbox: usize,
    kanban_open: usize,
    evo_pending: usize,
    needs_you: usize,
    running: usize,
}

fn dock_badge(tab: TopNavTab, b: &DockBadges) -> Option<usize> {
    let count = match tab {
        TopNavTab::Inbox => b.unread_inbox,
        TopNavTab::Kanban => b.kanban_open,
        TopNavTab::Evolution => b.evo_pending,
        TopNavTab::NeedsYou => b.needs_you,
        TopNavTab::Mission => b.running,
        _ => 0,
    };
    (count > 0).then_some(count)
}

fn render_dock_cell(
    frame: &mut Frame<'_>,
    rect: Rect,
    tab: TopNavTab,
    is_active: bool,
    badge: Option<usize>,
    t: &crate::theme::Theme,
) {
    let bg = if is_active {
        t.surface_active
    } else {
        t.surface
    };
    let rail = if is_active {
        Span::styled("▎ ", Style::default().fg(t.text).bg(bg))
    } else {
        Span::styled("  ", Style::default().bg(bg))
    };
    let label_style = if is_active {
        Style::default()
            .fg(t.text)
            .bg(bg)
            .add_modifier(Modifier::BOLD)
    } else if badge.is_some() {
        Style::default()
            .fg(t.accent_secondary)
            .bg(bg)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(t.text_muted).bg(bg)
    };

    let mut spans = vec![rail, Span::styled(tab.label(), label_style)];
    if let Some(count) = badge {
        spans.push(Span::styled(
            format!(" {count}"),
            Style::default()
                .fg(t.accent_secondary)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        ));
    }

    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::default().bg(bg)),
        rect,
    );
}
