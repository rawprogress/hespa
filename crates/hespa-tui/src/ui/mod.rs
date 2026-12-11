//! Architectural Ratatui renderer for Hespa featuring borderless Linear/Vercel Neutral
//! surface elevation, 60 FPS synchronized motion, 4-phase HESPA startup intro,
//! Sidebar Workspace Dock, Full-Canvas Workspace Views, dimmed-scrim floating dialogs,
//! editorial chat & diff cards, and full mouse + macOS-native keyboard ergonomics.

mod chat;
mod chat_tasks;
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod cockpit_tests;
mod composer;
mod header;
mod modals_catalog;
mod modals_channels;
mod modals_cockpit;
mod modals_config;
mod modals_core;
mod modals_devices;
mod modals_endpoint;
mod modals_evo;
mod modals_hub;
mod modals_identity;
mod modals_maintenance;
mod modals_pager;
mod modals_playbooks;
mod modals_prompts;
mod modals_tasks;
mod modals_update;
mod modals_v03;
mod modals_v04;
mod readiness;
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod screenshot_tests;
mod sidebar;
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod snapshot_tests;
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
pub(crate) mod widgets;

use hespa_proto::Attachment;
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders};

use crate::app::{
    AppState, COMPOSER_MAX_VISIBLE_LINES, Modal, engine_short_tag, format_file_size,
    layout_composer,
};
use crate::fx::{IntroContext, apply_diagonal_sweep, render_intro_overlay};
use crate::theme::Theme;

pub use chat::build_chat_lines;
pub use sidebar::SIDEBAR_WIDTH;

pub(crate) const SPINNER_FRAMES: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// Minimum terminal width at which the sidebar is shown automatically.
pub const SIDEBAR_MIN_WIDTH: u16 = 88;

/// Renders the entire Hespa workspace frame, applies post-FX motion passes, and updates
/// mouse hit-test metrics on `state`.
pub fn draw(frame: &mut Frame<'_>, state: &AppState) {
    let theme = &state.theme;
    let area = frame.area();
    state.last_terminal_size.set((area.width, area.height));
    state.last_floating_modal_rect.set(Rect::default());

    frame.render_widget(Block::default().style(Style::default().bg(theme.bg)), area);

    let show_sidebar = state.sidebar_visible && area.width >= SIDEBAR_MIN_WIDTH;

    let main_col = if show_sidebar {
        let body = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Length(SIDEBAR_WIDTH), Constraint::Min(40)])
            .split(area);

        state.last_sidebar_area.set(body[0]);
        sidebar::draw_sidebar(frame, body[0], state);
        body[1]
    } else {
        state.last_sidebar_area.set(Rect::default());
        state.last_sidebar_agents_area.set(Rect::default());
        state.last_sidebar_new_bot_rect.set(Rect::default());
        state.last_sidebar_new_wt_rect.set(Rect::default());
        area
    };

    let notice_h = u16::from(state.visible_version_notice().is_some() && main_col.height >= 16);
    let right_stack = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),        // Calm 2-row architectural header + hairline
            Constraint::Length(notice_h), // One-line TUI ↔ daemon version-mismatch notice
            Constraint::Min(8),           // Main workspace canvas (Chat OR Full-Canvas View)
            Constraint::Length(1),        // Quiet contextual footer
        ])
        .split(main_col);

    header::draw_header(frame, right_stack[0], state, show_sidebar);
    if notice_h > 0 {
        modals_update::draw_version_notice(frame, right_stack[1], state);
    } else {
        state.last_version_notice_rect.set(Rect::default());
        state.last_version_notice_dismiss_rect.set(Rect::default());
    }

    if state.modal.is_full_canvas() {
        modals_core::draw_full_canvas_view(frame, right_stack[2], state);
    } else {
        draw_main_pane(frame, right_stack[2], state);
    }

    // Crisp 150ms diagonal luminance reveal sweep when switching workspace views.
    if let Some(sweep) = &state.motion.view_sweep
        && state.motion.animations_enabled
    {
        apply_diagonal_sweep(frame.buffer_mut(), right_stack[2], theme, sweep.progress());
    }

    composer::draw_footer(frame, right_stack[3], state);

    // True floating dialogs render over a smooth 55%-dimmed backdrop scrim.
    if state.modal != Modal::None && !state.modal.is_full_canvas() {
        modals_core::draw_modal(frame, area, state);
    } else if state.modal == Modal::None
        && let Some(overlay) = &state.btw_overlay
    {
        modals_v04::draw_btw_overlay(frame, area, overlay, state);
    }

    // Jellyfish + HESPA startup intro sequence morphing seamlessly into the live rendered UI.
    if let Some(intro) = &state.motion.intro {
        let ctx = IntroContext {
            version: state.daemon_version.clone(),
            host_name: state.host_name.clone(),
            connected: state.connected,
            demo_mode: state.demo_mode,
            engines: state
                .effective_engines()
                .iter()
                .map(|e| (engine_short_tag(e.engine).to_owned(), e.available))
                .collect(),
            sidebar_width: if show_sidebar { SIDEBAR_WIDTH } else { 0 },
            color_caps: state.color_caps,
        };
        render_intro_overlay(frame.buffer_mut(), area, intro, theme, &ctx);
    }
}

fn draw_main_pane(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let has_perm = state.active_pending_permission().is_some();
    let perm_height = if has_perm { 4 } else { 0 };
    let dock_height = composer::goal_loop_dock_height(state);
    let attach_height = if state.pending_attachments.is_empty() {
        0
    } else {
        1
    };
    let status_strip_height = if state.active_bot().is_some() { 1 } else { 0 };
    let composer_inner_w = area.width.saturating_sub(6).max(1) as usize;
    let composer_visual_lines =
        layout_composer(&state.composer, state.composer_cursor, composer_inner_w)
            .lines
            .len();
    let composer_lines = composer_visual_lines.clamp(1, COMPOSER_MAX_VISIBLE_LINES) as u16;
    let composer_height = composer_lines + 2;

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(6),
            Constraint::Length(perm_height),
            Constraint::Length(dock_height),
            Constraint::Length(attach_height),
            Constraint::Length(status_strip_height),
            Constraint::Length(composer_height),
        ])
        .split(area);

    chat::draw_chat(frame, chunks[0], state);
    if has_perm {
        modals_prompts::draw_prompt_bar(frame, chunks[1], state);
    } else {
        state.last_permission_action_hits.borrow_mut().clear();
        state.last_prompt_bar_area.set(Rect::default());
    }
    if dock_height > 0 {
        composer::draw_goal_loop_dock(frame, chunks[2], state);
    }
    if attach_height > 0 {
        composer::draw_attachment_pills(frame, chunks[3], state);
    } else {
        state.last_attachment_strip_area.set(Rect::default());
        state.last_attachment_remove_bounds.borrow_mut().clear();
    }
    if status_strip_height > 0 {
        composer::draw_composer_status_strip(frame, chunks[4], state);
    } else {
        state.last_status_strip_area.set(Rect::default());
    }
    composer::draw_composer(frame, chunks[5], state);

    // Floating inline `@` ContextRef or `/` Slash-Command autocomplete popup above the composer.
    if state.modal == Modal::None && state.permission_reject.is_none() {
        let popup_anchor_y = if attach_height > 0 {
            chunks[3].y
        } else if status_strip_height > 0 {
            chunks[4].y
        } else {
            chunks[5].y
        };
        if state.context_ref_popup_active() {
            composer::draw_context_ref_popup(frame, area, popup_anchor_y, state);
        } else if state.slash_popup_active() {
            composer::draw_slash_popup(frame, area, popup_anchor_y, state);
        }
    }
}

pub(crate) fn modal_block<'a>(title: &'a str, theme: &Theme) -> Block<'a> {
    Block::default()
        .title(Span::styled(
            format!(" {title} "),
            Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme.border_focus))
        .style(Style::default().bg(theme.surface_elevated))
}

pub(crate) fn modal_field(label: &str, value: &str, active: bool, theme: &Theme) -> Line<'static> {
    let marker = if active { " ▎ " } else { "   " };
    let val_style = if active {
        Style::default()
            .fg(theme.text)
            .bg(theme.surface_active)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.text)
    };
    Line::from(vec![
        Span::styled(marker, Style::default().fg(theme.text)),
        Span::styled(
            format!("{label:<14}"),
            Style::default().fg(if active { theme.text } else { theme.text_muted }),
        ),
        Span::styled(
            if active {
                format!(" {value}▏ ")
            } else {
                format!(" {value} ")
            },
            val_style,
        ),
    ])
}

pub(crate) fn modal_selector(
    label: &str,
    value: &str,
    active: bool,
    theme: &Theme,
) -> Line<'static> {
    let marker = if active { " ▎ " } else { "   " };
    let val_style = if active {
        Style::default()
            .fg(theme.text)
            .bg(theme.surface_active)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.accent_secondary)
    };
    Line::from(vec![
        Span::styled(marker, Style::default().fg(theme.text)),
        Span::styled(
            format!("{label:<14}"),
            Style::default().fg(if active { theme.text } else { theme.text_muted }),
        ),
        Span::styled(format!(" ◀ {value} ▶ "), val_style),
    ])
}

pub(crate) fn modal_hint(text: &str, theme: &Theme) -> Line<'static> {
    Line::from(Span::styled(
        format!("  {text}"),
        Style::default().fg(theme.text_muted),
    ))
}

pub(crate) fn help_row(key: &str, desc: &str, theme: &Theme) -> Line<'static> {
    Line::from(vec![
        Span::styled(
            format!("  {key:<20}"),
            Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
        ),
        Span::styled(desc.to_owned(), Style::default().fg(theme.text_muted)),
    ])
}

pub(crate) fn bot_name_for(state: &AppState, bot_id: uuid::Uuid) -> &str {
    state
        .bots
        .iter()
        .find(|b| b.id == bot_id)
        .map_or("bot", |b| b.name.as_str())
}

pub(crate) fn centered_rect(max_w: u16, max_h: u16, area: Rect) -> Rect {
    let w = max_w.min(area.width.saturating_sub(2).max(1));
    let h = max_h.min(area.height.saturating_sub(2).max(1));
    Rect {
        x: area.x.saturating_add(area.width.saturating_sub(w) / 2),
        y: area.y.saturating_add(area.height.saturating_sub(h) / 2),
        width: w,
        height: h,
    }
}

pub(crate) fn attachment_label(att: &Attachment) -> String {
    let name = att.filename();
    match att {
        Attachment::File { size_bytes, .. } if *size_bytes > 0 => {
            let size = format_file_size(*size_bytes);
            format!("{} · {size}", truncate(name, 20))
        }
        _ => truncate(name, 26),
    }
}

pub(crate) fn attachment_chip_label(att: &Attachment) -> String {
    let icon = if att.is_image() { "🖼" } else { "📎" };
    format!("{icon} {}", attachment_label(att))
}

pub(crate) fn summarize_tool_input(name: &str, input: &serde_json::Value) -> String {
    let target = input
        .get("command")
        .or_else(|| input.get("file_path"))
        .or_else(|| input.get("path"))
        .or_else(|| input.get("pattern"))
        .or_else(|| input.get("query"))
        .and_then(|v| v.as_str());
    match target {
        Some(t) => truncate(t, 56),
        None => name.to_owned(),
    }
}

pub(crate) fn format_compact_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

pub(crate) fn truncate(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_owned();
    }
    let keep = max_chars.saturating_sub(1);
    let mut out: String = s.chars().take(keep).collect();
    out.push('…');
    out
}
