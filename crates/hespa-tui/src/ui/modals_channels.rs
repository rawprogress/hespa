//! Channels dialog: live status of the Telegram, Discord, Slack, Matrix, Signal and Email
//! bridges (`/channels`).

use chrono::Utc;
use hespa_proto::{ChannelState, ChannelStatus};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph, Wrap};

use super::{centered_rect, modal_block, modal_hint, truncate};
use crate::app::{AppState, relative_ago};
use crate::theme::Theme;

/// Fixed-width columns: marker, channel, state, chats, routes, outbox, last inbound.
const MARKER_W: usize = 2;
const CHANNEL_W: usize = 10;
const STATE_W: usize = 17;
const CHATS_W: usize = 6;
const ROUTES_W: usize = 7;
const OUTBOX_W: usize = 7;
const LAST_W: usize = 10;
const FIXED_W: usize = MARKER_W + CHANNEL_W + STATE_W + CHATS_W + ROUTES_W + OUTBOX_W + LAST_W;
const ACCOUNT_MIN_W: usize = 10;
const ACCOUNT_MAX_W: usize = 28;
/// Below this content width the detail column is dropped (the selected channel's detail
/// is always shown in full under the table).
const DETAIL_MIN_W: usize = 16;

/// Neutral badge color for a channel state: only the dot is colored.
pub(crate) const fn state_color(state: ChannelState, t: &Theme) -> Color {
    match state {
        ChannelState::Connected => t.success,
        ChannelState::Degraded => t.warning,
        ChannelState::Failed => t.danger,
        ChannelState::Starting => t.accent,
        ChannelState::NotConfigured => t.text_muted,
    }
}

const fn state_dot(state: ChannelState) -> &'static str {
    match state {
        ChannelState::NotConfigured => "○",
        _ => "●",
    }
}

fn dash_or<T: std::fmt::Display>(value: T, show: bool) -> String {
    if show {
        value.to_string()
    } else {
        "-".to_owned()
    }
}

struct Columns {
    account: usize,
    detail: Option<usize>,
}

fn columns(content_w: usize) -> Columns {
    let rest = content_w.saturating_sub(FIXED_W);
    if rest >= ACCOUNT_MIN_W + 1 + DETAIL_MIN_W {
        let account = (rest - 1 - DETAIL_MIN_W).clamp(ACCOUNT_MIN_W, ACCOUNT_MAX_W);
        Columns {
            account,
            detail: Some(rest.saturating_sub(account + 1)),
        }
    } else {
        Columns {
            account: rest.max(ACCOUNT_MIN_W),
            detail: None,
        }
    }
}

fn header_line(cols: &Columns, t: &Theme) -> Line<'static> {
    let mut text = format!(
        "{:MARKER_W$}{:<CHANNEL_W$}{:<STATE_W$}{:<aw$} {:>cw$}{:>rw$}{:>ow$}  {:<lw$}",
        "",
        "CHANNEL",
        "STATE",
        "ACCOUNT",
        "CHATS",
        "ROUTES",
        "OUTBOX",
        "LAST IN",
        aw = cols.account,
        cw = CHATS_W - 1,
        rw = ROUTES_W,
        ow = OUTBOX_W,
        lw = LAST_W - 2,
    );
    if cols.detail.is_some() {
        text.push_str(" DETAIL");
    }
    Line::from(Span::styled(
        text,
        Style::default()
            .fg(t.text_muted)
            .add_modifier(Modifier::BOLD),
    ))
}

fn row_line(
    status: &ChannelStatus,
    cols: &Columns,
    is_sel: bool,
    t: &Theme,
    now: chrono::DateTime<Utc>,
) -> Line<'static> {
    let configured = status.state != ChannelState::NotConfigured;
    let text_style = if configured {
        Style::default().fg(t.text)
    } else {
        Style::default().fg(t.text_muted)
    };
    let muted = Style::default().fg(t.text_muted);
    let name_style = if is_sel {
        text_style.add_modifier(Modifier::BOLD)
    } else {
        text_style
    };
    let label = status.state.label();
    let account = status.account.as_deref().unwrap_or("-");
    let last_in = status
        .last_inbound_at
        .map_or_else(|| "-".to_owned(), |ts| relative_ago(ts, now));
    let outbox_style = if status.outbound_pending > 0 {
        Style::default().fg(t.warning)
    } else {
        text_style
    };
    let mut spans = vec![
        Span::styled(
            if is_sel { "› " } else { "  " }.to_owned(),
            Style::default().fg(t.accent),
        ),
        Span::styled(
            format!("{:<CHANNEL_W$}", status.channel.label()),
            name_style,
        ),
        Span::styled(
            format!("{} ", state_dot(status.state)),
            Style::default().fg(state_color(status.state, t)),
        ),
        Span::styled(format!("{label:<w$}", w = STATE_W - 2), text_style),
        Span::styled(
            format!("{:<w$}", truncate(account, cols.account), w = cols.account),
            if status.account.is_some() {
                text_style
            } else {
                muted
            },
        ),
        Span::styled(
            format!(
                " {:>w$}",
                dash_or(status.allowed_chats, configured),
                w = CHATS_W - 1
            ),
            text_style,
        ),
        Span::styled(
            format!("{:>ROUTES_W$}", dash_or(status.routes, configured)),
            text_style,
        ),
        Span::styled(
            format!(
                "{:>OUTBOX_W$}",
                dash_or(status.outbound_pending, configured)
            ),
            outbox_style,
        ),
        Span::styled(format!("  {:<w$}", last_in, w = LAST_W - 2), text_style),
    ];
    if let Some(detail_w) = cols.detail {
        let detail = status.detail.as_deref().unwrap_or("");
        spans.push(Span::styled(
            format!(" {}", truncate(detail, detail_w)),
            muted,
        ));
    }
    Line::from(spans)
}

/// Full detail of the selected channel, under the table.
fn detail_lines(status: &ChannelStatus, t: &Theme) -> Vec<Line<'static>> {
    let mut head = vec![
        Span::styled(
            status.channel.label().to_owned(),
            Style::default().fg(t.text).add_modifier(Modifier::BOLD),
        ),
        Span::styled(" · ", Style::default().fg(t.text_muted)),
        Span::styled(
            format!("{} ", state_dot(status.state)),
            Style::default().fg(state_color(status.state, t)),
        ),
        Span::styled(status.state.label().to_owned(), Style::default().fg(t.text)),
    ];
    if let Some(account) = &status.account {
        head.push(Span::styled(
            format!(" · {account}"),
            Style::default().fg(t.text_muted),
        ));
    }
    let body = match (&status.detail, status.state) {
        (Some(detail), _) => detail.clone(),
        (None, ChannelState::NotConfigured) => format!(
            "Not configured. Add a [{}] section to config.toml and restart the daemon.",
            status.channel.as_str()
        ),
        (None, ChannelState::Connected) => "Bridge is connected.".to_owned(),
        (None, ChannelState::Starting) => "Bridge is starting…".to_owned(),
        (None, _) => "No detail reported.".to_owned(),
    };
    let body_color = match status.state {
        ChannelState::Failed => t.danger,
        ChannelState::Degraded => t.warning,
        _ => t.text_muted,
    };
    vec![
        Line::from(head),
        Line::from(Span::styled(body, Style::default().fg(body_color))),
    ]
}

pub(super) fn draw_channels_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    selected: usize,
) {
    let t = &state.theme;
    let rows = state.channel_statuses.len().max(1) as u16;
    // summary, blank, header, rows, blank, detail (3), blank, hint, plus padding.
    let popup_h = (rows + 12).min(area.height.saturating_sub(2));
    let popup = centered_rect(132, popup_h, area);
    state.last_floating_modal_rect.set(popup);
    frame.render_widget(Clear, popup);
    let block = modal_block(" Channels ", t);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    if inner.width < 20 || inner.height < 4 {
        return;
    }
    let left = inner.x.saturating_add(2);
    let content_w = inner.width.saturating_sub(4);
    let bottom = inner.y.saturating_add(inner.height);
    let mut y = inner.y.saturating_add(1);
    let line_rect = |y: u16| Rect {
        x: left,
        y,
        width: content_w,
        height: 1,
    };

    // -- summary -------------------------------------------------------------------
    let configured = state
        .channel_statuses
        .iter()
        .filter(|s| s.state != ChannelState::NotConfigured)
        .count();
    let connected = state
        .channel_statuses
        .iter()
        .filter(|s| s.state == ChannelState::Connected)
        .count();
    let failing = state
        .channel_statuses
        .iter()
        .filter(|s| matches!(s.state, ChannelState::Failed | ChannelState::Degraded))
        .count();
    let summary = if !state.channel_statuses_loaded {
        Line::from(Span::styled(
            "Loading channel status…",
            Style::default().fg(t.text_muted),
        ))
    } else if state.channel_statuses.is_empty() {
        Line::from(Span::styled(
            "The daemon reported no channels (it may predate channel status).",
            Style::default().fg(t.text_muted),
        ))
    } else {
        let mut spans = vec![Span::styled(
            format!(
                "{configured} of {} configured · {connected} connected",
                state.channel_statuses.len()
            ),
            Style::default().fg(t.text),
        )];
        if failing > 0 {
            spans.push(Span::styled(
                format!(" · {failing} need attention"),
                Style::default().fg(t.warning),
            ));
        }
        Line::from(spans)
    };
    if y < bottom {
        frame.render_widget(Paragraph::new(summary), line_rect(y));
        y = y.saturating_add(2);
    }

    // -- table ---------------------------------------------------------------------
    let cols = columns(usize::from(content_w));
    let now = Utc::now();
    let sel = selected.min(state.channel_statuses.len().saturating_sub(1));
    if !state.channel_statuses.is_empty() {
        if y < bottom {
            frame.render_widget(Paragraph::new(header_line(&cols, t)), line_rect(y));
            y += 1;
        }
        for (idx, status) in state.channel_statuses.iter().enumerate() {
            if y >= bottom.saturating_sub(1) {
                break;
            }
            let is_sel = idx == sel;
            let row_style = if is_sel {
                Style::default().bg(t.surface)
            } else {
                Style::default()
            };
            frame.render_widget(
                Paragraph::new(row_line(status, &cols, is_sel, t, now).style(row_style)),
                line_rect(y),
            );
            y += 1;
        }
        y = y.saturating_add(1);

        // -- selected channel detail ---------------------------------------------------
        if let Some(status) = state.channel_statuses.get(sel) {
            let avail = bottom.saturating_sub(y).saturating_sub(2);
            let h = avail.min(3);
            if h > 0 {
                frame.render_widget(
                    Paragraph::new(detail_lines(status, t)).wrap(Wrap { trim: false }),
                    Rect {
                        x: left,
                        y,
                        width: content_w,
                        height: h,
                    },
                );
            }
        }
    }

    // -- hint ----------------------------------------------------------------------
    if inner.height > 2 {
        frame.render_widget(
            Paragraph::new(modal_hint(
                "↑↓ select · r refresh · p pairing requests · Esc close",
                t,
            )),
            Rect {
                x: inner.x,
                y: bottom.saturating_sub(1),
                width: inner.width,
                height: 1,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_drop_detail_on_narrow_widths() {
        let wide = columns(128);
        assert!(wide.detail.is_some_and(|d| d >= DETAIL_MIN_W));
        assert!(wide.account <= ACCOUNT_MAX_W);
        let narrow = columns(80);
        assert!(narrow.detail.is_none());
        assert!(narrow.account >= ACCOUNT_MIN_W);
    }
}
