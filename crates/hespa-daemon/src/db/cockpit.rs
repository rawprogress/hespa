//! Narrow, index-backed queries for the Needs-You queue and Mission Control, plus the
//! durable "acknowledged" marks of Needs-You items (`needs_you_dismissals`).

use std::collections::HashMap;

use chrono::{DateTime, Duration, Utc};
use hespa_proto::{GoalStatus, JobRun, KanbanStatus, KanbanTask, SessionGoal};
use rusqlite::params;
use uuid::Uuid;

use super::goals::row_to_goal;
use super::jobs::{JOB_RUN_SELECT_COLUMNS, row_to_job_run};
use super::kanban::row_to_kanban_task;
use super::{DbError, Store};

/// Acknowledgements older than this are pruned (their items aged out long before).
const DISMISSAL_RETENTION_DAYS: i64 = 30;

impl Store {
    /// Kanban cards in any of `statuses`, most recently updated first (parent links are
    /// not loaded).
    pub fn list_kanban_tasks_with_status(
        &self,
        statuses: &[KanbanStatus],
        limit: usize,
    ) -> Result<Vec<KanbanTask>, DbError> {
        if statuses.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let placeholders = (1..=statuses.len())
            .map(|i| format!("?{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT id, board, title, body, status, assignee_bot_id, reviewer_bot_id,
                    workspace_mode_json, worktree_path, session_id, pr_url, goal_mode,
                    quality_gate_cmd, artifacts_json, retries, max_retries, last_error,
                    created_at, updated_at, ship_json
             FROM kanban_tasks
             WHERE status IN ({placeholders})
             ORDER BY updated_at DESC
             LIMIT {}",
            i64::try_from(limit).unwrap_or(i64::MAX)
        );
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(&sql)?;
        let names: Vec<&str> = statuses.iter().map(|s| s.as_str()).collect();
        let rows = stmt.query_map(rusqlite::params_from_iter(names), row_to_kanban_task)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Goals in `status` updated at or after `since`, most recent first.
    pub fn list_goals_with_status_since(
        &self,
        status: GoalStatus,
        since: DateTime<Utc>,
        limit: usize,
    ) -> Result<Vec<SessionGoal>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(
            "SELECT id, session_id, objective, contract_json, subgoals_json, quality_gates_json,
                    max_turns, turns_used, status, last_gate_summary, created_at, updated_at,
                    staged_gates_json
             FROM session_goals
             WHERE status = ?1 AND updated_at >= ?2
             ORDER BY updated_at DESC
             LIMIT ?3",
        )?;
        let rows = stmt.query_map(
            params![
                status.as_str(),
                since.to_rfc3339(),
                i64::try_from(limit).unwrap_or(i64::MAX)
            ],
            row_to_goal,
        )?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Job runs with `outcome`, started at or after `since` (newest first).
    pub fn list_job_runs_with_outcome_since(
        &self,
        outcome: &str,
        since: Option<DateTime<Utc>>,
        limit: usize,
    ) -> Result<Vec<JobRun>, DbError> {
        let since = since.map_or_else(String::new, |t| t.to_rfc3339());
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT {JOB_RUN_SELECT_COLUMNS}
             FROM job_runs
             WHERE outcome = ?1 AND started_at >= ?2
             ORDER BY started_at DESC, rowid DESC
             LIMIT ?3"
        ))?;
        let rows = stmt.query_map(
            params![outcome, since, i64::try_from(limit).unwrap_or(i64::MAX)],
            row_to_job_run,
        )?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Number of queued (not yet dispatched) inbox messages per session.
    pub fn pending_inbox_counts(&self) -> Result<HashMap<Uuid, u32>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(
            "SELECT session_id, COUNT(*) FROM inbox WHERE status = 'pending' GROUP BY session_id",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?;
        let mut out = HashMap::new();
        for row in rows {
            let (sid, count) = row?;
            if let Ok(sid) = Uuid::parse_str(&sid) {
                out.insert(sid, u32::try_from(count.max(0)).unwrap_or(u32::MAX));
            }
        }
        Ok(out)
    }

    /// Acknowledged Needs-You items: item key -> the item version (`stamp`) that was
    /// acknowledged. An item resurfaces once its stamp changes.
    pub fn needs_you_dismissals(&self) -> Result<HashMap<String, String>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare("SELECT item_key, stamp FROM needs_you_dismissals")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut out = HashMap::new();
        for row in rows {
            let (key, stamp) = row?;
            out.insert(key, stamp);
        }
        Ok(out)
    }

    /// Records that the user acknowledged item `key` at version `stamp`, and prunes
    /// acknowledgements past their retention.
    pub fn dismiss_needs_you(&self, key: &str, stamp: &str) -> Result<(), DbError> {
        let now = Utc::now();
        let cutoff = now - Duration::days(DISMISSAL_RETENTION_DAYS);
        let conn = self.lock_conn();
        conn.execute(
            "INSERT INTO needs_you_dismissals (item_key, stamp, dismissed_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(item_key) DO UPDATE SET
                stamp = excluded.stamp,
                dismissed_at = excluded.dismissed_at",
            params![key, stamp, now.to_rfc3339()],
        )?;
        conn.execute(
            "DELETE FROM needs_you_dismissals WHERE dismissed_at < ?1",
            params![cutoff.to_rfc3339()],
        )?;
        Ok(())
    }
}
