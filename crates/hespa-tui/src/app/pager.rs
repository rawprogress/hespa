//! Full-output pager (`Modal::OutputPager`): the complete input, diff and result of one
//! tool call (or one thought block) that the chat transcript only previews. Scrollable,
//! searchable with `/` + `n` / `N`, and copyable. Pure state; rendering lives in
//! `ui::modals_pager`, keys in `input::modals_pager`.

use hespa_proto::EventPayload;
use similar::{ChangeTag, TextDiff};

use super::{AppState, is_agent_tool};

/// How a pager line is styled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PagerLineKind {
    /// Section heading ("Input", "Output", …).
    Section,
    Plain,
    Added,
    Removed,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PagerLine {
    pub kind: PagerLineKind,
    pub text: String,
}

impl PagerLine {
    fn new(kind: PagerLineKind, text: impl Into<String>) -> Self {
        Self {
            kind,
            text: text.into(),
        }
    }
}

/// State of the full-output pager.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputPager {
    pub title: String,
    pub lines: Vec<PagerLine>,
    /// First visible logical line.
    pub scroll: usize,
    /// `Some` while typing a search query after `/`.
    pub search_input: Option<String>,
    /// Last committed query (case-insensitive).
    pub query: String,
    /// Logical line indices matching `query`.
    pub matches: Vec<usize>,
    /// Index into `matches` of the current match.
    pub current_match: usize,
}

impl OutputPager {
    pub fn new(title: impl Into<String>, lines: Vec<PagerLine>) -> Self {
        Self {
            title: title.into(),
            lines,
            scroll: 0,
            search_input: None,
            query: String::new(),
            matches: Vec::new(),
            current_match: 0,
        }
    }

    pub fn max_scroll(&self) -> usize {
        self.lines.len().saturating_sub(1)
    }

    pub fn scroll_by(&mut self, delta: isize) {
        self.scroll = self
            .scroll
            .saturating_add_signed(delta)
            .min(self.max_scroll());
    }

    /// Commits `query` (empty clears the search) and jumps to the first match at or
    /// below the current scroll position, wrapping to the top.
    pub fn set_query(&mut self, query: &str) {
        self.query = query.trim().to_owned();
        let needle = self.query.to_lowercase();
        self.matches = if needle.is_empty() {
            Vec::new()
        } else {
            self.lines
                .iter()
                .enumerate()
                .filter(|(_, l)| l.text.to_lowercase().contains(&needle))
                .map(|(i, _)| i)
                .collect()
        };
        self.current_match = self
            .matches
            .iter()
            .position(|&i| i >= self.scroll)
            .unwrap_or(0);
        if let Some(&line) = self.matches.get(self.current_match) {
            self.scroll = line;
        }
    }

    /// `n` (forward) / `N` (backward) through the matches, wrapping around.
    pub fn step_match(&mut self, forward: bool) -> bool {
        let n = self.matches.len();
        if n == 0 {
            return false;
        }
        self.current_match = if forward {
            (self.current_match + 1) % n
        } else {
            (self.current_match + n - 1) % n
        };
        if let Some(&line) = self.matches.get(self.current_match) {
            self.scroll = line;
        }
        true
    }

    /// Plain text of every line, for the clipboard.
    pub fn plain_text(&self) -> String {
        let mut out = String::new();
        for l in &self.lines {
            let prefix = match l.kind {
                PagerLineKind::Added => "+ ",
                PagerLineKind::Removed => "- ",
                _ => "",
            };
            out.push_str(prefix);
            out.push_str(&l.text);
            out.push('\n');
        }
        out
    }
}

fn push_text(lines: &mut Vec<PagerLine>, kind: PagerLineKind, text: &str) {
    lines.extend(text.lines().map(|l| PagerLine::new(kind, l)));
}

fn push_diff(lines: &mut Vec<PagerLine>, old: &str, new: &str) {
    let diff = TextDiff::from_lines(old, new);
    for change in diff.iter_all_changes() {
        let kind = match change.tag() {
            ChangeTag::Delete => PagerLineKind::Removed,
            ChangeTag::Insert => PagerLineKind::Added,
            ChangeTag::Equal => PagerLineKind::Plain,
        };
        let text = change.to_string_lossy();
        lines.push(PagerLine::new(kind, text.trim_end_matches('\n')));
    }
}

/// Full pager lines for one tool call: input (a full diff for `Edit` / `MultiEdit`, the
/// file content for `Write`, pretty JSON otherwise) followed by the complete result.
pub fn tool_pager_lines(
    tool_name: &str,
    input: &serde_json::Value,
    result: Option<(&str, bool)>,
) -> Vec<PagerLine> {
    let mut lines = Vec::new();
    let str_field = |v: &serde_json::Value, k: &str| {
        v.get(k)
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
    };
    let path = str_field(input, "file_path").unwrap_or_default();
    match tool_name {
        "Edit" if input.get("old_string").is_some() => {
            lines.push(PagerLine::new(
                PagerLineKind::Section,
                format!("Diff {path}"),
            ));
            push_diff(
                &mut lines,
                &str_field(input, "old_string").unwrap_or_default(),
                &str_field(input, "new_string").unwrap_or_default(),
            );
        }
        "MultiEdit" if input.get("edits").is_some_and(serde_json::Value::is_array) => {
            let edits = input
                .get("edits")
                .and_then(serde_json::Value::as_array)
                .cloned()
                .unwrap_or_default();
            for (i, edit) in edits.iter().enumerate() {
                lines.push(PagerLine::new(
                    PagerLineKind::Section,
                    format!("Diff {path} · edit {}/{}", i + 1, edits.len()),
                ));
                push_diff(
                    &mut lines,
                    &str_field(edit, "old_string").unwrap_or_default(),
                    &str_field(edit, "new_string").unwrap_or_default(),
                );
            }
        }
        "Write" if input.get("content").is_some() => {
            lines.push(PagerLine::new(
                PagerLineKind::Section,
                format!("Content {path}"),
            ));
            push_text(
                &mut lines,
                PagerLineKind::Added,
                &str_field(input, "content").unwrap_or_default(),
            );
        }
        _ => {
            lines.push(PagerLine::new(PagerLineKind::Section, "Input"));
            let pretty = serde_json::to_string_pretty(input).unwrap_or_default();
            push_text(&mut lines, PagerLineKind::Plain, &pretty);
        }
    }
    match result {
        Some((content, is_error)) => {
            let (heading, kind) = if is_error {
                ("Error", PagerLineKind::Error)
            } else {
                ("Output", PagerLineKind::Plain)
            };
            lines.push(PagerLine::new(PagerLineKind::Plain, ""));
            lines.push(PagerLine::new(PagerLineKind::Section, heading));
            if content.trim().is_empty() {
                lines.push(PagerLine::new(PagerLineKind::Plain, "(empty)"));
            } else {
                push_text(&mut lines, kind, content);
            }
        }
        None => {
            lines.push(PagerLine::new(PagerLineKind::Plain, ""));
            lines.push(PagerLine::new(PagerLineKind::Section, "Output"));
            lines.push(PagerLine::new(PagerLineKind::Plain, "(no result yet)"));
        }
    }
    lines
}

impl AppState {
    /// `tool_use_id` of the most recent regular (non-subagent) tool call in the active
    /// session: the default target of the pager when no card is selected.
    pub fn latest_tool_use_id(&self) -> Option<String> {
        let sid = self.active_session_id()?;
        self.events_by_session
            .get(&sid)?
            .iter()
            .rev()
            .find_map(|ev| match &ev.payload {
                EventPayload::ToolCall {
                    tool_use_id,
                    tool_name,
                    ..
                } if !is_agent_tool(tool_name) => Some(tool_use_id.clone()),
                _ => None,
            })
    }

    /// Regular tool call ids of the active session in transcript order (for `[` / `]`).
    pub fn tool_use_ids(&self) -> Vec<String> {
        let Some(sid) = self.active_session_id() else {
            return Vec::new();
        };
        self.events_by_session
            .get(&sid)
            .map(|evs| {
                evs.iter()
                    .filter_map(|ev| match &ev.payload {
                        EventPayload::ToolCall {
                            tool_use_id,
                            tool_name,
                            ..
                        } if !is_agent_tool(tool_name) => Some(tool_use_id.clone()),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Builds the pager for one tool call of the active session (call and/or result).
    pub fn tool_output_pager(&self, tool_use_id: &str) -> Option<OutputPager> {
        let sid = self.active_session_id()?;
        let events = self.events_by_session.get(&sid)?;
        let mut call: Option<(&str, &serde_json::Value)> = None;
        let mut result: Option<(&str, bool)> = None;
        for ev in events {
            match &ev.payload {
                EventPayload::ToolCall {
                    tool_use_id: id,
                    tool_name,
                    input,
                } if id == tool_use_id => call = Some((tool_name.as_str(), input)),
                EventPayload::ToolResult {
                    tool_use_id: id,
                    content,
                    is_error,
                } if id == tool_use_id => result = Some((content.as_str(), *is_error)),
                _ => {}
            }
        }
        let (title, lines) = match (call, result) {
            (Some((name, input)), result) => {
                let summary = crate::ui::summarize_tool_input(name, input);
                (
                    format!("{name} · {summary}"),
                    tool_pager_lines(name, input, result),
                )
            }
            (None, Some((content, is_error))) => {
                let mut lines = Vec::new();
                let kind = if is_error {
                    PagerLineKind::Error
                } else {
                    PagerLineKind::Plain
                };
                lines.push(PagerLine::new(
                    PagerLineKind::Section,
                    if is_error { "Error" } else { "Output" },
                ));
                push_text(&mut lines, kind, content);
                ("Tool result".to_owned(), lines)
            }
            (None, None) => return None,
        };
        Some(OutputPager::new(title, lines))
    }

    /// Builds the pager for one `Thought` block of the active session.
    pub fn thought_pager(&self, seq: i64) -> Option<OutputPager> {
        let sid = self.active_session_id()?;
        let text = self
            .events_by_session
            .get(&sid)?
            .iter()
            .find_map(|ev| match &ev.payload {
                EventPayload::AssistantThinking { text, .. } if ev.seq == seq => Some(text),
                _ => None,
            })?;
        let mut lines = Vec::new();
        push_text(&mut lines, PagerLineKind::Plain, text);
        Some(OutputPager::new("Thought", lines))
    }

    /// Opens the full-output pager for `tool_use_id` (or the selected / latest tool card)
    /// and returns whether a pager opened.
    pub fn open_tool_output(&mut self, tool_use_id: Option<&str>) -> bool {
        let target = tool_use_id
            .map(str::to_owned)
            .or_else(|| self.selected_tool_id.clone())
            .or_else(|| self.latest_tool_use_id());
        let Some(pager) = target.as_deref().and_then(|id| self.tool_output_pager(id)) else {
            self.status_banner = Some("No tool output in this thread".to_owned());
            return false;
        };
        self.selected_tool_id = target;
        self.modal = super::Modal::OutputPager(Box::new(pager));
        true
    }

    /// Selects the previous / next tool card (`[` / `]` in the chat pane).
    pub fn step_selected_tool(&mut self, forward: bool) {
        let ids = self.tool_use_ids();
        if ids.is_empty() {
            return;
        }
        let pos = self
            .selected_tool_id
            .as_ref()
            .and_then(|id| ids.iter().position(|i| i == id));
        let next = match (pos, forward) {
            (None, _) => ids.len() - 1,
            (Some(p), true) => (p + 1).min(ids.len() - 1),
            (Some(p), false) => p.saturating_sub(1),
        };
        self.selected_tool_id = ids.get(next).cloned();
        self.chat_toggle_rev = self.chat_toggle_rev.wrapping_add(1);
    }
}
