//! Event-hooks (`hooks`) and chat Deliverables (`deliverables`) persistence.

use chrono::Utc;
use hespa_proto::{DeliverableFile, DeliverableKind, HookAction, HookConfig, HookEvent};
use rusqlite::{OptionalExtension, params};
use uuid::Uuid;

use super::{DbError, Store};

impl Store {
    // =========================================================================
    // Event-Hooks & Outbound Webhooks
    // =========================================================================

    pub fn list_hooks(&self) -> Result<Vec<HookConfig>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(
            "SELECT id, name, enabled, events_json, action_json
             FROM hooks ORDER BY created_at ASC, name ASC",
        )?;
        let rows = stmt.query_map([], row_to_hook)?;
        let mut hooks = Vec::new();
        for row in rows {
            hooks.push(row?);
        }
        Ok(hooks)
    }

    pub fn get_hook(&self, id: &str) -> Result<HookConfig, DbError> {
        let conn = self.lock_conn();
        conn.query_row(
            "SELECT id, name, enabled, events_json, action_json
             FROM hooks WHERE id = ?1",
            params![id],
            row_to_hook,
        )
        .optional()?
        .ok_or_else(|| DbError::HookNotFound(id.to_owned()))
    }

    pub fn upsert_hook(&self, hook: &HookConfig) -> Result<HookConfig, DbError> {
        let name = hook.name.trim();
        if name.is_empty() {
            return Err(DbError::InvalidInput(
                "hook name cannot be empty".to_owned(),
            ));
        }
        let id = if hook.id.trim().is_empty() {
            Uuid::new_v4().to_string()
        } else {
            hook.id.trim().to_owned()
        };

        let normalized = HookConfig {
            id,
            name: name.to_owned(),
            enabled: hook.enabled,
            events: hook.events.clone(),
            action: hook.action.clone(),
        };

        let events_json = serde_json::to_string(&normalized.events)?;
        let action_json = serde_json::to_string(&normalized.action)?;
        let now = Utc::now().to_rfc3339();

        let conn = self.lock_conn();
        conn.execute(
            "INSERT INTO hooks (id, name, enabled, events_json, action_json, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)
             ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                enabled = excluded.enabled,
                events_json = excluded.events_json,
                action_json = excluded.action_json,
                updated_at = excluded.updated_at",
            params![
                normalized.id,
                normalized.name,
                i64::from(normalized.enabled),
                events_json,
                action_json,
                now,
            ],
        )?;
        Ok(normalized)
    }

    pub fn delete_hook(&self, id: &str) -> Result<(), DbError> {
        let conn = self.lock_conn();
        let affected = conn.execute("DELETE FROM hooks WHERE id = ?1", params![id])?;
        if affected == 0 {
            return Err(DbError::HookNotFound(id.to_owned()));
        }
        Ok(())
    }

    pub fn count_hooks(&self) -> Result<usize, DbError> {
        let conn = self.lock_conn();
        let count: i64 = conn.query_row("SELECT COUNT(*) FROM hooks", [], |row| row.get(0))?;
        Ok(usize::try_from(count.max(0)).unwrap_or(0))
    }

    // =========================================================================
    // Deliverable Registry (served safely on GET /deliverables/{id})
    // =========================================================================

    pub fn register_deliverable(
        &self,
        session_id: Option<Uuid>,
        path: &str,
        filename: &str,
        kind: DeliverableKind,
        mime_type: &str,
        size_bytes: u64,
    ) -> Result<DeliverableFile, DbError> {
        let id = Uuid::new_v4().to_string();
        let now = Utc::now().to_rfc3339();
        let size_i64 = i64::try_from(size_bytes).unwrap_or(i64::MAX);

        let conn = self.lock_conn();
        conn.execute(
            "INSERT INTO deliverables (id, session_id, path, filename, kind, mime_type, size_bytes, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                id,
                session_id.map(|u| u.to_string()),
                path,
                filename,
                kind.as_str(),
                mime_type,
                size_i64,
                now,
            ],
        )?;

        Ok(DeliverableFile {
            id,
            path: path.to_owned(),
            filename: filename.to_owned(),
            kind,
            mime_type: mime_type.to_owned(),
            size_bytes,
        })
    }

    pub fn get_deliverable(&self, id: &str) -> Result<DeliverableFile, DbError> {
        let conn = self.lock_conn();
        conn.query_row(
            "SELECT id, path, filename, kind, mime_type, size_bytes
             FROM deliverables WHERE id = ?1",
            params![id],
            row_to_deliverable,
        )
        .optional()?
        .ok_or_else(|| DbError::DeliverableNotFound(id.to_owned()))
    }
}

fn row_to_hook(row: &rusqlite::Row<'_>) -> rusqlite::Result<HookConfig> {
    let id: String = row.get(0)?;
    let name: String = row.get(1)?;
    let enabled_i64: i64 = row.get(2)?;
    let events_json: String = row.get(3)?;
    let action_json: String = row.get(4)?;

    let events: Vec<HookEvent> = crate::config_validate::parse_stored_or_default(
        &format!("hook:{name}"),
        "events",
        &events_json,
    );
    let action: HookAction = crate::config_validate::parse_stored_or(
        &format!("hook:{name}"),
        "action",
        &action_json,
        || HookAction::Shell {
            fail_open: false,
            command: String::new(),
            timeout_secs: hespa_proto::DEFAULT_HOOK_TIMEOUT_SECS,
        },
    );

    Ok(HookConfig {
        id,
        name,
        enabled: enabled_i64 != 0,
        events,
        action,
    })
}

fn row_to_deliverable(row: &rusqlite::Row<'_>) -> rusqlite::Result<DeliverableFile> {
    let id: String = row.get(0)?;
    let path: String = row.get(1)?;
    let filename: String = row.get(2)?;
    let kind_str: String = row.get(3)?;
    let mime_type: String = row.get(4)?;
    let size_i64: i64 = row.get(5)?;

    Ok(DeliverableFile {
        id,
        path,
        filename,
        kind: DeliverableKind::parse_str(&kind_str).unwrap_or(DeliverableKind::Document),
        mime_type,
        size_bytes: u64::try_from(size_i64.max(0)).unwrap_or(0),
    })
}
