//! `/tasks` floating dialog: running and recently finished subagents and engine background
//! tasks (background shell commands, `Monitor`, background agents) of the selected session.

use chrono::Utc;
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use unicode_width::UnicodeWidthStr;

use super::{
    SPINNER_FRAMES, centered_rect, format_compact_tokens, modal_block, modal_hint, truncate,
};
use crate::app::{
    AppState, TaskOutcome, format_task_duration, running_indicator_text, task_outcome,
    task_type_label,
};

/// Renders the `/tasks` Background Tasks dialog.
pub(super) fn draw_tasks_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    selected: usize,
) {
    let t = &state.theme;
    // Inner width of the bordered dialog (2 border columns).
    let width = usize::from(centered_rect(92, 1, area).width.saturating_sub(2));
    let overview = state
        .active_session_id()
        .map(|sid| state.task_overview(sid))
        .unwrap_or_default();
    let total_rows = overview.running.len() + overview.finished.len();
    let selected_idx = selected.min(total_rows.saturating_sub(1));
    let spinner = SPINNER_FRAMES[(state.tick as usize) % SPINNER_FRAMES.len()];
    let now_ms = u64::try_from(Utc::now().timestamp_millis()).unwrap_or(0);
    // Fixed columns: selection rail (3) + icon (2) + type (11) + subagent type (16).
    let desc_budget = |meta: &str| {
        width
            .saturating_sub(32 + UnicodeWidthStr::width(meta) + 2)
            .clamp(12, 60)
    };

    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut selected_line = 0usize;

    let (agents, background) = overview.running_counts();
    let mut running_header = vec![Span::styled(
        "  RUNNING",
        Style::default()
            .fg(t.text_muted)
            .add_modifier(Modifier::BOLD),
    )];
    if let Some(summary) = running_indicator_text(agents, background) {
        running_header.push(Span::styled(
            format!("  {summary}"),
            Style::default().fg(t.accent_secondary),
        ));
    }
    lines.push(Line::from(running_header));

    if overview.running.is_empty() && overview.unlisted_active == 0 {
        lines.push(Line::from(Span::styled(
            "    No subagents or background tasks running.",
            Style::default().fg(t.text_muted),
        )));
    } else if overview.running.is_empty() {
        lines.push(Line::from(Span::styled(
            format!(
                "    {spinner} {} background task(s) running (not listed by this engine version)",
                overview.unlisted_active
            ),
            Style::default().fg(t.text_muted),
        )));
    }

    for (row, task) in overview.running.iter().enumerate() {
        let is_sel = row == selected_idx;
        if is_sel {
            selected_line = lines.len();
        }
        let row_bg = if is_sel {
            t.surface_active
        } else {
            t.surface_elevated
        };
        let elapsed = task
            .started_at_ms
            .map(|start| format_task_duration(now_ms.saturating_sub(start)))
            .unwrap_or_default();
        let mut meta: Vec<String> = Vec::new();
        if !elapsed.is_empty() {
            meta.push(elapsed);
        }
        if let Some(tool) = &task.last_tool_name {
            meta.push(format!("last: {tool}"));
        }
        if let Some(tokens) = task.usage.total_tokens {
            meta.push(format!("{} tokens", format_compact_tokens(tokens)));
        }
        let meta_text = if meta.is_empty() {
            String::new()
        } else {
            format!("  {}", meta.join(" · "))
        };
        let desc_w = desc_budget(&meta_text);
        let mut spans = vec![
            Span::styled(
                if is_sel { " ▎ " } else { "   " },
                Style::default().fg(t.text).bg(row_bg),
            ),
            Span::styled(
                format!("{spinner} "),
                Style::default().fg(t.accent_secondary).bg(row_bg),
            ),
            Span::styled(
                format!("{:<11}", truncate(&task_type_label(&task.task_type), 11)),
                Style::default()
                    .fg(t.tool_accent)
                    .bg(row_bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(
                    "{:<16}",
                    truncate(task.subagent_type.as_deref().unwrap_or(""), 15)
                ),
                Style::default().fg(t.accent_secondary).bg(row_bg),
            ),
            Span::styled(
                truncate(&task.description, desc_w),
                Style::default()
                    .fg(t.text)
                    .bg(row_bg)
                    .add_modifier(if is_sel {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
            ),
        ];
        if !meta_text.is_empty() {
            spans.push(Span::styled(
                meta_text,
                Style::default().fg(t.text_muted).bg(row_bg),
            ));
        }
        lines.push(Line::from(spans).style(Style::default().bg(row_bg)));
        if let Some(activity) = task.activity.as_ref().filter(|a| *a != &task.description) {
            lines.push(Line::from(Span::styled(
                format!("        {}", truncate(activity, width.saturating_sub(10))),
                Style::default().fg(t.text_muted),
            )));
        }
    }

    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "  RECENTLY FINISHED",
        Style::default()
            .fg(t.text_muted)
            .add_modifier(Modifier::BOLD),
    )));
    if overview.finished.is_empty() {
        lines.push(Line::from(Span::styled(
            "    Nothing finished yet in this session.",
            Style::default().fg(t.text_muted),
        )));
    }
    for (i, task) in overview.finished.iter().enumerate() {
        let row = overview.running.len() + i;
        let is_sel = row == selected_idx;
        if is_sel {
            selected_line = lines.len();
        }
        let row_bg = if is_sel {
            t.surface_active
        } else {
            t.surface_elevated
        };
        let (icon, icon_color, meta_color) = match task_outcome(&task.status) {
            TaskOutcome::Completed => ("✓", t.success, t.text_muted),
            TaskOutcome::Stopped => ("⊘", t.warning, t.text_muted),
            TaskOutcome::Lost => ("△", t.warning, t.warning),
            TaskOutcome::Failed => ("✕", t.danger, t.danger),
        };
        let mut meta = vec![task.status.clone()];
        if let Some(ms) = task.usage.duration_ms {
            meta.push(format_task_duration(ms));
        }
        if let Some(tokens) = task.usage.total_tokens {
            meta.push(format!("{} tokens", format_compact_tokens(tokens)));
        }
        let type_label = if task.task_type.is_empty() {
            "task".to_owned()
        } else {
            task_type_label(&task.task_type)
        };
        let title = if task.description.is_empty() {
            task.task_id.as_str()
        } else {
            task.description.as_str()
        };
        let meta_text = format!("  {}", meta.join(" · "));
        let desc_w = desc_budget(&meta_text);
        lines.push(
            Line::from(vec![
                Span::styled(
                    if is_sel { " ▎ " } else { "   " },
                    Style::default().fg(t.text).bg(row_bg),
                ),
                Span::styled(
                    format!("{icon} "),
                    Style::default()
                        .fg(icon_color)
                        .bg(row_bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("{:<11}", truncate(&type_label, 11)),
                    Style::default()
                        .fg(t.tool_accent)
                        .bg(row_bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!(
                        "{:<16}",
                        truncate(task.subagent_type.as_deref().unwrap_or(""), 15)
                    ),
                    Style::default().fg(t.accent_secondary).bg(row_bg),
                ),
                Span::styled(
                    truncate(title, desc_w),
                    Style::default().fg(t.text).bg(row_bg),
                ),
                Span::styled(meta_text, Style::default().fg(meta_color).bg(row_bg)),
            ])
            .style(Style::default().bg(row_bg)),
        );
        let summary = task
            .summary
            .lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("");
        if !summary.is_empty() {
            lines.push(Line::from(Span::styled(
                format!("        {}", truncate(summary, width.saturating_sub(10))),
                Style::default().fg(t.text_muted),
            )));
        }
    }

    // Size the dialog to its content (+ 2 borders + hint row).
    let content_h = u16::try_from(lines.len()).unwrap_or(u16::MAX);
    let popup_h = content_h
        .saturating_add(4)
        .clamp(10, area.height.saturating_sub(2).max(10));
    let popup = centered_rect(92, popup_h, area);
    state.last_floating_modal_rect.set(popup);
    frame.render_widget(Clear, popup);
    let block = modal_block(" Background Tasks ", t);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(2), Constraint::Length(1)])
        .split(inner);

    let view_h = usize::from(layout[0].height);
    // Keep the selected row and its summary line in view.
    let scroll_top = (selected_line + 2).saturating_sub(view_h);
    let visible: Vec<Line<'static>> = lines.into_iter().skip(scroll_top).take(view_h).collect();
    frame.render_widget(Paragraph::new(visible), layout[0]);
    frame.render_widget(
        Paragraph::new(modal_hint(
            "↑/↓ select   Enter expand subagent card   Esc close",
            t,
        )),
        layout[1],
    );
}
