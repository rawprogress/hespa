//! Per-process bookkeeping of engine tasks (subagents, background shells, monitors).
//!
//! Each warm engine process owns one [`EngineTaskTracker`] in its event reader loop. When
//! the process ends, every task it started but never finished is closed with a synthetic
//! `TaskFinished { status: "lost" }` so no client keeps a spinner forever.

use std::collections::HashSet;

use hespa_proto::{BackgroundTaskInfo, EventPayload, TaskUsage};
use uuid::Uuid;

/// Status of the synthetic `TaskFinished` emitted for tasks orphaned by a process exit.
pub const LOST_TASK_STATUS: &str = "lost";
/// Summary of the synthetic `TaskFinished` emitted for tasks orphaned by a process exit.
pub const LOST_TASK_SUMMARY: &str = "Engine process ended before the task finished";

/// Tracks which tasks of one engine process are still running.
#[derive(Debug, Default)]
pub struct EngineTaskTracker {
    /// Running tasks in start order: `(task_id, tool_use_id)`.
    open: Vec<(String, Option<String>)>,
    /// Tasks that already reported `TaskFinished`; never reopened by a stale snapshot.
    finished: HashSet<String>,
}

impl EngineTaskTracker {
    /// Updates the running set from one engine event.
    pub fn observe(&mut self, payload: &EventPayload) {
        match payload {
            EventPayload::TaskStarted {
                task_id,
                tool_use_id,
                ..
            } => self.open(task_id, tool_use_id.clone()),
            EventPayload::TaskFinished { task_id, .. } => {
                self.open.retain(|(id, _)| id != task_id);
                self.finished.insert(task_id.clone());
            }
            // Snapshots may announce a task before its `TaskStarted` arrives.
            EventPayload::BackgroundTasksChanged { tasks, .. } => {
                for task in tasks {
                    self.open(&task.task_id, None);
                }
            }
            _ => {}
        }
    }

    fn open(&mut self, task_id: &str, tool_use_id: Option<String>) {
        if self.finished.contains(task_id) {
            return;
        }
        match self.open.iter_mut().find(|(id, _)| id == task_id) {
            Some((_, existing)) => {
                if existing.is_none() {
                    *existing = tool_use_id;
                }
            }
            None => self.open.push((task_id.to_owned(), tool_use_id)),
        }
    }

    /// Closes every still-running task with a synthetic `lost` `TaskFinished` (once per task).
    pub fn drain_orphans(&mut self) -> Vec<EventPayload> {
        self.open
            .drain(..)
            .map(|(task_id, tool_use_id)| {
                self.finished.insert(task_id.clone());
                EventPayload::TaskFinished {
                    task_id,
                    tool_use_id,
                    status: LOST_TASK_STATUS.to_owned(),
                    summary: LOST_TASK_SUMMARY.to_owned(),
                    output_file: None,
                    usage: TaskUsage::default(),
                }
            })
            .collect()
    }
}

/// Latest `BackgroundTasksChanged` snapshot of a session, owned by one engine process.
#[derive(Debug, Clone)]
pub struct TaskSnapshot {
    /// Identifies the engine process that reported the snapshot.
    pub process_token: Uuid,
    pub active_count: u32,
    pub tasks: Vec<BackgroundTaskInfo>,
}

impl TaskSnapshot {
    pub fn to_payload(&self) -> EventPayload {
        EventPayload::BackgroundTasksChanged {
            active_count: self.active_count,
            tasks: self.tasks.clone(),
        }
    }
}

/// An empty background task snapshot (no running tasks / no engine process).
pub fn empty_snapshot_payload() -> EventPayload {
    EventPayload::BackgroundTasksChanged {
        active_count: 0,
        tasks: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn started(task_id: &str, tool: &str) -> EventPayload {
        EventPayload::TaskStarted {
            task_id: task_id.to_owned(),
            tool_use_id: Some(tool.to_owned()),
            task_type: "local_bash".to_owned(),
            description: String::new(),
            subagent_type: None,
            is_backgrounded: true,
        }
    }

    fn finished(task_id: &str) -> EventPayload {
        EventPayload::TaskFinished {
            task_id: task_id.to_owned(),
            tool_use_id: None,
            status: "completed".to_owned(),
            summary: String::new(),
            output_file: None,
            usage: TaskUsage::default(),
        }
    }

    fn snapshot(ids: &[&str]) -> EventPayload {
        EventPayload::BackgroundTasksChanged {
            active_count: u32::try_from(ids.len()).unwrap_or(u32::MAX),
            tasks: ids
                .iter()
                .map(|id| BackgroundTaskInfo {
                    task_id: (*id).to_owned(),
                    task_type: "local_bash".to_owned(),
                    description: String::new(),
                    subagent_type: None,
                    start_time_ms: None,
                })
                .collect(),
        }
    }

    fn orphan_ids(tracker: &mut EngineTaskTracker) -> Vec<(String, Option<String>)> {
        tracker
            .drain_orphans()
            .into_iter()
            .map(|p| match p {
                EventPayload::TaskFinished {
                    task_id,
                    tool_use_id,
                    status,
                    summary,
                    ..
                } => {
                    assert_eq!(status, LOST_TASK_STATUS);
                    assert_eq!(summary, LOST_TASK_SUMMARY);
                    (task_id, tool_use_id)
                }
                other => panic!("unexpected {other:?}"),
            })
            .collect()
    }

    #[test]
    fn tracker_reports_only_unfinished_tasks_once() {
        let mut tracker = EngineTaskTracker::default();
        // Snapshot before TaskStarted (as Claude Code 2.1.340 emits it), then the start
        // fills in the tool call id.
        tracker.observe(&snapshot(&["agent"]));
        tracker.observe(&started("agent", "toolu_agent"));
        tracker.observe(&started("shell", "toolu_shell"));
        tracker.observe(&started("done", "toolu_done"));
        tracker.observe(&finished("done"));
        // A stale snapshot never reopens a finished task.
        tracker.observe(&snapshot(&["agent", "shell", "done"]));

        assert_eq!(
            orphan_ids(&mut tracker),
            [
                ("agent".to_owned(), Some("toolu_agent".to_owned())),
                ("shell".to_owned(), Some("toolu_shell".to_owned())),
            ]
        );
        // Draining twice never duplicates, and drained tasks stay closed.
        tracker.observe(&snapshot(&["agent"]));
        assert!(tracker.drain_orphans().is_empty());
    }

    #[test]
    fn tracker_with_all_tasks_finished_has_no_orphans() {
        let mut tracker = EngineTaskTracker::default();
        tracker.observe(&started("a", "toolu_a"));
        tracker.observe(&finished("a"));
        tracker.observe(&snapshot(&[]));
        assert!(tracker.drain_orphans().is_empty());
    }
}
