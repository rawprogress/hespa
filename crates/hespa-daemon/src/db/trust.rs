//! Durable untrusted taint for sessions and Kanban tasks.
//!
//! A session that has ingested external content (webhook payloads, GitHub issues,
//! PR comments, CI logs) keeps that content in its engine context across `--resume`,
//! so the restriction must outlive the individual turn and survive daemon restarts.

use std::collections::HashSet;

use rusqlite::params;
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
}
