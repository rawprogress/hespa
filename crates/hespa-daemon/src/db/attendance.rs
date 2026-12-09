//! Durable "attended" flag of inbox rows: a message a connected client (TUI, Web, CLI,
//! channel bridge) queued has a person who can answer the engine's questions, also when
//! the turn only starts after a daemon restart. Every other origin runs unattended.

use rusqlite::{OptionalExtension, params};
use uuid::Uuid;

use super::{DbError, Store};

impl Store {
    /// Marks the inbox row of `delivery_id` as sent by a connected client.
    pub fn mark_inbox_attended(&self, delivery_id: Uuid) -> Result<(), DbError> {
        let conn = self.lock_conn();
        conn.execute(
            "UPDATE inbox SET attended = 1 WHERE delivery_id = ?1",
            params![delivery_id.to_string()],
        )?;
        Ok(())
    }

    /// Whether the inbox row `id` was sent by a connected client.
    pub fn is_inbox_attended(&self, id: i64) -> Result<bool, DbError> {
        let conn = self.lock_conn();
        let attended: Option<i64> = conn
            .query_row(
                "SELECT attended FROM inbox WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(attended.unwrap_or(0) != 0)
    }
}
