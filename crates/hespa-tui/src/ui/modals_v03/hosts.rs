use super::*;

pub(super) fn draw_hosts_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    selected: usize,
    mode: &HostsModalMode,
) {
    let t = &state.theme;
    let inner = workspace_canvas_inner(frame, area, t);

    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(4), Constraint::Length(1)])
        .split(inner);

    match mode {
        HostsModalMode::Browse => {
            let peers = state.effective_remote_hosts();
            let rows = state.host_browse_rows();
            let selected_idx = selected.min(rows.len().saturating_sub(1));
            let row_w = usize::from(layout[0].width);
            let addr_w = row_w.saturating_sub(38).max(16);
            let mut lines: Vec<Line<'static>> = Vec::new();
            let mut selected_line = 0usize;
            if rows.is_empty() {
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    "  No remote Tailscale hosts configured.",
                    Style::default().fg(t.text_muted),
                )));
            } else {
                for (row_idx, row) in rows.iter().enumerate() {
                    let is_sel = row_idx == selected_idx;
                    if is_sel {
                        selected_line = lines.len();
                    }
                    let row_bg = if is_sel { t.surface_active } else { t.bg };
                    let cursor = if is_sel { " ▎ " } else { "   " };
                    match *row {
                        HostBrowseRow::Peer(peer_idx) => {
                            let Some(peer) = peers.get(peer_idx) else {
                                continue;
                            };
                            let (badge, badge_color) = if peer.connected {
                                ("[connected]", t.success)
                            } else {
                                ("[offline]", t.text_muted)
                            };
                            let addr = peer
                                .host
                                .tailscale_name
                                .as_deref()
                                .unwrap_or(peer.host.ws_url.as_str());
                            let mut peer_spans = vec![
                                Span::styled(cursor, Style::default().fg(t.text).bg(row_bg)),
                                Span::styled(
                                    format!("{:<16}", truncate(&peer.host.name, 16)),
                                    Style::default()
                                        .fg(t.text)
                                        .bg(row_bg)
                                        .add_modifier(Modifier::BOLD),
                                ),
                                Span::styled(
                                    format!("{badge:<12} "),
                                    Style::default().fg(badge_color).bg(row_bg),
                                ),
                                Span::styled(
                                    truncate(addr, addr_w),
                                    Style::default().fg(t.text_muted).bg(row_bg),
                                ),
                            ];
                            if let Some(err) = peer.error.as_deref().filter(|_| !peer.connected) {
                                peer_spans.push(Span::styled(
                                    format!("  {}", truncate(err, 48)),
                                    Style::default().fg(t.warning).bg(row_bg),
                                ));
                            }
                            if let Some(auth_env) = state.host_auth_envs.get(&peer.host.id) {
                                peer_spans.push(Span::styled(
                                    format!("  [auth: {auth_env}]"),
                                    Style::default().fg(t.accent_secondary).bg(row_bg),
                                ));
                            }
                            lines.push(Line::from(peer_spans).style(Style::default().bg(row_bg)));
                            if peer.bots.is_empty() {
                                lines.push(Line::from(Span::styled(
                                    "       (no remote bots)",
                                    Style::default().fg(t.text_muted),
                                )));
                            }
                        }
                        HostBrowseRow::RemoteBot { peer_idx, bot_idx } => {
                            let Some(bot) = peers.get(peer_idx).and_then(|p| p.bots.get(bot_idx))
                            else {
                                continue;
                            };
                            lines.push(
                                Line::from(vec![
                                    Span::styled(cursor, Style::default().fg(t.text).bg(row_bg)),
                                    Span::styled(
                                        "   └─ ",
                                        Style::default().fg(t.border_focus).bg(row_bg),
                                    ),
                                    Span::styled(
                                        bot.name.clone(),
                                        Style::default()
                                            .fg(if is_sel { t.text } else { t.accent_secondary })
                                            .bg(row_bg)
                                            .add_modifier(if is_sel {
                                                Modifier::BOLD
                                            } else {
                                                Modifier::empty()
                                            }),
                                    ),
                                    Span::styled(
                                        format!(" ({})", engine_short_tag(bot.engine)),
                                        Style::default().fg(t.text_muted).bg(row_bg),
                                    ),
                                ])
                                .style(Style::default().bg(row_bg)),
                            );
                        }
                    }
                }
            }
            let view_h = layout[0].height as usize;
            let scroll_top = if view_h > 0 && selected_line >= view_h {
                selected_line + 1 - view_h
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
                    "Enter stream   s message   t auth   a add   d remove   r refresh   Esc close",
                    t,
                )),
                layout[1],
            );
        }
        HostsModalMode::AddHost {
            name,
            ws_url,
            tailscale_name,
            auth_token_env,
            field,
        } => {
            let lines = vec![
                Line::from(""),
                Line::from(Span::styled(
                    "  Add Tailscale Peer",
                    Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                )),
                Line::from(""),
                modal_field("Name", name, *field == 0, t),
                Line::from(""),
                modal_field("WS URL", ws_url, *field == 1, t),
                Line::from(""),
                modal_field("Tailscale", tailscale_name, *field == 2, t),
                Line::from(""),
                modal_field("Auth Env", auth_token_env, *field == 3, t),
                Line::from(""),
                Line::from(Span::styled(
                    "  Optional env var holding Bearer token for remote peer authentication.",
                    Style::default().fg(t.text_muted),
                )),
            ];
            frame.render_widget(Paragraph::new(lines), layout[0]);
            frame.render_widget(
                Paragraph::new(modal_hint("Tab next   Enter add   Esc back", t)),
                layout[1],
            );
        }
        HostsModalMode::SetAuth {
            host_name,
            auth_token_env,
            ..
        } => {
            let lines = vec![
                Line::from(""),
                Line::from(Span::styled(
                    format!("  Remote Host Auth — {host_name}"),
                    Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                )),
                Line::from(""),
                modal_field("Auth Env", auth_token_env, true, t),
                Line::from(""),
                Line::from(Span::styled(
                    "  Env var holding Bearer token (leave empty and press Enter to clear).",
                    Style::default().fg(t.text_muted),
                )),
            ];
            frame.render_widget(Paragraph::new(lines), layout[0]);
            frame.render_widget(
                Paragraph::new(modal_hint("Enter save   Esc back", t)),
                layout[1],
            );
        }
        HostsModalMode::SendMessage {
            host_name,
            bot_name,
            text,
            field,
        } => {
            let lines = vec![
                Line::from(""),
                Line::from(Span::styled(
                    format!("  Send to {host_name}"),
                    Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                )),
                Line::from(""),
                modal_field("Bot", bot_name, *field == 0, t),
                Line::from(""),
                modal_field("Message", text, *field == 1, t),
            ];
            frame.render_widget(Paragraph::new(lines), layout[0]);
            frame.render_widget(
                Paragraph::new(modal_hint("Tab next   Enter send   Esc back", t)),
                layout[1],
            );
        }
    }
}
