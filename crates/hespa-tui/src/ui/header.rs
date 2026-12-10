//! Calm 2-row architectural topbar with active workspace breadcrumbs, pulsing live status,
//! compact sub-cell quota gauge, clickable `[⌘K]` command trigger, and narrow-mode fallback nav.

use hespa_proto::{SandboxMode, SessionStatus};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use super::modals_update::update_badge_span;
use super::widgets::{draw_hairline_h, fill_surface, render_mini_gauge};
use super::{SPINNER_FRAMES, truncate};
use crate::app::{AppState, NavPillHit, TopNavTab, engine_short_tag};
use crate::fx::{apply_shimmer_band, pulse_color};

/// Renders the calm contextual header (`height = 2`: Row 0 content, Row 1 subtle hairline).
pub(super) fn draw_header(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    sidebar_shown: bool,
) {
    state.last_header_area.set(area);
    let t = &state.theme;
    fill_surface(frame, area, t.bg);
    if area.height == 0 || area.width == 0 {
        return;
    }

    let top_row = Rect {
        x: area.x,
        y: area.y,
        width: area.width,
        height: 1,
    };

    let mut left_spans: Vec<Span<'static>> = Vec::new();
    let mut cursor_x = top_row.x;

    // Leading gutter.
    push_span(&mut left_spans, &mut cursor_x, Span::raw("  "));

    // When the sidebar is hidden (narrow terminal < 88 cols), keep brand, clickable active bot
    // switcher pill, and compact clickable nav here.
    state.last_header_bot_pill_rect.set(Rect::default());
    if !sidebar_shown {
        let conn_color = pulse_color(
            if state.connected { t.success } else { t.danger },
            t.bg,
            state.motion.clock_ms,
            state.motion.animations_enabled && state.connected,
        );
        push_span(
            &mut left_spans,
            &mut cursor_x,
            Span::styled(
                "◆ HESPA",
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            ),
        );
        push_span(&mut left_spans, &mut cursor_x, Span::raw(" "));
        push_span(
            &mut left_spans,
            &mut cursor_x,
            Span::styled(
                if state.connected { "●" } else { "○" },
                Style::default().fg(conn_color),
            ),
        );
        if let Some(bot) = state.active_bot() {
            push_span(&mut left_spans, &mut cursor_x, Span::raw("  "));
            let bot_pill = format!(" @{} ▾ ", truncate(&bot.name, 12));
            let (bs, be) = push_span(
                &mut left_spans,
                &mut cursor_x,
                Span::styled(
                    bot_pill,
                    Style::default()
                        .fg(t.text)
                        .bg(t.surface_elevated)
                        .add_modifier(Modifier::BOLD),
                ),
            );
            state.last_header_bot_pill_rect.set(Rect {
                x: bs,
                y: top_row.y,
                width: be.saturating_sub(bs),
                height: 1,
            });
        }
        push_span(
            &mut left_spans,
            &mut cursor_x,
            Span::styled(" │ ", Style::default().fg(t.border)),
        );

        let active_tab = state.active_top_nav_tab();
        let mut hits = Vec::new();
        for &tab in &[
            TopNavTab::Chat,
            TopNavTab::NeedsYou,
            TopNavTab::Kanban,
            TopNavTab::Playbooks,
            TopNavTab::Memory,
            TopNavTab::Jobs,
            TopNavTab::Inbox,
        ] {
            let is_active = active_tab == Some(tab);
            let waiting = state.needs_you_count();
            let label = if tab == TopNavTab::NeedsYou && waiting > 0 {
                format!(" {} {waiting} ", tab.label())
            } else {
                format!(" {} ", tab.label())
            };
            let w = UnicodeWidthStr::width(label.as_str()) as u16;
            if cursor_x.saturating_add(w).saturating_add(16)
                > top_row.x.saturating_add(top_row.width)
            {
                break;
            }
            let style = if is_active {
                Style::default()
                    .fg(t.text)
                    .bg(t.surface_active)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(t.text_muted)
            };
            let (xs, xe) = push_span(&mut left_spans, &mut cursor_x, Span::styled(label, style));
            hits.push(NavPillHit {
                rect: Rect {
                    x: xs,
                    y: top_row.y,
                    width: xe.saturating_sub(xs),
                    height: 1,
                },
                tab,
            });
            push_span(&mut left_spans, &mut cursor_x, Span::raw(" "));
        }
        *state.last_nav_pills.borrow_mut() = hits;
    } else if let Some(view_title) = state.modal.workspace_title() {
        // Full-Canvas Workspace View breadcrumb.
        push_span(
            &mut left_spans,
            &mut cursor_x,
            Span::styled(
                "◆ ",
                Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
            ),
        );
        push_span(
            &mut left_spans,
            &mut cursor_x,
            Span::styled(
                view_title.to_owned(),
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            ),
        );
        if let Some(sub) = workspace_sub_breadcrumb(state) {
            push_span(
                &mut left_spans,
                &mut cursor_x,
                Span::styled("  /  ", Style::default().fg(t.border_focus)),
            );
            push_span(
                &mut left_spans,
                &mut cursor_x,
                Span::styled(sub, Style::default().fg(t.text_muted)),
            );
        }
    } else if let Some((host, bot_name, _)) = &state.active_remote {
        push_span(
            &mut left_spans,
            &mut cursor_x,
            Span::styled(
                "⇄ ",
                Style::default()
                    .fg(t.accent_secondary)
                    .add_modifier(Modifier::BOLD),
            ),
        );
        push_span(
            &mut left_spans,
            &mut cursor_x,
            Span::styled(
                format!("remote {bot_name}@{host}"),
                Style::default()
                    .fg(t.accent_secondary)
                    .add_modifier(Modifier::BOLD),
            ),
        );
    } else if let Some(bot) = state.active_bot() {
        let is_running = state
            .active_session()
            .is_some_and(|s| s.status == SessionStatus::Running);
        let lead = if is_running {
            SPINNER_FRAMES[(state.tick as usize) % SPINNER_FRAMES.len()]
        } else {
            "◆"
        };
        let lead_color = if is_running {
            t.accent_secondary
        } else {
            t.accent
        };
        push_span(
            &mut left_spans,
            &mut cursor_x,
            Span::styled(format!("{lead} "), Style::default().fg(lead_color)),
        );
        push_span(
            &mut left_spans,
            &mut cursor_x,
            Span::styled(
                truncate(&bot.name, 20),
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            ),
        );
        if let Some(sess) = state.active_session() {
            push_span(
                &mut left_spans,
                &mut cursor_x,
                Span::styled("  /  ", Style::default().fg(t.border_focus)),
            );
            push_span(
                &mut left_spans,
                &mut cursor_x,
                Span::styled(truncate(&sess.title, 26), Style::default().fg(t.text_muted)),
            );
            if sess.worktree_path.is_some() {
                push_span(&mut left_spans, &mut cursor_x, Span::raw("  "));
                push_span(
                    &mut left_spans,
                    &mut cursor_x,
                    Span::styled(
                        " ⎇ worktree ",
                        Style::default()
                            .fg(t.accent_secondary)
                            .bg(t.surface_elevated),
                    ),
                );
            }
        }
        push_span(&mut left_spans, &mut cursor_x, Span::raw("  "));
        push_span(
            &mut left_spans,
            &mut cursor_x,
            Span::styled(
                format!(" {} ", engine_short_tag(bot.engine)),
                Style::default().fg(t.text_muted).bg(t.surface),
            ),
        );
        if let Some(sb) = state.bot_sandboxes.get(&bot.id)
            && sb.mode != SandboxMode::Off
        {
            push_span(&mut left_spans, &mut cursor_x, Span::raw(" "));
            let badge = if sb.network_none {
                format!(" {} · net:off ", sb.mode.as_str())
            } else {
                format!(" {} ", sb.mode.as_str())
            };
            let badge_fg = if sb.network_none {
                t.warning
            } else {
                t.accent_secondary
            };
            push_span(
                &mut left_spans,
                &mut cursor_x,
                Span::styled(badge, Style::default().fg(badge_fg).bg(t.surface_elevated)),
            );
        }
    } else {
        push_span(
            &mut left_spans,
            &mut cursor_x,
            Span::styled(
                "◆ Workspace",
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            ),
        );
    }

    // Right-aligned live status badges & `[⌘K]` trigger.
    let mut right_spans: Vec<Span<'static>> = Vec::new();
    if let Some((host, bot_name, _)) = &state.active_remote
        && !sidebar_shown
    {
        right_spans.push(Span::styled(
            format!("remote {bot_name}@{host}  "),
            Style::default()
                .fg(t.accent_secondary)
                .add_modifier(Modifier::BOLD),
        ));
    }

    if !state.mouse_capture_enabled {
        right_spans.push(Span::styled(
            " mouse off ",
            Style::default().fg(t.warning).bg(t.surface_elevated),
        ));
        right_spans.push(Span::raw(" "));
    }

    // The active bot's engine limits first (highest current window), then the last
    // limit any engine reported.
    let active_engine_pct = state.active_bot().and_then(|bot| {
        state
            .quota_stats
            .as_ref()?
            .engines
            .iter()
            .find(|e| e.engine == bot.engine)?
            .max_used_pct()
            .map(f64::round)
    });
    let util_pct = active_engine_pct
        .or_else(|| {
            state
                .last_rate_limit
                .as_ref()
                .and_then(|rl| rl.utilization.map(|u| (u * 100.0).round()))
        })
        .or_else(|| {
            state
                .quota_stats
                .as_ref()
                .and_then(|q| q.utilization_pct.map(f64::round))
        });

    if let Some(pct) = util_pct {
        let color = if pct >= 85.0 {
            t.danger
        } else if pct >= 60.0 {
            t.warning
        } else {
            t.success
        };
        if area.width >= 96 {
            right_spans.extend(render_mini_gauge(pct / 100.0, 6, color, t.border));
            right_spans.push(Span::raw(" "));
        }
        right_spans.push(Span::styled(
            format!("quota {pct:.0}%"),
            Style::default().fg(color),
        ));
        right_spans.push(Span::raw("  "));
    }

    // Subtle self-update badge (`↑ v0.5.0`, `updating…`, `! update failed`).
    let update_badge = update_badge_span(state);
    let update_badge_w = update_badge
        .as_ref()
        .map_or(0, |b| UnicodeWidthStr::width(b.content.as_ref()) as u16);
    let mut update_badge_offset: Option<u16> = None;
    if let Some(badge) = update_badge {
        update_badge_offset = Some(
            right_spans
                .iter()
                .map(|s| UnicodeWidthStr::width(s.content.as_ref()) as u16)
                .sum(),
        );
        right_spans.push(badge);
        right_spans.push(Span::raw(" "));
    }

    if state.demo_mode {
        right_spans.push(Span::styled(
            " DEMO ",
            Style::default()
                .fg(t.bg)
                .bg(t.warning)
                .add_modifier(Modifier::BOLD),
        ));
        right_spans.push(Span::raw(" "));
    }

    let palette_label = " ⌘K ";
    let palette_w = UnicodeWidthStr::width(palette_label) as u16;
    right_spans.push(Span::styled(
        palette_label,
        Style::default()
            .fg(t.text_muted)
            .bg(t.surface_elevated)
            .add_modifier(Modifier::BOLD),
    ));
    right_spans.push(Span::raw(" "));

    let mut right_w: u16 = right_spans
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()) as u16)
        .sum();
    let area_end = top_row.x.saturating_add(top_row.width);

    // Context meter of the active session, shown only when it fits next to the badges.
    let ctx_spans = context_meter_spans(state, area.width);
    let ctx_w: u16 = ctx_spans
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()) as u16)
        .sum();
    if ctx_w > 0
        && cursor_x
            .saturating_add(right_w)
            .saturating_add(ctx_w)
            .saturating_add(1)
            <= area_end
    {
        right_spans.splice(0..0, ctx_spans);
        right_w = right_w.saturating_add(ctx_w);
        update_badge_offset = update_badge_offset.map(|o| o.saturating_add(ctx_w));
    }

    // Config problems the daemon reported (`/config-issues` lists them); lowest
    // priority, so shown only when it still fits.
    if !state.config_issues.is_empty() {
        let label = format!(" ! {} config ", state.config_issues.len());
        let badge_w = UnicodeWidthStr::width(label.as_str()) as u16 + 1;
        if cursor_x
            .saturating_add(right_w)
            .saturating_add(badge_w)
            .saturating_add(1)
            <= area_end
        {
            right_spans.splice(
                0..0,
                [
                    Span::styled(label, Style::default().fg(t.warning).bg(t.surface_elevated)),
                    Span::raw(" "),
                ],
            );
            right_w = right_w.saturating_add(badge_w);
            update_badge_offset = update_badge_offset.map(|o| o.saturating_add(badge_w));
        }
    }

    if cursor_x.saturating_add(right_w).saturating_add(1) <= area_end {
        let pad = area_end.saturating_sub(cursor_x.saturating_add(right_w));
        if pad > 0 {
            left_spans.push(Span::raw(" ".repeat(usize::from(pad))));
        }
        let right_x = area_end.saturating_sub(right_w);
        state
            .last_header_update_rect
            .set(match update_badge_offset {
                Some(offset) => Rect {
                    x: right_x.saturating_add(offset),
                    y: top_row.y,
                    width: update_badge_w,
                    height: 1,
                },
                None => Rect::default(),
            });
        // Record exact clickable rect for `[⌘K]`.
        let pal_x = area_end.saturating_sub(palette_w.saturating_add(1));
        state.last_header_palette_rect.set(Rect {
            x: pal_x,
            y: top_row.y,
            width: palette_w,
            height: 1,
        });
        left_spans.extend(right_spans);
    } else {
        state.last_header_palette_rect.set(Rect::default());
        state.last_header_update_rect.set(Rect::default());
    }

    frame.render_widget(
        Paragraph::new(Line::from(left_spans)).style(Style::default().bg(t.bg)),
        top_row,
    );

    // Subtle shimmer accent on breadcrumb when active agent is running.
    let is_running = state.modal == crate::app::Modal::None
        && state
            .active_session()
            .is_some_and(|s| s.status == SessionStatus::Running);
    if is_running && state.motion.animations_enabled {
        let shimmer_w = top_row.width.min(36);
        apply_shimmer_band(
            frame.buffer_mut(),
            Rect {
                x: top_row.x.saturating_add(2),
                y: top_row.y,
                width: shimmer_w,
                height: 1,
            },
            t.shimmer_peak,
            state.motion.clock_ms,
        );
    }

    if area.height >= 2 {
        draw_hairline_h(
            frame,
            Rect {
                x: area.x,
                y: area.y.saturating_add(1),
                width: area.width,
                height: 1,
            },
            t.border,
            t.bg,
        );
    }
}

/// `ctx 42%` (plus a mini gauge and token counts on wide terminals) for the active
/// session's engine context-window fill; empty when unknown.
fn context_meter_spans(state: &AppState, width: u16) -> Vec<Span<'static>> {
    let t = &state.theme;
    let Some(ctx) = state.active_session().and_then(|s| s.context) else {
        return Vec::new();
    };
    let Some(pct) = ctx.percent() else {
        return Vec::new();
    };
    let color = if pct >= 85 {
        t.danger
    } else if pct >= 60 {
        t.warning
    } else {
        t.text_muted
    };
    let mut spans = Vec::new();
    if width >= 150 {
        spans.extend(render_mini_gauge(
            f64::from(pct) / 100.0,
            6,
            color,
            t.border,
        ));
        spans.push(Span::raw(" "));
    }
    let label = if width >= 132 {
        format!(
            "ctx {pct}% {}/{}",
            hespa_proto::compact_token_count(ctx.used_tokens),
            hespa_proto::compact_token_count(ctx.window_tokens)
        )
    } else {
        format!("ctx {pct}%")
    };
    spans.push(Span::styled(label, Style::default().fg(color)));
    spans.push(Span::raw("  "));
    spans
}

fn workspace_sub_breadcrumb(state: &AppState) -> Option<String> {
    match &state.modal {
        crate::app::Modal::Kanban { .. } => {
            let open = if let Some(board) = &state.kanban_board_filter {
                state
                    .kanban_tasks
                    .iter()
                    .filter(|t| t.board == *board && t.status.is_open())
                    .count()
            } else {
                state.effective_kanban_open_count()
            };
            let label = state.kanban_board_filter.as_deref().unwrap_or("all boards");
            Some(format!("{label} · {open} open"))
        }
        crate::app::Modal::Playbooks { .. } => {
            Some(experimental_crumb(state.active_playbook.as_deref()))
        }
        crate::app::Modal::Evolution { .. } => Some(experimental_crumb(Some(&format!(
            "{} active · {} frontier",
            state.evolution_summary.active_skills, state.evolution_summary.frontier_variants
        )))),
        crate::app::Modal::DiffView { title, .. } => Some(truncate(title, 28)),
        crate::app::Modal::Memory { .. } => Some(format!("{} facts", state.memory_facts.len())),
        crate::app::Modal::Rooms { .. } => Some(experimental_crumb(Some(&format!(
            "{} rooms",
            state.rooms.len()
        )))),
        crate::app::Modal::Jobs { .. } => Some(format!("{} jobs", state.jobs.len())),
        crate::app::Modal::Hooks { .. } => Some(format!("{} hooks", state.hooks.len())),
        crate::app::Modal::Postfach { .. } => {
            let unread = state.unread_inbox_count();
            Some(format!("{unread} unread"))
        }
        _ => None,
    }
}

/// Breadcrumb for features that are shipped but still experimental (Playbooks, Evolution,
/// War-Rooms), so users know their behavior may change.
fn experimental_crumb(detail: Option<&str>) -> String {
    match detail.map(str::trim).filter(|d| !d.is_empty()) {
        Some(d) => format!("experimental · {d}"),
        None => "experimental".to_owned(),
    }
}

fn push_span(
    spans: &mut Vec<Span<'static>>,
    cursor_x: &mut u16,
    span: Span<'static>,
) -> (u16, u16) {
    let start = *cursor_x;
    let w = UnicodeWidthStr::width(span.content.as_ref()) as u16;
    *cursor_x = cursor_x.saturating_add(w);
    spans.push(span);
    (start, *cursor_x)
}
