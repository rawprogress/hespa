use super::*;

use hespa_proto::{MaintenanceReport, MaintenanceStatus, format_bytes};

/// `hespa maintenance [status]` / `hespa maintenance run [--dry-run] [--vacuum]`.
pub async fn run_maintenance_command(
    url: &str,
    run: bool,
    dry_run: bool,
    vacuum: bool,
    json_output: bool,
) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    let request = if run {
        ClientFrame::RunMaintenance { dry_run, vacuum }
    } else {
        ClientFrame::GetMaintenanceStatus
    };
    send_frame(&mut ws, &request).await?;
    if run && !json_output {
        eprintln!(
            "{}",
            if dry_run {
                "Counting what maintenance would delete…"
            } else {
                "Running maintenance…"
            }
        );
    }
    // A run replies once it finished; skip unrelated broadcasts meanwhile.
    let status = loop {
        match recv_frame(&mut ws).await? {
            ServerFrame::MaintenanceStatus { status } if !run || status.report.is_some() => {
                break status;
            }
            ServerFrame::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
    };
    if json_output {
        println!("{}", serde_json::to_string_pretty(&status)?);
    } else {
        print!("{}", render_maintenance_text(&status));
    }
    if let Some(report) = &status.report
        && !report.errors.is_empty()
    {
        bail!("{} maintenance step(s) failed", report.errors.len());
    }
    Ok(())
}

/// Plain-text maintenance status (and the report of a run just finished).
pub(crate) fn render_maintenance_text(status: &MaintenanceStatus) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    if let Some(report) = &status.report {
        let title = if report.dry_run { "Dry run" } else { "Run" };
        let _ = writeln!(out, "{title:<18}: {}", report.summary());
        write_report_details(&mut out, report);
        let _ = writeln!(out);
    }
    let mut db = format!("hespa.db {}", format_bytes(status.db_size_bytes));
    if status.db_free_bytes > 0 {
        let _ = write!(db, ", {} free", format_bytes(status.db_free_bytes));
    }
    db.push_str(if status.incremental_vacuum {
        " (incremental vacuum)"
    } else {
        " (freed pages are reused; `hespa maintenance run --vacuum` compacts the file once)"
    });
    let _ = writeln!(out, "{:<18}: {db}", "Database");
    let schedule = match (status.config.enabled, status.next_run_at) {
        (false, _) => "off ([retention] enabled = false)".to_owned(),
        (true, Some(next)) => format!("daily, next {}", next.format("%Y-%m-%d %H:%M UTC")),
        (true, None) => "daily".to_owned(),
    };
    let _ = writeln!(out, "{:<18}: {schedule}", "Schedule");
    match &status.last_run {
        Some(last) => {
            let _ = writeln!(
                out,
                "{:<18}: {} ({}) — {}",
                "Last run",
                last.finished_at.format("%Y-%m-%d %H:%M UTC"),
                match last.trigger {
                    hespa_proto::MaintenanceTrigger::Scheduled => "scheduled",
                    hespa_proto::MaintenanceTrigger::Manual => "manual",
                },
                last.summary()
            );
        }
        None => {
            let _ = writeln!(out, "{:<18}: none yet", "Last run");
        }
    }
    let cfg = &status.config;
    let days = |d: u32| {
        if d == 0 {
            "kept".to_owned()
        } else {
            format!("{d} days")
        }
    };
    let _ = writeln!(out, "Retention ([retention], 0 = keep):");
    for (label, value) in [
        (
            "archived threads",
            if cfg.archived_history_days == 0 {
                "history kept (opt-in: archived_history_days)".to_owned()
            } else {
                format!("history after {} days idle", cfg.archived_history_days)
            },
        ),
        ("read Inbox items", days(cfg.read_inbox_days)),
        ("dispatch queue", days(cfg.finished_queue_days)),
        ("audit trail", days(cfg.audit_days)),
        ("channel media", days(cfg.media_days)),
    ] {
        let _ = writeln!(out, "  {label:<16}: {value}");
    }
    out
}

fn write_report_details(out: &mut String, report: &MaintenanceReport) {
    use std::fmt::Write as _;
    if report.sessions_pruned > 0 {
        let _ = writeln!(
            out,
            "  {:<16}: {}",
            "archived threads", report.sessions_pruned
        );
    }
    for err in &report.errors {
        let _ = writeln!(out, "  failed: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_status_and_dry_run() {
        let status = MaintenanceStatus {
            db_size_bytes: 3 * 1024 * 1024,
            report: Some(MaintenanceReport {
                dry_run: true,
                sessions_pruned: 2,
                events_deleted: 10,
                ..MaintenanceReport::default()
            }),
            ..MaintenanceStatus::default()
        };
        let text = render_maintenance_text(&status);
        assert!(
            text.contains("Dry run           : would delete 10 events"),
            "{text}"
        );
        assert!(text.contains("archived threads: 2"), "{text}");
        assert!(text.contains("hespa.db 3.0 MiB"), "{text}");
        assert!(text.contains("Last run          : none yet"), "{text}");
        assert!(
            text.contains("archived threads: history kept (opt-in"),
            "{text}"
        );
    }
}
