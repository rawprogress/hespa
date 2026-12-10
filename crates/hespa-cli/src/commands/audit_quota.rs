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

pub async fn run_quota_command(url: &str, json_output: bool) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    send_frame(&mut ws, &ClientFrame::GetQuotaStats).await?;
    match recv_frame(&mut ws).await? {
        ServerFrame::QuotaStats { stats } => {
            if json_output {
                println!("{}", serde_json::to_string_pretty(&stats)?);
                return Ok(());
            }
            println!(
                "Quota utilization : {}",
                stats
                    .utilization_pct
                    .map_or_else(|| "unknown".to_owned(), |u| format!("{u:.1}%"))
            );
            println!("Throttle threshold: {:.0}%", stats.throttle_pct);
            println!("Total tracked cost: ${:.4}", stats.total_cost_usd);
            println!("Cache hit ratio   : {:.1}%", stats.cache_hit_ratio * 100.0);
            for b in stats.bot_costs {
                println!(
                    "  {:<16} {:>4} turns  ${:.4}  ({} cached / {} in / {} out)",
                    b.bot_name,
                    b.turns,
                    b.cost_usd,
                    b.cache_read_tokens,
                    b.input_tokens,
                    b.output_tokens
                );
            }
        }
        ServerFrame::Error { message, .. } => bail!("{message}"),
        other => bail!("unexpected reply: {other:?}"),
    }
    Ok(())
}
