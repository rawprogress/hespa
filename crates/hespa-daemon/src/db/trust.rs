//! Durable untrusted taint for sessions and Kanban tasks.
//!
//! A session that has ingested external content (webhook payloads, GitHub issues,
//! PR comments, CI logs) keeps that content in its engine context across `--resume`,
//! so the restriction must outlive the individual turn and survive daemon restarts.

use std::collections::{HashMap, HashSet};

use rusqlite::{OptionalExtension, params};
use uuid::Uuid;

use super::{DbError, Store};

impl Store {
    /// Marks (or clears) a session as untrusted with restricted tools (`untrusted = 1`).
    /// Missing sessions are ignored so callers can taint best-effort without racing
    /// deletions.
    pub fn set_session_untrusted(&self, session_id: Uuid, untrusted: bool) -> Result<(), DbError> {
        self.set_session_taint(session_id, untrusted.then_some(false))
    }

    /// Stores a session's taint: `None` = clean (`0`), `Some(false)` = tainted with
    /// restricted tools (`1`), `Some(true)` = tainted by a source the operator trusts with
    /// tools (`2`).
    pub fn set_session_taint(&self, session_id: Uuid, taint: Option<bool>) -> Result<(), DbError> {
        let level: i64 = match taint {
            None => 0,
            Some(false) => 1,
            Some(true) => 2,
        };
        let conn = self.lock_conn();
        conn.execute(
            "UPDATE sessions SET untrusted = ?1 WHERE id = ?2",
            params![level, session_id.to_string()],
        )?;
        Ok(())
    }

    /// Returns every session id currently carrying the untrusted taint.
    pub fn list_untrusted_session_ids(&self) -> Result<HashSet<Uuid>, DbError> {
        Ok(self.list_session_taints()?.into_keys().collect())
    }

    /// Every tainted session with whether its tools are trusted (`untrusted = 2`). Any
    /// other non-zero value counts as restricted.
    pub fn list_session_taints(&self) -> Result<HashMap<Uuid, bool>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare("SELECT id, untrusted FROM sessions WHERE untrusted <> 0")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?;
        let mut out = HashMap::new();
        for row in rows {
            let (id, level) = row?;
            if let Ok(id) = Uuid::parse_str(&id) {
                out.insert(id, level == 2);
            }
        }
        Ok(out)
    }

    /// Marks (or clears) a Kanban task as originating from untrusted external input.
    pub fn set_kanban_task_untrusted(&self, task_id: Uuid, untrusted: bool) -> Result<(), DbError> {
        let conn = self.lock_conn();
        conn.execute(
            "UPDATE kanban_tasks SET untrusted = ?1 WHERE id = ?2",
            params![i64::from(untrusted), task_id.to_string()],
        )?;
        Ok(())
    }

    /// Returns every Kanban task id carrying the untrusted taint.
    pub fn list_untrusted_kanban_task_ids(&self) -> Result<HashSet<Uuid>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare("SELECT id FROM kanban_tasks WHERE untrusted = 1")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut ids = HashSet::new();
        for row in rows {
            if let Ok(id) = Uuid::parse_str(&row?) {
                ids.insert(id);
            }
        }
        Ok(ids)
    }

    /// Whether `task_id`'s `quality_gate_cmd` was authored by an agent (MCP `kanban_create`
    /// or the agent-writable `.hespa.toml`) rather than the operator.
    pub fn kanban_gate_from_agent(&self, task_id: Uuid) -> Result<bool, DbError> {
        let conn = self.lock_conn();
        let flag: Option<i64> = conn
            .query_row(
                "SELECT quality_gate_from_agent FROM kanban_tasks WHERE id = ?1",
                params![task_id.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        flag.map(|f| f != 0)
            .ok_or(DbError::KanbanTaskNotFound(task_id))
    }

    /// Records whether the quality gates of `session_id`'s goal were authored by an agent.
    pub fn set_goal_gates_from_agent(
        &self,
        session_id: Uuid,
        from_agent: bool,
    ) -> Result<(), DbError> {
        let conn = self.lock_conn();
        conn.execute(
            "UPDATE session_goals SET gates_from_agent = ?1 WHERE session_id = ?2",
            params![i64::from(from_agent), session_id.to_string()],
        )?;
        Ok(())
    }

    /// Whether the quality gates of `session_id`'s goal were authored by an agent.
    /// A missing goal reports `false` (there are no gates to run).
    pub fn goal_gates_from_agent(&self, session_id: Uuid) -> Result<bool, DbError> {
        let conn = self.lock_conn();
        let flag: Option<i64> = conn
            .query_row(
                "SELECT gates_from_agent FROM session_goals WHERE session_id = ?1",
                params![session_id.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        Ok(flag.is_some_and(|f| f != 0))
    }
}
