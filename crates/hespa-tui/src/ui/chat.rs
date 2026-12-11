//! Chat transcript renderer with individual clickable tool cards & thought blocks,
//! polished empty-chat quick actions, exact pre-wrapped scrolling, and scrollbar.

use std::collections::{HashMap, HashSet};

use hespa_proto::{EngineKind, EventPayload, GoalStatus, SessionStatus};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState};

use super::chat_tasks::{
    TaskIndex, TaskListPlacement, has_running_agent, push_agent_card, push_image_entries,
    push_orphan_step, push_task_finished_line, push_task_list, push_task_started_line,
};
use super::widgets::fill_surface;
use super::{SPINNER_FRAMES, attachment_label, summarize_tool_input};
use crate::app::{
    AppState, ChatCacheKey, ChatHighlight, ChatRowTarget, EmptyChatAction, Focus, JumpTarget,
    format_file_size, is_agent_tool,
};
use crate::fx::apply_shimmer_band;
use crate::markdown::{WrapMeta, render_markdown_rich_with_copied, wrap_lines_with_meta};

/// Builds logical (unwrapped) chat transcript lines for the active session.
pub fn build_chat_lines(state: &AppState) -> Vec<Line<'static>> {
    build_chat_entries(state)
        .into_iter()
        .map(|(line, _)| line)
        .collect()
}

/// Clickable "… +N more lines" row shown under a preview that hides `hidden` lines.
fn more_lines_entry(
    hidden: usize,
    rail: &'static str,
    target: ChatRowTarget,
    state: &AppState,
) -> (Line<'static>, Option<ChatRowTarget>) {
    let t = &state.theme;
    let noun = if hidden == 1 { "line" } else { "lines" };
    (
        Line::from(vec![
            Span::styled(rail, Style::default().fg(t.border)),
            Span::styled(
                format!("… +{hidden} more {noun}"),
                Style::default().fg(t.accent_secondary),
            ),
            Span::styled(
                "  · click or o for full output",
                Style::default().fg(t.text_muted),
            ),
        ]),
        Some(target),
    )
}

/// Builds logical chat lines paired with optional click hit-test targets.
pub(super) fn build_chat_entries(state: &AppState) -> Vec<(Line<'static>, Option<ChatRowTarget>)> {
    let (mut entries, hist_blocks, _) = build_history_entries(state, None);
    let (tail, _) = build_live_tail_entries(state, None, hist_blocks.len());
    entries.extend(tail);
    entries
}

/// Builds logical historical chat entries (persisted session events or empty state)
/// along with all extracted fenced code blocks.
/// The third element maps each event `seq` to the index of its first entry.
type HistoryEntries = (
    Vec<(Line<'static>, Option<ChatRowTarget>)>,
    Vec<String>,
    Vec<(i64, usize)>,
);

fn build_history_entries(state: &AppState, wrap_width: Option<usize>) -> HistoryEntries {
    let t = &state.theme;
    let spinner = SPINNER_FRAMES[(state.tick as usize) % SPINNER_FRAMES.len()];
    let mut entries: Vec<(Line<'static>, Option<ChatRowTarget>)> = Vec::new();
    let mut code_blocks: Vec<String> = Vec::new();
    let mut seq_starts: Vec<(i64, usize)> = Vec::new();

    let Some(sid) = state.active_session_id() else {
        push_no_session_empty_state(&mut entries, state);
        return (entries, code_blocks, seq_starts);
    };

    let active_assistant_name = state
        .active_remote
        .as_ref()
        .map(|(_, bot_name, _)| bot_name.as_str())
        .or_else(|| state.active_bot().map(|b| b.name.as_str()))
        .unwrap_or("assistant");

    let has_events = state
        .events_by_session
        .get(&sid)
        .is_some_and(|evs| !evs.is_empty());
    let has_stream = state.stream_buffer.get(&sid).is_some_and(|s| !s.is_empty());
    let has_thinking = state
        .thinking_buffer
        .get(&sid)
        .is_some_and(|s| !s.is_empty());
    let is_running = state
        .active_session()
        .is_some_and(|s| s.status == SessionStatus::Running);
    let is_tool_live = state.active_session().is_some_and(|s| {
        matches!(
            s.status,
            SessionStatus::Running | SessionStatus::WaitingPermission
        )
    });

    if !has_events && !has_stream && !has_thinking && !is_running {
        push_empty_chat_actions(&mut entries, state, active_assistant_name);
        return (entries, code_blocks, seq_starts);
    }

    if let Some(events) = state.events_by_session.get(&sid) {
        let last_turn_boundary = events.iter().rposition(|ev| {
            matches!(
                ev.payload,
                EventPayload::UserMessage { .. } | EventPayload::TurnComplete { .. }
            )
        });
        // Index ToolResult by tool_use_id to render unified ToolCall + ToolResult cards.
        let mut results_by_id: HashMap<&str, (&str, bool)> = HashMap::new();
        for ev in events {
            if let EventPayload::ToolResult {
                tool_use_id,
                content,
                is_error,
            } = &ev.payload
            {
                results_by_id.insert(tool_use_id.as_str(), (content.as_str(), *is_error));
            }
        }
        let mut paired_tool_ids: HashSet<&str> = HashSet::new();
        let task_index = TaskIndex::build(state, sid, events, wrap_width);
        let task_lists = TaskListPlacement::build(events);
        let mut saw_recent_thinking = false;
        let mut in_activity_block = false;
        let engine_tag = state
            .active_bot()
            .map(|b| crate::app::engine_short_tag(b.engine))
            .unwrap_or("claude");

        for (ev_idx, ev) in events.iter().enumerate() {
            seq_starts.push((ev.seq, entries.len()));
            match &ev.payload {
                EventPayload::UserMessage {
                    text, attachments, ..
                } => {
                    saw_recent_thinking = false;
                    in_activity_block = false;
                    // Calm turn separator between previous turn and the next user prompt.
                    if !entries.is_empty() {
                        entries.push((
                            Line::from(Span::styled(
                                "  ────────────────────────────────────────────────────────",
                                Style::default().fg(t.border),
                            )),
                            None,
                        ));
                        entries.push((Line::from(""), None));
                    }

                    let card_bg = t.surface_elevated;
                    let rail_style = Style::default().fg(t.accent_secondary).bg(card_bg);

                    // Top header row inside the elevated User Prompt Card.
                    entries.push((
                        Line::from(vec![
                            Span::styled("  ┃ ", rail_style),
                            Span::styled(
                                " YOU ",
                                Style::default()
                                    .fg(t.bg)
                                    .bg(t.accent_secondary)
                                    .add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(
                                format!("  {} ", ev.ts.format("%H:%M")),
                                Style::default().fg(t.text_muted).bg(card_bg),
                            ),
                        ])
                        .style(Style::default().bg(card_bg)),
                        None,
                    ));
                    // Images show as thumbnails (or caption lines); other files as pills.
                    let mut pill_spans = vec![Span::styled("  ┃  ", rail_style)];
                    for (index, att) in attachments.iter().enumerate() {
                        if let Some(image) =
                            crate::images::ImageRef::from_attachment(sid, ev.seq, index, att)
                        {
                            push_image_entries(
                                &mut entries,
                                t,
                                Some(&state.images),
                                "  ┃  ",
                                rail_style,
                                Style::default().bg(card_bg),
                                &image,
                            );
                            continue;
                        }
                        let label = attachment_label(att);
                        pill_spans.push(Span::styled(
                            format!(" 📎 {label} "),
                            Style::default().fg(t.accent_secondary).bg(t.surface_active),
                        ));
                        pill_spans.push(Span::styled(" ", Style::default().bg(card_bg)));
                    }
                    if pill_spans.len() > 1 {
                        entries.push((
                            Line::from(pill_spans).style(Style::default().bg(card_bg)),
                            None,
                        ));
                    }
                    if !text.is_empty() {
                        for l in text.split('\n') {
                            entries.push((
                                Line::from(vec![
                                    Span::styled("  ┃  ", rail_style),
                                    Span::styled(
                                        l.to_owned(),
                                        Style::default().fg(t.text).bg(card_bg),
                                    ),
                                ])
                                .style(Style::default().bg(card_bg)),
                                None,
                            ));
                        }
                    }
                    // Bottom breathing row inside card + clean blank row separating from AI work/reply.
                    entries.push((
                        Line::from(Span::styled("  ┃", rail_style))
                            .style(Style::default().bg(card_bg)),
                        None,
                    ));
                    entries.push((Line::from(""), None));
                }
                EventPayload::AssistantThinking { text, duration_ms } => {
                    saw_recent_thinking = true;
                    in_activity_block = true;
                    let expanded = state.is_thought_expanded(ev.seq);
                    let arrow = if expanded { "▾" } else { "▸" };
                    let label = match duration_ms {
                        Some(ms) => format!("Thought ({:.1}s)", *ms as f64 / 1000.0),
                        None => "Thought".to_owned(),
                    };
                    let hit = Some(ChatRowTarget::ThoughtBlock(ev.seq));
                    entries.push((
                        Line::from(vec![
                            Span::styled("    │ ", Style::default().fg(t.border)),
                            Span::styled(format!("{arrow} "), Style::default().fg(t.text_muted)),
                            Span::styled(
                                label,
                                Style::default()
                                    .fg(t.text_muted)
                                    .add_modifier(Modifier::ITALIC),
                            ),
                        ]),
                        hit,
                    ));
                    if expanded {
                        let total = text.lines().count();
                        for l in text.lines().take(24) {
                            entries.push((
                                Line::from(vec![
                                    Span::styled("    │   ▎ ", Style::default().fg(t.border)),
                                    Span::styled(
                                        l.to_owned(),
                                        Style::default()
                                            .fg(t.text_muted)
                                            .add_modifier(Modifier::ITALIC),
                                    ),
                                ]),
                                None,
                            ));
                        }
                        if total > 24 {
                            entries.push(more_lines_entry(
                                total - 24,
                                "    │   ▎ ",
                                ChatRowTarget::ThoughtOutput(ev.seq),
                                state,
                            ));
                        }
                    }
                }
                EventPayload::ToolCall {
                    tool_use_id,
                    tool_name,
                    input,
                } => {
                    in_activity_block = true;
                    paired_tool_ids.insert(tool_use_id.as_str());
                    let result = results_by_id.get(tool_use_id.as_str()).copied();
                    let in_active_turn = last_turn_boundary.is_none_or(|b| ev_idx > b);
                    if is_agent_tool(tool_name) {
                        push_agent_card(
                            &mut entries,
                            state,
                            &task_index,
                            tool_use_id,
                            tool_name,
                            input,
                            result,
                            is_tool_live && in_active_turn,
                            spinner,
                        );
                        continue;
                    }
                    let summary = summarize_tool_input(tool_name, input);
                    let expanded = state.is_tool_expanded(tool_use_id);
                    let chevron = if expanded { "▾" } else { "▸" };
                    let (icon, icon_color) = match result {
                        None if is_tool_live && in_active_turn => (spinner, t.accent_secondary),
                        None => ("⊘", t.text_muted),
                        Some((_, false)) => ("✓", t.success),
                        Some((_, true)) => ("✕", t.danger),
                    };

                    let hit = Some(ChatRowTarget::ToolCard(tool_use_id.clone()));
                    let selected = state.selected_tool_id.as_deref() == Some(tool_use_id.as_str());
                    let row_bg = if selected {
                        t.surface_active
                    } else {
                        t.surface
                    };
                    let more_target = ChatRowTarget::ToolOutput(tool_use_id.clone());
                    entries.push((
                        Line::from(vec![
                            Span::styled(
                                if selected { "    ▶ " } else { "    │ " },
                                Style::default()
                                    .fg(if selected { t.accent } else { t.border })
                                    .bg(t.bg),
                            ),
                            Span::styled(
                                format!("{chevron} "),
                                Style::default().fg(t.text_muted).bg(row_bg),
                            ),
                            Span::styled(
                                format!("{icon} "),
                                Style::default()
                                    .fg(icon_color)
                                    .bg(row_bg)
                                    .add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(
                                tool_name.clone(),
                                Style::default()
                                    .fg(t.tool_accent)
                                    .bg(row_bg)
                                    .add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(" · ", Style::default().fg(t.border_focus).bg(row_bg)),
                            Span::styled(
                                format!("{summary} "),
                                Style::default().fg(t.text_muted).bg(row_bg),
                            ),
                        ]),
                        hit,
                    ));

                    if expanded {
                        let diffs = crate::app::tool_diff::tool_file_diffs(
                            tool_name,
                            input,
                            result.map(|(c, _)| c),
                        );
                        if !diffs.is_empty() {
                            // One heading per file when several files changed (MultiEdit,
                            // Codex file_change), then up to 24 diff lines in total.
                            let total: usize = diffs.iter().map(|d| d.lines.len()).sum();
                            let mut shown = 0usize;
                            for diff in &diffs {
                                if shown >= 24 {
                                    break;
                                }
                                if diffs.len() > 1 || !diff.label.is_empty() {
                                    entries.push((
                                        Line::from(vec![
                                            Span::styled(
                                                "    │   ▎ ",
                                                Style::default().fg(t.border),
                                            ),
                                            Span::styled(
                                                diff.heading(),
                                                Style::default()
                                                    .fg(t.text_muted)
                                                    .add_modifier(Modifier::BOLD),
                                            ),
                                        ]),
                                        None,
                                    ));
                                }
                                for l in diff.lines.iter().take(24 - shown) {
                                    use crate::app::tool_diff::DiffLineKind;
                                    let (sign, fg, bg) = match l.kind {
                                        DiffLineKind::Removed => ("-", t.danger, t.diff_del_bg),
                                        DiffLineKind::Added => ("+", t.success, t.diff_add_bg),
                                        DiffLineKind::Context => (" ", t.text_muted, t.code_bg),
                                        DiffLineKind::Hunk => (" ", t.accent_secondary, t.code_bg),
                                    };
                                    entries.push((
                                        Line::from(vec![
                                            Span::styled(
                                                "    │   ▎ ",
                                                Style::default().fg(t.border),
                                            ),
                                            Span::styled(
                                                format!("{sign} {}", l.text),
                                                Style::default().fg(fg).bg(bg),
                                            ),
                                        ]),
                                        None,
                                    ));
                                    shown += 1;
                                }
                            }
                            if total > shown {
                                entries.push(more_lines_entry(
                                    total - shown,
                                    "    │   ▎ ",
                                    more_target.clone(),
                                    state,
                                ));
                            }
                        } else {
                            let pretty = serde_json::to_string_pretty(input).unwrap_or_default();
                            let total = pretty.lines().count();
                            for l in pretty.lines().take(12) {
                                entries.push((
                                    Line::from(vec![
                                        Span::styled("    │   ▎ ", Style::default().fg(t.border)),
                                        Span::styled(
                                            l.to_owned(),
                                            Style::default().fg(t.text_muted).bg(t.code_bg),
                                        ),
                                    ]),
                                    None,
                                ));
                            }
                            if total > 12 {
                                entries.push(more_lines_entry(
                                    total - 12,
                                    "    │   ▎ ",
                                    more_target.clone(),
                                    state,
                                ));
                            }
                        }
                        if let Some((content, false)) = result
                            && !content.trim().is_empty()
                        {
                            let total = content.lines().count();
                            for l in content.lines().take(10) {
                                entries.push((
                                    Line::from(vec![
                                        Span::styled("    │   │ ", Style::default().fg(t.border)),
                                        Span::styled(
                                            l.to_owned(),
                                            Style::default().fg(t.text_muted),
                                        ),
                                    ]),
                                    None,
                                ));
                            }
                            if total > 10 {
                                entries.push(more_lines_entry(
                                    total - 10,
                                    "    │   │ ",
                                    more_target.clone(),
                                    state,
                                ));
                            }
                        }
                    }

                    // Always show error output lines even when collapsed.
                    if let Some((content, true)) = result {
                        let total = content.lines().count();
                        for l in content.lines().take(10) {
                            entries.push((
                                Line::from(vec![
                                    Span::styled("    │   ▎ ", Style::default().fg(t.danger)),
                                    Span::styled(l.to_owned(), Style::default().fg(t.danger)),
                                ]),
                                None,
                            ));
                        }
                        if total > 10 {
                            entries.push(more_lines_entry(
                                total - 10,
                                "    │   ▎ ",
                                more_target,
                                state,
                            ));
                        }
                    }
                }
                EventPayload::ToolResult {
                    tool_use_id,
                    content,
                    is_error,
                } => {
                    if paired_tool_ids.contains(tool_use_id.as_str()) {
                        continue;
                    }
                    if state.is_tool_expanded(tool_use_id) || *is_error {
                        let color = if *is_error { t.danger } else { t.text_muted };
                        let total = content.lines().count();
                        for l in content.lines().take(8) {
                            entries.push((
                                Line::from(vec![
                                    Span::styled("    │   ▎ ", Style::default().fg(color)),
                                    Span::styled(l.to_owned(), Style::default().fg(color)),
                                ]),
                                None,
                            ));
                        }
                        if total > 8 {
                            entries.push(more_lines_entry(
                                total - 8,
                                "    │   ▎ ",
                                ChatRowTarget::ToolOutput(tool_use_id.clone()),
                                state,
                            ));
                        }
                    }
                }
                EventPayload::AssistantText {
                    text,
                    thinking_duration_ms,
                } => {
                    if in_activity_block {
                        entries.push((Line::from(""), None));
                        in_activity_block = false;
                    }
                    let mut hdr = vec![
                        Span::styled(
                            "  ◆ ",
                            Style::default().fg(t.success).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            active_assistant_name.to_owned(),
                            Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                        ),
                        Span::raw("  "),
                        Span::styled(
                            format!(" {engine_tag} "),
                            Style::default().fg(t.text_muted).bg(t.surface),
                        ),
                        Span::styled(
                            format!("  {}", ev.ts.format("%H:%M")),
                            Style::default().fg(t.text_muted),
                        ),
                    ];
                    if !saw_recent_thinking && let Some(ms) = thinking_duration_ms {
                        hdr.push(Span::styled(
                            format!("  ·  thought {:.1}s", *ms as f64 / 1000.0),
                            Style::default().fg(t.text_muted),
                        ));
                    }
                    saw_recent_thinking = false;
                    entries.push((Line::from(hdr), None));
                    entries.push((Line::from(""), None));
                    let base_idx = code_blocks.len();
                    let copied_local = state
                        .active_copied_code_block()
                        .and_then(|g| g.checked_sub(base_idx));
                    let rendered =
                        render_markdown_rich_with_copied(text, t, wrap_width, copied_local);
                    code_blocks.extend(rendered.code_blocks);
                    for (md_line, block_local_idx) in rendered.lines {
                        let target =
                            block_local_idx.map(|local| ChatRowTarget::CodeBlock(base_idx + local));
                        entries.push((md_line, target));
                    }
                    entries.push((Line::from(""), None));
                }
                EventPayload::TurnComplete {
                    usage, is_error, ..
                } => {
                    in_activity_block = false;
                    let status_color = if *is_error { t.danger } else { t.text_muted };
                    let cached_str = if usage.cache_read_tokens >= 1000 {
                        format!("{:.1}k", usage.cache_read_tokens as f64 / 1000.0)
                    } else {
                        usage.cache_read_tokens.to_string()
                    };
                    entries.push((
                        Line::from(Span::styled(
                            format!(
                                "    ┄ {:.1}s · ${:.4} · {}in/{}out · {} cached",
                                usage.duration_ms as f64 / 1000.0,
                                usage.cost_usd,
                                usage.input_tokens,
                                usage.output_tokens,
                                cached_str
                            ),
                            Style::default().fg(status_color),
                        )),
                        None,
                    ));
                    entries.push((Line::from(""), None));
                }
                EventPayload::Error { message } => {
                    entries.push((
                        Line::from(Span::styled(
                            format!("  ✕ {message}"),
                            Style::default().fg(t.danger).add_modifier(Modifier::BOLD),
                        )),
                        None,
                    ));
                    entries.push((Line::from(""), None));
                }
                EventPayload::SystemNotice { message } => {
                    for (idx, l) in message.lines().enumerate() {
                        let prefix = if idx == 0 { "  ◆ " } else { "    " };
                        entries.push((
                            Line::from(Span::styled(
                                format!("{prefix}{l}"),
                                Style::default().fg(t.accent_secondary),
                            )),
                            None,
                        ));
                    }
                    entries.push((Line::from(""), None));
                }
                EventPayload::ContextCompacted {
                    trigger,
                    pre_tokens,
                    post_tokens,
                } => {
                    entries.push((
                        Line::from(vec![
                            Span::styled("  ─── ", Style::default().fg(t.border)),
                            Span::styled(
                                hespa_proto::context_compacted_label(
                                    trigger,
                                    *pre_tokens,
                                    *post_tokens,
                                ),
                                Style::default().fg(t.text_muted),
                            ),
                            Span::styled(" ───", Style::default().fg(t.border)),
                        ]),
                        None,
                    ));
                    entries.push((Line::from(""), None));
                }
                // Ephemeral meter update; shown in the status bar, never in the timeline.
                EventPayload::ContextUsage { .. } => {}
                EventPayload::GoalStatusChanged {
                    status,
                    turns_used,
                    max_turns,
                    detail,
                } => {
                    let color = match status {
                        GoalStatus::Achieved => t.success,
                        GoalStatus::Failed | GoalStatus::Cancelled => t.danger,
                        GoalStatus::Paused => t.warning,
                        GoalStatus::Active => t.accent,
                    };
                    let detail_suffix = if detail.trim().is_empty() {
                        String::new()
                    } else {
                        format!(" · {}", detail.trim())
                    };
                    entries.push((
                        Line::from(vec![
                            Span::styled("  ─── ", Style::default().fg(t.border)),
                            Span::styled(
                                format!("Goal {} ({turns_used}/{max_turns})", status.as_str()),
                                Style::default().fg(color).add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(detail_suffix, Style::default().fg(t.text_muted)),
                        ]),
                        None,
                    ));
                    entries.push((Line::from(""), None));
                }
                EventPayload::LoopTick {
                    tick,
                    max_ticks,
                    detail,
                } => {
                    let cap = if *max_ticks == 0 {
                        "∞".to_owned()
                    } else {
                        max_ticks.to_string()
                    };
                    let detail_suffix = if detail.trim().is_empty() {
                        String::new()
                    } else {
                        format!(" · {}", detail.trim())
                    };
                    entries.push((
                        Line::from(vec![
                            Span::styled("  ─── ", Style::default().fg(t.border)),
                            Span::styled(
                                format!("Loop tick {tick}/{cap}"),
                                Style::default()
                                    .fg(t.accent_secondary)
                                    .add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(detail_suffix, Style::default().fg(t.text_muted)),
                        ]),
                        None,
                    ));
                    entries.push((Line::from(""), None));
                }
                EventPayload::Deliverables { files } => {
                    for image in crate::images::ImageRef::from_deliverables(files) {
                        push_image_entries(
                            &mut entries,
                            t,
                            Some(&state.images),
                            "  ",
                            Style::default(),
                            Style::default(),
                            &image,
                        );
                    }
                    for file in files
                        .iter()
                        .filter(|f| f.kind != hespa_proto::DeliverableKind::Image)
                    {
                        let size_str = format_file_size(file.size_bytes);
                        let kind_badge = match file.kind {
                            hespa_proto::DeliverableKind::Image => "IMG",
                            hespa_proto::DeliverableKind::Video => "VID",
                            hespa_proto::DeliverableKind::Audio => "AUD",
                            hespa_proto::DeliverableKind::Document => "DOC",
                            hespa_proto::DeliverableKind::Data => "DATA",
                            hespa_proto::DeliverableKind::Archive => "ZIP",
                        };
                        let chip = format!(" [{}] {} · {} ", kind_badge, file.filename, size_str);
                        entries.push((
                            Line::from(vec![
                                Span::raw("  "),
                                Span::styled(
                                    chip,
                                    Style::default()
                                        .fg(t.accent_secondary)
                                        .bg(t.surface_elevated)
                                        .add_modifier(Modifier::BOLD),
                                ),
                                Span::styled("  click to open", Style::default().fg(t.text_muted)),
                            ]),
                            Some(ChatRowTarget::Deliverable(file.path.clone())),
                        ));
                    }
                    if !files.is_empty() {
                        entries.push((Line::from(""), None));
                    }
                }
                EventPayload::TaskListUpdated { .. } => {
                    // One checklist per turn, at its first update, showing the latest state.
                    if let Some(items) = task_lists.items_at(ev_idx) {
                        push_task_list(&mut entries, t, items);
                    }
                }
                EventPayload::ToolImage {
                    file,
                    width,
                    height,
                    ..
                } => {
                    if let Some(file) = file {
                        let image =
                            crate::images::ImageRef::from_deliverable(file, *width, *height);
                        push_image_entries(
                            &mut entries,
                            t,
                            Some(&state.images),
                            "  ",
                            Style::default().fg(t.border),
                            Style::default(),
                            &image,
                        );
                    }
                }
                EventPayload::TextDelta { .. }
                | EventPayload::ThinkingDelta { .. }
                | EventPayload::PermissionRequest { .. }
                | EventPayload::PermissionDecision { .. }
                | EventPayload::PermissionCancelled { .. }
                | EventPayload::TurnStarted { .. }
                | EventPayload::SessionInit { .. }
                | EventPayload::RateLimit { .. }
                | EventPayload::BackgroundTasksChanged { .. }
                | EventPayload::TaskProgress { .. } => {}
                EventPayload::SubagentActivity {
                    parent_tool_use_id,
                    event,
                } => {
                    // Steps render nested inside their `Agent` card; only orphans render here.
                    if !task_index.has_agent_card(parent_tool_use_id) {
                        in_activity_block = true;
                        push_orphan_step(&mut entries, t, &task_index, event, spinner);
                    }
                }
                EventPayload::TaskStarted { .. } | EventPayload::TaskFinished { .. } => {
                    if matches!(ev.payload, EventPayload::TaskFinished { .. }) && !in_activity_block
                    {
                        // A background task finishing after the turn ended.
                        if entries.last().is_some_and(|(l, _)| l.width() > 0) {
                            entries.push((Line::from(""), None));
                        }
                    }
                    let pushed = push_task_started_line(&mut entries, t, &task_index, &ev.payload)
                        || push_task_finished_line(&mut entries, t, &task_index, &ev.payload);
                    if pushed {
                        in_activity_block = true;
                    }
                }
            }
        }
    }

    (entries, code_blocks, seq_starts)
}

/// Builds ONLY the live streaming/thinking/working tail entries for the active session,
/// so 60 FPS streaming never re-parses or re-wraps the historical transcript.
fn build_live_tail_entries(
    state: &AppState,
    wrap_width: Option<usize>,
    code_block_offset: usize,
) -> (Vec<(Line<'static>, Option<ChatRowTarget>)>, Vec<String>) {
    let t = &state.theme;
    let spinner = SPINNER_FRAMES[(state.tick as usize) % SPINNER_FRAMES.len()];
    let mut entries: Vec<(Line<'static>, Option<ChatRowTarget>)> = Vec::new();
    let mut code_blocks: Vec<String> = Vec::new();

    let Some(sid) = state.active_session_id() else {
        return (entries, code_blocks);
    };
    // A window around an older message: the live turn shows once newer pages reach it.
    if state.holds_live_events(sid) {
        return (entries, code_blocks);
    }

    let active_assistant_name = state
        .active_remote
        .as_ref()
        .map(|(_, bot_name, _)| bot_name.as_str())
        .or_else(|| state.active_bot().map(|b| b.name.as_str()))
        .unwrap_or("assistant");

    let has_thinking = state
        .thinking_buffer
        .get(&sid)
        .is_some_and(|s| !s.is_empty());
    let is_running = state
        .active_session()
        .is_some_and(|s| s.status == SessionStatus::Running);

    if let Some(thinking) = state.thinking_buffer.get(&sid)
        && !thinking.is_empty()
    {
        entries.push((
            Line::from(vec![
                Span::styled(format!("  {spinner} "), Style::default().fg(t.accent)),
                Span::styled(
                    "Thinking…",
                    Style::default()
                        .fg(t.text_muted)
                        .add_modifier(Modifier::ITALIC),
                ),
            ]),
            None,
        ));
        if state.expand_tools || state.expand_thinking {
            for l in thinking.lines().take(12) {
                entries.push((
                    Line::from(vec![
                        Span::styled("    ▎ ", Style::default().fg(t.border)),
                        Span::styled(
                            l.to_owned(),
                            Style::default()
                                .fg(t.text_muted)
                                .add_modifier(Modifier::ITALIC),
                        ),
                    ]),
                    None,
                ));
            }
        }
    }

    if let Some(stream) = state.stream_buffer.get(&sid)
        && !stream.is_empty()
    {
        entries.push((Line::from(""), None));
        entries.push((
            Line::from(vec![
                Span::styled(
                    format!("  {spinner} "),
                    Style::default()
                        .fg(t.accent_secondary)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    active_assistant_name.to_owned(),
                    Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                ),
                Span::styled("  streaming", Style::default().fg(t.text_muted)),
            ]),
            None,
        ));
        entries.push((Line::from(""), None));
        let copied_local = state
            .active_copied_code_block()
            .and_then(|g| g.checked_sub(code_block_offset));
        let rendered = render_markdown_rich_with_copied(stream, t, wrap_width, copied_local);
        code_blocks = rendered.code_blocks;
        let mut md_lines: Vec<(Line<'static>, Option<ChatRowTarget>)> = rendered
            .lines
            .into_iter()
            .map(|(line, block_local)| {
                let target =
                    block_local.map(|local| ChatRowTarget::CodeBlock(code_block_offset + local));
                (line, target)
            })
            .collect();
        if let Some((last, _)) = md_lines.last_mut() {
            last.spans
                .push(Span::styled("▍", Style::default().fg(t.accent)));
        }
        entries.extend(md_lines);
    } else if is_running && !has_thinking {
        let engine_label = state
            .active_bot()
            .map_or(EngineKind::ClaudeCode, |b| b.engine)
            .display_name();
        entries.push((Line::from(""), None));
        entries.push((
            Line::from(Span::styled(
                format!("  {spinner} {engine_label} working…"),
                Style::default().fg(t.accent_secondary),
            )),
            None,
        ));
    }

    (entries, code_blocks)
}

fn has_pending_tool_call(state: &AppState, sid: uuid::Uuid) -> bool {
    let Some(events) = state.events_by_session.get(&sid) else {
        return false;
    };
    let last_turn_boundary = events.iter().rposition(|ev| {
        matches!(
            ev.payload,
            EventPayload::UserMessage { .. } | EventPayload::TurnComplete { .. }
        )
    });
    let mut completed: HashSet<&str> = HashSet::new();
    for ev in events {
        if let EventPayload::ToolResult { tool_use_id, .. } = &ev.payload {
            completed.insert(tool_use_id.as_str());
        }
    }
    events.iter().enumerate().any(|(idx, ev)| {
        let in_active_turn = last_turn_boundary.is_none_or(|b| idx > b);
        in_active_turn
            && matches!(
                &ev.payload,
                EventPayload::ToolCall { tool_use_id, .. }
                    if !completed.contains(tool_use_id.as_str())
            )
    })
}

fn build_chat_cache_key(state: &AppState, wrap_width: usize) -> ChatCacheKey {
    let sid = state.active_session_id();
    let (event_count, last_event_seq) = sid
        .and_then(|id| state.events_by_session.get(&id))
        .map_or((0, 0), |evs| (evs.len(), evs.last().map_or(0, |e| e.seq)));
    let is_tool_live = state.active_session().is_some_and(|s| {
        matches!(
            s.status,
            SessionStatus::Running | SessionStatus::WaitingPermission
        )
    });
    let is_running = is_tool_live
        || sid.is_some_and(|id| {
            state.stream_buffer.get(&id).is_some_and(|s| !s.is_empty())
                || state
                    .thinking_buffer
                    .get(&id)
                    .is_some_and(|s| !s.is_empty())
        });
    let pending_tool_spinner = sid.and_then(|id| {
        ((is_tool_live && has_pending_tool_call(state, id)) || has_running_agent(state, id))
            .then_some((state.tick as usize) % SPINNER_FRAMES.len())
    });
    let assistant_name = state
        .active_remote
        .as_ref()
        .map(|(_, bot_name, _)| bot_name.clone())
        .or_else(|| state.active_bot().map(|b| b.name.clone()))
        .unwrap_or_else(|| "assistant".to_owned());
    let engine_tag = state
        .active_bot()
        .map_or("claude", |b| crate::app::engine_short_tag(b.engine));

    ChatCacheKey {
        session_id: sid,
        event_count,
        last_event_seq,
        wrap_width,
        theme_name: state.theme.name.clone(),
        expand_tools: state.expand_tools,
        expand_thinking: state.expand_thinking,
        expanded_tools_len: state.expanded_tools.len(),
        expanded_thoughts_len: state.expanded_thoughts.len(),
        toggle_rev: state.chat_toggle_rev,
        tasks_rev: state.tasks_rev,
        is_running,
        pending_tool_spinner,
        assistant_name,
        engine_tag,
        bots_empty: state.bots.is_empty(),
        copied_code_block: state.active_copied_code_block(),
        thumbnails: state.images.thumbnails_enabled(),
        images_rev: state.images.rev(),
    }
}

fn push_no_session_empty_state(
    entries: &mut Vec<(Line<'static>, Option<ChatRowTarget>)>,
    state: &AppState,
) {
    let t = &state.theme;
    entries.push((Line::from(""), None));
    entries.push((
        Line::from(vec![
            Span::styled("  ◆ ", Style::default().fg(t.accent)),
            Span::styled(
                "No bots yet",
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            ),
        ]),
        None,
    ));
    entries.push((
        Line::from(Span::styled(
            "    Create your first bot to start a local or Tailscale session.",
            Style::default().fg(t.text_muted),
        )),
        None,
    ));
    entries.push((Line::from(""), None));
    entries.push((
        empty_action_line("New Bot", "Ctrl+N · /new", t),
        Some(ChatRowTarget::EmptyAction(EmptyChatAction::NewBot)),
    ));
    entries.push((
        empty_action_line("Setup Wizard", "2-step engine check", t),
        Some(ChatRowTarget::EmptyAction(EmptyChatAction::Onboarding)),
    ));
}

fn push_empty_chat_actions(
    entries: &mut Vec<(Line<'static>, Option<ChatRowTarget>)>,
    state: &AppState,
    bot_name: &str,
) {
    let t = &state.theme;
    let engine_str = state
        .active_bot()
        .map_or("Claude Code", |b| b.engine.display_name());
    let workspace = state.active_bot().map_or("", |b| b.workspace_path.as_str());

    entries.push((Line::from(""), None));
    entries.push((
        Line::from(vec![
            Span::styled("  ◆ ", Style::default().fg(t.assistant_badge)),
            Span::styled(
                bot_name.to_owned(),
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(" · {engine_str}"),
                Style::default().fg(t.text_muted),
            ),
        ]),
        None,
    ));
    if !workspace.is_empty() {
        entries.push((
            Line::from(Span::styled(
                format!("    {workspace}"),
                Style::default().fg(t.text_muted),
            )),
            None,
        ));
    }
    entries.push((Line::from(""), None));
    entries.push((
        Line::from(Span::styled(
            "  QUICK ACTIONS",
            Style::default()
                .fg(t.text_muted)
                .add_modifier(Modifier::BOLD),
        )),
        None,
    ));
    entries.push((
        empty_action_line("New Thread", "Ctrl+B · /thread", t),
        Some(ChatRowTarget::EmptyAction(EmptyChatAction::NewThread)),
    ));
    entries.push((
        empty_action_line("Worktree Thread", "/worktree", t),
        Some(ChatRowTarget::EmptyAction(EmptyChatAction::WorktreeThread)),
    ));
    entries.push((
        empty_action_line("Switch Model", "Ctrl+L · /model", t),
        Some(ChatRowTarget::EmptyAction(EmptyChatAction::SwitchModel)),
    ));
    entries.push((
        empty_action_line("Kanban Board", "/kanban", t),
        Some(ChatRowTarget::EmptyAction(EmptyChatAction::OpenKanban)),
    ));
    entries.push((
        empty_action_line("Set Goal", "/goal", t),
        Some(ChatRowTarget::EmptyAction(EmptyChatAction::SetGoal)),
    ));
    entries.push((
        empty_action_line("Memory", "/memory", t),
        Some(ChatRowTarget::EmptyAction(EmptyChatAction::OpenMemory)),
    ));
    entries.push((
        empty_action_line("War-Rooms", "/room", t),
        Some(ChatRowTarget::EmptyAction(EmptyChatAction::OpenRooms)),
    ));
    entries.push((
        empty_action_line("Jobs", "/jobs", t),
        Some(ChatRowTarget::EmptyAction(EmptyChatAction::OpenJobs)),
    ));
    entries.push((Line::from(""), None));
    entries.push((
        Line::from(Span::styled(
            "  Type below to begin, / for commands, or click any action.",
            Style::default().fg(t.text_muted),
        )),
        None,
    ));
}

fn empty_action_line(label: &str, hint: &str, t: &crate::theme::Theme) -> Line<'static> {
    Line::from(vec![
        Span::styled("  ▸ ", Style::default().fg(t.accent)),
        Span::styled(
            format!("{label:<18}"),
            Style::default().fg(t.text).add_modifier(Modifier::BOLD),
        ),
        Span::styled(hint.to_owned(), Style::default().fg(t.text_muted)),
    ])
}

pub(super) fn draw_chat(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let t = &state.theme;
    let focused = state.focus == Focus::Chat;
    fill_surface(frame, area, t.bg);

    if area.width < 4 || area.height < 2 {
        state.last_chat_area.set(Rect::default());
        state.last_chat_jump_pill_rect.set(Rect::default());
        state.last_chat_hit_rows.borrow_mut().clear();
        return;
    }

    // Generous editorial margins & centered readable prose column on ultrawide screens.
    let inner_y = area.y.saturating_add(1);
    let inner_h = area.height.saturating_sub(1);
    let max_readable_w: u16 = 112;
    let content_w = area.width.saturating_sub(2).min(max_readable_w).max(1);
    let left_pad = area.width.saturating_sub(content_w + 1) / 2;
    let text_area = Rect {
        x: area.x.saturating_add(left_pad),
        y: inner_y,
        width: content_w,
        height: inner_h,
    };

    let wrap_width = usize::from(text_area.width).max(1);
    let cache_key = build_chat_cache_key(state, wrap_width);
    let (hist_len, hist_blocks_len) = {
        let mut cache = state.chat_cache.borrow_mut();
        if cache.key.as_ref() == Some(&cache_key) {
            cache.hits = cache.hits.saturating_add(1);
        } else {
            cache.misses = cache.misses.saturating_add(1);
            let (hist_entries, hist_blocks, seq_starts) =
                build_history_entries(state, Some(wrap_width));
            let entry_count = hist_entries.len();
            let tagged: Vec<_> = hist_entries
                .into_iter()
                .enumerate()
                .map(|(idx, (line, hit))| (line, (hit, idx)))
                .collect();
            let (wrapped, meta): (Vec<_>, Vec<WrapMeta>) = wrap_lines_with_meta(tagged, wrap_width)
                .into_iter()
                .map(|(line, tag, meta)| ((line, tag), meta))
                .unzip();
            cache.seq_rows = seq_rows_from_wrapped(&wrapped, entry_count, &seq_starts);
            cache.wrapped_history = wrapped
                .into_iter()
                .map(|(line, (hit, _))| (line, hit))
                .collect();
            cache.history_meta = meta;
            cache.history_code_blocks = hist_blocks;
            cache.key = Some(cache_key);
        }
        (cache.wrapped_history.len(), cache.history_code_blocks.len())
    };

    // Only parse & wrap the live streaming/thinking tail on each frame.
    let (tail_entries, live_blocks) =
        build_live_tail_entries(state, Some(wrap_width), hist_blocks_len);
    let (wrapped_tail, tail_meta): (Vec<_>, Vec<WrapMeta>) = if tail_entries.is_empty() {
        (Vec::new(), Vec::new())
    } else {
        wrap_lines_with_meta(tail_entries, wrap_width)
            .into_iter()
            .map(|(line, tag, meta)| ((line, tag), meta))
            .unzip()
    };
    state.chat_cache.borrow_mut().live_code_blocks = live_blocks;

    let inner_height = usize::from(text_area.height);
    let total_lines = hist_len + wrapped_tail.len();
    let max_scroll = total_lines.saturating_sub(inner_height);
    state
        .last_max_scroll
        .set(max_scroll.min(u16::MAX as usize) as u16);

    let jump_offset = resolve_pending_chat_jump(state, inner_height, max_scroll);
    // A newer page was appended below: keep the rows on screen where they were.
    let anchor_offset = state.newer_page_anchor.take().and_then(|prev_max| {
        if jump_offset.is_some() {
            return None;
        }
        let grown = max_scroll.saturating_sub(usize::from(prev_max));
        let offset = (state.scroll_offset as usize).saturating_add(grown);
        state
            .chat_jump_scroll
            .set(Some(offset.min(usize::from(u16::MAX)) as u16));
        Some(offset)
    });
    let effective_offset = jump_offset
        .or(anchor_offset)
        .unwrap_or(state.scroll_offset as usize)
        .min(max_scroll);
    let top = max_scroll.saturating_sub(effective_offset);

    // At the top of a paged transcript: say that older messages load on scroll.
    if top == 0
        && let Some(window) = state.active_history_window()
        && window.has_older
    {
        let hint = if window.loading {
            " Loading older messages… "
        } else {
            " ↑ Scroll up or PgUp for older messages "
        };
        let hint_w = unicode_width::UnicodeWidthStr::width(hint) as u16;
        if hint_w + 2 <= area.width {
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    hint,
                    Style::default().fg(t.text_muted).bg(t.surface_elevated),
                ))),
                Rect {
                    x: area.x.saturating_add(1),
                    y: area.y,
                    width: hint_w,
                    height: 1,
                },
            );
        }
    }

    // At the bottom of a window that does not reach the live tail: say how to get there.
    if effective_offset == 0
        && let Some(window) = state.active_history_window()
        && window.has_newer
    {
        let hint = if window.loading_newer {
            " Loading newer messages… "
        } else {
            " ↓ Scroll down or PgDn for newer messages · End for the latest "
        };
        let hint_w = unicode_width::UnicodeWidthStr::width(hint) as u16;
        if hint_w + 2 <= area.width && area.height > 2 {
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    hint,
                    Style::default().fg(t.text_muted).bg(t.surface_elevated),
                ))),
                Rect {
                    x: area.x.saturating_add(1),
                    y: area.y.saturating_add(area.height.saturating_sub(1)),
                    width: hint_w,
                    height: 1,
                },
            );
        }
    }

    // Floating scroll-position pill pinned cleanly at the top-right edge when scrolled up.
    let mut jump_rect = Rect::default();
    if effective_offset > 0 {
        let badge = format!(" ↓ {effective_offset} lines · End to jump ");
        let badge_w = unicode_width::UnicodeWidthStr::width(badge.as_str()) as u16;
        if badge_w + 2 <= area.width {
            let badge_rect = Rect {
                x: area
                    .x
                    .saturating_add(area.width.saturating_sub(badge_w + 2)),
                y: area.y,
                width: badge_w,
                height: 1,
            };
            jump_rect = badge_rect;
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    badge,
                    Style::default()
                        .fg(t.bg)
                        .bg(t.accent_secondary)
                        .add_modifier(Modifier::BOLD),
                ))),
                badge_rect,
            );
        }
    }
    state.last_chat_jump_pill_rect.set(jump_rect);

    let mut visible_lines: Vec<Line<'static>> = Vec::with_capacity(inner_height);
    let mut visible_hits: Vec<Option<ChatRowTarget>> = Vec::with_capacity(inner_height);
    {
        let cache = state.chat_cache.borrow();
        for (line, hit) in cache
            .wrapped_history
            .iter()
            .chain(wrapped_tail.iter())
            .skip(top)
            .take(inner_height)
        {
            visible_lines.push(line.clone());
            visible_hits.push(hit.clone());
        }
    }

    state.last_chat_area.set(text_area);
    state.last_chat_top.set(top);
    state.last_chat_wrap_width.set(wrap_width);
    *state.last_chat_hit_rows.borrow_mut() = visible_hits;
    {
        // Text selection reads the live tail as it was drawn.
        let mut cache = state.chat_cache.borrow_mut();
        cache.wrapped_tail = wrapped_tail;
        cache.tail_meta = tail_meta;
    }

    frame.render_widget(
        Paragraph::new(visible_lines).style(Style::default().bg(t.bg)),
        text_area,
    );
    paint_chat_highlight(frame, area, text_area, state, top, total_lines);
    paint_chat_selection(frame, text_area, state, top);

    // Subtle specular shimmer sweep over the active bottom row when an agent is thinking/working.
    let is_live_thinking = state.active_session_id().is_some_and(|sid| {
        state
            .thinking_buffer
            .get(&sid)
            .is_some_and(|s| !s.is_empty())
            || state
                .active_session()
                .is_some_and(|s| s.status == SessionStatus::Running)
    });
    if is_live_thinking && effective_offset == 0 && state.motion.animations_enabled {
        let active_rows = total_lines.min(inner_height) as u16;
        if active_rows > 0 {
            let shimmer_y = text_area.y.saturating_add(active_rows.saturating_sub(1));
            apply_shimmer_band(
                frame.buffer_mut(),
                Rect {
                    x: text_area.x,
                    y: shimmer_y,
                    width: text_area.width.min(44),
                    height: 1,
                },
                t.shimmer_peak,
                state.motion.clock_ms,
            );
        }
    }

    // Thumbnails last: nothing may paint over their cells after them (see `images::paint`).
    {
        let hits = state.last_chat_hit_rows.borrow();
        crate::images::paint_chat_images(frame, text_area, &hits, state);
    }

    if max_scroll > 0 {
        let mut sb_state = ScrollbarState::new(max_scroll).position(top);
        let sb_area = Rect {
            x: area.x.saturating_add(area.width.saturating_sub(1)),
            y: inner_y,
            width: 1,
            height: inner_h,
        };
        let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .begin_symbol(None)
            .end_symbol(None)
            .track_symbol(Some("│"))
            .track_style(Style::default().fg(t.border))
            .thumb_symbol("┃")
            .thumb_style(Style::default().fg(if focused { t.text } else { t.text_muted }));
        frame.render_stateful_widget(scrollbar, sb_area, &mut sb_state);
    }
}

/// First wrapped row of every event (`seq_starts` holds entry indexes).
fn seq_rows_from_wrapped<L, H>(
    wrapped: &[(L, (H, usize))],
    entry_count: usize,
    seq_starts: &[(i64, usize)],
) -> Vec<(i64, usize)> {
    let mut first_row = vec![wrapped.len(); entry_count + 1];
    for (row, (_, (_, idx))) in wrapped.iter().enumerate().rev() {
        if let Some(slot) = first_row.get_mut(*idx) {
            *slot = row;
        }
    }
    // An entry index without rows (an event that rendered nothing) maps to the next row.
    for idx in (0..entry_count).rev() {
        if first_row[idx] == wrapped.len() {
            first_row[idx] = first_row[idx + 1];
        }
    }
    seq_starts
        .iter()
        .map(|(seq, idx)| (*seq, first_row.get(*idx).copied().unwrap_or(wrapped.len())))
        .collect()
}

/// Resolves a pending search jump for the active session into a scroll offset and starts
/// the highlight. Returns the offset to use for this frame.
fn resolve_pending_chat_jump(
    state: &AppState,
    inner_height: usize,
    max_scroll: usize,
) -> Option<usize> {
    let jump = state.pending_chat_jump.get()?;
    if Some(jump.session_id) != state.active_session_id() {
        return None;
    }
    let target = if state.jump_waits_for_history(jump.session_id, jump.seq) {
        // The target is older than the loaded window: its page is on the way.
        JumpTarget::Wait
    } else {
        let cache = state.chat_cache.borrow();
        crate::app::chat_jump::resolve_jump(&cache.seq_rows, jump.seq)
    };
    match target {
        JumpTarget::Wait => {
            if jump.requested_at.elapsed() > crate::app::chat_jump::CHAT_JUMP_WAIT {
                state.pending_chat_jump.set(None);
                *state.chat_jump_notice.borrow_mut() =
                    Some(format!("Message #{} is not loaded", jump.seq));
            }
            None
        }
        JumpTarget::Row { row, seq, exact } => {
            let offset =
                crate::app::chat_jump::scroll_offset_for_row(row, inner_height, max_scroll);
            state.pending_chat_jump.set(None);
            state
                .chat_jump_scroll
                .set(Some(offset.min(usize::from(u16::MAX)) as u16));
            state.chat_highlight.set(Some(ChatHighlight {
                session_id: jump.session_id,
                seq,
                since: std::time::Instant::now(),
            }));
            *state.chat_jump_notice.borrow_mut() = Some(if exact {
                format!("Jumped to message #{seq}")
            } else {
                format!(
                    "Message #{} is no longer in the transcript; showing #{seq}",
                    jump.seq
                )
            });
            Some(offset)
        }
    }
}

/// Paints the mouse selection with the theme's selection colours (frames and trailing
/// padding stay unpainted, so the highlight hugs the text that will be copied).
fn paint_chat_selection(frame: &mut Frame<'_>, text_area: Rect, state: &AppState, top: usize) {
    let Some(sel) = state.visible_chat_selection() else {
        return;
    };
    let (start, end) = sel.range();
    let height = usize::from(text_area.height);
    let first = start.row.max(top);
    let last = end.row.min((top + height).saturating_sub(1));
    if first > last {
        return;
    }
    let style = state.theme.selection_style();
    let code_bg = state.theme.code_bg;
    let cache = state.chat_cache.borrow();
    let buf = frame.buffer_mut();
    for row in first..=last {
        let Some((line, meta)) = cache.row(row) else {
            break;
        };
        let from = if row == start.row { start.col } else { 0 };
        let to = if row == end.row {
            end.col
        } else {
            usize::MAX / 2
        };
        let Some((lo, hi)) = crate::app::selection::row_highlight(line, meta, code_bg, from, to)
        else {
            continue;
        };
        let y = text_area.y + (row - top) as u16;
        let hi = hi.min(usize::from(text_area.width));
        for col in lo..hi {
            if let Some(cell) = buf.cell_mut((text_area.x + col as u16, y)) {
                cell.set_style(style);
            }
        }
    }
}

/// Paints the jumped-to message: an accent bar left of the column and an elevated
/// background, softened during the last third (static with reduced motion).
fn paint_chat_highlight(
    frame: &mut Frame<'_>,
    chat_area: Rect,
    text_area: Rect,
    state: &AppState,
    top: usize,
    total_lines: usize,
) {
    let now = std::time::Instant::now();
    let Some(hl) = state.active_chat_highlight(now) else {
        return;
    };
    let rows = {
        let cache = state.chat_cache.borrow();
        crate::app::chat_jump::rows_for_seq(&cache.seq_rows, hl.seq, total_lines)
    };
    let Some((start, end)) = rows else {
        return;
    };
    let t = &state.theme;
    let elapsed = now.saturating_duration_since(hl.since);
    let fading = state.motion.animations_enabled && elapsed * 3 > crate::app::CHAT_HIGHLIGHT * 2;
    let bg = if fading {
        t.surface
    } else {
        t.surface_elevated
    };
    let height = usize::from(text_area.height);
    let buf = frame.buffer_mut();
    for row in start.max(top)..end.min(top + height) {
        let y = text_area.y + (row - top) as u16;
        for x in text_area.x..text_area.x.saturating_add(text_area.width) {
            if let Some(cell) = buf.cell_mut((x, y))
                && cell.bg == t.bg
            {
                cell.set_bg(bg);
            }
        }
        if text_area.x > chat_area.x
            && let Some(cell) = buf.cell_mut((text_area.x - 1, y))
        {
            cell.set_symbol("▎");
            cell.set_fg(t.accent);
        }
    }
}
