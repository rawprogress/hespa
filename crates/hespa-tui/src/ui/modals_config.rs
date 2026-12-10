//! Config problems view (`/config-issues`): unknown keys, a too-new `config_version`
//! and unreadable stored settings, as the daemon reports them.

use hespa_proto::ConfigIssueKind;
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::widgets::fill_surface;
use super::{modal_hint, truncate};
use crate::app::AppState;
use crate::app::config_issues::count_label;

pub(super) fn draw_config_issues(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    selected: usize,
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
    let issues = &state.config_issues;
    let width = usize::from(inner.width);

    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                "  CONFIG PROBLEMS",
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                if issues.is_empty() {
                    "  ·  none".to_owned()
                } else {
                    format!("  ·  {}", count_label(issues.len()))
                },
                Style::default().fg(t.text_muted),
            ),
        ]))
        .style(Style::default().bg(t.bg)),
        layout[0],
    );

    let selected_idx = selected.min(issues.len().saturating_sub(1));
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut selected_line = 0usize;
    if issues.is_empty() {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "  No configuration problems: config.toml, .hespa.toml files and stored settings read cleanly.",
            Style::default().fg(t.text_muted),
        )));
    }
    for (idx, issue) in issues.iter().enumerate() {
        let is_sel = idx == selected_idx;
        if is_sel {
            selected_line = lines.len();
        }
        let bg = if is_sel { t.surface_active } else { t.bg };
        let color = match issue.kind {
            ConfigIssueKind::Invalid | ConfigIssueKind::Unreadable => t.danger,
            ConfigIssueKind::UnknownKey | ConfigIssueKind::NewerVersion => t.warning,
        };
        let marker = if is_sel { " ▎ " } else { "   " };
        lines.push(
            Line::from(vec![
                Span::styled(marker, Style::default().fg(t.text).bg(bg)),
                Span::styled("! ", Style::default().fg(color).bg(bg)),
                Span::styled(
                    format!("{:<14}", issue.kind.label()),
                    Style::default()
                        .fg(color)
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    truncate(&issue.location(), width.saturating_sub(22).max(12)),
                    Style::default().fg(t.text).bg(bg),
                ),
            ])
            .style(Style::default().bg(bg)),
        );
        let mut detail = issue.message.clone();
        if let Some(s) = &issue.suggestion {
            detail.push_str(&format!(" — did you mean `{s}`?"));
        }
        lines.push(
            Line::from(vec![
                Span::styled("     ", Style::default().bg(bg)),
                Span::styled(
                    truncate(&detail, width.saturating_sub(6).max(12)),
                    Style::default().fg(t.text_muted).bg(bg),
                ),
            ])
            .style(Style::default().bg(bg)),
        );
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
    frame.render_widget(
        Paragraph::new(modal_hint(
            "R re-check   ↑↓ select   Esc close   ·   `hespa config validate` fails on these",
            t,
        )),
        layout[2],
    );
}
