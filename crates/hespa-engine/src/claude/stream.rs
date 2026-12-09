//! Stateful Claude Code stream decoding shared by the live adapter and offline replay.

use hespa_proto::EventPayload;
use serde_json::Value;

use super::parser::{parse_stream_line, parse_stream_value};
use super::task_list::TaskListTracker;

/// [`parse_stream_line`] plus the per-process state needed to fold checklist tools
/// (`TodoWrite`, `TaskCreate`, `TaskUpdate`) into `TaskListUpdated` events.
#[derive(Debug, Default)]
pub struct StreamParser {
    task_list: TaskListTracker,
}

impl StreamParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Parses one stdout line into normalized Hespa events.
    pub fn parse_line(&mut self, line: &str) -> Result<Vec<EventPayload>, serde_json::Error> {
        Ok(self.task_list.process(parse_stream_line(line)?))
    }

    /// Same as [`Self::parse_line`] for a frame the caller already decoded.
    pub fn parse_value(&mut self, val: &Value) -> Vec<EventPayload> {
        self.task_list.process(parse_stream_value(val))
    }
}
