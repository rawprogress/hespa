//! Cockpit workspace views: the cross-bot **Needs-You** queue and **Mission Control**
//! (everything running right now). Both are full-canvas views next to the sidebar.

use chrono::{DateTime, Utc};
use hespa_proto::{
    GoalStatus, KanbanCiState, LoopStatus, MissionSnapshot, NeedsYouItem, NeedsYouUrgency,
    SessionStatus, compact_age, compact_duration,
};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use super::widgets::fill_surface;
use super::{SPINNER_FRAMES, modal_hint, truncate};
use crate::app::{AppState, MissionRow, Modal, NeedsYouInput, needs_you_action_key};
use crate::theme::Theme;

fn canvas_inner(frame: &mut Frame<'_>, area: Rect, t: &Theme) -> Rect {
    fill_surface(frame, area, t.bg);
    Rect {
        x: area.x.saturating_add(1),
        y: area.y.saturating_add(1),
        width: area.width.saturating_sub(2),
        height: area.height.saturating_sub(1),
    }
}

/// `left` spans padded so `right` ends at the row's right edge.
fn spread_line(
    mut spans: Vec<Span<'static>>,
    right: Option<Span<'static>>,
    width: usize,
    bg: Color,
) -> Line<'static> {
    if let Some(right) = right {
        let used: usize = spans
            .iter()
            .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
            .sum();
        let right_w = UnicodeWidthStr::width(right.content.as_ref());
        let pad = width.saturating_sub(used + right_w + 1);
        spans.push(Span::styled(" ".repeat(pad), Style::default().bg(bg)));
        spans.push(right);
    }
    Line::from(spans).style(Style::default().bg(bg))
}

fn section_header(label: String, color: Color, t: &Theme) -> Line<'static> {
    Line::from(Span::styled(
        format!("  {label}"),
        Style::default()
            .fg(color)
            .bg(t.bg)
            .add_modifier(Modifier::BOLD),
    ))
}

/// Renders whichever cockpit view is open.
pub(super) fn draw_cockpit_view(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    match &state.modal {
        Modal::NeedsYou { selected, input } => {
            draw_needs_you(frame, area, state, *selected, input.as_ref());
        }
        Modal::Mission { selected, .. } => draw_mission(frame, area, state, *selected),
        _ => {}
    }
}

const fn urgency_section(urgency: NeedsYouUrgency) -> &'static str {
    match urgency {
        NeedsYouUrgency::High => "BLOCKING AN AGENT",
        NeedsYouUrgency::Normal => "NEEDS A DECISION",
        NeedsYouUrgency::Low => "WHEN YOU HAVE TIME",
    }
}

fn urgency_color(urgency: NeedsYouUrgency, t: &Theme) -> Color {
    match urgency {
        NeedsYouUrgency::High => t.warning,
        NeedsYouUrgency::Normal => t.accent_secondary,
        NeedsYouUrgency::Low => t.text_muted,
    }
}

/// Footer hint for the selected item: its actions with their keys.
fn needs_you_hint(item: Option<&NeedsYouItem>) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(item) = item {
        for action in &item.actions {
            let key = needs_you_action_key(*action);
            parts.push(format!("{key} {}", action.label().to_ascii_lowercase()));
        }
        if item.kind == hespa_proto::NeedsYouKind::PlanReview {
            parts.push("a approve + auto-accept".to_owned());
        }
        if item.session_id.is_some() && item.host.is_none() {
            parts.push("o open".to_owned());
        }
    }
    parts.push("R refresh".to_owned());
    parts.push("Esc close".to_owned());
    parts.join("   ")
}

/// Item title without a leading `Kind:` prefix the kind column already shows.
fn display_title(item: &NeedsYouItem) -> &str {
    let label = item.kind.label();
    item.title
        .get(..label.len())
        .filter(|head| head.eq_ignore_ascii_case(label))
        .and_then(|_| item.title[label.len()..].strip_prefix(':'))
        .map_or(item.title.as_str(), str::trim_start)
}

fn draw_needs_you(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    selected: usize,
    input: Option<&NeedsYouInput>,
) {
    let t = &state.theme;
    let inner = canvas_inner(frame, area, t);
    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Min(3),
            Constraint::Length(1),
        ])
        .split(inner);

    let snapshot = &state.needs_you;
    let items = &snapshot.items;
    let width = usize::from(inner.width);
    let now = Utc::now();

    // Summary + per-host reachability.
    let urgent = snapshot.urgent_count();
    let mut summary = vec![Span::styled(
        "  NEEDS YOU",
        Style::default().fg(t.text).add_modifier(Modifier::BOLD),
    )];
    summary.push(Span::styled(
        if items.is_empty() {
            "  ·  nothing waiting".to_owned()
        } else {
            format!("  ·  {} waiting", items.len())
        },
        Style::default().fg(t.text_muted),
    ));
    if urgent > 0 {
        summary.push(Span::styled(
            format!("  ·  {urgent} blocking an agent"),
            Style::default().fg(t.warning).add_modifier(Modifier::BOLD),
        ));
    }
    if snapshot.truncated > 0 {
        summary.push(Span::styled(
            format!("  ·  +{} more", snapshot.truncated),
            Style::default().fg(t.text_muted),
        ));
    }
    let mut hosts: Vec<Span<'static>> = Vec::new();
    for host in &snapshot.hosts {
        let (mark, color) = if host.connected {
            ("●", t.success)
        } else {
            ("○", t.danger)
        };
        hosts.push(Span::styled(format!("{mark} "), Style::default().fg(color)));
        let label = if host.connected {
            format!("{} {}  ", host.name, host.count)
        } else {
            format!("{} offline  ", host.name)
        };
        hosts.push(Span::styled(label, Style::default().fg(t.text_muted)));
    }
    let hosts_line = if hosts.is_empty() {
        Line::from("")
    } else {
        let mut spans = vec![Span::styled("  hosts  ", Style::default().fg(t.text_muted))];
        spans.extend(hosts);
        Line::from(spans)
    };
    frame.render_widget(
        Paragraph::new(vec![spread_line(summary, None, width, t.bg), hosts_line])
            .style(Style::default().bg(t.bg)),
        layout[0],
    );

    // Item list, grouped by urgency (items arrive sorted).
    let selected_idx = selected.min(items.len().saturating_sub(1));
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut selected_line = 0usize;
    if items.is_empty() {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            if state.needs_you_loaded {
                "  All clear. Nothing needs you right now."
            } else {
                "  Loading…"
            },
            Style::default().fg(t.text_muted),
        )));
    }
    let mut last_urgency: Option<NeedsYouUrgency> = None;
    for (idx, item) in items.iter().enumerate() {
        if last_urgency != Some(item.urgency) {
            if last_urgency.is_some() {
                lines.push(Line::from(""));
            }
            last_urgency = Some(item.urgency);
            lines.push(section_header(
                urgency_section(item.urgency).to_owned(),
                urgency_color(item.urgency, t),
                t,
            ));
        }
        let is_sel = idx == selected_idx;
        if is_sel {
            selected_line = lines.len();
        }
        let bg = if is_sel { t.surface_active } else { t.bg };
        let cursor = if is_sel { " ▎ " } else { "   " };
        let kind = format!("{:<13}", item.kind.label());
        let title_w = width.saturating_sub(3 + 13 + 10).max(12);
        lines.push(spread_line(
            vec![
                Span::styled(cursor, Style::default().fg(t.text).bg(bg)),
                Span::styled(
                    kind,
                    Style::default()
                        .fg(urgency_color(item.urgency, t))
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    truncate(display_title(item), title_w),
                    Style::default().fg(t.text).bg(bg).add_modifier(if is_sel {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
                ),
            ],
            Some(Span::styled(
                compact_age(now, item.created_at),
                Style::default().fg(t.text_muted).bg(bg),
            )),
            width,
            bg,
        ));
        let mut origin = item.origin_label();
        if let Some(title) = item.session_title.as_deref().filter(|s| !s.is_empty()) {
            origin.push_str(" · ");
            origin.push_str(title);
        }
        let mut sub = vec![
            Span::styled(
                if is_sel { " ▎ " } else { "   " },
                Style::default().fg(t.border_focus).bg(bg),
            ),
            Span::styled(format!("{:<13}", ""), Style::default().bg(bg)),
            Span::styled(
                truncate(&origin, 40),
                Style::default().fg(t.accent_secondary).bg(bg),
            ),
        ];
        let detail = item.detail.lines().next().unwrap_or_default().trim();
        if !detail.is_empty() {
            let used = 3 + 13 + UnicodeWidthStr::width(truncate(&origin, 40).as_str()) + 3;
            sub.push(Span::styled(
                format!("  {}", truncate(detail, width.saturating_sub(used).max(8))),
                Style::default().fg(t.text_muted).bg(bg),
            ));
        }
        lines.push(spread_line(sub, None, width, bg));
    }

    let view_h = usize::from(layout[1].height);
    let scroll_top = if view_h > 0 && selected_line + 2 >= view_h {
        (selected_line + 3).saturating_sub(view_h)
    } else {
        0
    };
    let visible: Vec<Line<'static>> = lines.into_iter().skip(scroll_top).take(view_h).collect();
    frame.render_widget(
        Paragraph::new(visible).style(Style::default().bg(t.bg)),
        layout[1],
    );

    let footer = match input {
        Some(draft) => Line::from(vec![
            Span::styled(
                format!("  {} › ", draft.label()),
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("{}▏", draft.text),
                Style::default().fg(t.text).bg(t.surface_active),
            ),
            Span::styled(
                "   Enter send · Esc cancel",
                Style::default().fg(t.text_muted),
            ),
        ]),
        None => modal_hint(&needs_you_hint(items.get(selected_idx)), t),
    };
    frame.render_widget(Paragraph::new(footer), layout[2]);
}

fn context_label(ctx: Option<&hespa_proto::ContextUsage>) -> Option<String> {
    ctx.and_then(hespa_proto::ContextUsage::percent)
        .map(|p| format!("ctx {p}%"))
}

fn runtime(now: DateTime<Utc>, since: Option<DateTime<Utc>>) -> String {
    since.map_or_else(|| "–".to_owned(), |s| compact_age(now, s))
}

/// One Mission Control row: `(glyph, title, meta, right)`.
fn mission_row_text(
    row: MissionRow,
    snapshot: &MissionSnapshot,
    now: DateTime<Utc>,
    spinner: &'static str,
) -> Option<(&'static str, String, String, String)> {
    Some(match row {
        MissionRow::Turn(i) => {
            let turn = snapshot.turns.get(i)?;
            let glyph = if turn.status == SessionStatus::WaitingPermission {
                "◆"
            } else {
                spinner
            };
            let mut meta = vec![
                crate::app::engine_short_tag(turn.engine).to_owned(),
                turn.origin.clone(),
            ];
            if let Some(tool) = &turn.last_tool {
                meta.push(format!("{tool} ×{}", turn.tool_calls));
            }
            if let Some(ctx) = context_label(turn.context.as_ref()) {
                meta.push(ctx);
            }
            if turn.queued > 0 {
                meta.push(format!("{} queued", turn.queued));
            }
            if turn.status == SessionStatus::WaitingPermission {
                meta.push("waiting for you".to_owned());
            }
            (
                glyph,
                format!("{} · {}", turn.bot_name, turn.session_title),
                meta.join(" · "),
                runtime(now, turn.started_at),
            )
        }
        MissionRow::Waiting(i) => {
            let w = snapshot.waiting.get(i)?;
            (
                "⏸",
                w.title.clone(),
                format!("{} · {} · {}", w.bot_name, w.origin, w.park.reason),
                w.waiting_label(),
            )
        }
        MissionRow::Goal(i) => {
            let g = snapshot.goals.get(i)?;
            let paused = g.goal.status == GoalStatus::Paused;
            (
                if paused { "◇" } else { "◎" },
                g.goal.objective.clone(),
                format!(
                    "{} · {}/{} turns{}",
                    g.bot_name,
                    g.goal.turns_used,
                    g.goal.max_turns,
                    if paused { " · paused" } else { "" }
                ),
                compact_age(now, g.goal.created_at),
            )
        }
        MissionRow::Loop(i) => {
            let l = snapshot.loops.get(i)?;
            let lp = &l.session_loop;
            let paused = lp.status == LoopStatus::Paused;
            let every = lp.interval_secs.map_or_else(
                || "adaptive".to_owned(),
                |s| {
                    format!(
                        "every {}",
                        compact_duration(i64::try_from(s).unwrap_or(i64::MAX))
                    )
                },
            );
            let next = if paused {
                "paused".to_owned()
            } else {
                format!(
                    "next in {}",
                    compact_duration((lp.next_run_at - now).num_seconds())
                )
            };
            (
                "↻",
                lp.prompt.clone(),
                format!(
                    "{} · {every} · {}/{} · {next}",
                    l.bot_name, lp.ticks_fired, lp.max_ticks
                ),
                compact_age(now, lp.created_at),
            )
        }
        MissionRow::Job(i) => {
            let j = snapshot.jobs.get(i)?;
            (
                "▶",
                j.job_name.clone(),
                j.bot_name.clone(),
                compact_age(now, j.started_at),
            )
        }
        MissionRow::Kanban(i) => {
            let k = snapshot.kanban.get(i)?;
            (
                "▣",
                k.title.clone(),
                format!("{} · {}", k.board, k.bot_name),
                compact_age(now, k.updated_at),
            )
        }
        MissionRow::Shipping(i) => {
            let s = snapshot.shipping.get(i)?;
            let mut meta = Vec::with_capacity(4);
            if !s.bot_name.is_empty() {
                meta.push(s.bot_name.clone());
            }
            meta.push(s.pr_url.clone().unwrap_or_else(|| s.pr_label()));
            meta.push(format!("CI round {}", s.ci_round()));
            meta.push(s.checks_label());
            (
                "⇡",
                s.title.clone(),
                meta.join(" · "),
                s.ship
                    .checked_at
                    .map_or_else(|| "unchecked".to_owned(), |at| compact_age(now, at)),
            )
        }
        MissionRow::Background(i) => {
            let b = snapshot.background.get(i)?;
            let desc = if b.task.description.trim().is_empty() {
                b.task.task_id.clone()
            } else {
                b.task.description.clone()
            };
            let started = b
                .task
                .start_time_ms
                .and_then(|ms| i64::try_from(ms).ok())
                .and_then(DateTime::<Utc>::from_timestamp_millis);
            (
                "⧗",
                desc,
                format!(
                    "{} · {} · {}",
                    crate::app::task_type_label(&b.task.task_type),
                    b.bot_name,
                    b.session_title
                ),
                runtime(now, started),
            )
        }
    })
}

const fn mission_section(row: MissionRow) -> &'static str {
    match row {
        MissionRow::Turn(_) => "ACTIVE TURNS",
        MissionRow::Waiting(_) => "WAITING FOR RATE LIMIT RESET",
        MissionRow::Goal(_) => "GOALS",
        MissionRow::Loop(_) => "LOOPS",
        MissionRow::Job(_) => "JOBS RUNNING",
        MissionRow::Kanban(_) => "KANBAN IN PROGRESS",
        MissionRow::Shipping(_) => "AWAITING CI",
        MissionRow::Background(_) => "BACKGROUND TASKS",
    }
}

fn mission_section_len(row: MissionRow, s: &MissionSnapshot) -> usize {
    match row {
        MissionRow::Turn(_) => s.turns.len(),
        MissionRow::Waiting(_) => s.waiting.len(),
        MissionRow::Goal(_) => s.goals.len(),
        MissionRow::Loop(_) => s.loops.len(),
        MissionRow::Job(_) => s.jobs.len(),
        MissionRow::Kanban(_) => s.kanban.len(),
        MissionRow::Shipping(_) => s.shipping.len(),
        MissionRow::Background(_) => s.background.len(),
    }
}

fn mission_hint(row: Option<MissionRow>) -> &'static str {
    match row {
        Some(MissionRow::Goal(_) | MissionRow::Loop(_)) => {
            "p pause/resume   x stop   Enter open   R refresh   Esc close"
        }
        Some(MissionRow::Waiting(_)) => {
            "y resume now   x cancel wait   Enter open   R refresh   Esc close"
        }
        Some(MissionRow::Shipping(_)) => {
            "Enter open card (PR · CI · merge)   R refresh   Esc close"
        }
        Some(_) => "x interrupt   Enter open session   R refresh   Esc close",
        None => "R refresh   Esc close",
    }
}

fn draw_mission(frame: &mut Frame<'_>, area: Rect, state: &AppState, selected: usize) {
    let t = &state.theme;
    let inner = canvas_inner(frame, area, t);
    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Min(3),
            Constraint::Length(1),
        ])
        .split(inner);
    let snapshot = &state.mission;
    let width = usize::from(inner.width);
    let now = Utc::now();
    let rows = state.mission_rows();

    let total = snapshot.total();
    frame.render_widget(
        Paragraph::new(spread_line(
            vec![
                Span::styled(
                    "  MISSION CONTROL",
                    Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    if total == 0 {
                        "  ·  nothing running".to_owned()
                    } else {
                        format!("  ·  {total} running")
                    },
                    Style::default().fg(t.text_muted),
                ),
            ],
            state.mission_loaded.then(|| {
                Span::styled(
                    format!("updated {} ago", compact_age(now, snapshot.generated_at)),
                    Style::default().fg(t.text_muted),
                )
            }),
            width,
            t.bg,
        ))
        .style(Style::default().bg(t.bg)),
        layout[0],
    );

    let spinner = SPINNER_FRAMES[(state.tick as usize) % SPINNER_FRAMES.len()];
    let selected_idx = selected.min(rows.len().saturating_sub(1));
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut selected_line = 0usize;
    if rows.is_empty() {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            if state.mission_loaded {
                "  Nothing is running. Every agent is idle."
            } else {
                "  Loading…"
            },
            Style::default().fg(t.text_muted),
        )));
    }
    let mut last_section: Option<&'static str> = None;
    for (idx, row) in rows.iter().enumerate() {
        let section = mission_section(*row);
        if last_section != Some(section) {
            if last_section.is_some() {
                lines.push(Line::from(""));
            }
            last_section = Some(section);
            lines.push(section_header(
                format!("{section} ({})", mission_section_len(*row, snapshot)),
                t.accent_secondary,
                t,
            ));
        }
        let Some((glyph, title, meta, right)) = mission_row_text(*row, snapshot, now, spinner)
        else {
            continue;
        };
        let is_sel = idx == selected_idx;
        if is_sel {
            selected_line = lines.len();
        }
        let bg = if is_sel { t.surface_active } else { t.bg };
        let glyph_color = match row {
            MissionRow::Turn(i)
                if snapshot
                    .turns
                    .get(*i)
                    .is_some_and(|t| t.status == SessionStatus::WaitingPermission) =>
            {
                t.warning
            }
            MissionRow::Turn(_) | MissionRow::Background(_) => t.accent,
            MissionRow::Waiting(_) => t.warning,
            MissionRow::Shipping(i) => match snapshot.shipping.get(*i).map(|s| s.ship.ci) {
                Some(KanbanCiState::Failing) => t.danger,
                Some(KanbanCiState::Passing) => t.success,
                _ => t.accent_secondary,
            },
            _ => t.accent_secondary,
        };
        let title_w = width.saturating_sub(3 + 2 + 10).max(12) / 2;
        let meta_w = width
            .saturating_sub(3 + 2 + UnicodeWidthStr::width(truncate(&title, title_w).as_str()) + 12)
            .max(8);
        lines.push(spread_line(
            vec![
                Span::styled(
                    if is_sel { " ▎ " } else { "   " },
                    Style::default().fg(t.text).bg(bg),
                ),
                Span::styled(format!("{glyph} "), Style::default().fg(glyph_color).bg(bg)),
                Span::styled(
                    truncate(&title, title_w),
                    Style::default().fg(t.text).bg(bg).add_modifier(if is_sel {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
                ),
                Span::styled(
                    format!("  {}", truncate(&meta, meta_w)),
                    Style::default().fg(t.text_muted).bg(bg),
                ),
            ],
            Some(Span::styled(
                right,
                Style::default().fg(t.text_muted).bg(bg),
            )),
            width,
            bg,
        ));
    }

    let view_h = usize::from(layout[1].height);
    let scroll_top = if view_h > 0 && selected_line + 1 >= view_h {
        (selected_line + 2).saturating_sub(view_h)
    } else {
        0
    };
    let visible: Vec<Line<'static>> = lines.into_iter().skip(scroll_top).take(view_h).collect();
    frame.render_widget(
        Paragraph::new(visible).style(Style::default().bg(t.bg)),
        layout[1],
    );
    frame.render_widget(
        Paragraph::new(modal_hint(mission_hint(rows.get(selected_idx).copied()), t)),
        layout[2],
    );
}
