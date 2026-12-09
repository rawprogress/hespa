//! Self-update UI: header badge, one-line version-mismatch notice, the floating
//! Updates dialog, and the one-time "What's new" notice.

use hespa_proto::UpdatePhase;
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use unicode_width::UnicodeWidthStr;

use super::{SPINNER_FRAMES, centered_rect, modal_block, modal_hint, truncate};
use crate::app::{
    AppState, TUI_VERSION, UpdateBadge, display_version, install_method_label, manual_update_hint,
    update_phase_label,
};
use crate::markdown::{render_markdown_with_width, wrap_lines};
use crate::theme::Theme;

/// Header badge spans (`↑ v0.5.0`, `⠋ updating…`, `! update failed`), or `None` when quiet.
pub(super) fn update_badge_span(state: &AppState) -> Option<Span<'static>> {
    let t = &state.theme;
    match state.update_badge()? {
        UpdateBadge::Available(version) => Some(Span::styled(
            format!(" ↑ {version} "),
            Style::default()
                .fg(t.accent)
                .bg(t.surface_elevated)
                .add_modifier(Modifier::BOLD),
        )),
        UpdateBadge::Updating => {
            let spin = SPINNER_FRAMES[(state.tick as usize) % SPINNER_FRAMES.len()];
            Some(Span::styled(
                format!(" {spin} updating… "),
                Style::default()
                    .fg(t.accent_secondary)
                    .bg(t.surface_elevated),
            ))
        }
        UpdateBadge::Error => Some(Span::styled(
            " ! update failed ",
            Style::default().fg(t.warning).bg(t.surface_elevated),
        )),
    }
}

/// Renders the one-line, dismissable TUI ↔ daemon version-mismatch notice.
pub(super) fn draw_version_notice(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    state.last_version_notice_rect.set(Rect::default());
    state.last_version_notice_dismiss_rect.set(Rect::default());
    let Some(notice) = state.visible_version_notice() else {
        return;
    };
    if area.width == 0 || area.height == 0 {
        return;
    }
    let t = &state.theme;
    let dismiss = " × ";
    let dismiss_w = UnicodeWidthStr::width(dismiss) as u16;
    let text_w = area.width.saturating_sub(dismiss_w + 5) as usize;
    let message = truncate(&notice.message(), text_w);
    let used = 4 + UnicodeWidthStr::width(message.as_str()) as u16;
    let pad = area.width.saturating_sub(used + dismiss_w + 1);
    let line = Line::from(vec![
        Span::styled("  ", Style::default().bg(t.surface)),
        Span::styled("↻ ", Style::default().fg(t.warning).bg(t.surface)),
        Span::styled(message, Style::default().fg(t.text).bg(t.surface)),
        Span::styled(" ".repeat(usize::from(pad)), Style::default().bg(t.surface)),
        Span::styled(
            dismiss,
            Style::default()
                .fg(t.text_muted)
                .bg(t.surface_elevated)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" ", Style::default().bg(t.surface)),
    ]);
    frame.render_widget(
        Paragraph::new(line).style(Style::default().bg(t.surface)),
        area,
    );
    let dismiss_x = area
        .x
        .saturating_add(area.width.saturating_sub(dismiss_w + 1));
    state.last_version_notice_dismiss_rect.set(Rect {
        x: dismiss_x,
        y: area.y,
        width: dismiss_w,
        height: 1,
    });
    state.last_version_notice_rect.set(Rect {
        x: area.x,
        y: area.y,
        width: dismiss_x.saturating_sub(area.x),
        height: 1,
    });
}

fn info_row(label: &str, value: Span<'static>, t: &Theme) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("  {label:<12}"), Style::default().fg(t.text_muted)),
        value,
    ])
}

fn phase_color(phase: UpdatePhase, t: &Theme) -> ratatui::style::Color {
    match phase {
        UpdatePhase::UpToDate => t.success,
        UpdatePhase::Available | UpdatePhase::Ready => t.accent,
        UpdatePhase::Downloading
        | UpdatePhase::WaitingForIdle
        | UpdatePhase::Applying
        | UpdatePhase::Checking => t.accent_secondary,
        UpdatePhase::Error => t.warning,
        UpdatePhase::Disabled | UpdatePhase::Idle => t.text_muted,
    }
}

fn divider(width: u16, t: &Theme) -> Line<'static> {
    Line::from(Span::styled(
        " ".to_owned() + &"─".repeat(width.saturating_sub(2) as usize),
        Style::default().fg(t.border),
    ))
}

fn notes_lines(notes: &str, width: usize, t: &Theme) -> Vec<Line<'static>> {
    let md_w = width.saturating_sub(1).max(10);
    let rendered = render_markdown_with_width(notes, t, Some(md_w));
    wrap_lines(rendered, md_w)
}

/// Renders the scrollable notes pane and records the max scroll offset.
fn render_notes(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    lines: Vec<Line<'static>>,
    scroll: u16,
) {
    let max_scroll = lines
        .len()
        .saturating_sub(area.height as usize)
        .min(u16::MAX as usize) as u16;
    state.last_update_notes_max_scroll.set(max_scroll);
    let clamped = scroll.min(max_scroll);
    let visible: Vec<Line<'static>> = lines
        .into_iter()
        .skip(clamped as usize)
        .take(area.height as usize)
        .collect();
    frame.render_widget(Paragraph::new(visible), area);
}

/// Floating Updates dialog: versions, phase, actions, manual command, and release notes.
pub(super) fn draw_updates_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    selected: usize,
    scroll: u16,
) {
    let t = &state.theme;
    let popup_h = area.height.saturating_sub(2).clamp(14, 30);
    let popup = centered_rect(78, popup_h, area);
    state.last_floating_modal_rect.set(popup);
    frame.render_widget(Clear, popup);
    let block = modal_block(" Updates ", t);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let mut top: Vec<Line<'static>> = vec![Line::from("")];
    let actions = state.update_actions();
    let selected_idx = selected.min(actions.len().saturating_sub(1));
    let notes = state
        .update_status
        .as_ref()
        .and_then(|s| s.release_notes.clone())
        .filter(|n| !n.trim().is_empty());

    match &state.update_status {
        Some(status) => {
            top.push(info_row(
                "Installed",
                Span::styled(
                    display_version(&status.current_version),
                    Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                ),
                t,
            ));
            let latest = status
                .latest_version
                .as_deref()
                .map_or_else(|| "—".to_owned(), display_version);
            let phase_word = if status.phase == UpdatePhase::WaitingForIdle {
                let spin = SPINNER_FRAMES[(state.tick as usize) % SPINNER_FRAMES.len()];
                format!("{spin} {}", update_phase_label(status.phase))
            } else {
                format!("● {}", update_phase_label(status.phase))
            };
            top.push(Line::from(vec![
                Span::styled(
                    format!("  {:<12}", "Latest"),
                    Style::default().fg(t.text_muted),
                ),
                Span::styled(format!("{latest:<14}"), Style::default().fg(t.text)),
                Span::styled(
                    phase_word,
                    Style::default().fg(phase_color(status.phase, t)),
                ),
            ]));
            let install = if status.can_self_update {
                format!(
                    "{} · updates itself",
                    install_method_label(status.install_method)
                )
            } else {
                install_method_label(status.install_method).to_owned()
            };
            top.push(info_row(
                "Install",
                Span::styled(install, Style::default().fg(t.text)),
                t,
            ));
            if let Some(ts) = status.last_checked_at {
                top.push(info_row(
                    "Checked",
                    Span::styled(
                        ts.with_timezone(&chrono::Local)
                            .format("%Y-%m-%d %H:%M")
                            .to_string(),
                        Style::default().fg(t.text_muted),
                    ),
                    t,
                ));
            }
            if TUI_VERSION != status.current_version.trim_start_matches(['v', 'V']) {
                top.push(info_row(
                    "This TUI",
                    Span::styled(display_version(TUI_VERSION), Style::default().fg(t.warning)),
                    t,
                ));
            }
            if let Some(err) = status.error.as_deref().filter(|e| !e.trim().is_empty()) {
                // While disabled, `error` carries the opt-out reason, not a failure.
                let (label, color) = if status.phase == UpdatePhase::Disabled {
                    ("Reason", t.text_muted)
                } else {
                    ("Error", t.warning)
                };
                top.push(info_row(
                    label,
                    Span::styled(
                        truncate(err, inner.width.saturating_sub(16) as usize),
                        Style::default().fg(color),
                    ),
                    t,
                ));
            }
            if !status.can_self_update {
                top.push(Line::from(""));
                top.push(Line::from(Span::styled(
                    format!("  {}", manual_update_hint(status.install_method)),
                    Style::default().fg(t.text_muted),
                )));
                if let Some(cmd) = status
                    .manual_command
                    .as_deref()
                    .filter(|c| !c.trim().is_empty())
                {
                    top.push(Line::from(vec![
                        Span::raw("  "),
                        Span::styled(
                            format!(
                                " {} ",
                                truncate(cmd, inner.width.saturating_sub(6) as usize)
                            ),
                            Style::default()
                                .fg(t.text)
                                .bg(t.code_bg)
                                .add_modifier(Modifier::BOLD),
                        ),
                    ]));
                }
            }
        }
        None => {
            top.push(info_row(
                "This TUI",
                Span::styled(
                    display_version(TUI_VERSION),
                    Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                ),
                t,
            ));
            top.push(Line::from(Span::styled(
                "  The daemon has not reported update information yet.",
                Style::default().fg(t.text_muted),
            )));
        }
    }

    if let Some(notice) = state.visible_version_notice() {
        top.push(Line::from(""));
        top.push(Line::from(vec![
            Span::styled("  ↻ ", Style::default().fg(t.warning)),
            Span::styled(
                truncate(&notice.message(), inner.width.saturating_sub(6) as usize),
                Style::default().fg(t.text),
            ),
        ]));
    }

    top.push(Line::from(""));
    let row_w = inner.width as usize;
    let mut action_rows: Vec<(usize, crate::app::UpdateAction)> = Vec::new();
    for (i, action) in actions.iter().enumerate() {
        let active = i == selected_idx;
        let bg = if active {
            t.surface_active
        } else {
            t.surface_elevated
        };
        let label = state.update_action_label(*action);
        let label_w = UnicodeWidthStr::width(label.as_str());
        let key = action.shortcut();
        let gap = row_w.saturating_sub(3 + label_w + key.len() + 2).max(1);
        action_rows.push((top.len(), *action));
        top.push(
            Line::from(vec![
                Span::styled(
                    if active { " ▎ " } else { "   " },
                    Style::default().fg(t.text).bg(bg),
                ),
                Span::styled(
                    label,
                    Style::default().fg(t.text).bg(bg).add_modifier(if active {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
                ),
                Span::styled(" ".repeat(gap), Style::default().bg(bg)),
                Span::styled(key, Style::default().fg(t.text_muted).bg(bg)),
                Span::styled("  ", Style::default().bg(bg)),
            ])
            .style(Style::default().bg(bg)),
        );
    }

    let has_notes = notes.is_some();
    let top_h = (top.len() as u16).min(inner.height.saturating_sub(if has_notes { 4 } else { 1 }));
    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(top_h),
            Constraint::Min(0),
            Constraint::Length(1),
        ])
        .split(inner);

    let mut hits = Vec::new();
    for (line_idx, action) in action_rows {
        let line_idx = line_idx as u16;
        if line_idx < layout[0].height {
            hits.push((
                Rect {
                    x: layout[0].x,
                    y: layout[0].y.saturating_add(line_idx),
                    width: layout[0].width,
                    height: 1,
                },
                action,
            ));
        }
    }
    *state.last_update_action_hits.borrow_mut() = hits;
    frame.render_widget(Paragraph::new(top), layout[0]);

    if let Some(notes) = notes {
        let notes_area = layout[1];
        if notes_area.height >= 3 {
            let header_area = Rect {
                height: 2,
                ..notes_area
            };
            let latest = state
                .update_status
                .as_ref()
                .and_then(|s| s.latest_version.as_deref())
                .map(display_version)
                .unwrap_or_default();
            frame.render_widget(
                Paragraph::new(vec![
                    divider(notes_area.width, t),
                    Line::from(Span::styled(
                        format!("  RELEASE NOTES {latest}"),
                        Style::default()
                            .fg(t.text_muted)
                            .add_modifier(Modifier::BOLD),
                    )),
                ]),
                header_area,
            );
            let body = Rect {
                y: notes_area.y.saturating_add(2),
                height: notes_area.height.saturating_sub(2),
                ..notes_area
            };
            let mut lines = notes_lines(&notes, body.width as usize, t);
            if let Some(url) = state
                .update_status
                .as_ref()
                .and_then(|s| s.release_url.as_deref())
            {
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    format!("  {url}"),
                    Style::default().fg(t.text_muted),
                )));
            }
            render_notes(frame, body, state, lines, scroll);
        } else {
            state.last_update_notes_max_scroll.set(0);
        }
    } else {
        state.last_update_notes_max_scroll.set(0);
    }

    let hint = if has_notes {
        "↑/↓ select   Enter run   PgUp/PgDn notes   Esc close"
    } else {
        "↑/↓ select   Enter run   Esc close"
    };
    frame.render_widget(Paragraph::new(modal_hint(hint, t)), layout[2]);
}

/// One-time "Hespa updated vX → vY" notice with scrollable release notes.
pub(super) fn draw_whats_new_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    scroll: u16,
) {
    let t = &state.theme;
    let applied = state
        .update_status
        .as_ref()
        .and_then(|s| s.just_updated.as_ref());
    let has_notes = applied
        .and_then(|a| a.release_notes.as_deref())
        .is_some_and(|n| !n.trim().is_empty());
    let popup_w = 72u16.min(area.width.saturating_sub(2).max(1));
    let body_w = popup_w.saturating_sub(2) as usize;
    let mut lines = applied
        .and_then(|a| a.release_notes.as_deref())
        .filter(|n| !n.trim().is_empty())
        .map(|n| notes_lines(n, body_w, t))
        .unwrap_or_default();
    if let Some(url) = applied.and_then(|a| a.release_url.as_deref()) {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            format!("  {url}"),
            Style::default().fg(t.text_muted),
        )));
    }
    // Border (2) + headline block (3) + notes + spacer (1) + hint (1).
    let content_h = (lines.len() as u16).saturating_add(7);
    let popup_h = content_h.clamp(8, area.height.saturating_sub(4).clamp(8, 28));
    let popup = centered_rect(popup_w, popup_h, area);
    state.last_floating_modal_rect.set(popup);
    frame.render_widget(Clear, popup);
    let block = modal_block(" What's new ", t);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(0),
            Constraint::Length(1),
        ])
        .split(inner);

    let (from, to) = applied.map_or_else(
        || (String::new(), display_version(TUI_VERSION)),
        |a| {
            (
                display_version(&a.from_version),
                display_version(&a.to_version),
            )
        },
    );
    let headline = if from.is_empty() {
        vec![Span::styled(
            format!("  Hespa updated to {to}"),
            Style::default().fg(t.text).add_modifier(Modifier::BOLD),
        )]
    } else {
        vec![
            Span::styled(
                "  Hespa updated ",
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            ),
            Span::styled(from, Style::default().fg(t.text_muted)),
            Span::styled(" → ", Style::default().fg(t.text_muted)),
            Span::styled(
                to,
                Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
            ),
        ]
    };
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(""),
            Line::from(headline),
            if has_notes {
                divider(inner.width, t)
            } else {
                Line::from("")
            },
        ]),
        layout[0],
    );

    render_notes(frame, layout[1], state, lines, scroll);

    let hint = if has_notes {
        "↑/↓ scroll   Enter / Esc dismiss"
    } else {
        "Enter / Esc dismiss"
    };
    frame.render_widget(Paragraph::new(modal_hint(hint, t)), layout[2]);
}
