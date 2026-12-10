//! Live Audit Trail (`/audit`) and Quota & Cost Analytics.

use std::collections::HashMap;

use chrono::Utc;
use hespa_proto::{AuditEntry, BotCostSummary, EventPayload, QuotaStats};
use rusqlite::params;
use uuid::Uuid;

use super::{DbError, Store, parse_rfc3339_or_now};

impl Store {
    // =========================================================================
    // Live Audit Trail (`/audit`)
    // =========================================================================

    pub fn record_audit(
        &self,
        bot_id: Option<Uuid>,
        session_id: Option<Uuid>,
        kind: &str,
        summary: &str,
    ) -> Result<AuditEntry, DbError> {
        let now = Utc::now();
        let kind_clean = kind.trim().to_owned();
        let summary_clean = summary.trim().to_owned();
        let conn = self.lock_conn();
        conn.execute(
            "INSERT INTO audit_log (ts, bot_id, session_id, kind, summary)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                now.to_rfc3339(),
                bot_id.map(|u| u.to_string()),
                session_id.map(|u| u.to_string()),
                kind_clean,
                summary_clean,
            ],
        )?;
        let id = conn.last_insert_rowid();
        Ok(AuditEntry {
            id,
            ts: now,
            bot_id,
            session_id,
            kind: kind_clean,
            summary: summary_clean,
        })
    }

    /// Replaces the summary of `kinds` audit rows that mention any of `needles` with
    /// `replacement` (used when a memory fact is permanently forgotten). Returns the
    /// number of redacted rows.
    pub fn redact_audit(
        &self,
        kinds: &[&str],
        needles: &[String],
        replacement: &str,
    ) -> Result<usize, DbError> {
        let conn = self.lock_conn();
        let tx = conn.unchecked_transaction()?;
        let mut redacted = 0;
        for kind in kinds {
            for needle in needles.iter().filter(|n| !n.trim().is_empty()) {
                redacted += tx.execute(
                    "UPDATE audit_log SET summary = ?1
                     WHERE kind = ?2 AND instr(summary, ?3) > 0",
                    params![replacement, kind, needle],
                )?;
            }
        }
        tx.commit()?;
        Ok(redacted)
    }

    pub fn list_audit(
        &self,
        bot_id: Option<Uuid>,
        kind: Option<&str>,
        limit: u32,
    ) -> Result<Vec<AuditEntry>, DbError> {
        let lim = i64::from(limit.clamp(1, 500));
        let kind_filter = kind.map(str::trim).filter(|s| !s.is_empty());
        let conn = self.lock_conn();
        let mut entries = Vec::new();

        match (bot_id, kind_filter) {
            (Some(bid), Some(k)) => {
                let mut stmt = conn.prepare(
                    "SELECT id, ts, bot_id, session_id, kind, summary
                     FROM audit_log
                     WHERE bot_id = ?1 AND kind = ?2
                     ORDER BY ts DESC, id DESC
                     LIMIT ?3",
                )?;
                let rows = stmt.query_map(params![bid.to_string(), k, lim], row_to_audit_entry)?;
                for row in rows {
                    entries.push(row?);
                }
            }
            (Some(bid), None) => {
                let mut stmt = conn.prepare(
                    "SELECT id, ts, bot_id, session_id, kind, summary
                     FROM audit_log
                     WHERE bot_id = ?1
                     ORDER BY ts DESC, id DESC
                     LIMIT ?2",
                )?;
                let rows = stmt.query_map(params![bid.to_string(), lim], row_to_audit_entry)?;
                for row in rows {
                    entries.push(row?);
                }
            }
            (None, Some(k)) => {
                let mut stmt = conn.prepare(
                    "SELECT id, ts, bot_id, session_id, kind, summary
                     FROM audit_log
                     WHERE kind = ?1
                     ORDER BY ts DESC, id DESC
                     LIMIT ?2",
                )?;
                let rows = stmt.query_map(params![k, lim], row_to_audit_entry)?;
                for row in rows {
                    entries.push(row?);
                }
            }
            (None, None) => {
                let mut stmt = conn.prepare(
                    "SELECT id, ts, bot_id, session_id, kind, summary
                     FROM audit_log
                     ORDER BY ts DESC, id DESC
                     LIMIT ?1",
                )?;
                let rows = stmt.query_map(params![lim], row_to_audit_entry)?;
                for row in rows {
                    entries.push(row?);
                }
            }
        }
        Ok(entries)
    }

    // =========================================================================
    // Quota & Cost Analytics
    // =========================================================================

    /// Aggregates persisted `TurnComplete` usage across all bots to compute
    /// total cost, prompt-cache hit ratio, and per-bot cost breakdown.
    pub fn compute_quota_stats(
        &self,
        throttle_pct: f64,
        last_utilization: Option<f64>,
    ) -> Result<QuotaStats, DbError> {
        let conn = self.lock_conn();

        let mut bot_names: HashMap<Uuid, String> = HashMap::new();
        {
            let mut stmt = conn.prepare("SELECT id, name FROM bots")?;
            let rows = stmt.query_map([], |row| {
                let id_str: String = row.get(0)?;
                let name: String = row.get(1)?;
                Ok((id_str, name))
            })?;
            for row in rows {
                let (id_str, name) = row?;
                if let Ok(id) = Uuid::parse_str(&id_str) {
                    bot_names.insert(id, name);
                }
            }
        }

        let mut per_bot: HashMap<Uuid, BotCostSummary> = HashMap::new();
        let mut total_cost_usd = 0.0_f64;
        let mut total_cache_read = 0_u64;
        let mut total_input_denom = 0_u64;

        {
            let mut stmt = conn.prepare(
                "SELECT s.bot_id, e.payload_json
                 FROM events e
                 INNER JOIN sessions s ON s.id = e.session_id
                 WHERE e.event_kind = 'turn_complete'",
            )?;
            let rows = stmt.query_map([], |row| {
                let bot_id_str: String = row.get(0)?;
                let payload_json: String = row.get(1)?;
                Ok((bot_id_str, payload_json))
            })?;

            for row in rows {
                let (bot_id_str, payload_json) = row?;
                let Ok(bot_id) = Uuid::parse_str(&bot_id_str) else {
                    continue;
                };
                let Ok(EventPayload::TurnComplete { usage, .. }) =
                    serde_json::from_str::<EventPayload>(&payload_json)
                else {
                    continue;
                };

                total_cost_usd += usage.cost_usd;
                total_cache_read = total_cache_read.saturating_add(usage.cache_read_tokens);
                total_input_denom = total_input_denom
                    .saturating_add(usage.input_tokens)
                    .saturating_add(usage.cache_read_tokens)
                    .saturating_add(usage.cache_creation_tokens);

                let entry = per_bot.entry(bot_id).or_insert_with(|| BotCostSummary {
                    bot_id,
                    bot_name: bot_names
                        .get(&bot_id)
                        .cloned()
                        .unwrap_or_else(|| bot_id.to_string()),
                    turns: 0,
                    cost_usd: 0.0,
                    input_tokens: 0,
                    output_tokens: 0,
                    cache_read_tokens: 0,
                });
                entry.turns = entry.turns.saturating_add(1);
                entry.cost_usd += usage.cost_usd;
                entry.input_tokens = entry.input_tokens.saturating_add(usage.input_tokens);
                entry.output_tokens = entry.output_tokens.saturating_add(usage.output_tokens);
                entry.cache_read_tokens = entry
                    .cache_read_tokens
                    .saturating_add(usage.cache_read_tokens);
            }
        }

        let cache_hit_ratio = if total_input_denom > 0 {
            (total_cache_read as f64) / (total_input_denom as f64)
        } else {
            0.0
        };

        let mut bot_costs: Vec<BotCostSummary> = per_bot.into_values().collect();
        bot_costs.sort_by(|a, b| {
            b.cost_usd
                .total_cmp(&a.cost_usd)
                .then_with(|| a.bot_name.cmp(&b.bot_name))
        });

        Ok(QuotaStats {
            utilization_pct: last_utilization,
            throttle_pct,
            total_cost_usd,
            cache_hit_ratio,
            bot_costs,
            engines: Vec::new(),
        })
    }
}

fn row_to_audit_entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<AuditEntry> {
    let id: i64 = row.get(0)?;
    let ts_str: String = row.get(1)?;
    let bot_str: Option<String> = row.get(2)?;
    let session_str: Option<String> = row.get(3)?;
    let kind: String = row.get(4)?;
    let summary: String = row.get(5)?;

    Ok(AuditEntry {
        id,
        ts: parse_rfc3339_or_now(&ts_str),
        bot_id: bot_str.and_then(|s| Uuid::parse_str(&s).ok()),
        session_id: session_str.and_then(|s| Uuid::parse_str(&s).ok()),
        kind,
        summary,
    })
}
