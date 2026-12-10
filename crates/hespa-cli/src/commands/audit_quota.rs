use super::*;

pub async fn run_audit_command(
    url: &str,
    kind: Option<String>,
    limit: u32,
    json_output: bool,
) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    send_frame(
        &mut ws,
        &ClientFrame::ListAudit {
            bot_id: None,
            kind,
            limit,
        },
    )
    .await?;
    match recv_frame(&mut ws).await? {
        ServerFrame::AuditLog { entries } => {
            if json_output {
                println!("{}", serde_json::to_string_pretty(&entries)?);
            } else if entries.is_empty() {
                println!("Audit log is empty.");
            } else {
                for e in entries {
                    println!(
                        "[{}] {:<18} {}",
                        e.ts.format("%Y-%m-%d %H:%M:%S"),
                        e.kind,
                        e.summary
                    );
                }
            }
        }
        ServerFrame::Error { message, .. } => bail!("{message}"),
        other => bail!("unexpected reply: {other:?}"),
    }
    Ok(())
}

pub async fn run_quota_command(url: &str, refresh: bool, json_output: bool) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    let request = if refresh {
        ClientFrame::RefreshEngineQuotas
    } else {
        ClientFrame::GetQuotaStats
    };
    send_frame(&mut ws, &request).await?;
    match recv_frame(&mut ws).await? {
        ServerFrame::QuotaStats { stats } => {
            if json_output {
                println!("{}", serde_json::to_string_pretty(&stats)?);
                return Ok(());
            }
            print!(
                "{}",
                render_quota_text(&stats, chrono::Utc::now().timestamp())
            );
        }
        ServerFrame::Error { message, .. } => bail!("{message}"),
        other => bail!("unexpected reply: {other:?}"),
    }
    Ok(())
}

/// Plain-text quota report: one block per engine, then cost and cache stats.
pub(crate) fn render_quota_text(stats: &hespa_proto::QuotaStats, now: i64) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    if stats.engines.is_empty() {
        let _ = writeln!(
            out,
            "Engine limits     : {}",
            stats.utilization_pct.map_or_else(
                || "unknown".to_owned(),
                |u| format!("{u:.1}% (last report)")
            )
        );
    }
    for engine in &stats.engines {
        let mut title = engine.engine.display_name().to_owned();
        if let Some(account) = &engine.account {
            let _ = write!(title, " ({account})");
        }
        let status = if engine.reported {
            engine.status.as_str()
        } else {
            "not reported by this engine"
        };
        let mut meta = Vec::new();
        if let Some(t) = engine.observed_at {
            meta.push(format!("observed {}", quota_age(now.saturating_sub(t))));
        }
        if engine.stale {
            meta.push("stale".to_owned());
        }
        let _ = writeln!(
            out,
            "{title:<28} {status}{}",
            if meta.is_empty() {
                String::new()
            } else {
                format!("  ({})", meta.join(", "))
            }
        );
        if let Some(err) = &engine.error {
            let _ = writeln!(out, "  refresh failed: {err}");
        }
        if engine.reported && engine.windows.is_empty() && engine.error.is_none() {
            let _ = writeln!(
                out,
                "  {}",
                if engine.can_refresh {
                    "nothing observed yet; run `hespa quota --refresh`"
                } else {
                    "nothing observed yet; reported during turns"
                }
            );
        }
        for w in &engine.windows {
            let used = w
                .used_pct
                .map_or_else(|| "  n/a".to_owned(), |u| format!("{u:>4.0}%"));
            let bar = w.used_pct.map_or_else(String::new, |u| quota_bar(u, 20));
            let mut tail = Vec::new();
            if w.limited {
                tail.push("limit reached".to_owned());
            }
            if w.stale {
                tail.push("reset since observed".to_owned());
            } else if let Some(reset) = w.resets_at {
                tail.push(format!("resets {}", local_reset_time(reset, now)));
            }
            let _ = writeln!(
                out,
                "  {:<26} {bar} {used}  {}",
                truncate_label(&w.label, 26),
                tail.join(", ")
            );
        }
    }
    let _ = writeln!(out, "Throttle threshold: {:.0}%", stats.throttle_pct);
    let _ = writeln!(out, "Total tracked cost: ${:.4}", stats.total_cost_usd);
    let _ = writeln!(
        out,
        "Cache hit ratio   : {:.1}%",
        stats.cache_hit_ratio * 100.0
    );
    for b in &stats.bot_costs {
        let _ = writeln!(
            out,
            "  {:<16} {:>4} turns  ${:.4}  ({} cached / {} in / {} out)",
            b.bot_name, b.turns, b.cost_usd, b.cache_read_tokens, b.input_tokens, b.output_tokens
        );
    }
    out
}

fn truncate_label(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_owned()
    } else {
        let mut t: String = s.chars().take(max.saturating_sub(1)).collect();
        t.push('…');
        t
    }
}

fn quota_bar(pct: f64, width: usize) -> String {
    let filled = ((pct.clamp(0.0, 100.0) / 100.0) * width as f64).round() as usize;
    format!(
        "[{}{}]",
        "#".repeat(filled),
        "-".repeat(width - filled.min(width))
    )
}

/// `3m ago`, `2h ago`, `4d ago`.
pub(crate) fn quota_age(secs: i64) -> String {
    match secs.max(0) {
        s if s < 60 => "just now".to_owned(),
        s if s < 3_600 => format!("{}m ago", s / 60),
        s if s < 86_400 => format!("{}h ago", s / 3_600),
        s => format!("{}d ago", s / 86_400),
    }
}

/// Reset time in local time, with the date when it is not today.
fn local_reset_time(unix: i64, now: i64) -> String {
    use chrono::{Local, TimeZone};
    let Some(at) = Local.timestamp_opt(unix, 0).single() else {
        return "unknown".to_owned();
    };
    let today = Local
        .timestamp_opt(now, 0)
        .single()
        .is_some_and(|n| n.date_naive() == at.date_naive());
    if today {
        at.format("%H:%M").to_string()
    } else {
        at.format("%a %d %b %H:%M").to_string()
    }
}
