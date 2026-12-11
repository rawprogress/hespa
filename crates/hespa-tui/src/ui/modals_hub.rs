//! Hub dialog (`/hub`): `@bot@host` requests and replies, peers with their unread
//! Inbox items, channel bridge claims and peer tokens.

use chrono::Utc;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph, Wrap};

use super::{centered_rect, modal_block, modal_hint, truncate};
use crate::app::{AppState, HubModalMode, HubRow, bridge_label, relative_ago, request_glyph};
use crate::theme::Theme;

fn muted(text: impl Into<String>, t: &Theme) -> Span<'static> {
    Span::styled(text.into(), Style::default().fg(t.text_muted))
}

fn heading(text: &str, t: &Theme) -> Line<'static> {
    Line::from(Span::styled(
        text.to_owned(),
        Style::default()
            .fg(t.text_muted)
            .add_modifier(Modifier::BOLD),
    ))
}

fn field_line(label: &str, value: &str, focused: bool, t: &Theme) -> Line<'static> {
    let style = if focused {
        Style::default().fg(t.text).bg(t.surface_active)
    } else {
        Style::default().fg(t.text)
    };
    let cursor = if focused { "▏" } else { "" };
    Line::from(vec![
        muted(format!("{label:<9}"), t),
        Span::styled(format!("{value}{cursor}"), style),
    ])
}

fn browse_lines(state: &AppState, width: usize, selected: usize) -> Vec<Line<'static>> {
    let t = &state.theme;
    let now = Utc::now();
    let Some(hub) = state.hub.as_ref() else {
        return vec![Line::from(muted("Loading the hub overview…", t))];
    };
    let rows = state.hub_rows();
    let selected_row = rows
        .get(selected.min(rows.len().saturating_sub(1)))
        .copied();
    let mut lines = Vec::new();

    lines.push(heading("PEERS", t));
    if hub.hosts.is_empty() {
        lines.push(Line::from(muted(
            "No peers registered (hespa host add <name> <ws-url>).",
            t,
        )));
    }
    for host in &hub.hosts {
        let (dot, color) = if host.connected {
            ("●", t.success)
        } else {
            ("○", t.text_muted)
        };
        let detail = if host.connected {
            let bots = if host.bots.is_empty() {
                "no bots".to_owned()
            } else {
                host.bots.join(", ")
            };
            format!("{bots} · {} unread", host.inbox_unread)
        } else {
            host.error
                .clone()
                .unwrap_or_else(|| "not checked".to_owned())
        };
        lines.push(Line::from(vec![
            Span::styled(format!("{dot} "), Style::default().fg(color)),
            Span::styled(format!("{:<14}", host.name), Style::default().fg(t.text)),
            muted(truncate(&detail, width.saturating_sub(18)), t),
        ]));
    }

    lines.push(Line::default());
    lines.push(heading("REQUESTS  (@bot@host)", t));
    if hub.requests.is_empty() {
        lines.push(Line::from(muted(
            "None yet. Press s, or type @bot@host <message> in the composer.",
            t,
        )));
    }
    for (i, req) in hub.requests.iter().enumerate() {
        let is_sel = selected_row == Some(HubRow::Request(i));
        let color = match req.status {
            hespa_proto::HubRequestStatus::Done => t.success,
            hespa_proto::HubRequestStatus::Failed => t.danger,
            _ => t.warning,
        };
        let marker = if is_sel { "› " } else { "  " };
        let head = format!("@{}", req.target());
        let rest = format!(
            "  {}  {}",
            relative_ago(req.created_at, now),
            req.text.replace('\n', " ")
        );
        let style = if is_sel {
            Style::default().fg(t.text).bg(t.surface_active)
        } else {
            Style::default().fg(t.text)
        };
        lines.push(Line::from(vec![
            Span::styled(marker.to_owned(), Style::default().fg(t.accent)),
            Span::styled(
                format!("{} ", request_glyph(req.status)),
                Style::default().fg(color),
            ),
            Span::styled(head.clone(), style.add_modifier(Modifier::BOLD)),
            muted(
                truncate(&rest, width.saturating_sub(head.chars().count() + 6)),
                t,
            ),
        ]));
        if is_sel {
            let body = match (&req.reply, &req.error) {
                (Some(reply), _) => reply.clone(),
                (None, Some(err)) => format!("Failed: {err}"),
                (None, None) => format!(
                    "{} · reply goes to {}",
                    req.status.as_str(),
                    req.origin_label()
                ),
            };
            for (n, line) in body.lines().take(6).enumerate() {
                let prefix = if n == 0 { "    ↳ " } else { "      " };
                lines.push(Line::from(vec![
                    muted(prefix, t),
                    Span::styled(
                        truncate(line, width.saturating_sub(6)),
                        Style::default().fg(t.text),
                    ),
                ]));
            }
        }
    }

    if !hub.inbox.is_empty() {
        lines.push(Line::default());
        lines.push(heading("REMOTE INBOX  (unread)", t));
        for item in hub.inbox.iter().take(5) {
            let text = format!("{} — {}", item.item.title, item.item.summary);
            lines.push(Line::from(vec![
                Span::styled(
                    format!("  {:<12} ", item.host),
                    Style::default().fg(t.accent),
                ),
                muted(truncate(&text, width.saturating_sub(16)), t),
            ]));
        }
    }

    if !hub.bridges.is_empty() {
        lines.push(Line::default());
        lines.push(heading("CHANNEL BRIDGES", t));
        let conflicts = hub.bridge_conflicts();
        for claim in &hub.bridges {
            let conflict = conflicts
                .iter()
                .any(|c| c.host == claim.host && c.fingerprint == claim.fingerprint);
            let style = if conflict {
                Style::default().fg(t.danger)
            } else {
                Style::default().fg(t.text)
            };
            lines.push(Line::from(Span::styled(
                format!(
                    "  {}",
                    truncate(&bridge_label(claim), width.saturating_sub(2))
                ),
                style,
            )));
        }
    }

    lines.push(Line::default());
    lines.push(heading(
        "PEER TOKENS  (read · message; never shell or permission answers)",
        t,
    ));
    if hub.tokens.is_empty() {
        lines.push(Line::from(muted(
            "None. Press n to create one for a peer that should reach this host.",
            t,
        )));
    }
    for (i, token) in hub.tokens.iter().enumerate() {
        let is_sel = selected_row == Some(HubRow::Token(i));
        let armed = state.hub_revoke_armed.as_deref() == Some(token.id.as_str());
        let used = token.last_used_at.map_or_else(
            || "never used".to_owned(),
            |at| format!("used {}", relative_ago(at, now)),
        );
        let style = if is_sel {
            Style::default().fg(t.text).bg(t.surface_active)
        } else {
            Style::default().fg(t.text)
        };
        lines.push(Line::from(vec![
            Span::styled(
                if is_sel { "› " } else { "  " }.to_owned(),
                Style::default().fg(t.accent),
            ),
            Span::styled(format!("{:<10}", token.id), style),
            Span::styled(format!("{:<14}", token.name), style),
            muted(
                format!("{}  {used}", hespa_proto::PeerScope::join(&token.scopes)),
                t,
            ),
            if armed {
                Span::styled("  press d to revoke", Style::default().fg(t.danger))
            } else {
                Span::raw("")
            },
        ]));
    }
    lines
}

/// Draws `Modal::Hub`.
pub(super) fn draw_hub_modal(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    selected: usize,
    mode: &HubModalMode,
) {
    let t = &state.theme;
    let popup = centered_rect(100, area.height.saturating_sub(2).min(40), area);
    state.last_floating_modal_rect.set(popup);
    frame.render_widget(Clear, popup);
    let title = match state.hub.as_ref().map(|h| h.host_name.as_str()) {
        Some(host) if !host.is_empty() => format!(" Hub · {host} "),
        _ => " Hub ".to_owned(),
    };
    let block = modal_block(&title, t);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    if inner.width < 24 || inner.height < 6 {
        return;
    }
    let content = Rect {
        x: inner.x.saturating_add(2),
        y: inner.y.saturating_add(1),
        width: inner.width.saturating_sub(4),
        height: inner.height.saturating_sub(3),
    };
    let width = usize::from(content.width);
    let (lines, hint) = match mode {
        HubModalMode::Browse => (
            browse_lines(state, width, selected),
            "↑↓ select · s send · c cancel · n new token · d revoke · r refresh · Esc close",
        ),
        HubModalMode::Send {
            target,
            text,
            field,
        } => (
            vec![
                heading("SEND THROUGH THE HUB", t),
                Line::from(muted(
                    "The peer runs it on the bot's Main session; the reply comes back here.",
                    t,
                )),
                Line::default(),
                field_line("To", target, *field == 0, t),
                field_line("Message", text, *field == 1, t),
            ],
            "Tab switch field · Enter send · Esc back",
        ),
        HubModalMode::NewToken { name, message } => (
            vec![
                heading("NEW PEER TOKEN", t),
                Line::from(muted(
                    "Give it to the peer daemon (`hespa host auth <this-host> --token-env …`).",
                    t,
                )),
                Line::default(),
                field_line("Name", name, true, t),
                Line::from(vec![
                    muted(format!("{:<9}", "Scopes"), t),
                    Span::styled(
                        if *message { "read, message" } else { "read" },
                        Style::default().fg(t.text),
                    ),
                    muted("   (Tab toggles message)", t),
                ]),
            ],
            "Enter create · Tab toggle message scope · Esc back",
        ),
        HubModalMode::Secret { name, secret } => (
            vec![
                heading("PEER TOKEN CREATED", t),
                Line::from(muted(
                    format!("Shown once. Set it on {name} as the auth token env of this host:"),
                    t,
                )),
                Line::default(),
                Line::from(Span::styled(
                    secret.clone(),
                    Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
                )),
            ],
            "Enter done",
        ),
    };
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), content);
    frame.render_widget(
        Paragraph::new(modal_hint(hint, t)),
        Rect {
            x: content.x,
            y: inner.y + inner.height.saturating_sub(1),
            width: content.width,
            height: 1,
        },
    );
}
