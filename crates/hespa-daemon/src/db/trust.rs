//! Durable untrusted taint for sessions and Kanban tasks.
//!
//! A session that has ingested external content (webhook payloads, GitHub issues,
//! PR comments, CI logs) keeps that content in its engine context across `--resume`,
//! so the restriction must outlive the individual turn and survive daemon restarts.

use std::collections::HashSet;

use rusqlite::{OptionalExtension, params};
use uuid::Uuid;

use super::{DbError, Store};

impl Store {
    /// Marks (or clears) a session as untrusted. Missing sessions are ignored so callers
    /// can taint best-effort without racing deletions.
    pub fn set_session_untrusted(&self, session_id: Uuid, untrusted: bool) -> Result<(), DbError> {
        let conn = self.lock_conn();
        conn.execute(
            "UPDATE sessions SET untrusted = ?1 WHERE id = ?2",
            params![i64::from(untrusted), session_id.to_string()],
        )?;
        Ok(())
    }

    /// Returns every session id currently carrying the untrusted taint.
    pub fn list_untrusted_session_ids(&self) -> Result<HashSet<Uuid>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare("SELECT id FROM sessions WHERE untrusted = 1")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut ids = HashSet::new();
        for row in rows {
            if let Ok(id) = Uuid::parse_str(&row?) {
                ids.insert(id);
            }
        }
        Ok(ids)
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
