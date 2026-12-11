//! Data retention (`[retention]`) and the per-bot daily usage aggregate.
//!
//! Every delete runs in small batches, each in its own short transaction, so the single
//! connection is never held for long and the WebSocket API keeps answering while the
//! maintenance task runs. Callers (see `crate::maintenance`) decide what is eligible from
//! the configuration; the queries below additionally refuse to touch anything that is
//! pinned or still in use.

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;

use chrono::{DateTime, Utc};
use hespa_proto::{EventPayload, MaintenanceReport, MaintenanceTrigger};
use rusqlite::{OptionalExtension, params};
use uuid::Uuid;

use super::{DbError, Store, parse_rfc3339_or_now};

/// Tables and indexes added by schema version 29.
pub(super) const RETENTION_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS usage_daily (
    bot_id TEXT NOT NULL,
    day TEXT NOT NULL,
    turns INTEGER NOT NULL DEFAULT 0,
    cost_usd REAL NOT NULL DEFAULT 0,
    input_tokens INTEGER NOT NULL DEFAULT 0,
    output_tokens INTEGER NOT NULL DEFAULT 0,
    cache_read_tokens INTEGER NOT NULL DEFAULT 0,
    cache_creation_tokens INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (bot_id, day)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS maintenance_runs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    started_at TEXT NOT NULL,
    finished_at TEXT NOT NULL,
    trigger TEXT NOT NULL,
    dry_run INTEGER NOT NULL DEFAULT 0,
    report_json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_maintenance_runs_kind
    ON maintenance_runs(dry_run, trigger, id DESC);

CREATE INDEX IF NOT EXISTS idx_sessions_archived ON sessions(archived, updated_at);
CREATE INDEX IF NOT EXISTS idx_inbox_status_created ON inbox(status, created_at);
";

/// Fills `usage_daily` from the `turn_complete` events already stored (schema version 29).
pub(super) const USAGE_BACKFILL: &str = "
INSERT OR REPLACE INTO usage_daily (
    bot_id, day, turns, cost_usd, input_tokens, output_tokens, cache_read_tokens,
    cache_creation_tokens
)
SELECT s.bot_id,
       substr(e.ts, 1, 10),
       COUNT(*),
       TOTAL(json_extract(e.payload_json, '$.usage.cost_usd')),
       CAST(TOTAL(json_extract(e.payload_json, '$.usage.input_tokens')) AS INTEGER),
       CAST(TOTAL(json_extract(e.payload_json, '$.usage.output_tokens')) AS INTEGER),
       CAST(TOTAL(json_extract(e.payload_json, '$.usage.cache_read_tokens')) AS INTEGER),
       CAST(TOTAL(json_extract(e.payload_json, '$.usage.cache_creation_tokens')) AS INTEGER)
  FROM events e
  JOIN sessions s ON s.id = e.session_id
 WHERE e.event_kind = 'turn_complete'
   AND json_valid(e.payload_json)
   AND json_type(e.payload_json, '$.usage') = 'object'
 GROUP BY s.bot_id, substr(e.ts, 1, 10);
";

/// Rows deleted per transaction.
const BATCH: usize = 500;
/// Search-index rows inspected per transaction.
const SCAN_WINDOW: i64 = 5_000;
/// Pause between batches so other requests get the connection.
const BATCH_PAUSE: Duration = Duration::from_millis(2);
/// Maintenance runs kept in `maintenance_runs`.
const RUNS_KEPT: i64 = 60;

/// What pruning one archived thread removed (or would remove).
#[derive(Debug, Clone, Default)]
pub struct SessionPrune {
    pub events: u64,
    /// Approximate payload bytes of the deleted events.
    pub event_bytes: u64,
    pub checkpoints: Vec<Uuid>,
    pub deliverables: u64,
    /// Workspace the checkpoints were taken in (for releasing their Git refs).
    pub workspace: Option<PathBuf>,
}

/// Page statistics of `hespa.db`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DbPageStats {
    pub page_size: u64,
    pub page_count: u64,
    pub freelist_count: u64,
    /// `PRAGMA auto_vacuum = INCREMENTAL`.
    pub incremental: bool,
}

impl DbPageStats {
    pub fn file_bytes(&self) -> u64 {
        self.page_size.saturating_mul(self.page_count)
    }

    pub fn free_bytes(&self) -> u64 {
        self.page_size.saturating_mul(self.freelist_count)
    }

    /// Bytes held by live pages.
    pub fn used_bytes(&self) -> u64 {
        self.file_bytes().saturating_sub(self.free_bytes())
    }
}

/// Sessions that may lose their history: archived, unpinned threads idle since before
/// `cutoff`, not already pruned since their last activity, and not in use by anything
/// (running or waiting turn, parked run, active or paused goal or loop, open Kanban task,
/// queued message).
const ELIGIBLE_SESSIONS_SQL: &str = "
SELECT s.id FROM sessions s
 WHERE s.archived = 1
   AND s.pinned = 0
   AND s.kind != 'main'
   AND s.updated_at < ?1
   AND s.status NOT IN ('running', 'waiting_permission')
   AND s.parked_until IS NULL
   AND (s.history_pruned_at IS NULL OR s.history_pruned_at < s.updated_at)
   AND EXISTS (SELECT 1 FROM events e WHERE e.session_id = s.id)
   AND NOT EXISTS (SELECT 1 FROM session_goals g
                    WHERE g.session_id = s.id AND g.status IN ('active', 'paused'))
   AND NOT EXISTS (SELECT 1 FROM session_loops l
                    WHERE l.session_id = s.id AND l.status IN ('active', 'paused'))
   AND NOT EXISTS (SELECT 1 FROM kanban_tasks k
                    WHERE k.session_id = s.id AND k.status NOT IN ('done', 'archived'))
   AND NOT EXISTS (SELECT 1 FROM inbox i
                    WHERE i.session_id = s.id AND i.status IN ('pending', 'running'))
   AND NOT EXISTS (SELECT 1 FROM parked_job_runs p WHERE p.session_id = s.id)
   AND NOT EXISTS (SELECT 1 FROM kanban_plans kp WHERE kp.session_id = s.id)
 ORDER BY s.updated_at ASC
";

impl Store {
    // =========================================================================
    // Usage aggregate (Quota view)
    // =========================================================================

    /// Usage totals per bot over all days in `usage_daily`, for bots that still exist.
    /// Reads one row per bot and day instead of every `turn_complete` event.
    pub(super) fn usage_totals_by_bot(&self) -> Result<Vec<UsageTotals>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(
            "SELECT u.bot_id, b.name, SUM(u.turns), TOTAL(u.cost_usd), SUM(u.input_tokens),
                    SUM(u.output_tokens), SUM(u.cache_read_tokens), SUM(u.cache_creation_tokens)
               FROM usage_daily u
               JOIN bots b ON b.id = u.bot_id
              GROUP BY u.bot_id",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(UsageTotals {
                bot_id: row.get(0)?,
                bot_name: row.get(1)?,
                turns: to_u64(row.get(2)?),
                cost_usd: row.get(3)?,
                input_tokens: to_u64(row.get(4)?),
                output_tokens: to_u64(row.get(5)?),
                cache_read_tokens: to_u64(row.get(6)?),
                cache_creation_tokens: to_u64(row.get(7)?),
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    // =========================================================================
    // Retention
    // =========================================================================

    /// Archived threads whose history may be pruned (see [`ELIGIBLE_SESSIONS_SQL`]).
    pub fn retention_sessions(&self, cutoff: DateTime<Utc>) -> Result<Vec<Uuid>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(ELIGIBLE_SESSIONS_SQL)?;
        let rows = stmt.query_map(params![cutoff.to_rfc3339()], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            if let Ok(id) = Uuid::parse_str(&row?) {
                out.push(id);
            }
        }
        Ok(out)
    }

    /// Deletes the events, checkpoints and deliverable links of one archived thread and
    /// leaves `note` as its only event. Re-checks eligibility first, so a thread that was
    /// unarchived, pinned or resumed meanwhile is skipped (`Ok(None)`). Search-index rows
    /// are removed by [`Store::prune_search_index`].
    pub fn prune_session_history(
        &self,
        session_id: Uuid,
        cutoff: DateTime<Utc>,
        dry_run: bool,
        note: &str,
    ) -> Result<Option<SessionPrune>, DbError> {
        let sid = session_id.to_string();
        let cutoff_str = cutoff.to_rfc3339();
        let eligible_sql = format!("SELECT 1 FROM ({ELIGIBLE_SESSIONS_SQL}) WHERE id = ?2");
        let mut prune = SessionPrune::default();
        {
            let conn = self.lock_conn();
            let eligible = conn
                .query_row(&eligible_sql, params![cutoff_str, sid], |_| Ok(()))
                .optional()?
                .is_some();
            if !eligible {
                return Ok(None);
            }
            let (count, bytes): (i64, i64) = conn.query_row(
                "SELECT COUNT(*), COALESCE(SUM(length(payload_json)), 0)
                   FROM events WHERE session_id = ?1",
                params![sid],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            prune.events = to_u64(count);
            prune.event_bytes = to_u64(bytes);
            let mut stmt = conn.prepare("SELECT id FROM checkpoints WHERE session_id = ?1")?;
            let rows = stmt.query_map(params![sid], |row| row.get::<_, String>(0))?;
            for row in rows {
                if let Ok(id) = Uuid::parse_str(&row?) {
                    prune.checkpoints.push(id);
                }
            }
            prune.deliverables = to_u64(conn.query_row(
                "SELECT COUNT(*) FROM deliverables WHERE session_id = ?1",
                params![sid],
                |row| row.get::<_, i64>(0),
            )?);
            prune.workspace = conn
                .query_row(
                    "SELECT COALESCE(s.worktree_path, b.workspace_path)
                       FROM sessions s JOIN bots b ON b.id = s.bot_id WHERE s.id = ?1",
                    params![sid],
                    |row| row.get::<_, Option<String>>(0),
                )
                .optional()?
                .flatten()
                .map(PathBuf::from);
        }
        if dry_run {
            return Ok(Some(prune));
        }

        loop {
            let deleted = {
                let conn = self.lock_conn();
                conn.execute(
                    "DELETE FROM events WHERE id IN (
                        SELECT id FROM events WHERE session_id = ?1 LIMIT ?2)",
                    params![sid, BATCH as i64],
                )?
            };
            if deleted < BATCH {
                break;
            }
            std::thread::sleep(BATCH_PAUSE);
        }

        let now = Utc::now().to_rfc3339();
        let payload = serde_json::to_string(&EventPayload::SystemNotice {
            message: note.to_owned(),
        })?;
        let conn = self.lock_conn();
        let tx = conn.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM checkpoints WHERE session_id = ?1",
            params![sid],
        )?;
        tx.execute(
            "DELETE FROM deliverables WHERE session_id = ?1",
            params![sid],
        )?;
        // The note keeps the sequence monotonic and does not count as activity.
        let next_seq: i64 = tx.query_row(
            "SELECT last_seq + 1 FROM sessions WHERE id = ?1",
            params![sid],
            |row| row.get(0),
        )?;
        tx.execute(
            "INSERT INTO events (session_id, seq, ts, payload_json, event_kind)
             VALUES (?1, ?2, ?3, ?4, 'system_notice')",
            params![sid, next_seq, now, payload],
        )?;
        tx.execute(
            "UPDATE sessions SET last_seq = ?1, history_pruned_at = ?2 WHERE id = ?3",
            params![next_seq, now, sid],
        )?;
        tx.commit()?;
        Ok(Some(prune))
    }

    /// Removes search-index rows of the `pruned` sessions and of sessions that no longer
    /// exist (deleted threads, deleted bots). Scans the index in rowid windows. Returns the
    /// rows removed (or, in a dry run, found).
    pub fn prune_search_index(
        &self,
        pruned: &HashSet<String>,
        dry_run: bool,
    ) -> Result<u64, DbError> {
        let max_rowid: i64 = {
            let conn = self.lock_conn();
            conn.query_row(
                "SELECT COALESCE(MAX(rowid), 0) FROM events_fts",
                [],
                |row| row.get(0),
            )?
        };
        let mut removed = 0_u64;
        let mut start = 0_i64;
        while start <= max_rowid {
            let end = start.saturating_add(SCAN_WINDOW);
            let conn = self.lock_conn();
            let mut doomed: Vec<i64> = Vec::new();
            {
                let mut stmt = conn.prepare(
                    "SELECT f.rowid, f.session_id,
                            EXISTS (SELECT 1 FROM sessions s WHERE s.id = f.session_id)
                       FROM events_fts f
                      WHERE f.rowid >= ?1 AND f.rowid < ?2",
                )?;
                let rows = stmt.query_map(params![start, end], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, bool>(2)?,
                    ))
                })?;
                for row in rows {
                    let (rowid, session_id, exists) = row?;
                    if !exists || pruned.contains(&session_id) {
                        doomed.push(rowid);
                    }
                }
            }
            removed += doomed.len() as u64;
            if !dry_run && !doomed.is_empty() {
                let tx = conn.unchecked_transaction()?;
                {
                    let mut del = tx.prepare("DELETE FROM events_fts WHERE rowid = ?1")?;
                    for rowid in &doomed {
                        del.execute(params![rowid])?;
                    }
                }
                tx.commit()?;
            }
            drop(conn);
            start = end;
            std::thread::sleep(BATCH_PAUSE);
        }
        Ok(removed)
    }

    /// Read Inbox items created before `cutoff`.
    pub fn prune_read_inbox(&self, cutoff: DateTime<Utc>, dry_run: bool) -> Result<u64, DbError> {
        self.prune_batched(
            "postfach",
            "read = 1 AND created_at < ?1",
            &cutoff.to_rfc3339(),
            dry_run,
        )
    }

    /// Delivered or failed dispatch-queue entries created before `cutoff`.
    pub fn prune_finished_queue(
        &self,
        cutoff: DateTime<Utc>,
        dry_run: bool,
    ) -> Result<u64, DbError> {
        self.prune_batched(
            "inbox",
            "status IN ('done', 'failed') AND created_at < ?1",
            &cutoff.to_rfc3339(),
            dry_run,
        )
    }

    /// Audit trail entries older than `cutoff`.
    pub fn prune_audit(&self, cutoff: DateTime<Utc>, dry_run: bool) -> Result<u64, DbError> {
        self.prune_batched("audit_log", "ts < ?1", &cutoff.to_rfc3339(), dry_run)
    }

    /// Deletes rows of `table` matching `filter` (one `?1` parameter) in batches.
    fn prune_batched(
        &self,
        table: &str,
        filter: &str,
        param: &str,
        dry_run: bool,
    ) -> Result<u64, DbError> {
        if dry_run {
            let conn = self.lock_conn();
            let n: i64 = conn.query_row(
                &format!("SELECT COUNT(*) FROM {table} WHERE {filter}"),
                params![param],
                |row| row.get(0),
            )?;
            return Ok(to_u64(n));
        }
        let sql = format!(
            "DELETE FROM {table} WHERE rowid IN (SELECT rowid FROM {table} WHERE {filter} LIMIT {BATCH})"
        );
        let mut total = 0_u64;
        loop {
            let deleted = {
                let conn = self.lock_conn();
                conn.execute(&sql, params![param])?
            };
            total += deleted as u64;
            if deleted < BATCH {
                break;
            }
            std::thread::sleep(BATCH_PAUSE);
        }
        Ok(total)
    }

    /// Files under `<data_dir>/media` that any remaining thread history (archived threads
    /// included) or a queued message still refers to, as paths relative to the media
    /// directory (so a path stored through a symlinked or differently spelled data
    /// directory still matches). Only files of deleted threads or pruned history drop out.
    pub fn media_paths_in_use(&self) -> Result<HashSet<String>, DbError> {
        let mut used = HashSet::new();
        let max_id: i64 = {
            let conn = self.lock_conn();
            conn.query_row("SELECT COALESCE(MAX(id), 0) FROM events", [], |row| {
                row.get(0)
            })?
        };
        let mut start = 0_i64;
        while start <= max_id {
            let end = start.saturating_add(SCAN_WINDOW);
            {
                let conn = self.lock_conn();
                let mut stmt = conn.prepare(
                    "SELECT e.payload_json FROM events e
                       JOIN sessions s ON s.id = e.session_id
                      WHERE e.id >= ?1 AND e.id < ?2
                        AND instr(e.payload_json, ?3) > 0",
                )?;
                let rows = stmt.query_map(params![start, end, MEDIA_MARKER], |row| {
                    row.get::<_, String>(0)
                })?;
                for row in rows {
                    if let Ok(value) = serde_json::from_str::<serde_json::Value>(&row?) {
                        collect_media_paths(&value, &mut used);
                    }
                }
            }
            start = end;
            std::thread::sleep(BATCH_PAUSE);
        }
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(
            "SELECT attachments_json FROM inbox
              WHERE status IN ('pending', 'running') AND instr(attachments_json, ?1) > 0",
        )?;
        let rows = stmt.query_map(params![MEDIA_MARKER], |row| row.get::<_, String>(0))?;
        for row in rows {
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(&row?) {
                collect_media_paths(&value, &mut used);
            }
        }
        Ok(used)
    }

    // =========================================================================
    // Vacuum / optimize
    // =========================================================================

    /// `PRAGMA user_version` (the schema version).
    pub fn schema_version(&self) -> Result<i64, DbError> {
        let conn = self.lock_conn();
        Ok(conn.query_row("PRAGMA user_version", [], |row| row.get(0))?)
    }

    /// Messages waiting in the dispatch queue.
    pub fn pending_inbox_count(&self) -> Result<u64, DbError> {
        let conn = self.lock_conn();
        let n: i64 = conn.query_row(
            "SELECT COUNT(*) FROM inbox WHERE status = 'pending'",
            [],
            |row| row.get(0),
        )?;
        Ok(to_u64(n))
    }

    pub fn db_page_stats(&self) -> Result<DbPageStats, DbError> {
        let conn = self.lock_conn();
        let page_size: i64 = conn.query_row("PRAGMA page_size", [], |row| row.get(0))?;
        let page_count: i64 = conn.query_row("PRAGMA page_count", [], |row| row.get(0))?;
        let freelist: i64 = conn.query_row("PRAGMA freelist_count", [], |row| row.get(0))?;
        let auto_vacuum: i64 = conn.query_row("PRAGMA auto_vacuum", [], |row| row.get(0))?;
        Ok(DbPageStats {
            page_size: to_u64(page_size),
            page_count: to_u64(page_count),
            freelist_count: to_u64(freelist),
            incremental: auto_vacuum == 2,
        })
    }

    /// Returns free pages to the file system in small steps (incremental auto-vacuum
    /// databases only). Returns the pages released.
    pub fn incremental_vacuum(&self) -> Result<u64, DbError> {
        let mut released = 0_u64;
        loop {
            let stats = self.db_page_stats()?;
            if !stats.incremental || stats.freelist_count == 0 {
                break;
            }
            let step = stats.freelist_count.min(1_000);
            {
                let conn = self.lock_conn();
                conn.execute_batch(&format!("PRAGMA incremental_vacuum({step});"))?;
            }
            let after = self.db_page_stats()?;
            let done = stats.freelist_count.saturating_sub(after.freelist_count);
            released += done;
            if done == 0 {
                break;
            }
            std::thread::sleep(BATCH_PAUSE);
        }
        Ok(released)
    }

    /// Rewrites the whole file (`VACUUM`) and switches it to incremental auto-vacuum.
    /// Holds the connection for the duration: only run on explicit request.
    pub fn full_vacuum(&self) -> Result<(), DbError> {
        let conn = self.lock_conn();
        conn.execute_batch("PRAGMA auto_vacuum = INCREMENTAL; VACUUM;")?;
        Ok(())
    }

    /// `PRAGMA optimize` and a WAL checkpoint that truncates the `-wal` file.
    pub fn optimize_and_checkpoint(&self) -> Result<(), DbError> {
        let conn = self.lock_conn();
        conn.execute_batch("PRAGMA optimize;")?;
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        Ok(())
    }

    // =========================================================================
    // Maintenance run log
    // =========================================================================

    pub fn record_maintenance_run(&self, report: &MaintenanceReport) -> Result<(), DbError> {
        let json = serde_json::to_string(report)?;
        let conn = self.lock_conn();
        conn.execute(
            "INSERT INTO maintenance_runs (started_at, finished_at, trigger, dry_run, report_json)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                report.started_at.to_rfc3339(),
                report.finished_at.to_rfc3339(),
                trigger_str(report.trigger),
                i64::from(report.dry_run),
                json,
            ],
        )?;
        conn.execute(
            "DELETE FROM maintenance_runs WHERE id <= (SELECT MAX(id) FROM maintenance_runs) - ?1",
            params![RUNS_KEPT],
        )?;
        Ok(())
    }

    /// The latest run that was not a dry run.
    pub fn last_maintenance_run(&self) -> Result<Option<MaintenanceReport>, DbError> {
        let conn = self.lock_conn();
        let json: Option<String> = conn
            .query_row(
                "SELECT report_json FROM maintenance_runs WHERE dry_run = 0 ORDER BY id DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        Ok(json.and_then(|j| serde_json::from_str(&j).ok()))
    }

    /// When the latest scheduled (daily) run started.
    pub fn last_scheduled_maintenance_at(&self) -> Result<Option<DateTime<Utc>>, DbError> {
        let conn = self.lock_conn();
        let ts: Option<String> = conn
            .query_row(
                "SELECT started_at FROM maintenance_runs
                  WHERE dry_run = 0 AND trigger = 'scheduled' ORDER BY id DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        Ok(ts.map(|s| parse_rfc3339_or_now(&s)))
    }
}

/// Usage totals of one bot (see [`Store::usage_totals_by_bot`]).
#[derive(Debug, Clone, PartialEq)]
pub(super) struct UsageTotals {
    pub bot_id: String,
    pub bot_name: String,
    pub turns: u64,
    pub cost_usd: f64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_creation_tokens: u64,
}

fn trigger_str(trigger: MaintenanceTrigger) -> &'static str {
    match trigger {
        MaintenanceTrigger::Scheduled => "scheduled",
        MaintenanceTrigger::Manual => "manual",
    }
}

fn to_u64(n: i64) -> u64 {
    u64::try_from(n).unwrap_or(0)
}

/// Clamps a `u64` counter into SQLite's signed integer range.
pub(super) fn to_i64(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// Path segment of the channel media directory inside the data directory.
const MEDIA_MARKER: &str = "/media/";

/// Collects the part after the last `/media/` of every string in `value`.
fn collect_media_paths(value: &serde_json::Value, out: &mut HashSet<String>) {
    match value {
        serde_json::Value::String(s) => {
            if let Some(idx) = s.rfind(MEDIA_MARKER) {
                out.insert(s[idx + MEDIA_MARKER.len()..].to_owned());
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                collect_media_paths(item, out);
            }
        }
        serde_json::Value::Object(map) => {
            for item in map.values() {
                collect_media_paths(item, out);
            }
        }
        _ => {}
    }
}
