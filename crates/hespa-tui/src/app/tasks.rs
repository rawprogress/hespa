//! Engine task tracking for Claude Code subagents (`Agent` tool) and engine background
//! tasks (background shell commands, `Monitor`, background agents).
//!
//! Durable `TaskStarted` / `TaskFinished` events live in the session transcript and are
//! replayed on subscribe; ephemeral `BackgroundTasksChanged` snapshots and `TaskProgress`
//! updates are folded into [`SessionTasks`] so the indicator, sidebar marker, timeline
//! agent cards, and `/tasks` modal always agree on what is currently running.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use hespa_proto::{EventPayload, SessionEvent, SessionStatus, TaskUsage};
use uuid::Uuid;

use super::{AppState, format_compact_duration};

/// Engine task type of a Claude Code subagent.
pub const TASK_TYPE_AGENT: &str = "local_agent";
/// Engine task type of a background shell command or `Monitor`.
pub const TASK_TYPE_BASH: &str = "local_bash";
/// Number of recently finished tasks listed in the `/tasks` modal.
pub const RECENT_FINISHED_TASKS: usize = 12;

/// Whether `tool_name` is the Claude Code subagent tool (`Agent`, formerly `Task`).
pub fn is_agent_tool(tool_name: &str) -> bool {
    tool_name == "Agent" || tool_name == "Task"
}

/// A task that is currently running in a session.
#[derive(Debug, Clone, PartialEq)]
pub struct RunningTask {
    pub task_id: String,
    pub tool_use_id: Option<String>,
    pub task_type: String,
    pub description: String,
    pub subagent_type: Option<String>,
    pub is_backgrounded: bool,
    /// Start time in Unix milliseconds, if known.
    pub started_at_ms: Option<u64>,
    /// Current activity reported by the latest `TaskProgress`.
    pub activity: Option<String>,
    pub last_tool_name: Option<String>,
    pub usage: TaskUsage,
}

impl RunningTask {
    pub fn is_agent(&self) -> bool {
        self.task_type == TASK_TYPE_AGENT
    }
}

/// A task that finished (durable `TaskFinished`), joined with its `TaskStarted` metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct FinishedTask {
    pub task_id: String,
    pub tool_use_id: Option<String>,
    pub task_type: String,
    pub description: String,
    pub subagent_type: Option<String>,
    pub status: String,
    pub summary: String,
    pub usage: TaskUsage,
    pub finished_at: DateTime<Utc>,
}

impl FinishedTask {
    pub fn is_agent(&self) -> bool {
        self.task_type == TASK_TYPE_AGENT
    }
}

/// Coarse outcome of an engine task status string (kept verbatim on the wire).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskOutcome {
    Completed,
    Stopped,
    /// The engine process ended before the task finished (daemon-reported `lost`).
    Lost,
    Failed,
}

/// Classifies an engine task status (`completed`, `failed`, `killed`, …).
pub fn task_outcome(status: &str) -> TaskOutcome {
    match status.to_ascii_lowercase().as_str() {
        "completed" | "complete" | "success" | "succeeded" | "done" => TaskOutcome::Completed,
        "killed" | "stopped" | "cancelled" | "canceled" | "interrupted" => TaskOutcome::Stopped,
        "lost" => TaskOutcome::Lost,
        _ => TaskOutcome::Failed,
    }
}

/// Short human label for a task type (`subagent`, `background`, or the verbatim type).
pub fn task_type_label(task_type: &str) -> String {
    match task_type {
        TASK_TYPE_AGENT => "subagent".to_owned(),
        TASK_TYPE_BASH => "background".to_owned(),
        other => other.replace('_', " "),
    }
}

/// Formats a task duration compactly (`6.0s`, `1m12s`).
pub fn format_task_duration(ms: u64) -> String {
    if ms < 60_000 {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else {
        format_compact_duration(ms / 1000)
    }
}

/// Live (ephemeral) task state of one session.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SessionTasks {
    /// Running tasks known from live `TaskStarted` events and `BackgroundTasksChanged` snapshots.
    pub running: Vec<RunningTask>,
    /// Latest `TaskProgress` for tasks not (yet) tracked in `running`.
    pub progress: HashMap<String, (Option<String>, Option<String>, TaskUsage)>,
    /// `true` once a `BackgroundTasksChanged` snapshot was received for this session.
    pub snapshot_seen: bool,
    /// Engine-reported active count when the engine does not list the tasks themselves.
    pub unlisted_active: u32,
}

/// Merged view of a session's running and recently finished tasks.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TaskOverview {
    pub running: Vec<RunningTask>,
    /// Most recent first.
    pub finished: Vec<FinishedTask>,
    pub unlisted_active: u32,
}

impl TaskOverview {
    /// `(running subagents, running other background tasks)`.
    pub fn running_counts(&self) -> (usize, usize) {
        let agents = self.running.iter().filter(|t| t.is_agent()).count();
        let others = self.running.len() - agents;
        (agents, others + self.unlisted_active as usize)
    }

    pub fn is_running(&self, task_id: &str) -> bool {
        self.running.iter().any(|t| t.task_id == task_id)
    }
}

/// Compact live indicator text such as `2 subagents · 1 background`.
pub fn running_indicator_text(agents: usize, background: usize) -> Option<String> {
    let mut parts = Vec::new();
    if agents > 0 {
        parts.push(format!(
            "{agents} subagent{}",
            if agents == 1 { "" } else { "s" }
        ));
    }
    if background > 0 {
        parts.push(format!("{background} background"));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

fn ts_millis(ts: DateTime<Utc>) -> Option<u64> {
    u64::try_from(ts.timestamp_millis()).ok()
}

impl AppState {
    /// Folds a live task-related session event into the per-session task state.
    /// Returns `true` when the event is ephemeral and must not be stored in the transcript.
    pub(super) fn apply_task_event(&mut self, event: &SessionEvent) -> bool {
        let sid = event.session_id;
        let ephemeral = match &event.payload {
            EventPayload::BackgroundTasksChanged {
                active_count,
                tasks,
            } => {
                let entry = self.tasks_by_session.entry(sid).or_default();
                let previous = std::mem::take(&mut entry.running);
                // Foreground tasks never appear in background snapshots: keep them.
                let mut running: Vec<RunningTask> = previous
                    .iter()
                    .filter(|t| !t.is_backgrounded)
                    .cloned()
                    .collect();
                for info in tasks {
                    if running.iter().any(|t| t.task_id == info.task_id) {
                        continue;
                    }
                    let prior = previous.iter().find(|t| t.task_id == info.task_id);
                    let (activity, last_tool_name, usage) =
                        entry.progress.remove(&info.task_id).unwrap_or_else(|| {
                            prior.map_or((None, None, TaskUsage::default()), |p| {
                                (
                                    p.activity.clone(),
                                    p.last_tool_name.clone(),
                                    p.usage.clone(),
                                )
                            })
                        });
                    running.push(RunningTask {
                        task_id: info.task_id.clone(),
                        tool_use_id: prior.and_then(|p| p.tool_use_id.clone()),
                        task_type: info.task_type.clone(),
                        description: if info.description.is_empty() {
                            prior.map(|p| p.description.clone()).unwrap_or_default()
                        } else {
                            info.description.clone()
                        },
                        subagent_type: info
                            .subagent_type
                            .clone()
                            .or_else(|| prior.and_then(|p| p.subagent_type.clone())),
                        is_backgrounded: true,
                        started_at_ms: info
                            .start_time_ms
                            .or_else(|| prior.and_then(|p| p.started_at_ms)),
                        activity,
                        last_tool_name,
                        usage,
                    });
                }
                entry.running = running;
                entry.snapshot_seen = true;
                entry.unlisted_active = if tasks.is_empty() { *active_count } else { 0 };
                true
            }
            EventPayload::TaskStarted {
                task_id,
                tool_use_id,
                task_type,
                description,
                subagent_type,
                is_backgrounded,
            } => {
                let entry = self.tasks_by_session.entry(sid).or_default();
                if let Some(existing) = entry.running.iter_mut().find(|t| &t.task_id == task_id) {
                    existing.tool_use_id = tool_use_id.clone().or(existing.tool_use_id.take());
                    existing.is_backgrounded = *is_backgrounded;
                    if existing.subagent_type.is_none() {
                        existing.subagent_type = subagent_type.clone();
                    }
                } else {
                    let (activity, last_tool_name, usage) = entry
                        .progress
                        .remove(task_id)
                        .unwrap_or((None, None, TaskUsage::default()));
                    entry.running.push(RunningTask {
                        task_id: task_id.clone(),
                        tool_use_id: tool_use_id.clone(),
                        task_type: task_type.clone(),
                        description: description.clone(),
                        subagent_type: subagent_type.clone(),
                        is_backgrounded: *is_backgrounded,
                        started_at_ms: ts_millis(event.ts),
                        activity,
                        last_tool_name,
                        usage,
                    });
                }
                false
            }
            EventPayload::TaskProgress {
                task_id,
                description,
                last_tool_name,
                usage,
                ..
            } => {
                let entry = self.tasks_by_session.entry(sid).or_default();
                let activity = (!description.is_empty()).then(|| description.clone());
                if let Some(existing) = entry.running.iter_mut().find(|t| &t.task_id == task_id) {
                    if activity.is_some() {
                        existing.activity = activity;
                    }
                    if last_tool_name.is_some() {
                        existing.last_tool_name = last_tool_name.clone();
                    }
                    existing.usage = usage.clone();
                } else {
                    entry.progress.insert(
                        task_id.clone(),
                        (activity, last_tool_name.clone(), usage.clone()),
                    );
                }
                true
            }
            EventPayload::TaskFinished { task_id, .. } => {
                if let Some(entry) = self.tasks_by_session.get_mut(&sid) {
                    entry.running.retain(|t| &t.task_id != task_id);
                    entry.progress.remove(task_id);
                }
                false
            }
            EventPayload::TurnComplete { .. } => {
                // Foreground subagents cannot outlive the turn that started them.
                if let Some(entry) = self.tasks_by_session.get_mut(&sid) {
                    entry.running.retain(|t| t.is_backgrounded);
                }
                false
            }
            _ => return false,
        };
        self.tasks_rev = self.tasks_rev.wrapping_add(1);
        ephemeral
    }

    /// Merged running + recently finished tasks for `session_id`, combining live state with
    /// durable `TaskStarted` / `TaskFinished` events (so it also works after a history replay).
    pub fn task_overview(&self, session_id: Uuid) -> TaskOverview {
        let live = self.tasks_by_session.get(&session_id);
        let mut running: Vec<RunningTask> = live.map(|l| l.running.clone()).unwrap_or_default();

        let events = self
            .events_by_session
            .get(&session_id)
            .map_or(&[][..], Vec::as_slice);
        let last_turn_end = events
            .iter()
            .rposition(|ev| matches!(ev.payload, EventPayload::TurnComplete { .. }));
        let session_live = self.find_session(session_id).is_some_and(|s| {
            matches!(
                s.status,
                SessionStatus::Running | SessionStatus::WaitingPermission
            )
        });

        let finished_ids: HashSet<&str> = events
            .iter()
            .filter_map(|ev| match &ev.payload {
                EventPayload::TaskFinished { task_id, .. } => Some(task_id.as_str()),
                _ => None,
            })
            .collect();

        let mut started: HashMap<&str, &EventPayload> = HashMap::new();
        let mut finished: Vec<FinishedTask> = Vec::new();
        for (idx, ev) in events.iter().enumerate() {
            match &ev.payload {
                EventPayload::TaskStarted {
                    task_id,
                    tool_use_id,
                    task_type,
                    description,
                    subagent_type,
                    is_backgrounded,
                } => {
                    started.insert(task_id.as_str(), &ev.payload);
                    if finished_ids.contains(task_id.as_str())
                        || running.iter().any(|t| &t.task_id == task_id)
                    {
                        continue;
                    }
                    // Backgrounded tasks: the latest `BackgroundTasksChanged` snapshot (sent by the
                    // daemon after every Subscribe replay) is the only source of truth; anything
                    // else is "status unknown". Foreground tasks never appear in snapshots and
                    // cannot outlive their turn, so they count while that turn is still live.
                    let assume_running =
                        !*is_backgrounded && session_live && last_turn_end.is_none_or(|b| idx > b);
                    if assume_running {
                        let progress = live.and_then(|l| l.progress.get(task_id));
                        running.push(RunningTask {
                            task_id: task_id.clone(),
                            tool_use_id: tool_use_id.clone(),
                            task_type: task_type.clone(),
                            description: description.clone(),
                            subagent_type: subagent_type.clone(),
                            is_backgrounded: *is_backgrounded,
                            started_at_ms: ts_millis(ev.ts),
                            activity: progress.and_then(|p| p.0.clone()),
                            last_tool_name: progress.and_then(|p| p.1.clone()),
                            usage: progress.map(|p| p.2.clone()).unwrap_or_default(),
                        });
                    }
                }
                EventPayload::TaskFinished {
                    task_id,
                    tool_use_id,
                    status,
                    summary,
                    usage,
                    ..
                } => {
                    let start = started.get(task_id.as_str());
                    let (task_type, description, subagent_type, start_tool_use) = match start {
                        Some(EventPayload::TaskStarted {
                            task_type,
                            description,
                            subagent_type,
                            tool_use_id,
                            ..
                        }) => (
                            task_type.clone(),
                            description.clone(),
                            subagent_type.clone(),
                            tool_use_id.clone(),
                        ),
                        _ => (String::new(), String::new(), None, None),
                    };
                    finished.push(FinishedTask {
                        task_id: task_id.clone(),
                        tool_use_id: tool_use_id.clone().or(start_tool_use),
                        task_type,
                        description,
                        subagent_type,
                        status: status.clone(),
                        summary: summary.clone(),
                        usage: usage.clone(),
                        finished_at: ev.ts,
                    });
                }
                _ => {}
            }
        }
        // Live entries that the transcript already reports as finished are stale.
        running.retain(|t| !finished_ids.contains(t.task_id.as_str()));
        finished.reverse();
        finished.truncate(RECENT_FINISHED_TASKS);

        TaskOverview {
            running,
            finished,
            unlisted_active: live.map_or(0, |l| l.unlisted_active),
        }
    }

    /// `(running subagents, running other background tasks)` for `session_id`.
    pub fn running_task_counts(&self, session_id: Uuid) -> (usize, usize) {
        self.task_overview(session_id).running_counts()
    }

    /// Total running tasks for the sidebar marker. The active session uses the full merged
    /// overview; other sessions use the cheap live state only.
    pub fn sidebar_task_count(&self, session_id: Uuid) -> usize {
        if self.active_session_id() == Some(session_id) {
            let (agents, background) = self.running_task_counts(session_id);
            return agents + background;
        }
        self.tasks_by_session
            .get(&session_id)
            .map_or(0, |l| l.running.len() + l.unlisted_active as usize)
    }

    /// Opens the `/tasks` Background Tasks modal for the selected session.
    pub fn open_tasks_modal(&mut self) {
        if self.active_session_id().is_none() {
            self.status_banner = Some("Select a session first".to_owned());
            return;
        }
        self.modal = super::Modal::Tasks { selected: 0 };
        self.trigger_modal_scrim();
    }

    /// Whether the active session transcript contains an `Agent` tool call `tool_use_id`.
    pub fn has_agent_tool_call(&self, tool_use_id: &str) -> bool {
        self.active_session_id()
            .and_then(|sid| self.events_by_session.get(&sid))
            .is_some_and(|events| {
                events.iter().any(|ev| {
                    matches!(
                        &ev.payload,
                        EventPayload::ToolCall { tool_use_id: id, tool_name, .. }
                            if id == tool_use_id && is_agent_tool(tool_name)
                    )
                })
            })
    }

    /// Number of selectable rows (running first, then recently finished) in the `/tasks` modal.
    pub fn tasks_modal_row_count(&self) -> usize {
        self.active_session_id().map_or(0, |sid| {
            let overview = self.task_overview(sid);
            overview.running.len() + overview.finished.len()
        })
    }
}
