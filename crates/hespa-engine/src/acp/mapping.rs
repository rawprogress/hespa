//! Maps ACP `session/update` notifications and prompt results to Hespa [`EventPayload`]s.
//!
//! [`UpdateMapper`] is a pure state machine: streamed message/thought chunks become
//! `TextDelta`/`ThinkingDelta` and are flushed into `AssistantText`/`AssistantThinking`
//! before each tool call and at the end of a turn; tool calls are tracked by
//! `toolCallId` so a call is announced once (`ToolCall`) and finished once
//! (`ToolResult`, plus `ToolImage` for image content); `plan` becomes the unified
//! `TaskListUpdated` checklist.

use std::collections::{HashMap, HashSet};

use hespa_proto::{
    ContextUsage, EventPayload, SlashCommandInfo, TaskListItem, TaskListStatus, TurnUsage,
};
use serde_json::{Value, json};

use super::wire::{content_block_text, object_with};

/// Upper bound for a tool result's text content.
const MAX_TOOL_RESULT_CHARS: usize = 64 * 1024;

#[derive(Debug, Clone, Default)]
struct ToolCallState {
    title: String,
    kind: String,
    name: Option<String>,
    raw_input: Option<Value>,
    raw_output: Option<Value>,
    content: Vec<Value>,
    locations: Vec<Value>,
    status: String,
    announced: bool,
    finished: bool,
}

impl ToolCallState {
    fn merge(&mut self, update: &Value) {
        if let Some(title) = update.get("title").and_then(Value::as_str) {
            self.title = title.to_owned();
        }
        if let Some(kind) = update.get("kind").and_then(Value::as_str) {
            self.kind = kind.to_owned();
        }
        if let Some(name) = update.get("name").and_then(Value::as_str) {
            self.name = Some(name.to_owned());
        }
        if let Some(input) = update.get("rawInput").filter(|v| !v.is_null()) {
            self.raw_input = Some(input.clone());
        }
        if let Some(output) = update.get("rawOutput").filter(|v| !v.is_null()) {
            self.raw_output = Some(output.clone());
        }
        if let Some(content) = update.get("content").and_then(Value::as_array) {
            self.content = content.clone();
        }
        if let Some(locations) = update.get("locations").and_then(Value::as_array) {
            self.locations = locations.clone();
        }
        if let Some(status) = update.get("status").and_then(Value::as_str) {
            self.status = status.to_owned();
        }
    }

    fn diff(&self) -> Option<&Value> {
        self.content
            .iter()
            .find(|c| c.get("type").and_then(Value::as_str) == Some("diff"))
    }

    /// Whether the call carries enough to be shown. Agents such as OpenCode announce a
    /// call as `pending` with an empty `rawInput` and send the real input (path, command)
    /// in the next `tool_call_update`; announcing the empty shell would leave the card
    /// without input or diff for good.
    fn ready(&self) -> bool {
        let has_input = self
            .raw_input
            .as_ref()
            .is_some_and(|raw| !raw.as_object().is_some_and(serde_json::Map::is_empty));
        has_input || !self.content.is_empty() || !matches!(self.status.as_str(), "" | "pending")
    }

    /// Whether the call edits or writes a file (ACP kind `edit`, or an edit/write tool name).
    fn is_file_edit(&self) -> bool {
        if self.kind == "edit" {
            return true;
        }
        let name = self
            .name
            .as_deref()
            .unwrap_or(self.title.as_str())
            .to_ascii_lowercase();
        ["edit", "write", "replace", "create_file"]
            .iter()
            .any(|w| name.contains(w))
    }

    /// Hespa tool name: file edits with a diff become `Edit` (rendered as a diff by every
    /// client); otherwise the agent's own tool name, the ACP kind, or the title.
    fn tool_name(&self) -> String {
        if self.diff().is_some() {
            return "Edit".to_owned();
        }
        if let Some(name) = self.name.as_deref().filter(|n| !n.trim().is_empty()) {
            return name.to_owned();
        }
        let kind = match self.kind.as_str() {
            "read" => "Read",
            "edit" => "Edit",
            "delete" => "Delete",
            "move" => "Move",
            "search" => "Search",
            "execute" => "Execute",
            "think" => "Think",
            "fetch" => "Fetch",
            "switch_mode" => "SwitchMode",
            _ => "",
        };
        if !kind.is_empty() {
            return kind.to_owned();
        }
        if self.title.trim().is_empty() {
            "Tool".to_owned()
        } else {
            self.title.clone()
        }
    }

    /// Tool input: a diff as Claude-style `file_path`/`old_string`/`new_string`, otherwise
    /// the agent's `rawInput` (or the title and locations when it sent none).
    fn input(&self) -> Value {
        if let Some(diff) = self.diff() {
            return object_with(
                None,
                &[
                    (
                        "file_path",
                        diff.get("path").cloned().unwrap_or(Value::Null),
                    ),
                    (
                        "old_string",
                        Value::String(
                            diff.get("oldText")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_owned(),
                        ),
                    ),
                    (
                        "new_string",
                        diff.get("newText").cloned().unwrap_or(Value::Null),
                    ),
                    ("title", Value::String(self.title.clone())),
                ],
            );
        }
        if let Some(raw) = &self.raw_input
            && (raw.is_object() && raw.as_object().is_some_and(|o| !o.is_empty())
                || !raw.is_object())
        {
            if self.is_file_edit()
                && let Value::Object(obj) = raw
            {
                return Value::Object(with_edit_aliases(obj));
            }
            return raw.clone();
        }
        let locations: Vec<Value> = self
            .locations
            .iter()
            .filter_map(|l| l.get("path").cloned())
            .collect();
        object_with(
            None,
            &[
                ("title", Value::String(self.title.clone())),
                (
                    "locations",
                    if locations.is_empty() {
                        Value::Null
                    } else {
                        Value::Array(locations)
                    },
                ),
            ],
        )
    }

    fn result_text(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        for item in &self.content {
            match item.get("type").and_then(Value::as_str) {
                Some("content") => {
                    if let Some(text) = item.get("content").and_then(content_block_text)
                        && !text.trim().is_empty()
                    {
                        parts.push(text);
                    }
                }
                Some("diff") => {
                    let path = item.get("path").and_then(Value::as_str).unwrap_or("file");
                    let old = item.get("oldText").and_then(Value::as_str);
                    let new = item
                        .get("newText")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    parts.push(render_diff(path, old, new));
                }
                Some("terminal") => {
                    if let Some(id) = item.get("terminalId").and_then(Value::as_str) {
                        parts.push(format!("[terminal {id}]"));
                    }
                }
                _ => {}
            }
        }
        if parts.is_empty()
            && let Some(output) = &self.raw_output
        {
            let text = match output {
                Value::String(s) => s.clone(),
                Value::Object(o) if o.is_empty() => String::new(),
                other => other
                    .get("output")
                    .or_else(|| other.get("stdout"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| other.to_string()),
            };
            if !text.trim().is_empty() {
                parts.push(text);
            }
        }
        truncate(parts.join("\n"), MAX_TOOL_RESULT_CHARS)
    }

    fn images(&self) -> Vec<(String, String)> {
        self.content
            .iter()
            .filter_map(|item| {
                let block = if item.get("type").and_then(Value::as_str) == Some("content") {
                    item.get("content")?
                } else {
                    return None;
                };
                if block.get("type").and_then(Value::as_str) != Some("image") {
                    return None;
                }
                let data = block.get("data").and_then(Value::as_str)?.to_owned();
                let mime = block
                    .get("mimeType")
                    .and_then(Value::as_str)
                    .unwrap_or("image/png")
                    .to_owned();
                Some((mime, data))
            })
            .collect()
    }

    fn is_terminal(&self) -> bool {
        matches!(self.status.as_str(), "completed" | "failed")
    }
}

/// Agent spellings of file-edit arguments and the keys every Hespa client renders diffs
/// from (`file_path` / `old_string` / `new_string` / `content`, as Claude Code names them).
const EDIT_ARG_ALIASES: &[(&str, &[&str])] = &[
    (
        "file_path",
        &[
            "filePath",
            "path",
            "Path",
            "TargetFile",
            "AbsolutePath",
            "absolute_path",
        ],
    ),
    (
        "old_string",
        &["oldString", "old_str", "Target", "TargetContent"],
    ),
    (
        "new_string",
        &["newString", "new_str", "Replacement", "ReplacementContent"],
    ),
    ("content", &["Content", "CodeContent", "FileContent"]),
];

/// `raw` plus the Claude-style keys of its file-edit arguments (OpenCode `filePath` /
/// `oldString`, Antigravity `Path` / `Target` / `Replacement` / `Content`, …), so tool
/// cards render a diff. The agent's own keys are kept.
fn with_edit_aliases(raw: &serde_json::Map<String, Value>) -> serde_json::Map<String, Value> {
    let mut out = raw.clone();
    for (canonical, spellings) in EDIT_ARG_ALIASES {
        if out.contains_key(*canonical) {
            continue;
        }
        if let Some(value) = spellings
            .iter()
            .find_map(|k| raw.get(*k).filter(|v| v.is_string()))
        {
            out.insert((*canonical).to_owned(), value.clone());
        }
    }
    out
}

/// Antigravity's own tool name (`name`, else the title it repeats it in).
fn antigravity_tool_name(state: &ToolCallState) -> Option<&str> {
    state
        .name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .or_else(|| Some(state.title.trim()).filter(|t| !t.is_empty()))
}

/// `mcp__<server>__<tool>` name and arguments for an Antigravity MCP call: a lazy
/// `call_mcp_tool` (`rawInput.ServerName` / `ToolName` / `Arguments`) or an eager
/// `mcp_<server>_<tool>` tool of a known server. `None` for every other tool.
fn antigravity_mcp_view(state: &ToolCallState, servers: &[String]) -> Option<(String, Value)> {
    let name = antigravity_tool_name(state)?;
    if name == AGY_CALL_MCP_TOOL {
        let raw = state.raw_input.as_ref()?;
        let server = raw.get("ServerName").and_then(Value::as_str)?.trim();
        let tool = raw.get("ToolName").and_then(Value::as_str)?.trim();
        if server.is_empty() || tool.is_empty() {
            return None;
        }
        let args = raw
            .get("Arguments")
            .filter(|a| a.is_object())
            .cloned()
            .unwrap_or_else(|| json!({}));
        return Some((format!("mcp__{server}__{tool}"), args));
    }
    let rest = name.strip_prefix("mcp_")?;
    let server = servers
        .iter()
        .filter(|s| {
            rest.strip_prefix(s.as_str())
                .is_some_and(|t| t.len() > 1 && t.starts_with('_'))
        })
        .max_by_key(|s| s.len())?;
    let tool = &rest[server.len() + 1..];
    Some((format!("mcp__{server}__{tool}"), state.input()))
}

/// `mcp__<server>__<tool>` for an OpenCode call of an MCP tool of a known server, which
/// OpenCode names (and titles) `<server>_<tool>`. `None` for every other tool.
fn opencode_mcp_name(state: &ToolCallState, servers: &[String]) -> Option<String> {
    if state.diff().is_some() {
        return None;
    }
    let name = state
        .name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .or_else(|| Some(state.title.trim()).filter(|t| !t.is_empty()))?;
    let server = servers
        .iter()
        .filter(|s| {
            name.strip_prefix(s.as_str())
                .is_some_and(|t| t.len() > 1 && t.starts_with('_'))
        })
        .max_by_key(|s| s.len())?;
    Some(format!("mcp__{server}__{}", &name[server.len() + 1..]))
}

/// Minimal unified-style diff for a tool result (`-` old lines, `+` new lines).
fn render_diff(path: &str, old: Option<&str>, new: &str) -> String {
    let mut out = format!("--- {path}\n+++ {path}\n");
    if let Some(old) = old {
        for line in old.lines() {
            out.push('-');
            out.push_str(line);
            out.push('\n');
        }
    }
    for line in new.lines() {
        out.push('+');
        out.push_str(line);
        out.push('\n');
    }
    out.trim_end().to_owned()
}

fn truncate(mut text: String, max: usize) -> String {
    if text.len() > max {
        let mut cut = max;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        text.truncate(cut);
        text.push_str("\n… (truncated)");
    }
    text
}

/// Turns one ACP `plan` update into checklist items.
pub fn plan_items(update: &Value) -> Vec<TaskListItem> {
    update
        .get("entries")
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(|e| {
                    let content = e.get("content").and_then(Value::as_str)?.trim();
                    if content.is_empty() {
                        return None;
                    }
                    Some(TaskListItem {
                        content: content.to_owned(),
                        status: e
                            .get("status")
                            .and_then(Value::as_str)
                            .and_then(TaskListStatus::parse_lenient)
                            .unwrap_or_default(),
                        active_form: None,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Parses `availableCommands` into slash commands.
pub fn slash_commands(update: &Value) -> Vec<SlashCommandInfo> {
    update
        .get("availableCommands")
        .and_then(Value::as_array)
        .map(|cmds| {
            cmds.iter()
                .filter_map(|c| {
                    let name = c.get("name").and_then(Value::as_str)?.trim();
                    if name.is_empty() {
                        return None;
                    }
                    Some(SlashCommandInfo {
                        name: name.trim_start_matches('/').to_owned(),
                        description: c
                            .get("description")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .trim()
                            .to_owned(),
                        argument_hint: c
                            .get("input")
                            .and_then(|i| i.get("hint"))
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Session-level facts learned from updates that do not map to timeline events.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SessionFacts {
    pub commands: Option<Vec<SlashCommandInfo>>,
    pub current_mode: Option<String>,
    pub config_options: Option<Value>,
}

/// Antigravity's native tool that routes lazily loaded MCP tools.
const AGY_CALL_MCP_TOOL: &str = "call_mcp_tool";
/// Antigravity's blocking multiple-choice question tool.
const AGY_ASK_QUESTION: &str = "ask_question";
/// Result recorded for an `ask_question` still pending when the turn ends: Antigravity
/// ends the turn with the question as text and takes the next message as the answer.
pub const AGY_ASK_QUESTION_PENDING: &str =
    "Asked the user; their answer arrives as the next message.";

/// Stateful mapper for one ACP session.
#[derive(Debug, Default)]
pub struct UpdateMapper {
    text: String,
    thought: String,
    turn_text: String,
    tools: HashMap<String, ToolCallState>,
    /// Tool calls already closed in an earlier turn. Agents keep reporting a cancelled
    /// call after the turn ended (Antigravity sends its final `tool_call_update` late);
    /// re-announcing it would look like a new turn.
    closed_tools: HashSet<String>,
    context: Option<ContextUsage>,
    cost_usd: f64,
    /// Antigravity (`agy acp`) shapes: MCP calls through `call_mcp_tool` / eager
    /// `mcp_<server>_<tool>` names and `ask_question`. Off for every other agent.
    antigravity: bool,
    /// OpenCode (`opencode acp`): MCP tools it calls directly are titled `<server>_<tool>`.
    opencode: bool,
    /// MCP server names passed in `session/new` (resolves eager `mcp_<server>_<tool>`).
    mcp_servers: Vec<String>,
}

impl UpdateMapper {
    /// Mapper for Antigravity CLI sessions (`agy acp`): MCP tool calls are reported as
    /// `mcp__<server>__<tool>` like Claude Code and Codex name them, and an
    /// `ask_question` left pending at the end of a turn is closed without an error.
    pub fn antigravity() -> Self {
        Self {
            antigravity: true,
            ..Self::default()
        }
    }

    /// Mapper for OpenCode sessions (`opencode acp`): MCP tools, which OpenCode titles
    /// `<server>_<tool>`, are reported as `mcp__<server>__<tool>`.
    pub fn opencode() -> Self {
        Self {
            opencode: true,
            ..Self::default()
        }
    }

    /// Records the MCP server names of the session (used by the Antigravity mapping).
    pub fn set_mcp_servers(&mut self, names: Vec<String>) {
        self.mcp_servers = names;
    }

    /// Hespa tool name and input for `state`, normalizing Antigravity MCP calls.
    fn tool_view(&self, state: &ToolCallState) -> (String, Value) {
        if self.antigravity
            && let Some(view) = antigravity_mcp_view(state, &self.mcp_servers)
        {
            return view;
        }
        if self.opencode
            && let Some(name) = opencode_mcp_name(state, &self.mcp_servers)
        {
            return (name, state.input());
        }
        (state.tool_name(), state.input())
    }
    /// Latest context-window measurement.
    pub fn context(&self) -> Option<ContextUsage> {
        self.context
    }

    /// Maps one `session/update` `update` object. Returns timeline events plus any
    /// session facts (commands, mode) it carried.
    pub fn on_update(&mut self, update: &Value) -> (Vec<EventPayload>, SessionFacts) {
        let mut facts = SessionFacts::default();
        let kind = update
            .get("sessionUpdate")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let events = match kind {
            "agent_message_chunk" => {
                let text = update
                    .get("content")
                    .and_then(content_block_text)
                    .unwrap_or_default();
                if text.is_empty() {
                    Vec::new()
                } else {
                    let mut out = self.flush_thought();
                    self.text.push_str(&text);
                    self.turn_text.push_str(&text);
                    out.push(EventPayload::TextDelta { text });
                    out
                }
            }
            "agent_thought_chunk" => {
                let text = update
                    .get("content")
                    .and_then(content_block_text)
                    .unwrap_or_default();
                if text.is_empty() {
                    Vec::new()
                } else {
                    self.thought.push_str(&text);
                    vec![EventPayload::ThinkingDelta { text }]
                }
            }
            "tool_call" | "tool_call_update" => self.on_tool_call(update),
            "plan" => vec![EventPayload::TaskListUpdated {
                items: plan_items(update),
            }],
            "available_commands_update" => {
                facts.commands = Some(slash_commands(update));
                Vec::new()
            }
            "current_mode_update" => {
                facts.current_mode = update
                    .get("currentModeId")
                    .or_else(|| update.get("modeId"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                Vec::new()
            }
            "config_option_update" => {
                facts.config_options = update.get("configOptions").cloned();
                Vec::new()
            }
            "usage_update" => {
                let used = update.get("used").and_then(Value::as_u64);
                let size = update.get("size").and_then(Value::as_u64).unwrap_or(0);
                if let Some(cost) = update.get("cost")
                    && cost
                        .get("currency")
                        .and_then(Value::as_str)
                        .is_none_or(|c| c.eq_ignore_ascii_case("usd"))
                    && let Some(amount) = cost.get("amount").and_then(Value::as_f64)
                {
                    self.cost_usd = amount;
                }
                match used {
                    Some(used) => {
                        let usage = ContextUsage {
                            used_tokens: used,
                            window_tokens: size,
                        };
                        self.context = Some(usage);
                        vec![EventPayload::ContextUsage { usage }]
                    }
                    None => Vec::new(),
                }
            }
            // `user_message_chunk` only appears while a loaded session replays its
            // history; `session_info_update` carries an agent-side title.
            _ => Vec::new(),
        };
        (events, facts)
    }

    fn on_tool_call(&mut self, update: &Value) -> Vec<EventPayload> {
        let Some(id) = update
            .get("toolCallId")
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            return Vec::new();
        };
        if self.closed_tools.contains(&id) {
            return Vec::new();
        }
        let mut out = Vec::new();
        let state = self.tools.entry(id.clone()).or_default();
        state.merge(update);
        if !state.ready() {
            return out;
        }
        out.extend(self.announce(&id));
        let Some(state) = self.tools.get_mut(&id) else {
            return out;
        };
        if state.is_terminal() && !state.finished {
            state.finished = true;
            for (media_type, data) in state.images() {
                out.push(EventPayload::ToolImage {
                    tool_use_id: id.clone(),
                    media_type,
                    width: None,
                    height: None,
                    size_bytes: 0,
                    file: None,
                    data_base64: Some(data),
                });
            }
            out.push(EventPayload::ToolResult {
                tool_use_id: id,
                content: state.result_text(),
                is_error: state.status == "failed",
            });
        }
        out
    }

    /// Announces tool call `id` (`ToolCall`, after flushing buffered text) unless it
    /// already was.
    fn announce(&mut self, id: &str) -> Vec<EventPayload> {
        let Some(state) = self.tools.get_mut(id) else {
            return Vec::new();
        };
        if state.announced {
            return Vec::new();
        }
        state.announced = true;
        let snapshot = state.clone();
        let (name, input) = self.tool_view(&snapshot);
        let mut out = self.flush_text();
        out.push(EventPayload::ToolCall {
            tool_use_id: id.to_owned(),
            tool_name: name,
            input,
        });
        out
    }

    /// Announces a tool call a permission request refers to before its prompt is shown,
    /// so the prompt attaches to a visible card.
    pub fn announce_for_permission(&mut self, id: Option<&str>) -> Vec<EventPayload> {
        match id {
            Some(id) if !self.closed_tools.contains(id) => self.announce(id),
            _ => Vec::new(),
        }
    }

    /// Merges the tool call of a `session/request_permission` and returns the Hespa tool
    /// name, description (title) and input for the permission prompt.
    pub fn permission_view(
        &mut self,
        tool_call: &Value,
    ) -> (Option<String>, String, String, Value) {
        let id = tool_call
            .get("toolCallId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let mut scratch = ToolCallState::default();
        let state = match &id {
            Some(id) => self.tools.entry(id.clone()).or_default(),
            None => &mut scratch,
        };
        // The permission request repeats the tool call but must not change its status.
        let status = state.status.clone();
        state.merge(tool_call);
        if !status.is_empty() {
            state.status = status;
        }
        let snapshot = state.clone();
        let (name, input) = self.tool_view(&snapshot);
        (id, name, snapshot.title, input)
    }

    /// Emits buffered thinking as `AssistantThinking`.
    fn flush_thought(&mut self) -> Vec<EventPayload> {
        let thought = std::mem::take(&mut self.thought);
        if thought.trim().is_empty() {
            Vec::new()
        } else {
            vec![EventPayload::AssistantThinking {
                text: thought,
                duration_ms: None,
            }]
        }
    }

    /// Emits buffered thinking and text as `AssistantThinking` / `AssistantText`.
    pub fn flush_text(&mut self) -> Vec<EventPayload> {
        let mut out = self.flush_thought();
        let text = std::mem::take(&mut self.text);
        if !text.trim().is_empty() {
            out.push(EventPayload::AssistantText {
                text,
                thinking_duration_ms: None,
            });
        }
        out
    }

    /// Closes tool calls the agent left open (cancelled turn), so every `ToolCall` gets
    /// a `ToolResult`.
    fn close_open_tools(&mut self, reason: &str, cancelled: bool) -> Vec<EventPayload> {
        let antigravity = self.antigravity;
        let mut out = Vec::new();
        let mut ids: Vec<&String> = self
            .tools
            .iter()
            .filter(|(_, s)| !s.finished)
            .map(|(id, _)| id)
            .collect();
        ids.sort();
        let ids: Vec<String> = ids.into_iter().cloned().collect();
        for id in ids {
            // A call still waiting for its input is shown now, so it gets its result.
            out.extend(self.announce(&id));
            if let Some(state) = self.tools.get_mut(&id) {
                state.finished = true;
                let pending_question = antigravity
                    && !cancelled
                    && antigravity_tool_name(state) == Some(AGY_ASK_QUESTION);
                out.push(if pending_question {
                    EventPayload::ToolResult {
                        tool_use_id: id,
                        content: AGY_ASK_QUESTION_PENDING.to_owned(),
                        is_error: false,
                    }
                } else {
                    EventPayload::ToolResult {
                        tool_use_id: id,
                        content: reason.to_owned(),
                        is_error: true,
                    }
                });
            }
        }
        out
    }

    /// Ends a turn: flushes text, closes open tool calls and emits `TurnComplete` from
    /// the `session/prompt` result (`Ok`) or error (`Err`).
    pub fn finish_turn(
        &mut self,
        outcome: Result<&Value, &str>,
        duration_ms: u64,
        interrupted: bool,
    ) -> Vec<EventPayload> {
        let mut out = self.flush_text();
        let turn_text = std::mem::take(&mut self.turn_text);
        let (stop_reason, usage_val, error) = match outcome {
            Ok(result) => (
                result
                    .get("stopReason")
                    .and_then(Value::as_str)
                    .unwrap_or("end_turn")
                    .to_owned(),
                result.get("usage").cloned(),
                None,
            ),
            Err(message) => (String::new(), None, Some(message.to_owned())),
        };
        let cancelled = stop_reason == "cancelled" || (interrupted && error.is_none());
        let open_reason = if cancelled {
            "Interrupted"
        } else {
            "Tool call did not finish"
        };
        out.extend(self.close_open_tools(open_reason, cancelled));
        if self.closed_tools.len() > 4096 {
            self.closed_tools.clear();
        }
        let finished: Vec<String> = self
            .tools
            .iter()
            .filter(|(_, s)| s.finished)
            .map(|(id, _)| id.clone())
            .collect();
        for id in finished {
            self.tools.remove(&id);
            self.closed_tools.insert(id);
        }

        let usage = turn_usage(usage_val.as_ref(), self.context, self.cost_usd, duration_ms);
        let (is_error, result_text) = if let Some(message) = error {
            out.push(EventPayload::Error {
                message: message.clone(),
            });
            (true, Some(message))
        } else if cancelled {
            (true, Some("Interrupted".to_owned()))
        } else {
            match stop_reason.as_str() {
                "refusal" => (true, Some("The agent refused to continue.".to_owned())),
                "max_tokens" => (
                    false,
                    Some(non_empty_or(turn_text, "Stopped: token limit reached.")),
                ),
                "max_turn_requests" => (
                    false,
                    Some(non_empty_or(
                        turn_text,
                        "Stopped: turn request limit reached.",
                    )),
                ),
                _ => (false, (!turn_text.trim().is_empty()).then_some(turn_text)),
            }
        };
        out.push(EventPayload::TurnComplete {
            usage,
            is_error,
            result_text,
        });
        out
    }
}

fn non_empty_or(text: String, fallback: &str) -> String {
    if text.trim().is_empty() {
        fallback.to_owned()
    } else {
        text
    }
}

/// Builds `TurnUsage` from a `session/prompt` result's `usage` object.
pub fn turn_usage(
    usage: Option<&Value>,
    context: Option<ContextUsage>,
    cost_usd: f64,
    duration_ms: u64,
) -> TurnUsage {
    let get = |keys: &[&str]| -> u64 {
        usage
            .and_then(|u| keys.iter().find_map(|k| u.get(*k).and_then(Value::as_u64)))
            .unwrap_or(0)
    };
    TurnUsage {
        input_tokens: get(&["inputTokens", "input_tokens"]),
        output_tokens: get(&["outputTokens", "output_tokens"]),
        cache_read_tokens: get(&["cachedReadTokens", "cached_read_tokens"]),
        cache_creation_tokens: get(&["cachedWriteTokens", "cached_write_tokens"]),
        thinking_tokens: get(&["thoughtTokens", "thought_tokens"]),
        cost_usd,
        duration_ms,
        context,
    }
}

/// `{"title": ..}` input used when a permission request has no tool call.
pub fn fallback_input(title: &str) -> Value {
    json!({ "title": title })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn update(v: Value) -> Value {
        v
    }

    #[test]
    fn streams_text_and_thoughts_and_flushes_before_tools() {
        let mut m = UpdateMapper::default();
        let (ev, _) = m.on_update(&update(json!({
            "sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "hmm"}
        })));
        assert_eq!(ev, vec![EventPayload::ThinkingDelta { text: "hmm".into() }]);
        let (ev, _) = m.on_update(&json!({
            "sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Hel"}
        }));
        assert_eq!(
            ev,
            vec![
                EventPayload::AssistantThinking {
                    text: "hmm".into(),
                    duration_ms: None
                },
                EventPayload::TextDelta { text: "Hel".into() },
            ]
        );
        m.on_update(&json!({
            "sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "lo"}
        }));
        let (ev, _) = m.on_update(&json!({
            "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "ls -la",
            "kind": "execute", "status": "pending", "rawInput": {"command": "ls -la"}
        }));
        assert_eq!(
            ev,
            vec![
                EventPayload::AssistantText {
                    text: "Hello".into(),
                    thinking_duration_ms: None
                },
                EventPayload::ToolCall {
                    tool_use_id: "t1".into(),
                    tool_name: "Execute".into(),
                    input: json!({"command": "ls -la"}),
                },
            ]
        );
        let (ev, _) = m.on_update(&json!({
            "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "in_progress"
        }));
        assert!(ev.is_empty());
        let (ev, _) = m.on_update(&json!({
            "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed",
            "content": [{"type": "content", "content": {"type": "text", "text": "a\nb"}}]
        }));
        assert_eq!(
            ev,
            vec![EventPayload::ToolResult {
                tool_use_id: "t1".into(),
                content: "a\nb".into(),
                is_error: false,
            }]
        );
        // A repeated terminal update does not emit a second result.
        let (ev, _) = m.on_update(&json!({
            "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed"
        }));
        assert!(ev.is_empty());
    }

    #[test]
    fn maps_diffs_to_edit_inputs_and_failed_tools_to_errors() {
        let mut m = UpdateMapper::default();
        // Shape recorded from `agy acp` 1.5.27 (non-standard `name` / `args` included).
        let (ev, _) = m.on_update(&json!({
            "sessionUpdate": "tool_call", "toolCallId": "c1", "name": "write_file",
            "status": "in_progress", "kind": "edit", "title": "File hello.txt",
            "locations": [{"path": "/ws/hello.txt"}],
            "rawInput": {"Content": "hi", "Path": "/ws/hello.txt"}
        }));
        assert_eq!(
            ev,
            vec![EventPayload::ToolCall {
                tool_use_id: "c1".into(),
                tool_name: "write_file".into(),
                // The agent's keys plus the Claude-style keys clients render diffs from.
                input: json!({"Content": "hi", "Path": "/ws/hello.txt",
                              "content": "hi", "file_path": "/ws/hello.txt"}),
            }]
        );
        let (ev, _) = m.on_update(&json!({
            "sessionUpdate": "tool_call_update", "toolCallId": "c1", "status": "completed",
            "rawOutput": {},
            "content": [{"type": "diff", "path": "/ws/hello.txt", "newText": "hi"}]
        }));
        assert_eq!(
            ev,
            vec![EventPayload::ToolResult {
                tool_use_id: "c1".into(),
                content: "--- /ws/hello.txt\n+++ /ws/hello.txt\n+hi".into(),
                is_error: false,
            }]
        );

        let (ev, _) = m.on_update(&json!({
            "sessionUpdate": "tool_call", "toolCallId": "c2", "title": "Edit a.rs", "kind": "edit",
            "status": "failed",
            "content": [{"type": "diff", "path": "/ws/a.rs", "oldText": "x", "newText": "y"}],
            "rawOutput": "permission denied"
        }));
        assert_eq!(ev.len(), 2);
        assert_eq!(
            ev[0],
            EventPayload::ToolCall {
                tool_use_id: "c2".into(),
                tool_name: "Edit".into(),
                input: json!({"file_path": "/ws/a.rs", "old_string": "x", "new_string": "y", "title": "Edit a.rs"}),
            }
        );
        assert!(matches!(
            &ev[1],
            EventPayload::ToolResult { is_error: true, .. }
        ));
    }

    #[test]
    fn emits_tool_images_and_falls_back_to_title_inputs() {
        let mut m = UpdateMapper::default();
        let (ev, _) = m.on_update(&json!({
            "sessionUpdate": "tool_call", "toolCallId": "s1", "title": "Screenshot",
            "status": "completed", "locations": [{"path": "/ws/page.html", "line": 3}],
            "content": [{"type": "content", "content": {"type": "image", "mimeType": "image/png", "data": "iVBO"}}]
        }));
        assert_eq!(
            ev[0],
            EventPayload::ToolCall {
                tool_use_id: "s1".into(),
                tool_name: "Screenshot".into(),
                input: json!({"title": "Screenshot", "locations": ["/ws/page.html"]}),
            }
        );
        assert!(matches!(
            &ev[1],
            EventPayload::ToolImage { media_type, data_base64: Some(d), .. }
                if media_type == "image/png" && d == "iVBO"
        ));
        assert!(matches!(
            &ev[2],
            EventPayload::ToolResult {
                is_error: false,
                ..
            }
        ));
    }

    #[test]
    fn maps_plan_commands_mode_and_usage() {
        let mut m = UpdateMapper::default();
        let (ev, _) = m.on_update(&json!({
            "sessionUpdate": "plan", "entries": [
                {"content": "Read code", "priority": "high", "status": "completed"},
                {"content": "Write tests", "priority": "medium", "status": "in_progress"},
                {"content": "", "status": "pending"},
                {"content": "Ship", "priority": "low", "status": "pending"}
            ]
        }));
        let EventPayload::TaskListUpdated { items } = &ev[0] else {
            panic!("expected task list");
        };
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].status, TaskListStatus::Completed);
        assert_eq!(items[1].status, TaskListStatus::InProgress);
        assert_eq!(items[2].status, TaskListStatus::Pending);

        let (ev, facts) = m.on_update(&json!({
            "sessionUpdate": "available_commands_update",
            "availableCommands": [{"name": "compact", "description": "Compact now"},
                                  {"name": "/review", "description": "Review", "input": {"hint": "path"}}]
        }));
        assert!(ev.is_empty());
        let cmds = facts.commands.unwrap_or_default();
        assert_eq!(cmds[1].name, "review");
        assert_eq!(cmds[1].argument_hint, "path");

        let (_, facts) =
            m.on_update(&json!({"sessionUpdate": "current_mode_update", "currentModeId": "plan"}));
        assert_eq!(facts.current_mode.as_deref(), Some("plan"));

        let (ev, _) = m.on_update(&json!({
            "sessionUpdate": "usage_update", "used": 20664, "size": 1048576,
            "cost": {"amount": 0.25, "currency": "USD"}
        }));
        assert_eq!(
            ev,
            vec![EventPayload::ContextUsage {
                usage: ContextUsage {
                    used_tokens: 20664,
                    window_tokens: 1048576
                }
            }]
        );
        let done = m.finish_turn(Ok(&json!({"stopReason": "end_turn"})), 5, false);
        let Some(EventPayload::TurnComplete { usage, .. }) = done.last() else {
            panic!("expected turn complete");
        };
        assert!((usage.cost_usd - 0.25).abs() < f64::EPSILON);
        assert_eq!(usage.context.map(|c| c.used_tokens), Some(20664));

        let (ev, _) = m.on_update(&json!({"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": "x"}}));
        assert!(ev.is_empty());
        let (ev, _) = m.on_update(&json!({"sessionUpdate": "brand_new_kind"}));
        assert!(ev.is_empty());
    }

    #[test]
    fn finishes_turns_with_usage_stop_reasons_and_errors() {
        let mut m = UpdateMapper::default();
        m.on_update(&json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "done"}}));
        // Usage shape recorded from `agy acp` 1.5.27.
        let ev = m.finish_turn(
            Ok(&json!({"stopReason": "end_turn", "usage": {
                "inputTokens": 22898, "outputTokens": 201, "cachedReadTokens": 18263,
                "cachedWriteTokens": 0, "thoughtTokens": 133, "totalTokens": 41362
            }})),
            1200,
            false,
        );
        assert_eq!(
            ev[0],
            EventPayload::AssistantText {
                text: "done".into(),
                thinking_duration_ms: None
            }
        );
        let EventPayload::TurnComplete {
            usage,
            is_error,
            result_text,
        } = &ev[1]
        else {
            panic!("expected turn complete");
        };
        assert!(!is_error);
        assert_eq!(result_text.as_deref(), Some("done"));
        assert_eq!(usage.input_tokens, 22898);
        assert_eq!(usage.output_tokens, 201);
        assert_eq!(usage.cache_read_tokens, 18263);
        assert_eq!(usage.thinking_tokens, 133);
        assert_eq!(usage.duration_ms, 1200);

        // Cancelled turn closes open tool calls.
        m.on_update(&json!({"sessionUpdate": "tool_call", "toolCallId": "x", "title": "t", "status": "in_progress"}));
        let ev = m.finish_turn(Ok(&json!({"stopReason": "cancelled"})), 1, true);
        assert!(ev.contains(&EventPayload::ToolResult {
            tool_use_id: "x".into(),
            content: "Interrupted".into(),
            is_error: true
        }));
        assert!(matches!(
            ev.last(),
            Some(EventPayload::TurnComplete { is_error: true, result_text: Some(t), .. }) if t == "Interrupted"
        ));

        let ev = m.finish_turn(Ok(&json!({"stopReason": "refusal"})), 1, false);
        assert!(matches!(
            ev.last(),
            Some(EventPayload::TurnComplete { is_error: true, .. })
        ));

        let ev = m.finish_turn(Err("Session not found"), 1, false);
        assert_eq!(
            ev[0],
            EventPayload::Error {
                message: "Session not found".into()
            }
        );
        assert!(matches!(
            ev.last(),
            Some(EventPayload::TurnComplete { is_error: true, .. })
        ));
    }

    #[test]
    fn permission_view_merges_tool_call_without_changing_status() {
        let mut m = UpdateMapper::default();
        m.on_update(&json!({
            "sessionUpdate": "tool_call", "toolCallId": "c1", "title": "File a.txt",
            "kind": "edit", "status": "pending"
        }));
        let (id, name, title, input) = m.permission_view(&json!({
            "toolCallId": "c1", "status": "pending",
            "content": [{"type": "diff", "path": "/ws/a.txt", "newText": "hi"}]
        }));
        assert_eq!(id.as_deref(), Some("c1"));
        assert_eq!(name, "Edit");
        assert_eq!(title, "File a.txt");
        assert_eq!(input["file_path"], "/ws/a.txt");
        assert_eq!(input["new_string"], "hi");

        let (id, name, _, input) = m.permission_view(&json!({"title": "Run rm"}));
        assert!(id.is_none());
        assert_eq!(name, "Run rm");
        assert_eq!(input, json!({"title": "Run rm"}));
        assert_eq!(fallback_input("x"), json!({"title": "x"}));
    }

    fn tool_call_names(events: &[EventPayload]) -> Vec<(String, Value)> {
        events
            .iter()
            .filter_map(|e| match e {
                EventPayload::ToolCall {
                    tool_name, input, ..
                } => Some((tool_name.clone(), input.clone())),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn antigravity_mcp_calls_are_reported_with_claude_style_names() {
        let mut m = UpdateMapper::antigravity();
        m.set_mcp_servers(vec!["hespa".into(), "hespa_extra".into()]);
        // Lazy: Antigravity routes the call through its `call_mcp_tool`.
        let (ev, _) = m.on_update(&json!({
            "sessionUpdate": "tool_call", "toolCallId": "c1", "name": "call_mcp_tool",
            "title": "Call MCP tool", "kind": "other", "status": "pending",
            "rawInput": {"ServerName": "hespa", "ToolName": "memory_recall",
                "Arguments": {"query": "deploy"}}
        }));
        // Eager: `mcp_<server>_<tool>`; the longest matching server name wins.
        let (ev2, _) = m.on_update(&json!({
            "sessionUpdate": "tool_call", "toolCallId": "c2", "title": "mcp_hespa_extra_ping",
            "status": "pending", "rawInput": {"x": 1}
        }));
        // Unknown server prefix and native tools keep their names.
        let (ev3, _) = m.on_update(&json!({
            "sessionUpdate": "tool_call", "toolCallId": "c3", "title": "mcp_other_tool",
            "status": "in_progress", "rawInput": {}
        }));
        let mut all = ev;
        all.extend(ev2);
        all.extend(ev3);
        let names = tool_call_names(&all);
        assert_eq!(
            names[0],
            (
                "mcp__hespa__memory_recall".to_owned(),
                json!({"query": "deploy"})
            )
        );
        assert_eq!(
            names[1],
            ("mcp__hespa_extra__ping".to_owned(), json!({"x": 1}))
        );
        assert_eq!(names[2].0, "mcp_other_tool");

        // Permission prompts see the same name.
        let (_, name, _, input) = m.permission_view(&json!({
            "toolCallId": "c1", "title": "call_mcp_tool",
            "rawInput": {"ServerName": "hespa", "ToolName": "memory_recall",
                "Arguments": {"query": "deploy"}}
        }));
        assert_eq!(name, "mcp__hespa__memory_recall");
        assert_eq!(input, json!({"query": "deploy"}));
    }

    #[test]
    fn other_agents_keep_call_mcp_tool_and_mcp_prefixed_names() {
        let mut m = UpdateMapper::default();
        m.set_mcp_servers(vec!["hespa".into()]);
        let (ev, _) = m.on_update(&json!({
            "sessionUpdate": "tool_call", "toolCallId": "c1", "title": "call_mcp_tool",
            "status": "pending",
            "rawInput": {"ServerName": "hespa", "ToolName": "memory_recall", "Arguments": {}}
        }));
        let (ev2, _) = m.on_update(&json!({
            "sessionUpdate": "tool_call", "toolCallId": "c2", "title": "mcp_hespa_bot_list",
            "status": "in_progress", "rawInput": {}
        }));
        let mut all = ev;
        all.extend(ev2);
        let names = tool_call_names(&all);
        assert_eq!(names[0].0, "call_mcp_tool");
        assert_eq!(names[1].0, "mcp_hespa_bot_list");
    }

    fn results(events: &[EventPayload]) -> Vec<(String, String, bool)> {
        events
            .iter()
            .filter_map(|e| match e {
                EventPayload::ToolResult {
                    tool_use_id,
                    content,
                    is_error,
                } => Some((tool_use_id.clone(), content.clone(), *is_error)),
                _ => None,
            })
            .collect()
    }

    fn pending_question(m: &mut UpdateMapper) {
        m.on_update(&json!({
            "sessionUpdate": "tool_call", "toolCallId": "q1", "name": "ask_question",
            "status": "pending", "rawInput": {"question": "Which?"}
        }));
        m.on_update(&json!({
            "sessionUpdate": "tool_call", "toolCallId": "r1", "title": "run_command",
            "kind": "execute", "status": "in_progress", "rawInput": {"command": "ls"}
        }));
    }

    #[test]
    fn antigravity_pending_ask_question_closes_without_error_at_turn_end() {
        let mut m = UpdateMapper::antigravity();
        pending_question(&mut m);
        let out = m.finish_turn(Ok(&json!({"stopReason": "end_turn"})), 5, false);
        let r = results(&out);
        let q = r.iter().find(|(id, _, _)| id == "q1").unwrap();
        assert_eq!(q.1, AGY_ASK_QUESTION_PENDING);
        assert!(!q.2);
        // Any other tool left open is still an error.
        let other = r.iter().find(|(id, _, _)| id == "r1").unwrap();
        assert!(other.2);

        // An interrupted turn closes the question as an error like every other tool.
        let mut m = UpdateMapper::antigravity();
        pending_question(&mut m);
        let out = m.finish_turn(Ok(&json!({"stopReason": "cancelled"})), 5, true);
        assert!(results(&out).iter().all(|(_, _, is_error)| *is_error));
    }

    #[test]
    fn other_agents_close_a_pending_ask_question_as_an_error() {
        let mut m = UpdateMapper::default();
        pending_question(&mut m);
        let out = m.finish_turn(Ok(&json!({"stopReason": "end_turn"})), 5, false);
        assert!(results(&out).iter().all(|(_, _, is_error)| *is_error));
    }

    #[test]
    fn opencode_mcp_tools_get_claude_style_names() {
        let mut m = UpdateMapper::opencode();
        m.set_mcp_servers(vec!["hespa".to_owned()]);
        let (events, _) = m.on_update(&json!({
            "sessionUpdate": "tool_call", "toolCallId": "t1",
            "title": "hespa_memory_remember", "kind": "other", "status": "in_progress"
        }));
        assert!(events.iter().any(|e| matches!(
            e,
            EventPayload::ToolCall { tool_name, .. } if tool_name == "mcp__hespa__memory_remember"
        )));
        // Native tools and other agents keep their names.
        let (events, _) = m.on_update(&json!({
            "sessionUpdate": "tool_call", "toolCallId": "t2",
            "title": "bash", "kind": "execute", "status": "in_progress"
        }));
        assert!(events.iter().any(|e| matches!(
            e,
            EventPayload::ToolCall { tool_name, .. } if tool_name == "Execute"
        )));
        let mut plain = UpdateMapper::default();
        plain.set_mcp_servers(vec!["hespa".to_owned()]);
        let (events, _) = plain.on_update(&json!({
            "sessionUpdate": "tool_call", "toolCallId": "t3",
            "title": "hespa_memory_remember", "status": "in_progress"
        }));
        assert!(events.iter().any(|e| matches!(
            e,
            EventPayload::ToolCall { tool_name, .. } if tool_name == "hespa_memory_remember"
        )));
    }

    /// Shapes recorded from `opencode acp` 2.5.1: the call is announced `pending` with an
    /// empty `rawInput`; the input follows in the first `tool_call_update`.
    #[test]
    fn opencode_calls_wait_for_their_input_before_they_are_announced() {
        let mut m = UpdateMapper::opencode();
        let (ev, _) = m.on_update(&json!({
            "sessionUpdate": "tool_call", "toolCallId": "w1", "name": "write", "title": "write",
            "kind": "edit", "status": "pending", "locations": [], "rawInput": {}
        }));
        assert!(ev.is_empty(), "announced without input: {ev:?}");
        let (ev, _) = m.on_update(&json!({
            "sessionUpdate": "tool_call_update", "toolCallId": "w1", "status": "in_progress",
            "kind": "edit", "title": "write", "locations": [{"path": "/ws/a.txt"}],
            "rawInput": {"path": "/ws/a.txt", "content": "hi\n"}
        }));
        assert_eq!(
            ev,
            vec![EventPayload::ToolCall {
                tool_use_id: "w1".into(),
                tool_name: "write".into(),
                input: json!({"path": "/ws/a.txt", "content": "hi\n", "file_path": "/ws/a.txt"}),
            }]
        );

        // `edit` arguments are camelCase in OpenCode.
        let (ev, _) = m.on_update(&json!({
            "sessionUpdate": "tool_call_update", "toolCallId": "e1", "status": "in_progress",
            "kind": "edit", "name": "edit", "title": "edit",
            "rawInput": {"filePath": "/ws/a.txt", "oldString": "hi", "newString": "hello"}
        }));
        let EventPayload::ToolCall { input, .. } = &ev[0] else {
            panic!("expected a tool call: {ev:?}");
        };
        assert_eq!(input["file_path"], "/ws/a.txt");
        assert_eq!(input["old_string"], "hi");
        assert_eq!(input["new_string"], "hello");

        // A call whose permission is requested before any input arrived is announced for
        // the prompt.
        let (ev, _) = m.on_update(&json!({
            "sessionUpdate": "tool_call", "toolCallId": "b1", "name": "shell", "title": "shell",
            "kind": "execute", "status": "pending", "rawInput": {}
        }));
        assert!(ev.is_empty());
        m.permission_view(&json!({"toolCallId": "b1", "rawInput": {"command": "ls"}}));
        let ev = m.announce_for_permission(Some("b1"));
        assert!(matches!(
            &ev[..],
            [EventPayload::ToolCall { tool_use_id, input, .. }] if tool_use_id == "b1" && input["command"] == "ls"
        ));

        // A call that never got its input is still shown and closed at the end of the turn.
        m.on_update(&json!({
            "sessionUpdate": "tool_call", "toolCallId": "p1", "name": "read", "title": "read",
            "kind": "read", "status": "pending", "rawInput": {}
        }));
        let out = m.finish_turn(Ok(&json!({"stopReason": "cancelled"})), 5, true);
        let pos_call = out.iter().position(
            |e| matches!(e, EventPayload::ToolCall { tool_use_id, .. } if tool_use_id == "p1"),
        );
        let pos_result = out.iter().position(
            |e| matches!(e, EventPayload::ToolResult { tool_use_id, .. } if tool_use_id == "p1"),
        );
        assert!(
            matches!((pos_call, pos_result), (Some(c), Some(r)) if c < r),
            "{out:?}"
        );
    }

    /// Antigravity sends the final `tool_call_update` of a cancelled call after the turn
    /// ended; it must not reappear as a new call (the daemon would see a new turn).
    #[test]
    fn late_updates_of_closed_calls_are_ignored() {
        let mut m = UpdateMapper::antigravity();
        m.on_update(&json!({
            "sessionUpdate": "tool_call", "toolCallId": "r1", "name": "run_command",
            "title": "sleep 97", "kind": "execute", "status": "in_progress",
            "rawInput": {"CommandLine": "sleep 97"}
        }));
        let out = m.finish_turn(Ok(&json!({"stopReason": "cancelled"})), 5, true);
        assert_eq!(results(&out).len(), 1);
        let (ev, _) = m.on_update(&json!({
            "sessionUpdate": "tool_call_update", "toolCallId": "r1", "name": "run_command",
            "title": "sleep 97", "kind": "execute", "status": "failed",
            "rawInput": {"CommandLine": "sleep 97"},
            "content": [{"type": "content", "content": {"type": "text", "text": "Command was terminated by signal or canceled."}}]
        }));
        assert!(ev.is_empty(), "late update leaked: {ev:?}");
        assert!(m.announce_for_permission(Some("r1")).is_empty());
    }

    /// Antigravity edit tools use PascalCase arguments.
    #[test]
    fn antigravity_edit_inputs_get_diff_keys() {
        let mut m = UpdateMapper::antigravity();
        let (ev, _) = m.on_update(&json!({
            "sessionUpdate": "tool_call", "toolCallId": "e1", "name": "edit_file",
            "title": "File hello.txt", "kind": "edit", "status": "in_progress",
            "rawInput": {"Path": "/ws/hello.txt", "Target": "hi", "Replacement": "hello world"}
        }));
        let EventPayload::ToolCall {
            tool_name, input, ..
        } = &ev[0]
        else {
            panic!("expected a tool call: {ev:?}");
        };
        assert_eq!(tool_name, "edit_file");
        assert_eq!(input["file_path"], "/ws/hello.txt");
        assert_eq!(input["old_string"], "hi");
        assert_eq!(input["new_string"], "hello world");
        assert_eq!(input["Target"], "hi");

        // Non-edit tools keep their input untouched.
        let (ev, _) = m.on_update(&json!({
            "sessionUpdate": "tool_call", "toolCallId": "r1", "name": "read_file",
            "title": "read", "kind": "read", "status": "in_progress",
            "rawInput": {"Path": "/ws/hello.txt"}
        }));
        assert!(
            matches!(&ev[0], EventPayload::ToolCall { input, .. } if *input == json!({"Path": "/ws/hello.txt"}))
        );
    }
}
