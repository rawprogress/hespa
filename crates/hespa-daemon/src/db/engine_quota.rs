//! Latest observed usage limits per engine (`engine_quotas`), kept across restarts.

use chrono::Utc;
use hespa_proto::EngineQuota;
use rusqlite::params;

use super::{DbError, Store};

impl Store {
    /// Every stored engine quota snapshot. Rows that no longer parse are skipped.
    pub fn list_engine_quotas(&self) -> Result<Vec<EngineQuota>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare("SELECT quota_json FROM engine_quotas")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            if let Ok(quota) = serde_json::from_str::<EngineQuota>(&row?) {
                out.push(quota);
            }
        }
        Ok(out)
    }

    /// Stores `quota` as the latest snapshot of its engine.
    pub fn upsert_engine_quota(&self, quota: &EngineQuota) -> Result<(), DbError> {
        let json = serde_json::to_string(quota)?;
        let conn = self.lock_conn();
        conn.execute(
            "INSERT INTO engine_quotas (engine, quota_json, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(engine) DO UPDATE SET quota_json = excluded.quota_json,
                                               updated_at = excluded.updated_at",
            params![quota.engine.as_str(), json, Utc::now().to_rfc3339()],
        )?;
        Ok(())
    }
}
