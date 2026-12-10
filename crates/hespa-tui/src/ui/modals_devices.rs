//! Devices dialog: QR pairing for a new phone, signed-in Web PWA devices, and phone
//! notification status (`/devices`, `/pair`).

use chrono::Utc;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph, Wrap};
use unicode_width::UnicodeWidthStr;

use super::{centered_rect, modal_block, modal_hint, truncate};
use crate::app::{AppState, DevicesAction, relative_ago, remaining_mmss, session_origin_label};
use crate::theme::Theme;

/// Minimum width of the text column next to the QR code.
const INFO_MIN_W: u16 = 30;

fn muted(text: impl Into<String>, t: &Theme) -> Span<'static> {
    Span::styled(text.into(), Style::default().fg(t.text_muted))
}

fn on_off(on: bool, t: &Theme) -> Span<'static> {
    if on {
        Span::styled("on", Style::default().fg(t.success))
    } else {
        Span::styled("off", Style::default().fg(t.text_muted))
    }
}

/// Text lines describing the active pairing code (shown next to or instead of the QR).
fn pairing_info_lines(state: &AppState, width: u16, with_qr: bool) -> Vec<Line<'static>> {
    let t = &state.theme;
    let Some(p) = state.active_pairing() else {
        return Vec::new();
    };
    let now = Utc::now();
    let mut lines = vec![
        Line::from(Span::styled(
            if with_qr {
                "Scan with your phone's camera"
            } else {
                "Open this URL on your phone"
            },
            Style::default().fg(t.text).add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(vec![
            muted("Code     ", t),
            Span::styled(
                p.display_code(),
                Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(vec![
            muted("Expires  ", t),
            Span::styled(
                format!("in {}", remaining_mmss(p.expires_at, now)),
                Style::default().fg(t.text),
            ),
        ]),
        Line::from(vec![
            muted("Via      ", t),
            Span::styled(p.source.label().to_owned(), Style::default().fg(t.text)),
        ]),
        Line::from(""),
        Line::from(muted("URL", t)),
    ];
    // URLs have no spaces; wrap them by character so they stay copyable.
    let w = usize::from(width.max(10));
    let chars: Vec<char> = p.url.chars().collect();
    for chunk in chars.chunks(w) {
        lines.push(Line::from(Span::styled(
            chunk.iter().collect::<String>(),
            Style::default().fg(t.text),
        )));
    }
    for warning in &p.warnings {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            format!("! {warning}"),
            Style::default().fg(t.warning),
        )));
    }
    lines
}

/// Phone notification status rows (Web Push / ntfy, then quiet hours).
fn notify_lines(state: &AppState) -> Vec<Line<'static>> {
    let t = &state.theme;
    let Some(n) = &state.remote_notify else {
        return vec![Line::from(muted("Notifications  …", t))];
    };
    let mut channels = vec![muted("Notifications  Web Push ", t), on_off(n.web_push, t)];
    if n.web_push {
        channels.push(muted(format!(" ({} subscribed)", n.push_subscriptions), t));
    }
    channels.push(muted(" · ntfy ", t));
    channels.push(on_off(n.ntfy, t));
    let mut quiet = vec![muted("Quiet hours    ", t)];
    match &n.quiet_hours {
        Some(q) => {
            quiet.push(Span::styled(q.clone(), Style::default().fg(t.text)));
            if n.quiet_now {
                quiet.push(Span::styled(" (quiet now)", Style::default().fg(t.warning)));
            }
        }
        None => quiet.push(on_off(false, t)),
    }
    if n.quiet_hours.is_some() {
        if let Some(tz) = &n.timezone {
            quiet.push(muted(format!(" {tz}"), t));
        }
        quiet.push(muted(
            format!(
                " · {}{}",
                n.quiet_hours_mode.as_str(),
                if n.urgent_bypasses_quiet_hours {
                    " · urgent gets through"
                } else {
                    ""
                }
            ),
            t,
        ));
        if n.held > 0 {
            quiet.push(Span::styled(
                format!(" · {} held", n.held),
                Style::default().fg(t.warning),
            ));
        }
    }
    let mut escalation = vec![muted("Escalation     ", t)];
    if n.escalation.enabled && n.escalation.max_retries > 0 {
        escalation.push(Span::styled(
            format!(
                "every {}m, up to {}×",
                n.escalation.after_mins.max(1),
                n.escalation.max_retries
            ),
            Style::default().fg(t.text),
        ));
        if n.escalating > 0 {
            escalation.push(Span::styled(
                format!(" · {} waiting", n.escalating),
                Style::default().fg(t.warning),
            ));
        }
    } else {
        escalation.push(on_off(false, t));
    }
    escalation.push(muted(
        format!(
            " · test priority {} (u)",
            state.test_notify_priority.as_str()
        ),
        t,
    ));
    vec![
        Line::from(channels),
        Line::from(quiet),
        Line::from(escalation),
    ]
}

pub(super) fn draw_devices_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    selected: usize,
) {
    let t = &state.theme;
    state.last_devices_action_hits.borrow_mut().clear();
    state.last_devices_row_hits.borrow_mut().clear();

    let qr_lines = state
        .active_pairing()
        .map(|p| crate::qr::half_block_lines(&p.qr, 2))
        .unwrap_or_default();
    let qr_w = qr_lines
        .first()
        .map_or(0, |l| UnicodeWidthStr::width(l.as_str()) as u16);
    let qr_h = qr_lines.len() as u16;
    let device_rows = state.web_sessions.len().clamp(1, 6) as u16;
    // Rows below the pairing block: header, devices, blank, notify (3), blank, actions, hint.
    let rest_h = 1 + device_rows + 1 + 3 + 1 + 1 + 1 + 1;
    let pairing_h = if state.active_pairing().is_some() {
        qr_h.max(12) + 1
    } else {
        2
    };
    let popup_w = (qr_w + INFO_MIN_W + 8).max(84);
    let popup_h = (pairing_h + rest_h + 3).min(area.height.saturating_sub(2));
    let popup = centered_rect(popup_w, popup_h, area);
    state.last_floating_modal_rect.set(popup);
    frame.render_widget(Clear, popup);
    let block = modal_block(" Devices & notifications ", t);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    if inner.width < 20 || inner.height < 6 {
        return;
    }
    let left = inner.x.saturating_add(2);
    let content_w = inner.width.saturating_sub(4);
    let mut y = inner.y.saturating_add(1);
    let bottom = inner.y.saturating_add(inner.height);

    // -- pairing ---------------------------------------------------------------
    if state.active_pairing().is_some() {
        let fits_qr =
            qr_h > 0 && content_w >= qr_w + 2 + INFO_MIN_W && inner.height > qr_h + rest_h;
        if fits_qr {
            // Light-on-dark regardless of theme so phone cameras read it reliably.
            let qr_style = Style::default().fg(Color::White).bg(Color::Black);
            let qr: Vec<Line<'static>> = qr_lines
                .iter()
                .map(|l| Line::from(Span::styled(l.clone(), qr_style)))
                .collect();
            frame.render_widget(
                Paragraph::new(qr),
                Rect {
                    x: left,
                    y,
                    width: qr_w,
                    height: qr_h,
                },
            );
            let info_x = left + qr_w + 2;
            let info_w = content_w.saturating_sub(qr_w + 2);
            frame.render_widget(
                Paragraph::new(pairing_info_lines(state, info_w, true)).wrap(Wrap { trim: false }),
                Rect {
                    x: info_x,
                    y,
                    width: info_w,
                    height: qr_h,
                },
            );
            y = y.saturating_add(qr_h + 1);
        } else {
            let mut lines = pairing_info_lines(state, content_w, false);
            lines.push(Line::from(muted(
                "Enlarge the terminal to show the QR code.",
                t,
            )));
            let h = (lines.len() as u16).min(bottom.saturating_sub(y + rest_h));
            frame.render_widget(
                Paragraph::new(lines).wrap(Wrap { trim: false }),
                Rect {
                    x: left,
                    y,
                    width: content_w,
                    height: h,
                },
            );
            y = y.saturating_add(h + 1);
        }
    } else {
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                muted("Sign in on a phone: press ", t),
                Span::styled(
                    "p",
                    Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                ),
                muted(" for a one-time QR code (or run `hespa pair`).", t),
            ])),
            Rect {
                x: left,
                y,
                width: content_w,
                height: 1,
            },
        );
        y = y.saturating_add(2);
    }

    // -- devices ------------------------------------------------------------------
    if y < bottom {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                format!("Signed-in devices ({})", state.web_sessions.len()),
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            ))),
            Rect {
                x: left,
                y,
                width: content_w,
                height: 1,
            },
        );
        y += 1;
    }
    let now = Utc::now();
    if state.web_sessions.is_empty() {
        if y < bottom {
            frame.render_widget(
                Paragraph::new(Line::from(muted("  No signed-in devices yet.", t))),
                Rect {
                    x: left,
                    y,
                    width: content_w,
                    height: 1,
                },
            );
            y += 1;
        }
    } else {
        let sel = selected.min(state.web_sessions.len().saturating_sub(1));
        let visible = usize::from(device_rows);
        let start = sel.saturating_sub(visible.saturating_sub(1));
        for (idx, s) in state
            .web_sessions
            .iter()
            .enumerate()
            .skip(start)
            .take(visible)
        {
            if y >= bottom {
                break;
            }
            let is_sel = idx == sel;
            let marker = if is_sel { "› " } else { "  " };
            let label_w = usize::from(content_w).saturating_sub(48).max(12);
            let push = if s.push_subscriptions > 0 {
                format!("push ×{}", s.push_subscriptions)
            } else {
                "no push".to_owned()
            };
            let row_style = if is_sel {
                Style::default().bg(t.surface)
            } else {
                Style::default()
            };
            let line = Line::from(vec![
                Span::styled(marker.to_owned(), Style::default().fg(t.accent)),
                Span::styled(
                    format!("{:<label_w$}", truncate(&s.label, label_w)),
                    Style::default().fg(t.text).add_modifier(if is_sel {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
                ),
                muted(format!(" {:<11}", session_origin_label(s.origin)), t),
                muted(format!(" {:<9}", relative_ago(s.last_seen_at, now)), t),
                muted(format!(" {:<8}", push), t),
                muted(format!(" {}", s.id), t),
            ])
            .style(row_style);
            let rect = Rect {
                x: left,
                y,
                width: content_w,
                height: 1,
            };
            frame.render_widget(Paragraph::new(line), rect);
            state.last_devices_row_hits.borrow_mut().push((rect, idx));
            y += 1;
        }
    }
    y = y.saturating_add(1);

    // -- notifications ---------------------------------------------------------------
    for line in notify_lines(state) {
        if y >= bottom {
            break;
        }
        frame.render_widget(
            Paragraph::new(line),
            Rect {
                x: left,
                y,
                width: content_w,
                height: 1,
            },
        );
        y += 1;
    }
    y = y.saturating_add(1);

    // -- actions -------------------------------------------------------------------------
    if y < bottom {
        let mut x = left;
        let max_x = left + content_w;
        for action in DevicesAction::ALL {
            let armed = match action {
                DevicesAction::RevokeAll => state.devices_revoke_armed.as_deref() == Some("all"),
                DevicesAction::Revoke => state
                    .selected_web_session()
                    .is_some_and(|d| state.devices_revoke_armed.as_deref() == Some(d.id.as_str())),
                _ => false,
            };
            let text = format!(" {} {} ", action.shortcut(), action.label());
            let w = UnicodeWidthStr::width(text.as_str()) as u16;
            if x + w > max_x {
                break;
            }
            let style = if armed {
                Style::default()
                    .fg(t.danger)
                    .bg(t.surface)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(t.text).bg(t.surface)
            };
            let rect = Rect {
                x,
                y,
                width: w,
                height: 1,
            };
            frame.render_widget(Paragraph::new(Line::from(Span::styled(text, style))), rect);
            state
                .last_devices_action_hits
                .borrow_mut()
                .push((rect, action));
            x += w + 1;
        }
        y += 1;
    }
    if y < bottom {
        frame.render_widget(
            Paragraph::new(modal_hint(
                "↑↓ select · u test priority · press a shortcut or click an action · Esc close",
                t,
            )),
            Rect {
                x: inner.x,
                y: bottom.saturating_sub(1).max(y),
                width: inner.width,
                height: 1,
            },
        );
    }
}
