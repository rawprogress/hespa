//! Maintenance view (`/maintenance`): retention settings, the last run and database size.

use hespa_proto::{MaintenanceReport, format_bytes};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::modal_hint;
use super::widgets::fill_surface;
use crate::app::AppState;
use crate::app::maintenance::{days_label, run_label, stamp};
use crate::theme::Theme;

pub(super) fn draw_maintenance(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    confirm_vacuum: bool,
) {
    let t = &state.theme;
    fill_surface(frame, area, t.bg);
    let inner = Rect {
        x: area.x.saturating_add(1),
        y: area.y.saturating_add(1),
        width: area.width.saturating_sub(2),
        height: area.height.saturating_sub(1),
    };
    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Min(3),
            Constraint::Length(1),
        ])
        .split(inner);

    let running = state.maintenance_busy || state.maintenance.as_ref().is_some_and(|s| s.running);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                "  MAINTENANCE & RETENTION",
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                if running { "  ·  running…" } else { "" },
                Style::default().fg(t.warning),
            ),
        ]))
        .style(Style::default().bg(t.bg)),
        layout[0],
    );

    let mut lines: Vec<Line<'static>> = Vec::new();
    match &state.maintenance {
        None => lines.push(muted(t, "  Loading maintenance status…")),
        Some(status) => {
            let cfg = &status.config;
            lines.push(section(t, "Database"));
            let mut db = format!("hespa.db {}", format_bytes(status.db_size_bytes));
            if status.db_free_bytes > 0 {
                db.push_str(&format!(" · {} free", format_bytes(status.db_free_bytes)));
            }
            db.push_str(if status.incremental_vacuum {
                " · incremental vacuum"
            } else {
                " · freed pages are reused (V converts once)"
            });
            lines.push(row(t, "Size", db));
            lines.push(row(
                t,
                "Schedule",
                match (cfg.enabled, status.next_run_at) {
                    (false, _) => "off ([retention] enabled = false)".to_owned(),
                    (true, Some(next)) => format!("daily · next {}", stamp(next)),
                    (true, None) => "daily".to_owned(),
                },
            ));
            lines.push(Line::from(""));
            lines.push(section(t, "Last run"));
            match &status.last_run {
                Some(report) => push_report(&mut lines, t, report),
                None => lines.push(muted(t, "     none yet")),
            }
            if let Some(report) = status.report.as_ref().filter(|r| r.dry_run) {
                lines.push(Line::from(""));
                lines.push(section(t, "Dry run"));
                push_report(&mut lines, t, report);
            }
            lines.push(Line::from(""));
            lines.push(section(
                t,
                "Retention ([retention] in config.toml, 0 = keep)",
            ));
            lines.push(row(
                t,
                "Archived threads",
                if cfg.archived_history_days == 0 {
                    "history kept (opt-in: archived_history_days)".to_owned()
                } else {
                    format!(
                        "history after {} idle (pinned and open threads are never pruned)",
                        days_label(cfg.archived_history_days)
                    )
                },
            ));
            lines.push(row(t, "Read Inbox items", days_label(cfg.read_inbox_days)));
            lines.push(row(
                t,
                "Dispatch queue",
                days_label(cfg.finished_queue_days),
            ));
            lines.push(row(t, "Audit trail", days_label(cfg.audit_days)));
            lines.push(row(t, "Channel media", days_label(cfg.media_days)));
        }
    }
    let view_h = usize::from(layout[1].height);
    let visible: Vec<Line<'static>> = lines.into_iter().take(view_h).collect();
    frame.render_widget(
        Paragraph::new(visible).style(Style::default().bg(t.bg)),
        layout[1],
    );
    let hint = if confirm_vacuum {
        "V again: rewrite the whole database (blocks it briefly)   Esc cancel"
    } else {
        "R run now   D dry run   V full vacuum   F5 refresh   Esc close"
    };
    frame.render_widget(Paragraph::new(modal_hint(hint, t)), layout[2]);
}

fn push_report(lines: &mut Vec<Line<'static>>, t: &Theme, report: &MaintenanceReport) {
    lines.push(row(t, "When", run_label(report)));
    lines.push(row(t, "Result", report.summary()));
    if report.sessions_pruned > 0 {
        lines.push(row(
            t,
            "Threads",
            format!("{} archived thread(s) pruned", report.sessions_pruned),
        ));
    }
    for err in &report.errors {
        lines.push(Line::from(vec![
            Span::styled("     ! ", Style::default().fg(t.danger)),
            Span::styled(err.clone(), Style::default().fg(t.text_muted)),
        ]));
    }
}

fn section(t: &Theme, title: &str) -> Line<'static> {
    Line::from(Span::styled(
        format!("  {title}"),
        Style::default().fg(t.text).add_modifier(Modifier::BOLD),
    ))
}

fn row(t: &Theme, label: &str, value: String) -> Line<'static> {
    Line::from(vec![
        Span::styled(
            format!("     {label:<18}"),
            Style::default().fg(t.text_muted),
        ),
        Span::styled(value, Style::default().fg(t.text)),
    ])
}

fn muted(t: &Theme, text: &str) -> Line<'static> {
    Line::from(Span::styled(
        text.to_owned(),
        Style::default().fg(t.text_muted),
    ))
}
