use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    Main,
    Thread,
}

impl SessionKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::Thread => "thread",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    #[default]
    Idle,
    Running,
    WaitingPermission,
    Done,
    Error,
}

impl SessionStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Running => "running",
            Self::WaitingPermission => "waiting_permission",
            Self::Done => "done",
            Self::Error => "error",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct Session {
    pub id: Uuid,
    pub bot_id: Uuid,
    pub kind: SessionKind,
    pub engine_session_id: Uuid,
    pub title: String,
    pub status: SessionStatus,
    pub parent_id: Option<Uuid>,
    #[serde(default)]
    pub worktree_path: Option<String>,
    pub unread_count: u32,
    pub last_seq: i64,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub archived: bool,
    /// Latest known context-window fill of the engine conversation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<ContextUsage>,
    /// Set while an unattended run waits to continue automatically (rate-limit reset).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parked: Option<SessionPark>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "proto.gen.ts", optional_fields = nullable))]
#[serde(rename_all = "snake_case")]
pub enum InboxMode {
    #[default]
    Queue,
    Steer,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PermissionBehavior {
    AllowOnce,
    AllowAlways,
    Reject { reason: Option<String> },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct PendingPermission {
    pub request_id: String,
    pub session_id: Uuid,
    pub tool_use_id: Option<String>,
    pub tool_name: String,
    pub description: Option<String>,
    pub input: Value,
    /// Engine-suggested permission updates an "always allow" answer applies (Claude
    /// Code `permission_suggestions`); see [`prompts::describe_suggestions`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub suggestions: Vec<Value>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct TurnUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_creation_tokens: u64,
    pub thinking_tokens: u64,
    pub cost_usd: f64,
    pub duration_ms: u64,
    /// Context-window fill after this turn, when the engine reports it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<ContextUsage>,
}

/// How full a session's engine context window is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct ContextUsage {
    /// Tokens currently occupying the context window (prompt + cache + last output).
    pub used_tokens: u64,
    /// Effective context window size in tokens (`0` when unknown).
    pub window_tokens: u64,
}

impl ContextUsage {
    /// Fill level in percent (0..=100, rounded); `None` when the window is unknown.
    pub fn percent(&self) -> Option<u8> {
        if self.window_tokens == 0 {
            return None;
        }
        let pct =
            (self.used_tokens.saturating_mul(100) + self.window_tokens / 2) / self.window_tokens;
        Some(u8::try_from(pct.min(100)).unwrap_or(100))
    }

    /// Compact label such as `"42% (84k/200k)"`; `None` when the window is unknown.
    pub fn label(&self) -> Option<String> {
        let pct = self.percent()?;
        Some(format!(
            "{pct}% ({}/{})",
            compact_token_count(self.used_tokens),
            compact_token_count(self.window_tokens)
        ))
    }
}

/// Human-readable marker for a `ContextCompacted` event, shared by TUI, Web and CLI,
/// e.g. `"Context compacted (auto, 168k → 12k tokens)"`.
pub fn context_compacted_label(
    trigger: &str,
    pre_tokens: Option<u64>,
    post_tokens: Option<u64>,
) -> String {
    let trigger = match trigger.trim() {
        "" => "auto",
        other => other,
    };
    match (pre_tokens, post_tokens) {
        (Some(pre), Some(post)) => format!(
            "Context compacted ({trigger}, {} → {} tokens)",
            compact_token_count(pre),
            compact_token_count(post)
        ),
        (Some(pre), None) => format!(
            "Context compacted ({trigger}, {} tokens before)",
            compact_token_count(pre)
        ),
        _ => format!("Context compacted ({trigger})"),
    }
}

/// Formats a token count as `950`, `12.3k`, `84k` or `1.2M`.
pub fn compact_token_count(n: u64) -> String {
    if n < 1_000 {
        n.to_string()
    } else if n < 10_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else if n < 1_000_000 {
        format!("{}k", (n + 500) / 1_000)
    } else {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct RateLimitStatus {
    pub status: String,
    pub rate_limit_type: Option<String>,
    pub utilization: Option<f64>,
    pub resets_at: Option<i64>,
    /// Every window the engine reported in this update (Claude `unifiedWindows`, Codex
    /// primary/secondary). The daemon merges them into the engine's quota snapshot.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub windows: Vec<QuotaWindow>,
    /// Plan label, when the engine reports one (Codex `planType`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct SlashCommandInfo {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub argument_hint: String,
}

/// Where a user message came from (`EventPayload::UserMessage.origin`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MessageOrigin {
    /// A client connected to the daemon: TUI, Web PWA, CLI, editor (ACP), API.
    Local,
    /// A job or routine run: its output goes to the job's `deliver_to` targets, so channel
    /// chats do not mirror the turn.
    Job,
    /// A chat of a channel bridge.
    Channel { channel: ChannelKind, chat: String },
}

impl MessageOrigin {
    pub fn channel(channel: ChannelKind, chat: impl Into<String>) -> Self {
        Self::Channel {
            channel,
            chat: chat.into(),
        }
    }

    /// Whether this origin is `chat` of `channel`.
    pub fn is_chat(&self, channel: ChannelKind, chat: &str) -> bool {
        matches!(self, Self::Channel { channel: c, chat: id } if *c == channel && id.trim() == chat.trim())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EventPayload {
    UserMessage {
        delivery_id: Uuid,
        text: String,
        #[serde(default)]
        attachments: Vec<Attachment>,
        /// `true` when the daemon handed this message to the engine's running turn (steer
        /// mode); `false` (omitted) when it starts or waits for a turn of its own.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        steered: bool,
        /// Where the message came from: a connected client, a job or a channel chat. `None`
        /// for messages the daemon queued itself (goal continuations, loop ticks, hooks).
        /// The turn the message starts keeps this origin (see [`Self::TurnStarted`]).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        origin: Option<MessageOrigin>,
    },
    /// The daemon handed the queued message `delivery_id` to the engine: a new turn starts.
    /// Everything up to the next `turn_started` belongs to this turn (steered messages
    /// join it). Channel bridges deliver the turn's replies only to the chat in `origin`
    /// (`None`: the turn keeps the previous turn's origin, e.g. a goal continuation;
    /// `[[routes]] mirror = true` opts a chat into every reply). Only sent to clients
    /// advertising [`crate::FEATURE_TURN_STARTED`].
    TurnStarted {
        delivery_id: Uuid,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        origin: Option<MessageOrigin>,
    },
    TextDelta {
        text: String,
    },
    ThinkingDelta {
        text: String,
    },
    AssistantThinking {
        text: String,
        #[serde(default)]
        duration_ms: Option<u64>,
    },
    AssistantText {
        text: String,
        #[serde(default)]
        thinking_duration_ms: Option<u64>,
    },
    ToolCall {
        tool_use_id: String,
        tool_name: String,
        input: Value,
    },
    ToolResult {
        tool_use_id: String,
        content: String,
        is_error: bool,
    },
    PermissionRequest {
        request_id: String,
        tool_use_id: Option<String>,
        tool_name: String,
        description: Option<String>,
        input: Value,
        /// Engine-suggested permission updates applied by "always allow"; empty when the
        /// engine offers none (then only "allow once" is available).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        suggestions: Vec<Value>,
    },
    PermissionDecision {
        request_id: String,
        behavior: PermissionBehavior,
    },
    /// A pending permission prompt, question or plan review was withdrawn without an
    /// answer (engine `control_cancel_request`, interrupt, turn end or process exit).
    /// Only sent to clients advertising [`FEATURE_INTERACTIVE_PROMPTS`].
    PermissionCancelled {
        request_id: String,
        #[serde(default)]
        reason: String,
    },
    SessionInit {
        model: String,
        claude_code_version: String,
        permission_mode: String,
        api_key_source: String,
        tools: Vec<String>,
        mcp_servers: Vec<String>,
        #[serde(default)]
        slash_commands: Vec<SlashCommandInfo>,
    },
    RateLimit {
        info: RateLimitStatus,
    },
    /// Snapshot of the engine's currently running background tasks (ephemeral).
    BackgroundTasksChanged {
        active_count: u32,
        /// Running tasks, when the engine reports them (Claude Code >= 2.1.340).
        #[serde(default)]
        tasks: Vec<BackgroundTaskInfo>,
    },
    /// One step performed *inside* a subagent (Claude Code `Agent` tool), nested under the
    /// `Agent` tool call `parent_tool_use_id`. `event` is one of `AssistantText`,
    /// `AssistantThinking`, `ToolCall` or `ToolResult`. Subagent output is never part of the
    /// main reply text (War-Room answers, goals, loops, deliverables, channel replies).
    SubagentActivity {
        parent_tool_use_id: String,
        event: Box<EventPayload>,
    },
    /// An engine task started: a subagent (`task_type = "local_agent"`), a background shell
    /// command or monitor (`"local_bash"`), or another engine-defined kind (kept verbatim).
    TaskStarted {
        task_id: String,
        /// The tool call that started the task (`Agent`, `Bash`, `Monitor`, …).
        #[serde(default)]
        tool_use_id: Option<String>,
        task_type: String,
        #[serde(default)]
        description: String,
        /// Subagent type such as `Explore` or `general-purpose` (agents only).
        #[serde(default)]
        subagent_type: Option<String>,
        /// `true` when the task keeps running after its tool call returned.
        #[serde(default)]
        is_backgrounded: bool,
    },
    /// Live progress of a running task (ephemeral, not persisted).
    TaskProgress {
        task_id: String,
        #[serde(default)]
        tool_use_id: Option<String>,
        #[serde(default)]
        description: String,
        #[serde(default)]
        last_tool_name: Option<String>,
        #[serde(default)]
        usage: TaskUsage,
    },
    /// A task finished. Emitted once per `task_id`.
    TaskFinished {
        task_id: String,
        #[serde(default)]
        tool_use_id: Option<String>,
        /// Engine status, e.g. `completed`, `failed`, `killed` (kept verbatim).
        status: String,
        #[serde(default)]
        summary: String,
        /// Engine-local file holding the task's full output, if any.
        #[serde(default)]
        output_file: Option<String>,
        #[serde(default)]
        usage: TaskUsage,
    },
    TurnComplete {
        usage: TurnUsage,
        is_error: bool,
        result_text: Option<String>,
    },
    Error {
        message: String,
    },
    SystemNotice {
        message: String,
    },
    GoalStatusChanged {
        status: GoalStatus,
        turns_used: u32,
        max_turns: u32,
        #[serde(default)]
        detail: String,
    },
    LoopTick {
        tick: u32,
        max_ticks: u32,
        #[serde(default)]
        detail: String,
    },
    Deliverables {
        #[serde(default)]
        files: Vec<DeliverableFile>,
    },
    /// Fresh context-window measurement from the engine (ephemeral; the daemon keeps the
    /// latest value on `Session::context`).
    ContextUsage {
        usage: ContextUsage,
    },
    /// The engine compacted the conversation (Claude Code `compact_boundary`).
    ContextCompacted {
        /// `auto` or `manual` (kept verbatim from the engine).
        trigger: String,
        #[serde(default)]
        pre_tokens: Option<u64>,
        #[serde(default)]
        post_tokens: Option<u64>,
    },
    /// The engine's current task checklist (Claude Code `TodoWrite` / `TaskCreate` /
    /// `TaskUpdate`, Codex `todo_list`). Always the complete list, replacing the previous one.
    TaskListUpdated {
        #[serde(default)]
        items: Vec<TaskListItem>,
    },
    /// An image returned inside a tool result (a screenshot from an MCP tool, `Read` of a
    /// PNG, …). Engines emit it with `data_base64`; the daemon stores the bytes under its
    /// data directory, registers them as a deliverable and strips `data_base64` before the
    /// event is persisted or broadcast.
    ToolImage {
        tool_use_id: String,
        media_type: String,
        #[serde(default)]
        width: Option<u32>,
        #[serde(default)]
        height: Option<u32>,
        #[serde(default)]
        size_bytes: u64,
        /// Stored image, served on `GET /deliverables/{id}`.
        #[serde(default)]
        file: Option<DeliverableFile>,
        /// Raw engine payload; never persisted or sent to clients.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        data_base64: Option<String>,
    },
}

/// Status of one [`TaskListItem`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum TaskListStatus {
    #[default]
    Pending,
    InProgress,
    Completed,
}

impl TaskListStatus {
    /// Parses engine spellings (`in_progress`, `inProgress`, `in-progress`, `done`, …).
    pub fn parse_lenient(raw: &str) -> Option<Self> {
        let norm: String = raw
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect::<String>()
            .to_ascii_lowercase();
        match norm.as_str() {
            "pending" | "todo" | "open" | "notstarted" => Some(Self::Pending),
            "inprogress" | "active" | "running" | "started" => Some(Self::InProgress),
            "completed" | "complete" | "done" | "finished" => Some(Self::Completed),
            _ => None,
        }
    }
}

/// One entry of an engine task checklist.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct TaskListItem {
    pub content: String,
    #[serde(default)]
    pub status: TaskListStatus,
    /// Present-continuous label shown while the item is in progress ("Running tests").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_form: Option<String>,
}

impl TaskListItem {
    /// Plain-text checkbox: `[x]` completed, `[~]` in progress, `[ ]` pending.
    pub const fn marker(&self) -> &'static str {
        match self.status {
            TaskListStatus::Completed => "[x]",
            TaskListStatus::InProgress => "[~]",
            TaskListStatus::Pending => "[ ]",
        }
    }

    /// Display text: the `active_form` while in progress, otherwise `content`.
    pub fn label(&self) -> &str {
        match (&self.status, self.active_form.as_deref()) {
            (TaskListStatus::InProgress, Some(active)) if !active.trim().is_empty() => active,
            _ => &self.content,
        }
    }
}

/// `"<completed>/<total>"` progress label for a task checklist.
pub fn task_list_progress(items: &[TaskListItem]) -> String {
    let done = items
        .iter()
        .filter(|i| i.status == TaskListStatus::Completed)
        .count();
    format!("{done}/{}", items.len())
}

/// `"name WxH"` (or just `name`) label for a stored tool image.
pub fn tool_image_label(filename: &str, width: Option<u32>, height: Option<u32>) -> String {
    match (width, height) {
        (Some(w), Some(h)) => format!("{filename} {w}x{h}"),
        _ => filename.to_owned(),
    }
}

/// A running engine background task as reported in `BackgroundTasksChanged`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct BackgroundTaskInfo {
    pub task_id: String,
    pub task_type: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub subagent_type: Option<String>,
    /// Start time in Unix milliseconds, if reported.
    #[serde(default)]
    pub start_time_ms: Option<u64>,
}

/// Resource usage of an engine task, as far as the engine reports it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct TaskUsage {
    #[serde(default)]
    pub total_tokens: Option<u64>,
    #[serde(default)]
    pub tool_uses: Option<u32>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
}

impl EventPayload {
    pub const fn is_durable(&self) -> bool {
        !matches!(
            self,
            Self::TextDelta { .. }
                | Self::ThinkingDelta { .. }
                | Self::RateLimit { .. }
                | Self::BackgroundTasksChanged { .. }
                | Self::TaskProgress { .. }
                | Self::ContextUsage { .. }
        )
    }

    pub fn searchable_text(&self) -> Option<String> {
        match self {
            Self::UserMessage { text, .. } | Self::AssistantText { text, .. } => Some(text.clone()),
            Self::ToolCall {
                tool_name, input, ..
            } => Some(format!("{tool_name} {input}")),
            Self::ToolResult { content, .. } => Some(content.clone()),
            Self::SubagentActivity { event, .. } => event.searchable_text(),
            Self::TaskStarted { description, .. } => {
                (!description.is_empty()).then(|| description.clone())
            }
            Self::TaskFinished { summary, .. } => (!summary.is_empty()).then(|| summary.clone()),
            Self::Error { message } | Self::SystemNotice { message } => Some(message.clone()),
            Self::GoalStatusChanged { detail, .. } | Self::LoopTick { detail, .. } => {
                (!detail.is_empty()).then(|| detail.clone())
            }
            Self::TaskListUpdated { items } => {
                if items.is_empty() {
                    None
                } else {
                    Some(
                        items
                            .iter()
                            .map(|i| i.content.as_str())
                            .collect::<Vec<_>>()
                            .join("\n"),
                    )
                }
            }
            Self::ToolImage { file, .. } => file.as_ref().map(|f| f.filename.clone()),
            Self::Deliverables { files } => {
                if files.is_empty() {
                    None
                } else {
                    Some(
                        files
                            .iter()
                            .map(|f| f.filename.as_str())
                            .collect::<Vec<_>>()
                            .join(" "),
                    )
                }
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct SessionEvent {
    pub seq: i64,
    pub session_id: Uuid,
    pub ts: DateTime<Utc>,
    pub payload: EventPayload,
}

/// Paging metadata of a `replay` that was cut to a tail window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct ReplayWindow {
    /// First seq covered by the window: the lowest seq in `events`, or `after_seq + 1`
    /// when `events` is empty. Older history loads with `load_older_events` before it.
    pub start_seq: i64,
    /// Durable events older than `start_seq` exist.
    pub has_older: bool,
    /// The window skipped events after the subscribe's `after_seq`: events a client
    /// cached up to `after_seq` are not contiguous with `events` (drop them). Always set
    /// for a cut window with `after_seq = 0`.
    #[serde(default)]
    pub reset: bool,
    /// The latest `session_init` from before the window (model, slash commands), so a
    /// client knows them without loading the whole history.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context: Vec<SessionEvent>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct SearchHit {
    pub session_id: Uuid,
    pub bot_id: Uuid,
    pub seq: i64,
    pub ts: DateTime<Utc>,
    pub snippet: String,
}
