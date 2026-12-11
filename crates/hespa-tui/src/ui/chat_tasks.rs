//! Timeline rendering for Claude Code subagents (`Agent` tool cards with nested steps) and
//! engine background task lifecycle lines (`TaskStarted` / `TaskFinished`).

use std::collections::{HashMap, HashSet};

use hespa_proto::{
    EventPayload, SessionEvent, TaskListItem, TaskListStatus, TaskUsage,
};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use uuid::Uuid;

use super::{format_compact_tokens, summarize_tool_input, truncate};
use crate::app::{
    AppState, ChatRowTarget, RunningTask, TASK_TYPE_AGENT, TASK_TYPE_BASH, TaskOutcome,
    TaskOverview, format_task_duration, is_agent_tool, task_outcome,
};
use crate::images::{ImageRef, InlineImages, THUMB_ROWS, image_caption};
use crate::theme::Theme;

type Entries = Vec<(Line<'static>, Option<ChatRowTarget>)>;

/// Maximum nested subagent steps rendered for one expanded agent card.
const MAX_EXPANDED_STEPS: usize = 200;

#[derive(Debug, Clone, Copy)]
struct StartInfo<'a> {
    tool_use_id: Option<&'a str>,
    task_type: &'a str,
    description: &'a str,
    subagent_type: Option<&'a str>,
    is_backgrounded: bool,
}

#[derive(Debug, Clone, Copy)]
struct FinishInfo<'a> {
    status: &'a str,
    summary: &'a str,
    usage: &'a TaskUsage,
}

/// Per-render index of subagent steps and task lifecycle events of one transcript.
pub(super) struct TaskIndex<'a> {
    agent_call_ids: HashSet<&'a str>,
    steps: HashMap<&'a str, Vec<&'a EventPayload>>,
    starts: HashMap<&'a str, StartInfo<'a>>,
    finishes: HashMap<&'a str, FinishInfo<'a>>,
    task_by_tool: HashMap<&'a str, &'a str>,
    overview: TaskOverview,
    /// Character budget for single-line step / summary text so rows rarely wrap.
    text_budget: usize,
}

/// Visual status of an agent card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AgentStatus {
    Running,
    Completed,
    Failed,
    Stopped,
    Lost,
    Unknown,
}

impl<'a> TaskIndex<'a> {
    pub(super) fn build(
        state: &AppState,
        session_id: Uuid,
        events: &'a [SessionEvent],
        wrap_width: Option<usize>,
    ) -> Self {
        let mut index = Self {
            text_budget: wrap_width.map_or(96, |w| w.saturating_sub(12).max(24)),
            agent_call_ids: HashSet::new(),
            steps: HashMap::new(),
            starts: HashMap::new(),
            finishes: HashMap::new(),
            task_by_tool: HashMap::new(),
            overview: state.task_overview(session_id),
        };
        for ev in events {
            match &ev.payload {
                EventPayload::ToolCall {
                    tool_use_id,
                    tool_name,
                    ..
                } if is_agent_tool(tool_name) => {
                    index.agent_call_ids.insert(tool_use_id.as_str());
                }
                EventPayload::SubagentActivity {
                    parent_tool_use_id,
                    event,
                } => {
                    index
                        .steps
                        .entry(parent_tool_use_id.as_str())
                        .or_default()
                        .push(event.as_ref());
                }
                EventPayload::TaskStarted {
                    task_id,
                    tool_use_id,
                    task_type,
                    description,
                    subagent_type,
                    is_backgrounded,
                } => {
                    if let Some(tool) = tool_use_id {
                        index.task_by_tool.insert(tool.as_str(), task_id.as_str());
                    }
                    index.starts.insert(
                        task_id.as_str(),
                        StartInfo {
                            tool_use_id: tool_use_id.as_deref(),
                            task_type: task_type.as_str(),
                            description: description.as_str(),
                            subagent_type: subagent_type.as_deref(),
                            is_backgrounded: *is_backgrounded,
                        },
                    );
                }
                EventPayload::TaskFinished {
                    task_id,
                    tool_use_id,
                    status,
                    summary,
                    usage,
                    ..
                } => {
                    if let Some(tool) = tool_use_id {
                        index
                            .task_by_tool
                            .entry(tool.as_str())
                            .or_insert(task_id.as_str());
                    }
                    index.finishes.insert(
                        task_id.as_str(),
                        FinishInfo {
                            status: status.as_str(),
                            summary: summary.as_str(),
                            usage,
                        },
                    );
                }
                _ => {}
            }
        }
        index
    }

    /// Whether `parent_tool_use_id` belongs to an `Agent` call rendered as a card.
    pub(super) fn has_agent_card(&self, parent_tool_use_id: &str) -> bool {
        self.agent_call_ids.contains(parent_tool_use_id)
    }

    /// Whether a task's lifecycle is already shown inside an agent card.
    fn covered_by_card(&self, task_id: &str, tool_use_id: Option<&str>) -> bool {
        let tool = tool_use_id.or_else(|| self.starts.get(task_id).and_then(|s| s.tool_use_id));
        tool.is_some_and(|id| self.agent_call_ids.contains(id))
    }

    fn running_for(&self, task_id: Option<&str>, tool_use_id: &str) -> Option<&RunningTask> {
        self.overview.running.iter().find(|t| {
            task_id.is_some_and(|id| t.task_id == id)
                || t.tool_use_id.as_deref() == Some(tool_use_id)
        })
    }
}

fn status_icon(status: AgentStatus, spinner: &'static str, t: &Theme) -> (&'static str, Color) {
    match status {
        AgentStatus::Running => (spinner, t.accent_secondary),
        AgentStatus::Completed => ("✓", t.success),
        AgentStatus::Failed => ("✕", t.danger),
        AgentStatus::Stopped => ("⊘", t.warning),
        AgentStatus::Lost => ("△", t.warning),
        AgentStatus::Unknown => ("◌", t.text_muted),
    }
}

fn usage_parts(usage: &TaskUsage) -> Vec<String> {
    let mut parts = Vec::new();
    if let Some(ms) = usage.duration_ms {
        parts.push(format_task_duration(ms));
    }
    if let Some(tokens) = usage.total_tokens {
        parts.push(format!("{} tokens", format_compact_tokens(tokens)));
    }
    parts
}

fn first_line(text: &str, max: usize) -> String {
    truncate(
        text.lines().find(|l| !l.trim().is_empty()).unwrap_or(""),
        max,
    )
}

/// Renders a subagent `Agent` tool call as a compact card with nested subagent steps.
#[allow(clippy::too_many_arguments)]
pub(super) fn push_agent_card(
    entries: &mut Entries,
    state: &AppState,
    index: &TaskIndex<'_>,
    tool_use_id: &str,
    tool_name: &str,
    input: &serde_json::Value,
    result: Option<(&str, bool)>,
    live_in_turn: bool,
    spinner: &'static str,
) {
    let t = &state.theme;
    let task_id = index.task_by_tool.get(tool_use_id).copied();
    let start = task_id.and_then(|id| index.starts.get(id)).copied();
    let finish = task_id.and_then(|id| index.finishes.get(id)).copied();
    let running = index.running_for(task_id, tool_use_id);
    let backgrounded =
        start.is_some_and(|s| s.is_backgrounded) || running.is_some_and(|r| r.is_backgrounded);

    let status = if let Some(f) = finish {
        match task_outcome(f.status) {
            TaskOutcome::Completed => AgentStatus::Completed,
            TaskOutcome::Stopped => AgentStatus::Stopped,
            TaskOutcome::Lost => AgentStatus::Lost,
            TaskOutcome::Failed => AgentStatus::Failed,
        }
    } else if running.is_some() {
        AgentStatus::Running
    } else if backgrounded {
        AgentStatus::Unknown
    } else {
        match result {
            Some((_, false)) => AgentStatus::Completed,
            Some((_, true)) => AgentStatus::Failed,
            None if live_in_turn => AgentStatus::Running,
            None => AgentStatus::Unknown,
        }
    };

    let subagent_type = start
        .and_then(|s| s.subagent_type)
        .map(str::to_owned)
        .or_else(|| running.and_then(|r| r.subagent_type.clone()))
        .or_else(|| {
            input
                .get("subagent_type")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        });
    let description = start
        .map(|s| s.description)
        .filter(|d| !d.is_empty())
        .or_else(|| input.get("description").and_then(serde_json::Value::as_str))
        .map_or_else(
            || summarize_tool_input(tool_name, input),
            |d| truncate(d, 72),
        );

    let steps: &[&EventPayload] = index.steps.get(tool_use_id).map_or(&[][..], Vec::as_slice);
    let step_results: HashMap<&str, (&str, bool)> = steps
        .iter()
        .filter_map(|p| match p {
            EventPayload::ToolResult {
                tool_use_id,
                content,
                is_error,
            } => Some((tool_use_id.as_str(), (content.as_str(), *is_error))),
            _ => None,
        })
        .collect();
    let visible_steps: Vec<&EventPayload> = steps
        .iter()
        .copied()
        .filter(|p| match p {
            EventPayload::ToolResult {
                tool_use_id,
                is_error,
                ..
            } => {
                *is_error
                    && !steps.iter().any(|s| {
                        matches!(s, EventPayload::ToolCall { tool_use_id: id, .. } if id == tool_use_id)
                    })
            }
            EventPayload::AssistantText { text, .. } => !text.trim().is_empty(),
            _ => true,
        })
        .collect();

    // Meta suffix: status · background · steps · duration · tokens.
    let mut meta: Vec<String> = Vec::new();
    match status {
        AgentStatus::Running => meta.push(
            running
                .and_then(|r| r.last_tool_name.clone())
                .map_or_else(|| "running".to_owned(), |tool| format!("running {tool}")),
        ),
        AgentStatus::Failed => meta.push(
            finish
                .map(|f| f.status.to_owned())
                .unwrap_or_else(|| "failed".to_owned()),
        ),
        AgentStatus::Stopped => {
            meta.push(finish.map_or_else(|| "stopped".to_owned(), |f| f.status.to_owned()));
        }
        AgentStatus::Lost => meta.push("lost".to_owned()),
        AgentStatus::Unknown if backgrounded => meta.push("status unknown".to_owned()),
        AgentStatus::Completed | AgentStatus::Unknown => {}
    }
    if backgrounded {
        meta.push("background".to_owned());
    }
    if !visible_steps.is_empty() {
        let n = visible_steps.len();
        meta.push(format!("{n} step{}", if n == 1 { "" } else { "s" }));
    }
    if let Some(f) = finish {
        meta.extend(usage_parts(f.usage));
    } else if let Some(r) = running {
        meta.extend(usage_parts(&TaskUsage {
            duration_ms: None,
            ..r.usage.clone()
        }));
    }

    let expanded = state.is_tool_expanded(tool_use_id);
    let chevron = if expanded { "▾" } else { "▸" };
    let (icon, icon_color) = status_icon(status, spinner, t);
    let row_bg = t.surface;
    let hit = Some(ChatRowTarget::ToolCard(tool_use_id.to_owned()));

    let mut header = vec![
        Span::styled("    │ ", Style::default().fg(t.border).bg(t.bg)),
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
            tool_name.to_owned(),
            Style::default()
                .fg(t.tool_accent)
                .bg(row_bg)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    if let Some(kind) = subagent_type {
        header.push(Span::styled(
            " · ",
            Style::default().fg(t.border_focus).bg(row_bg),
        ));
        header.push(Span::styled(
            kind,
            Style::default()
                .fg(t.accent_secondary)
                .bg(row_bg)
                .add_modifier(Modifier::BOLD),
        ));
    }
    header.push(Span::styled(
        " · ",
        Style::default().fg(t.border_focus).bg(row_bg),
    ));
    header.push(Span::styled(
        format!("{description} "),
        Style::default().fg(t.text).bg(row_bg),
    ));
    if !meta.is_empty() {
        let meta_color = match status {
            AgentStatus::Failed => t.danger,
            AgentStatus::Stopped | AgentStatus::Lost => t.warning,
            _ => t.text_muted,
        };
        header.push(Span::styled(
            format!(" {}", meta.join(" · ")),
            Style::default().fg(meta_color),
        ));
    }
    entries.push((Line::from(header), hit.clone()));

    if expanded && let Some(prompt) = input.get("prompt").and_then(serde_json::Value::as_str) {
        for l in prompt.lines().filter(|l| !l.trim().is_empty()).take(6) {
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
                hit.clone(),
            ));
        }
    }

    let shown: Vec<&EventPayload> = if expanded {
        visible_steps
            .iter()
            .copied()
            .take(MAX_EXPANDED_STEPS)
            .collect()
    } else {
        visible_steps.last().copied().into_iter().collect()
    };
    // Backgrounded agents return "Async agent launched…" immediately; their real report is the
    // `TaskFinished` summary.
    let report: Option<&str> = if backgrounded {
        finish.map(|f| f.summary)
    } else {
        result.and_then(|(c, err)| (!err).then_some(c))
    }
    .filter(|c| !c.trim().is_empty());
    let has_result_block = expanded && report.is_some();
    let count = shown.len();
    for (i, step) in shown.into_iter().enumerate() {
        let is_last = i + 1 == count && !has_result_block;
        let guide = if is_last {
            "    │   └ "
        } else {
            "    │   ├ "
        };
        push_step_line(
            entries,
            t,
            guide,
            step,
            &step_results,
            status == AgentStatus::Running,
            spinner,
            index.text_budget,
            hit.clone(),
        );
        if expanded
            && let EventPayload::ToolCall { tool_use_id, .. } = step
            && let Some((content, true)) = step_results.get(tool_use_id.as_str()).copied()
        {
            let rail = if is_last {
                "    │       ▎ "
            } else {
                "    │   │   ▎ "
            };
            for l in content.lines().take(3) {
                entries.push((
                    Line::from(vec![
                        Span::styled(rail, Style::default().fg(t.danger)),
                        Span::styled(l.to_owned(), Style::default().fg(t.danger)),
                    ]),
                    hit.clone(),
                ));
            }
        }
    }

    if has_result_block && let Some(content) = report {
        entries.push((
            Line::from(vec![
                Span::styled("    │   └ ", Style::default().fg(t.border)),
                Span::styled(
                    "Result",
                    Style::default()
                        .fg(t.text_muted)
                        .add_modifier(Modifier::BOLD),
                ),
            ]),
            hit.clone(),
        ));
        for l in content.lines().take(10) {
            entries.push((
                Line::from(vec![
                    Span::styled("    │       │ ", Style::default().fg(t.border)),
                    Span::styled(l.to_owned(), Style::default().fg(t.text_muted)),
                ]),
                hit.clone(),
            ));
        }
    }

    // Always surface agent-level errors, even when collapsed.
    if let Some((content, true)) = result {
        for l in content.lines().take(10) {
            entries.push((
                Line::from(vec![
                    Span::styled("    │   ▎ ", Style::default().fg(t.danger)),
                    Span::styled(l.to_owned(), Style::default().fg(t.danger)),
                ]),
                None,
            ));
        }
    }
}

/// Renders one nested subagent step (`├ ✓ Read · src/lib.rs`).
#[allow(clippy::too_many_arguments)]
fn push_step_line(
    entries: &mut Entries,
    t: &Theme,
    guide: &'static str,
    step: &EventPayload,
    step_results: &HashMap<&str, (&str, bool)>,
    agent_running: bool,
    spinner: &'static str,
    budget: usize,
    hit: Option<ChatRowTarget>,
) {
    if let EventPayload::ToolImage {
        file: Some(file),
        width,
        height,
        ..
    } = step
    {
        let image = ImageRef::from_deliverable(file, *width, *height);
        push_image_entries(
            entries,
            t,
            None,
            guide,
            Style::default().fg(t.border),
            Style::default(),
            &image,
        );
        return;
    }
    let guide_span = Span::styled(guide, Style::default().fg(t.border));
    let line = match step {
        EventPayload::ToolCall {
            tool_use_id,
            tool_name,
            input,
        } => {
            let (icon, color) = match step_results.get(tool_use_id.as_str()) {
                Some((_, false)) => ("✓", t.success),
                Some((_, true)) => ("✕", t.danger),
                None if agent_running => (spinner, t.accent_secondary),
                None => ("⊘", t.text_muted),
            };
            Line::from(vec![
                guide_span,
                Span::styled(format!("{icon} "), Style::default().fg(color)),
                Span::styled(tool_name.clone(), Style::default().fg(t.tool_accent)),
                Span::styled(" · ", Style::default().fg(t.border_focus)),
                Span::styled(
                    summarize_tool_input(tool_name, input),
                    Style::default().fg(t.text_muted),
                ),
            ])
        }
        EventPayload::ToolResult { content, .. } => Line::from(vec![
            guide_span,
            Span::styled("✕ ", Style::default().fg(t.danger)),
            Span::styled(first_line(content, budget), Style::default().fg(t.danger)),
        ]),
        EventPayload::AssistantText { text, .. } => Line::from(vec![
            guide_span,
            Span::styled("◆ ", Style::default().fg(t.text_muted)),
            Span::styled(first_line(text, budget), Style::default().fg(t.text)),
        ]),
        EventPayload::AssistantThinking { duration_ms, .. } => Line::from(vec![
            guide_span,
            Span::styled(
                match duration_ms {
                    Some(ms) => format!("∴ Thought ({:.1}s)", *ms as f64 / 1000.0),
                    None => "∴ Thought".to_owned(),
                },
                Style::default()
                    .fg(t.text_muted)
                    .add_modifier(Modifier::ITALIC),
            ),
        ]),
        _ => return,
    };
    entries.push((line, hit));
}

/// Renders a `SubagentActivity` whose parent `Agent` call is not in the loaded transcript.
pub(super) fn push_orphan_step(
    entries: &mut Entries,
    t: &Theme,
    index: &TaskIndex<'_>,
    step: &EventPayload,
    spinner: &'static str,
) {
    if matches!(
        step,
        EventPayload::ToolResult {
            is_error: false,
            ..
        }
    ) {
        return;
    }
    push_step_line(
        entries,
        t,
        "    │   └ ",
        step,
        &HashMap::new(),
        false,
        spinner,
        index.text_budget,
        None,
    );
}

fn task_noun(task_type: &str) -> String {
    match task_type {
        TASK_TYPE_AGENT => "Subagent".to_owned(),
        TASK_TYPE_BASH => "Background task".to_owned(),
        "" => "Task".to_owned(),
        other => format!("Task ({other})"),
    }
}

/// Renders a compact muted `⏵ Background task started · …` line. Returns `false` when the
/// task is an agent already shown as a card.
pub(super) fn push_task_started_line(
    entries: &mut Entries,
    t: &Theme,
    index: &TaskIndex<'_>,
    payload: &EventPayload,
) -> bool {
    let EventPayload::TaskStarted {
        task_id,
        tool_use_id,
        task_type,
        description,
        subagent_type,
        ..
    } = payload
    else {
        return false;
    };
    if index.covered_by_card(task_id, tool_use_id.as_deref()) {
        return false;
    }
    let mut spans = vec![
        Span::styled("    ⏵ ", Style::default().fg(t.text_muted)),
        Span::styled(
            format!("{} started", task_noun(task_type)),
            Style::default().fg(t.text_muted),
        ),
    ];
    if let Some(kind) = subagent_type {
        spans.push(Span::styled(" · ", Style::default().fg(t.border)));
        spans.push(Span::styled(
            kind.clone(),
            Style::default().fg(t.accent_secondary),
        ));
    }
    if !description.is_empty() {
        spans.push(Span::styled(" · ", Style::default().fg(t.border)));
        spans.push(Span::styled(
            truncate(description, index.text_budget.saturating_sub(24).max(16)),
            Style::default().fg(t.text_muted),
        ));
    }
    entries.push((Line::from(spans), None));
    true
}

/// Renders a compact `✓ Background task finished · <summary> · 6.0s` line (danger on failure).
/// Returns `false` when the task is an agent already shown as a card.
pub(super) fn push_task_finished_line(
    entries: &mut Entries,
    t: &Theme,
    index: &TaskIndex<'_>,
    payload: &EventPayload,
) -> bool {
    let EventPayload::TaskFinished {
        task_id,
        tool_use_id,
        status,
        summary,
        usage,
        ..
    } = payload
    else {
        return false;
    };
    if index.covered_by_card(task_id, tool_use_id.as_deref()) {
        return false;
    }
    let start = index.starts.get(task_id.as_str());
    let noun = task_noun(start.map_or("", |s| s.task_type));
    let outcome = task_outcome(status);
    let (icon, icon_color, text_color, verb) = match outcome {
        TaskOutcome::Completed => ("✓", t.success, t.text_muted, "finished".to_owned()),
        TaskOutcome::Stopped => ("⊘", t.warning, t.text_muted, status.clone()),
        TaskOutcome::Lost => ("△", t.warning, t.warning, "lost".to_owned()),
        TaskOutcome::Failed => ("✕", t.danger, t.danger, status.clone()),
    };
    let detail = if summary.trim().is_empty() {
        start.map(|s| s.description).unwrap_or_default()
    } else {
        summary.as_str()
    };
    let mut spans = vec![
        Span::styled(format!("    {icon} "), Style::default().fg(icon_color)),
        Span::styled(format!("{noun} {verb}"), Style::default().fg(text_color)),
    ];
    if !detail.trim().is_empty() {
        spans.push(Span::styled(" · ", Style::default().fg(t.border)));
        spans.push(Span::styled(
            first_line(detail, index.text_budget.saturating_sub(30).max(16)),
            Style::default().fg(text_color),
        ));
    }
    for part in usage_parts(usage) {
        spans.push(Span::styled(" · ", Style::default().fg(t.border)));
        spans.push(Span::styled(part, Style::default().fg(t.text_muted)));
    }
    entries.push((Line::from(spans), None));
    true
}

/// Whether any subagent task of the active session is running (drives spinner cache keys).
pub(super) fn has_running_agent(state: &AppState, session_id: Uuid) -> bool {
    state
        .task_overview(session_id)
        .running
        .iter()
        .any(RunningTask::is_agent)
}

/// Places one checklist per turn: at the first `TaskListUpdated` after a user message,
/// showing the last non-empty list of that turn (a list cleared on completion keeps
/// showing its final state).
#[derive(Debug, Default)]
pub(super) struct TaskListPlacement<'a> {
    at: HashMap<usize, &'a [TaskListItem]>,
}

impl<'a> TaskListPlacement<'a> {
    pub(super) fn build(events: &'a [SessionEvent]) -> Self {
        let mut at = HashMap::new();
        let mut anchor: Option<usize> = None;
        for (idx, ev) in events.iter().enumerate() {
            match &ev.payload {
                EventPayload::UserMessage { .. } => anchor = None,
                EventPayload::TaskListUpdated { items } => {
                    let first = *anchor.get_or_insert(idx);
                    if !items.is_empty() {
                        at.insert(first, items.as_slice());
                    }
                }
                _ => {}
            }
        }
        Self { at }
    }

    pub(super) fn items_at(&self, ev_idx: usize) -> Option<&'a [TaskListItem]> {
        self.at.get(&ev_idx).copied()
    }
}

/// Compact checklist: `Tasks 1/3` header and one `✓ / ▸ / ○` row per item.
pub(super) fn push_task_list(entries: &mut Entries, t: &Theme, items: &[TaskListItem]) {
    entries.push((
        Line::from(vec![
            Span::styled("  ☰ ", Style::default().fg(t.accent_secondary)),
            Span::styled(
                "Tasks",
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(" · {}", hespa_proto::task_list_progress(items)),
                Style::default().fg(t.text_muted),
            ),
        ]),
        None,
    ));
    for item in items {
        let (icon, icon_style, text_style) = match item.status {
            TaskListStatus::Completed => (
                "✓",
                Style::default().fg(t.success),
                Style::default()
                    .fg(t.text_muted)
                    .add_modifier(Modifier::CROSSED_OUT),
            ),
            TaskListStatus::InProgress => (
                "▸",
                Style::default().fg(t.accent_secondary),
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            ),
            TaskListStatus::Pending => (
                "○",
                Style::default().fg(t.text_muted),
                Style::default().fg(t.text),
            ),
        };
        entries.push((
            Line::from(vec![
                Span::styled("    ", Style::default()),
                Span::styled(format!("{icon} "), icon_style),
                Span::styled(item.label().to_owned(), text_style),
            ]),
            None,
        ));
    }
    entries.push((Line::from(""), None));
}

/// Rows reserved for an image thumbnail (when `images` draws them) and the image's caption
/// line `🖼 name · W×H · size`. Clicking either opens the image viewer. `guide` prefixes
/// every row (a rail or indent), `row_style` styles the whole row (card background).
pub(super) fn push_image_entries(
    entries: &mut Entries,
    t: &Theme,
    images: Option<&InlineImages>,
    guide: &'static str,
    guide_style: Style,
    row_style: Style,
    image: &ImageRef,
) {
    let thumbnails = images.is_some_and(InlineImages::thumbnails_enabled);
    let dims = images.and_then(|i| i.dims(&image.key));
    if thumbnails && let Some(images) = images {
        images.register(image);
        let indent = unicode_width::UnicodeWidthStr::width(guide) as u16;
        for row in 0..THUMB_ROWS {
            entries.push((
                Line::from(Span::styled(guide, guide_style)).style(row_style),
                Some(ChatRowTarget::ImageThumb {
                    key: image.key.clone(),
                    row,
                    indent,
                }),
            ));
        }
    }
    entries.push((
        Line::from(vec![
            Span::styled(guide, guide_style),
            Span::styled(
                image_caption(image, dims),
                row_style.fg(t.accent_secondary),
            ),
            Span::styled("  click or v to view", row_style.fg(t.text_muted)),
        ])
        .style(row_style),
        Some(ChatRowTarget::Image(image.key.clone())),
    ));
}
