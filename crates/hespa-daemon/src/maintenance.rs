//! Daily database maintenance and data retention (`[retention]`) plus size-based rotation
//! of `<data_dir>/daemon.log` (`[log]`).
//!
//! A run prunes, in small batches that never hold the SQLite connection for long:
//! search-index rows of deleted threads and bots; read Inbox items; finished
//! dispatch-queue rows; old audit entries; channel media files no remaining thread history
//! refers to; and, only when the user opts in with `archived_history_days`, the history
//! (events, search index, checkpoints, deliverable links) of archived, unpinned, idle
//! threads. Then `PRAGMA optimize`, a WAL checkpoint and,
//! on incremental auto-vacuum databases, returning freed pages to the file system.
//! Nothing pinned, nothing in an open (not archived) thread and nothing still in use is
//! touched; files in bot workspaces (deliverables) are never deleted.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Utc};
use hespa_proto::{
    LogConfig, MaintenanceReport, MaintenanceStatus, MaintenanceTrigger, RetentionConfig,
};
use tokio::sync::Notify;
use tracing::{info, warn};
use uuid::Uuid;

use crate::db::Store;
use crate::manager::{ManagerError, SessionManager};

/// Interval between scheduled runs.
pub const RUN_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
/// Delay before the first scheduled run after startup.
const STARTUP_DELAY: Duration = Duration::from_secs(10 * 60);
/// Worker tick (log rotation check, schedule check).
const WORKER_TICK: Duration = Duration::from_secs(60);
/// Note left in a thread whose history was pruned.
pub const PRUNED_NOTE: &str = "Older history of this archived thread was removed by data retention ([retention] archived_history_days).";

/// Options of one maintenance run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RunOptions {
    pub trigger: MaintenanceTrigger,
    /// Count what would be deleted without deleting anything.
    pub dry_run: bool,
    /// Rewrite the whole database file (`VACUUM`) and switch it to incremental
    /// auto-vacuum. Holds the database for the duration.
    pub full_vacuum: bool,
}

/// Runtime state: effective settings, the single-run guard and the worker wake-up.
#[derive(Debug)]
pub struct MaintenanceRuntime {
    retention: std::sync::RwLock<RetentionConfig>,
    log: std::sync::RwLock<LogConfig>,
    running: AtomicBool,
    run_lock: tokio::sync::Mutex<()>,
    started_at: DateTime<Utc>,
    wake: Notify,
}

impl Default for MaintenanceRuntime {
    fn default() -> Self {
        Self {
            retention: std::sync::RwLock::new(RetentionConfig::default()),
            log: std::sync::RwLock::new(LogConfig::default()),
            running: AtomicBool::new(false),
            run_lock: tokio::sync::Mutex::new(()),
            started_at: Utc::now(),
            wake: Notify::new(),
        }
    }
}

impl MaintenanceRuntime {
    pub fn retention(&self) -> RetentionConfig {
        self.retention
            .read()
            .map(|c| c.clone())
            .unwrap_or_else(|p| p.into_inner().clone())
    }

    pub fn log(&self) -> LogConfig {
        self.log
            .read()
            .map(|c| c.clone())
            .unwrap_or_else(|p| p.into_inner().clone())
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }
}

impl SessionManager {
    /// Applies `[retention]` (and wakes the worker so `enabled` takes effect).
    pub fn set_retention_config(&self, config: RetentionConfig) {
        match self.maintenance.retention.write() {
            Ok(mut guard) => *guard = config,
            Err(poisoned) => *poisoned.into_inner() = config,
        }
        self.maintenance.wake.notify_one();
    }

    /// Seconds since this daemon's session manager started.
    pub fn uptime_secs(&self) -> u64 {
        u64::try_from((Utc::now() - self.maintenance.started_at).num_seconds()).unwrap_or(0)
    }

    /// Applies `[log]` (rotation size and count).
    pub fn set_log_config(&self, config: LogConfig) {
        match self.maintenance.log.write() {
            Ok(mut guard) => *guard = config,
            Err(poisoned) => *poisoned.into_inner() = config,
        }
    }

    /// Current maintenance state; `report` is the result of the request being answered.
    pub async fn maintenance_status(
        &self,
        report: Option<MaintenanceReport>,
    ) -> Result<MaintenanceStatus, ManagerError> {
        let store = Arc::clone(&self.store);
        let (last_run, last_scheduled, stats) = tokio::task::spawn_blocking(move || {
            Ok::<_, crate::db::DbError>((
                store.last_maintenance_run()?,
                store.last_scheduled_maintenance_at()?,
                store.db_page_stats()?,
            ))
        })
        .await
        .map_err(|err| ManagerError::Io(io::Error::other(err)))??;
        let config = self.maintenance.retention();
        let next_run_at = config.enabled.then(|| {
            next_run_at(
                last_scheduled,
                self.maintenance.started_at,
                chrono::Duration::from_std(STARTUP_DELAY).unwrap_or_default(),
            )
        });
        Ok(MaintenanceStatus {
            config,
            running: self.maintenance.is_running(),
            last_run,
            report,
            next_run_at,
            db_size_bytes: stats.file_bytes(),
            db_free_bytes: stats.free_bytes(),
            incremental_vacuum: stats.incremental,
        })
    }

    /// Runs maintenance now. Concurrent requests wait for the running pass and then run
    /// their own. Dry runs are not recorded.
    pub async fn run_maintenance(
        &self,
        opts: RunOptions,
    ) -> Result<MaintenanceReport, ManagerError> {
        let _guard = self.maintenance.run_lock.lock().await;
        self.maintenance.running.store(true, Ordering::SeqCst);
        let config = self.maintenance.retention();
        let store = Arc::clone(&self.store);
        let result = tokio::task::spawn_blocking(move || run_blocking(&store, &config, opts)).await;
        self.maintenance.running.store(false, Ordering::SeqCst);
        let (mut report, released) =
            result.map_err(|err| ManagerError::Io(io::Error::other(err)))?;

        if !opts.dry_run {
            for (workspace, ids) in released {
                crate::worktree::release_checkpoint_refs(&workspace, &ids).await;
            }
        }
        report.finished_at = Utc::now();

        if !opts.dry_run {
            let store = Arc::clone(&self.store);
            let to_record = report.clone();
            let recorded =
                tokio::task::spawn_blocking(move || store.record_maintenance_run(&to_record))
                    .await
                    .map_err(|err| ManagerError::Io(io::Error::other(err)))?;
            if let Err(err) = recorded {
                warn!(error = %err, "failed recording the maintenance run");
            }
        }
        if !opts.dry_run && report.total_deleted() > 0 {
            self.record_audit(None, None, "maintenance", &report.summary());
        }
        info!(
            trigger = ?opts.trigger,
            dry_run = opts.dry_run,
            summary = %report.summary(),
            errors = report.errors.len(),
            "database maintenance finished"
        );
        Ok(report)
    }
}

/// When the next scheduled run is due.
fn next_run_at(
    last_scheduled: Option<DateTime<Utc>>,
    started_at: DateTime<Utc>,
    startup_delay: chrono::Duration,
) -> DateTime<Utc> {
    let earliest = started_at + startup_delay;
    match last_scheduled {
        Some(last) => {
            (last + chrono::Duration::from_std(RUN_INTERVAL).unwrap_or_default()).max(earliest)
        }
        None => earliest,
    }
}

type Pruner = fn(&Store, DateTime<Utc>, bool) -> Result<u64, crate::db::DbError>;

fn cutoff(days: u32, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    (days > 0).then(|| now - chrono::Duration::days(i64::from(days)))
}

/// Checkpoint ids to release per workspace.
type ReleasedRefs = Vec<(PathBuf, Vec<Uuid>)>;

/// The synchronous part of a run (on a blocking thread). Every step is independent: a
/// failing step is recorded in `errors` and the run continues.
fn run_blocking(
    store: &Store,
    config: &RetentionConfig,
    opts: RunOptions,
) -> (MaintenanceReport, ReleasedRefs) {
    let now = Utc::now();
    let mut report = MaintenanceReport {
        started_at: now,
        finished_at: now,
        trigger: opts.trigger,
        dry_run: opts.dry_run,
        ..MaintenanceReport::default()
    };
    let mut released: ReleasedRefs = Vec::new();
    let before = store.db_page_stats().ok();
    let mut estimated_bytes = 0_u64;

    // 1. History of archived threads.
    let mut pruned_sessions: HashSet<String> = HashSet::new();
    if let Some(cut) = cutoff(config.archived_history_days, now) {
        match store.retention_sessions(cut) {
            Ok(ids) => {
                for id in ids {
                    match store.prune_session_history(id, cut, opts.dry_run, PRUNED_NOTE) {
                        Ok(Some(prune)) => {
                            report.sessions_pruned += 1;
                            report.events_deleted += prune.events;
                            report.checkpoints_deleted += prune.checkpoints.len() as u64;
                            report.deliverables_deleted += prune.deliverables;
                            estimated_bytes += prune.event_bytes;
                            pruned_sessions.insert(id.to_string());
                            if let Some(ws) = prune.workspace
                                && !prune.checkpoints.is_empty()
                            {
                                released.push((ws, prune.checkpoints));
                            }
                        }
                        Ok(None) => {}
                        Err(err) => report
                            .errors
                            .push(format!("pruning thread {id} failed: {err}")),
                    }
                }
            }
            Err(err) => report
                .errors
                .push(format!("listing archived threads failed: {err}")),
        }
    }

    // 2. Search index: pruned threads plus rows of deleted threads and bots.
    match store.prune_search_index(&pruned_sessions, opts.dry_run) {
        Ok(n) => report.search_rows_deleted = n,
        Err(err) => report
            .errors
            .push(format!("pruning the search index failed: {err}")),
    }

    // 3. Plain age-based tables.
    let mut age_step = |days: u32, what: &str, pruner: Pruner| -> u64 {
        let Some(cut) = cutoff(days, now) else {
            return 0;
        };
        pruner(store, cut, opts.dry_run).unwrap_or_else(|err| {
            report.errors.push(format!("pruning {what} failed: {err}"));
            0
        })
    };
    let inbox = age_step(
        config.read_inbox_days,
        "read Inbox items",
        Store::prune_read_inbox,
    );
    let queue = age_step(
        config.finished_queue_days,
        "the dispatch queue",
        Store::prune_finished_queue,
    );
    let audit = age_step(config.audit_days, "the audit trail", Store::prune_audit);
    report.inbox_items_deleted = inbox;
    report.queue_rows_deleted = queue;
    report.audit_rows_deleted = audit;
    // Rough size of a pruned small row, for the dry-run estimate.
    estimated_bytes += (report.search_rows_deleted
        + report.inbox_items_deleted
        + report.queue_rows_deleted
        + report.audit_rows_deleted)
        * 256;

    // 4. Channel media no remaining history refers to (deleted threads, pruned history).
    if let Some(cut) = cutoff(config.media_days, now) {
        let media_dir = store.data_dir().join("media");
        if media_dir.is_dir() {
            match store.media_paths_in_use() {
                Ok(in_use) => {
                    let (files, bytes) =
                        prune_media(&media_dir, cut.into(), &in_use, opts.dry_run, &mut report);
                    report.media_files_deleted = files;
                    report.media_bytes_deleted = bytes;
                }
                Err(err) => report
                    .errors
                    .push(format!("reading media references failed: {err}")),
            }
        }
    }

    // 5. Optimize and compact.
    if !opts.dry_run {
        if opts.full_vacuum {
            match store.full_vacuum() {
                Ok(()) => report.vacuumed = true,
                Err(err) => report.errors.push(format!("VACUUM failed: {err}")),
            }
        } else if config.vacuum {
            match store.incremental_vacuum() {
                Ok(pages) if pages > 0 => report.vacuumed = true,
                Ok(_) => {}
                Err(err) => report
                    .errors
                    .push(format!("incremental vacuum failed: {err}")),
            }
        }
        if (config.vacuum || opts.full_vacuum)
            && let Err(err) = store.optimize_and_checkpoint()
        {
            report.errors.push(format!("PRAGMA optimize failed: {err}"));
        }
    }

    let after = store.db_page_stats().ok();
    report.db_size_bytes = after.map(|s| s.file_bytes()).unwrap_or_default();
    report.db_bytes_freed = if opts.dry_run {
        estimated_bytes
    } else {
        match (before, after) {
            (Some(b), Some(a)) => b
                .used_bytes()
                .saturating_sub(a.used_bytes())
                .max(b.file_bytes().saturating_sub(a.file_bytes())),
            _ => 0,
        }
    };
    (report, released)
}

/// Deletes regular files under `dir` last modified before `cutoff` whose path relative to
/// `dir` is not in `in_use`, then removes directories left empty (never `dir` itself). Symlinks are
/// skipped. Returns `(files, bytes)` deleted (or found, in a dry run).
fn prune_media(
    dir: &Path,
    cutoff: SystemTime,
    in_use: &HashSet<String>,
    dry_run: bool,
    report: &mut MaintenanceReport,
) -> (u64, u64) {
    let mut files = 0_u64;
    let mut bytes = 0_u64;
    let mut stack = vec![dir.to_path_buf()];
    let mut dirs = Vec::new();
    while let Some(current) = stack.pop() {
        let entries = match fs::read_dir(&current) {
            Ok(entries) => entries,
            Err(err) => {
                report
                    .errors
                    .push(format!("reading {} failed: {err}", current.display()));
                continue;
            }
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.is_dir() {
                dirs.push(path.clone());
                stack.push(path);
                continue;
            }
            if !meta.is_file() {
                continue;
            }
            let old = meta.modified().is_ok_and(|m| m < cutoff);
            let shown = path
                .strip_prefix(dir)
                .is_ok_and(|rel| in_use.contains(rel.to_string_lossy().as_ref()));
            if !old || shown {
                continue;
            }
            if dry_run {
                files += 1;
                bytes += meta.len();
                continue;
            }
            match fs::remove_file(&path) {
                Ok(()) => {
                    files += 1;
                    bytes += meta.len();
                }
                Err(err) => report
                    .errors
                    .push(format!("deleting {} failed: {err}", path.display())),
            }
        }
    }
    if !dry_run {
        // Deepest first; `remove_dir` only succeeds on empty directories.
        dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
        for d in dirs {
            let _ = fs::remove_dir(&d);
        }
    }
    (files, bytes)
}

/// Rotates `path` once it is larger than `max_bytes`: `path.N-1` → `path.N`, …, the
/// current content → `path.1`, then truncates `path` in place (copy-truncate, so the
/// daemon's inherited stdout / stderr and the service manager's handle keep working).
/// Keeps `keep` rotated files and deletes older ones. Returns whether it rotated.
pub fn rotate_log_if_needed(path: &Path, max_bytes: u64, keep: u32) -> io::Result<bool> {
    if max_bytes == 0 {
        return Ok(false);
    }
    let len = match fs::metadata(path) {
        Ok(meta) if meta.is_file() => meta.len(),
        Ok(_) => return Ok(false),
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err),
    };
    if len <= max_bytes {
        return Ok(false);
    }
    let rotated = |n: u32| {
        let mut name = path.as_os_str().to_os_string();
        name.push(format!(".{n}"));
        PathBuf::from(name)
    };
    // Files beyond `keep` (e.g. after lowering it).
    let mut n = keep.saturating_add(1);
    while rotated(n).exists() {
        let _ = fs::remove_file(rotated(n));
        n = n.saturating_add(1);
    }
    if keep > 0 {
        for i in (1..keep).rev() {
            match fs::rename(rotated(i), rotated(i + 1)) {
                Ok(()) => {}
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => return Err(err),
            }
        }
        fs::copy(path, rotated(1))?;
    }
    fs::OpenOptions::new().write(true).open(path)?.set_len(0)?;
    Ok(true)
}

/// Background worker: rotates `daemon.log` and runs the daily maintenance.
pub fn spawn_maintenance_worker(manager: Weak<SessionManager>) {
    tokio::spawn(async move {
        loop {
            let Some(mgr) = manager.upgrade() else {
                break;
            };
            let log = mgr.maintenance.log();
            let log_path = mgr.store.data_dir().join("daemon.log");
            let max_bytes = u64::from(log.max_size_mb).saturating_mul(1024 * 1024);
            match tokio::task::spawn_blocking(move || {
                rotate_log_if_needed(&log_path, max_bytes, log.keep)
            })
            .await
            {
                Ok(Ok(true)) => info!("rotated daemon.log"),
                Ok(Ok(false)) => {}
                Ok(Err(err)) => warn!(error = %err, "daemon.log rotation failed"),
                Err(err) => warn!(error = %err, "daemon.log rotation task failed"),
            }

            if mgr.maintenance.retention().enabled
                && scheduled_run_due(&mgr).await
                && let Err(err) = mgr
                    .run_maintenance(RunOptions {
                        trigger: MaintenanceTrigger::Scheduled,
                        ..RunOptions::default()
                    })
                    .await
            {
                warn!(error = %err, "scheduled database maintenance failed");
            }

            let runtime = Arc::clone(&mgr.maintenance);
            drop(mgr);
            tokio::select! {
                () = runtime.wake.notified() => {}
                () = tokio::time::sleep(WORKER_TICK) => {}
            }
        }
    });
}

async fn scheduled_run_due(mgr: &SessionManager) -> bool {
    let store = Arc::clone(&mgr.store);
    let last = tokio::task::spawn_blocking(move || store.last_scheduled_maintenance_at())
        .await
        .ok()
        .and_then(Result::ok)
        .flatten();
    let due = next_run_at(
        last,
        mgr.maintenance.started_at,
        chrono::Duration::from_std(STARTUP_DELAY).unwrap_or_default(),
    );
    Utc::now() >= due
}

#[cfg(test)]
#[path = "maintenance_tests.rs"]
mod tests;
