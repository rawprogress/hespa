//! Maps Claude Code's checklist tools onto one engine-neutral `TaskListUpdated` event.
//!
//! Claude Code tracks its plan with either `TodoWrite` (the full list in every call) or,
//! in newer versions, `TaskCreate` / `TaskUpdate` (one task per call, ids assigned by the
//! engine and reported in the tool result as `Task #<id> created …`). Both are folded into
//! the complete current list, and the raw tool call/result pair is no longer surfaced.
//!
//! Only main-thread calls are mapped: subagents keep their own checklists, which stay
//! nested in their `SubagentActivity` steps.

use std::collections::HashMap;

use hespa_proto::{EventPayload, TaskListItem, TaskListStatus};
use serde_json::Value;

use crate::util::str_field;

/// Claude Code tools folded into `TaskListUpdated`.
pub const TASK_LIST_TOOLS: &[&str] = &["TodoWrite", "TaskCreate", "TaskUpdate"];

/// Returns `true` when `tool_name` is one of [`TASK_LIST_TOOLS`].
pub fn is_task_list_tool(tool_name: &str) -> bool {
    TASK_LIST_TOOLS.contains(&tool_name)
}

#[derive(Debug, Clone)]
struct TrackedTask {
    /// Engine id for `TaskCreate` tasks (`"1"`, `"2"`, …); `None` for `TodoWrite` items.
    id: Option<String>,
    item: TaskListItem,
}

#[derive(Debug, Clone)]
enum PendingOp {
    Replace(Vec<TaskListItem>),
    Create {
        subject: String,
        active_form: Option<String>,
    },
    Update {
        task_id: String,
        status: Option<String>,
        subject: Option<String>,
        active_form: Option<String>,
    },
}

/// Stateful per-process tracker; feed it every batch of parsed events in order.
#[derive(Debug, Default)]
pub struct TaskListTracker {
    tasks: Vec<TrackedTask>,
    pending: HashMap<String, PendingOp>,
}

impl TaskListTracker {
    /// Replaces mapped checklist tool calls/results with `TaskListUpdated` events.
    pub fn process(&mut self, events: Vec<EventPayload>) -> Vec<EventPayload> {
        let mut out = Vec::with_capacity(events.len());
        for event in events {
            match event {
                EventPayload::ToolCall {
                    tool_use_id,
                    tool_name,
                    input,
                } if is_task_list_tool(&tool_name) => match parse_op(&tool_name, &input) {
                    Some(op) => {
                        self.pending.insert(tool_use_id, op);
                    }
                    // Unexpected input shape: keep the raw call visible instead of hiding it.
                    None => out.push(EventPayload::ToolCall {
                        tool_use_id,
                        tool_name,
                        input,
                    }),
                },
                EventPayload::ToolResult {
                    tool_use_id,
                    content,
                    is_error,
                } => match self.pending.remove(&tool_use_id) {
                    Some(_) if is_error => {
                        let detail = content.trim();
                        out.push(EventPayload::SystemNotice {
                            message: if detail.is_empty() {
                                "Task list update failed.".to_owned()
                            } else {
                                format!("Task list update failed: {detail}")
                            },
                        });
                    }
                    Some(op) => {
                        if self.apply(op, &content) {
                            out.push(self.snapshot());
                        }
                    }
                    None => out.push(EventPayload::ToolResult {
                        tool_use_id,
                        content,
                        is_error,
                    }),
                },
                other => out.push(other),
            }
        }
        out
    }

    fn snapshot(&self) -> EventPayload {
        EventPayload::TaskListUpdated {
            items: self.tasks.iter().map(|t| t.item.clone()).collect(),
        }
    }

    /// Applies a confirmed operation; returns `true` when the list changed.
    fn apply(&mut self, op: PendingOp, result_text: &str) -> bool {
        match op {
            PendingOp::Replace(items) => {
                self.tasks = items
                    .into_iter()
                    .map(|item| TrackedTask { id: None, item })
                    .collect();
                true
            }
            PendingOp::Create {
                subject,
                active_form,
            } => {
                let id = created_task_id(result_text).unwrap_or_else(|| {
                    // Fall back to the engine's sequential numbering.
                    (self.tasks.iter().filter(|t| t.id.is_some()).count() + 1).to_string()
                });
                self.tasks.retain(|t| t.id.as_deref() != Some(id.as_str()));
                self.tasks.push(TrackedTask {
                    id: Some(id),
                    item: TaskListItem {
                        content: subject,
                        status: TaskListStatus::Pending,
                        active_form,
                    },
                });
                true
            }
            PendingOp::Update {
                task_id,
                status,
                subject,
                active_form,
            } => {
                if status
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case("deleted"))
                {
                    let before = self.tasks.len();
                    self.tasks
                        .retain(|t| t.id.as_deref() != Some(task_id.as_str()));
                    return self.tasks.len() != before;
                }
                let parsed_status = status.as_deref().and_then(TaskListStatus::parse_lenient);
                let idx = match self
                    .tasks
                    .iter()
                    .position(|t| t.id.as_deref() == Some(task_id.as_str()))
                {
                    Some(idx) => idx,
                    None => {
                        // Created by an earlier engine process (before a resume).
                        self.tasks.push(TrackedTask {
                            id: Some(task_id.clone()),
                            item: TaskListItem {
                                content: subject.clone().unwrap_or_else(|| format!("#{task_id}")),
                                status: TaskListStatus::Pending,
                                active_form: None,
                            },
                        });
                        self.tasks.len() - 1
                    }
                };
                let Some(task) = self.tasks.get_mut(idx) else {
                    return false;
                };
                if let Some(status) = parsed_status {
                    task.item.status = status;
                }
                if let Some(subject) = subject {
                    task.item.content = subject;
                }
                if active_form.is_some() {
                    task.item.active_form = active_form;
                }
                true
            }
        }
    }
}

fn non_blank(val: &Value, key: &str) -> Option<String> {
    str_field(val, key)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn parse_op(tool_name: &str, input: &Value) -> Option<PendingOp> {
    match tool_name {
        "TodoWrite" => {
            let todos = input.get("todos").and_then(Value::as_array)?;
            let items = todos
                .iter()
                .filter_map(|todo| {
                    Some(TaskListItem {
                        content: non_blank(todo, "content")
                            .or_else(|| non_blank(todo, "subject"))?,
                        status: str_field(todo, "status")
                            .as_deref()
                            .and_then(TaskListStatus::parse_lenient)
                            .unwrap_or_default(),
                        active_form: non_blank(todo, "activeForm")
                            .or_else(|| non_blank(todo, "active_form")),
                    })
                })
                .collect();
            Some(PendingOp::Replace(items))
        }
        "TaskCreate" => Some(PendingOp::Create {
            subject: non_blank(input, "subject").or_else(|| non_blank(input, "description"))?,
            active_form: non_blank(input, "activeForm"),
        }),
        "TaskUpdate" => Some(PendingOp::Update {
            task_id: non_blank(input, "taskId").or_else(|| non_blank(input, "task_id"))?,
            status: non_blank(input, "status"),
            subject: non_blank(input, "subject"),
            active_form: non_blank(input, "activeForm"),
        }),
        _ => None,
    }
}

/// Extracts `<id>` from `Task #<id> created successfully: …`.
fn created_task_id(result_text: &str) -> Option<String> {
    let rest = &result_text[result_text.find("Task #")? + "Task #".len()..];
    let id: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .collect();
    (!id.is_empty()).then_some(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call(id: &str, name: &str, input: Value) -> EventPayload {
        EventPayload::ToolCall {
            tool_use_id: id.to_owned(),
            tool_name: name.to_owned(),
            input,
        }
    }

    fn result(id: &str, content: &str, is_error: bool) -> EventPayload {
        EventPayload::ToolResult {
            tool_use_id: id.to_owned(),
            content: content.to_owned(),
            is_error,
        }
    }

    fn items(ev: &EventPayload) -> Vec<(String, TaskListStatus)> {
        match ev {
            EventPayload::TaskListUpdated { items } => items
                .iter()
                .map(|i| (i.content.clone(), i.status))
                .collect(),
            other => panic!("expected TaskListUpdated, got {other:?}"),
        }
    }

    #[test]
    fn todo_write_replaces_the_list_and_hides_the_raw_tool() {
        let mut tracker = TaskListTracker::default();
        let input = json!({"todos": [
            {"content": "Read the parser", "status": "completed", "activeForm": "Reading the parser"},
            {"content": "Write tests", "status": "in_progress", "activeForm": "Writing tests"},
            {"content": "Ship", "status": "pending", "activeForm": "Shipping"}
        ]});
        assert!(
            tracker
                .process(vec![call("t1", "TodoWrite", input)])
                .is_empty()
        );
        let out = tracker.process(vec![result(
            "t1",
            "Todos have been modified successfully.",
            false,
        )]);
        assert_eq!(out.len(), 1);
        assert_eq!(
            items(&out[0]),
            vec![
                ("Read the parser".to_owned(), TaskListStatus::Completed),
                ("Write tests".to_owned(), TaskListStatus::InProgress),
                ("Ship".to_owned(), TaskListStatus::Pending),
            ]
        );
        let EventPayload::TaskListUpdated { items } = &out[0] else {
            panic!("expected TaskListUpdated");
        };
        assert_eq!(items[1].active_form.as_deref(), Some("Writing tests"));
    }

    #[test]
    fn task_create_and_update_build_one_list() {
        let mut tracker = TaskListTracker::default();
        let mut out = Vec::new();
        for batch in [
            vec![call(
                "c1",
                "TaskCreate",
                json!({"subject": "Alpha", "activeForm": "Running Alpha"}),
            )],
            vec![result("c1", "Task #1 created successfully: Alpha", false)],
            vec![call(
                "c2",
                "TaskCreate",
                json!({"subject": "Beta", "description": "Beta task"}),
            )],
            vec![result("c2", "Task #2 created successfully: Beta", false)],
            vec![call(
                "u1",
                "TaskUpdate",
                json!({"taskId": "1", "status": "in_progress"}),
            )],
            vec![result("u1", "Updated task #1 status", false)],
            vec![call(
                "u2",
                "TaskUpdate",
                json!({"taskId": "2", "status": "deleted"}),
            )],
            vec![result("u2", "Updated task #2 deleted", false)],
        ] {
            out.extend(tracker.process(batch));
        }
        assert_eq!(out.len(), 4);
        assert_eq!(
            items(&out[2]),
            vec![
                ("Alpha".to_owned(), TaskListStatus::InProgress),
                ("Beta".to_owned(), TaskListStatus::Pending),
            ]
        );
        assert_eq!(
            items(&out[3]),
            vec![("Alpha".to_owned(), TaskListStatus::InProgress)]
        );
    }

    #[test]
    fn errors_become_notices_and_other_tools_pass_through() {
        let mut tracker = TaskListTracker::default();
        let out = tracker.process(vec![
            call("t1", "TodoWrite", json!({"todos": []})),
            result("t1", "invalid input", true),
            call("b1", "Bash", json!({"command": "ls"})),
            result("b1", "ok", false),
            // Unknown input shape stays a raw tool call.
            call("u1", "TaskUpdate", json!({"status": "completed"})),
        ]);
        assert!(matches!(
            &out[0],
            EventPayload::SystemNotice { message } if message.contains("invalid input")
        ));
        assert!(matches!(&out[1], EventPayload::ToolCall { tool_name, .. } if tool_name == "Bash"));
        assert!(matches!(&out[2], EventPayload::ToolResult { content, .. } if content == "ok"));
        assert!(
            matches!(&out[3], EventPayload::ToolCall { tool_name, .. } if tool_name == "TaskUpdate")
        );
    }

    #[test]
    fn update_of_unknown_task_after_resume_still_shows_it() {
        let mut tracker = TaskListTracker::default();
        tracker.process(vec![call(
            "u1",
            "TaskUpdate",
            json!({"taskId": "7", "status": "completed", "subject": "Old task"}),
        )]);
        let out = tracker.process(vec![result("u1", "Updated task #7 status", false)]);
        assert_eq!(
            items(&out[0]),
            vec![("Old task".to_owned(), TaskListStatus::Completed)]
        );
    }

    #[test]
    fn created_task_id_parses_engine_text() {
        assert_eq!(
            created_task_id("Task #12 created successfully: X").as_deref(),
            Some("12")
        );
        assert_eq!(created_task_id("no id"), None);
    }
}
