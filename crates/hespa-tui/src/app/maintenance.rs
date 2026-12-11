//! Data retention and database maintenance (`/maintenance`): labels and demo data.

use chrono::{DateTime, Duration, Utc};
use hespa_proto::{MaintenanceReport, MaintenanceStatus, MaintenanceTrigger, RetentionConfig};

/// `90 d` or `kept` for a retention age of `0`.
pub fn days_label(days: u32) -> String {
    if days == 0 {
        "kept".to_owned()
    } else {
        format!("{days} d")
    }
}

/// `2026-12-11 03:12 UTC (scheduled)`.
pub fn run_label(report: &MaintenanceReport) -> String {
    let trigger = match report.trigger {
        MaintenanceTrigger::Scheduled => "scheduled",
        MaintenanceTrigger::Manual => "manual",
    };
    format!("{} ({trigger})", stamp(report.finished_at))
}

pub fn stamp(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M UTC").to_string()
}

/// What a dry run of the demo data finds.
pub fn demo_dry_run(now: DateTime<Utc>) -> MaintenanceReport {
    MaintenanceReport {
        started_at: now,
        finished_at: now,
        trigger: MaintenanceTrigger::Manual,
        dry_run: true,
        search_rows_deleted: 611,
        inbox_items_deleted: 14,
        audit_rows_deleted: 230,
        db_bytes_freed: 3_400_000,
        db_size_bytes: 48 * 1024 * 1024,
        ..MaintenanceReport::default()
    }
}

/// Demo mode: last night's run with the default settings (history pruning off).
pub fn demo_maintenance_status(now: DateTime<Utc>) -> MaintenanceStatus {
    let finished = now - Duration::hours(7);
    MaintenanceStatus {
        config: RetentionConfig::default(),
        running: false,
        last_run: Some(MaintenanceReport {
            started_at: finished - Duration::seconds(2),
            finished_at: finished,
            trigger: MaintenanceTrigger::Scheduled,
            dry_run: false,
            sessions_pruned: 0,
            events_deleted: 0,
            search_rows_deleted: 940,
            checkpoints_deleted: 0,
            deliverables_deleted: 0,
            inbox_items_deleted: 21,
            queue_rows_deleted: 160,
            audit_rows_deleted: 412,
            media_files_deleted: 4,
            media_bytes_deleted: 1_800_000,
            db_bytes_freed: 5_200_000,
            db_size_bytes: 48 * 1024 * 1024,
            vacuumed: true,
            errors: Vec::new(),
        }),
        report: None,
        next_run_at: Some(finished + Duration::hours(24)),
        db_size_bytes: 48 * 1024 * 1024,
        db_free_bytes: 0,
        incremental_vacuum: true,
    }
}
