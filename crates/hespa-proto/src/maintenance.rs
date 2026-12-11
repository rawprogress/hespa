//! Data retention and database maintenance (`[retention]`, `hespa maintenance`) and the
//! daemon log settings (`[log]`).
//!
//! The daemon runs maintenance once a day (and on demand from the CLI, TUI and Web PWA):
//! it prunes what [`RetentionConfig`] allows and runs `PRAGMA optimize` / incremental
//! vacuum. Pinned sessions, sessions that are not archived, and anything still in use (a
//! running turn, an active goal or loop, an open Kanban task, a queued message) are never
//! touched.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// `[retention]` section of `config.toml`. Every age is in days; `0` keeps that kind of
/// data forever.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct RetentionConfig {
    /// Run maintenance automatically once a day. `hespa maintenance run` works either way.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Opt-in: archived, unpinned threads idle for this many days lose their chat history
    /// (events, search index, checkpoints, deliverable links); the thread itself stays with
    /// a note. `0` (the default) never deletes conversation history.
    #[serde(default = "default_archived_history_days")]
    pub archived_history_days: u32,
    /// Read Inbox items older than this are deleted (unread items are kept).
    #[serde(default = "default_read_inbox_days")]
    pub read_inbox_days: u32,
    /// Delivered or failed entries of the message dispatch queue older than this.
    #[serde(default = "default_finished_queue_days")]
    pub finished_queue_days: u32,
    /// Audit trail entries older than this.
    #[serde(default = "default_audit_days")]
    pub audit_days: u32,
    /// Files received from channel bridges (`<data_dir>/media`) older than this that no
    /// remaining thread history shows (their thread was deleted or its history pruned).
    #[serde(default = "default_media_days")]
    pub media_days: u32,
    /// `PRAGMA optimize` and, on databases in incremental auto-vacuum mode, returning freed
    /// pages to the file system after each run.
    #[serde(default = "default_true")]
    pub vacuum: bool,
}

impl Default for RetentionConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            archived_history_days: default_archived_history_days(),
            read_inbox_days: default_read_inbox_days(),
            finished_queue_days: default_finished_queue_days(),
            audit_days: default_audit_days(),
            media_days: default_media_days(),
            vacuum: true,
        }
    }
}

impl RetentionConfig {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

const fn default_true() -> bool {
    true
}
/// Conversation history is never deleted unless the user opts in.
const fn default_archived_history_days() -> u32 {
    0
}
const fn default_read_inbox_days() -> u32 {
    30
}
const fn default_finished_queue_days() -> u32 {
    14
}
const fn default_audit_days() -> u32 {
    180
}
const fn default_media_days() -> u32 {
    90
}

/// Format of the daemon log.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum LogFormat {
    /// Human-readable lines.
    #[default]
    Text,
    /// One JSON object per line (for log shippers).
    Json,
}

impl LogFormat {
    /// Parses `text` / `json` (case-insensitive), e.g. from `HESPA_LOG_FORMAT`.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "text" | "plain" => Some(Self::Text),
            "json" => Some(Self::Json),
            _ => None,
        }
    }
}

/// `[log]` section of `config.toml`: daemon log format and size-based rotation of
/// `<data_dir>/daemon.log`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct LogConfig {
    /// `text` (default) or `json`. `HESPA_LOG_FORMAT` overrides it.
    #[serde(default)]
    pub format: LogFormat,
    /// Rotate `daemon.log` once it is larger than this many MiB (`0` = never rotate).
    #[serde(default = "default_log_max_size_mb")]
    pub max_size_mb: u32,
    /// Rotated files kept (`daemon.log.1` … `daemon.log.<keep>`).
    #[serde(default = "default_log_keep")]
    pub keep: u32,
}

impl Default for LogConfig {
    fn default() -> Self {
        Self {
            format: LogFormat::Text,
            max_size_mb: default_log_max_size_mb(),
            keep: default_log_keep(),
        }
    }
}

impl LogConfig {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

const fn default_log_max_size_mb() -> u32 {
    10
}
const fn default_log_keep() -> u32 {
    5
}

/// What started a maintenance run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum MaintenanceTrigger {
    /// The daemon's daily schedule.
    #[default]
    Scheduled,
    /// `hespa maintenance run`, the TUI or the Web PWA.
    Manual,
}

/// Outcome of one maintenance run. In a dry run the counts are what a real run would
/// delete and `db_bytes_freed` is an estimate.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct MaintenanceReport {
    pub started_at: DateTime<Utc>,
    pub finished_at: DateTime<Utc>,
    #[serde(default)]
    pub trigger: MaintenanceTrigger,
    #[serde(default)]
    pub dry_run: bool,
    /// Archived threads whose history was pruned.
    #[serde(default)]
    pub sessions_pruned: u64,
    #[serde(default)]
    pub events_deleted: u64,
    /// Search index rows (of pruned threads and of threads or bots deleted earlier).
    #[serde(default)]
    pub search_rows_deleted: u64,
    #[serde(default)]
    pub checkpoints_deleted: u64,
    /// Deliverable links of pruned threads (the files themselves are never deleted).
    #[serde(default)]
    pub deliverables_deleted: u64,
    #[serde(default)]
    pub inbox_items_deleted: u64,
    #[serde(default)]
    pub queue_rows_deleted: u64,
    #[serde(default)]
    pub audit_rows_deleted: u64,
    #[serde(default)]
    pub media_files_deleted: u64,
    #[serde(default)]
    pub media_bytes_deleted: u64,
    /// Bytes of `hespa.db` pages freed by this run (reused by SQLite or returned to the
    /// file system by vacuum).
    #[serde(default)]
    pub db_bytes_freed: u64,
    /// Size of `hespa.db` after the run.
    #[serde(default)]
    pub db_size_bytes: u64,
    /// The file was compacted (incremental or full vacuum).
    #[serde(default)]
    pub vacuumed: bool,
    /// Steps that failed; the rest of the run still completed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<String>,
}

impl MaintenanceReport {
    /// Rows and files deleted (or, in a dry run, that would be deleted).
    pub fn total_deleted(&self) -> u64 {
        self.events_deleted
            + self.search_rows_deleted
            + self.checkpoints_deleted
            + self.deliverables_deleted
            + self.inbox_items_deleted
            + self.queue_rows_deleted
            + self.audit_rows_deleted
            + self.media_files_deleted
    }

    /// Bytes reclaimed: freed database pages plus deleted media files.
    pub fn reclaimed_bytes(&self) -> u64 {
        self.db_bytes_freed.saturating_add(self.media_bytes_deleted)
    }

    /// One line for logs, the CLI and status bars.
    pub fn summary(&self) -> String {
        let verb = if self.dry_run {
            "would delete"
        } else {
            "deleted"
        };
        let mut parts = Vec::new();
        for (n, what) in [
            (self.events_deleted, "events"),
            (self.search_rows_deleted, "search rows"),
            (self.checkpoints_deleted, "checkpoints"),
            (self.deliverables_deleted, "deliverable links"),
            (self.inbox_items_deleted, "Inbox items"),
            (self.queue_rows_deleted, "queue rows"),
            (self.audit_rows_deleted, "audit entries"),
            (self.media_files_deleted, "media files"),
        ] {
            if n > 0 {
                parts.push(format!("{n} {what}"));
            }
        }
        let body = if parts.is_empty() {
            "nothing to prune".to_owned()
        } else {
            format!("{verb} {}", parts.join(", "))
        };
        let reclaimed = self.reclaimed_bytes();
        if reclaimed > 0 {
            let prefix = if self.dry_run { "~" } else { "" };
            format!("{body}; {prefix}{} reclaimed", format_bytes(reclaimed))
        } else {
            body
        }
    }
}

/// Maintenance state shown by `hespa maintenance status`, the TUI and the Web PWA.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct MaintenanceStatus {
    /// Effective `[retention]` settings.
    pub config: RetentionConfig,
    /// A run is in progress.
    #[serde(default)]
    pub running: bool,
    /// The latest run that changed something (not a dry run).
    #[serde(default)]
    pub last_run: Option<MaintenanceReport>,
    /// The report of the request that produced this snapshot (a dry run included).
    #[serde(default)]
    pub report: Option<MaintenanceReport>,
    /// When the daily run is due next (`None` while `enabled = false`).
    #[serde(default)]
    pub next_run_at: Option<DateTime<Utc>>,
    /// Current size of `hespa.db` (without the WAL file).
    #[serde(default)]
    pub db_size_bytes: u64,
    /// Free pages inside `hespa.db` that a vacuum could return to the file system.
    #[serde(default)]
    pub db_free_bytes: u64,
    /// `hespa.db` uses incremental auto-vacuum (otherwise freed pages are only reused;
    /// `hespa maintenance run --vacuum` converts it once).
    #[serde(default)]
    pub incremental_vacuum: bool,
}

/// `1.2 MiB`, `340 KiB`, `12 B`.
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = UNITS[0];
    for next in &UNITS[1..] {
        if value < 1024.0 {
            break;
        }
        value /= 1024.0;
        unit = next;
    }
    if value >= 100.0 {
        format!("{value:.0} {unit}")
    } else {
        format!("{value:.1} {unit}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retention_defaults_round_trip_through_toml_defaults() {
        let parsed: RetentionConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(parsed, RetentionConfig::default());
        assert!(parsed.enabled && parsed.vacuum);
        assert_eq!(parsed.archived_history_days, 0, "history pruning is opt-in");
    }

    #[test]
    fn log_format_parses_env_values() {
        assert_eq!(LogFormat::parse("JSON"), Some(LogFormat::Json));
        assert_eq!(LogFormat::parse(" text "), Some(LogFormat::Text));
        assert_eq!(LogFormat::parse("yaml"), None);
    }

    #[test]
    fn report_summary_and_bytes() {
        let mut report = MaintenanceReport::default();
        assert_eq!(report.summary(), "nothing to prune");
        report.events_deleted = 12;
        report.audit_rows_deleted = 3;
        report.db_bytes_freed = 2 * 1024 * 1024;
        assert_eq!(
            report.summary(),
            "deleted 12 events, 3 audit entries; 2.0 MiB reclaimed"
        );
        report.dry_run = true;
        assert!(report.summary().starts_with("would delete"));
        assert!(report.summary().ends_with("~2.0 MiB reclaimed"));
        assert_eq!(report.total_deleted(), 15);
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KiB");
        assert_eq!(format_bytes(300 * 1024 * 1024), "300 MiB");
    }
}
