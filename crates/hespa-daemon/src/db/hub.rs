//! Hub persistence (schema v23): `hub_requests` are `@bot@host` requests sent from this
//! daemon; `hub_inbound` are messages peers submitted here, with their replies, scoped
//! to the submitting peer token.

use chrono::{DateTime, Duration, Utc};
use hespa_proto::{DeliveryTarget, HubReply, HubRequest, HubRequestStatus};
use rusqlite::{OptionalExtension, Row, params};
use uuid::Uuid;

use super::{DbError, Store, parse_rfc3339_or_now};

/// Finished requests and inbound replies are kept this long.
const RETENTION_DAYS: i64 = 30;

/// A message a peer submitted to this daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HubInbound {
    pub correlation_id: Uuid,
    pub token_id: String,
    pub from_host: String,
    pub bot_id: Uuid,
    pub session_id: Uuid,
    pub status: HubRequestStatus,
    pub reply: Option<String>,
    pub error: Option<String>,
    pub updated_at: DateTime<Utc>,
}

impl HubInbound {
    pub fn to_reply(&self) -> HubReply {
        HubReply {
            correlation_id: self.correlation_id,
            status: self.status,
            reply: self.reply.clone(),
            error: self.error.clone(),
            updated_at: self.updated_at,
        }
    }
}

const REQUEST_COLS: &str = "correlation_id, host, bot, text, origin, status, reply, error, \
                            delivered, created_at, updated_at";

fn request_from_row(row: &Row<'_>) -> rusqlite::Result<HubRequest> {
    let id: String = row.get(0)?;
    let origin: Option<String> = row.get(4)?;
    let status: String = row.get(5)?;
    let created: String = row.get(9)?;
    let updated: String = row.get(10)?;
    Ok(HubRequest {
        correlation_id: Uuid::parse_str(&id).unwrap_or_default(),
        host: row.get(1)?,
        bot: row.get(2)?,
        text: row.get(3)?,
        origin: origin.and_then(|o| o.parse::<DeliveryTarget>().ok()),
        status: HubRequestStatus::parse(&status),
        reply: row.get(6)?,
        error: row.get(7)?,
        delivered: row.get::<_, i64>(8)? != 0,
        created_at: parse_rfc3339_or_now(&created),
        updated_at: parse_rfc3339_or_now(&updated),
    })
}

const INBOUND_COLS: &str =
    "correlation_id, token_id, from_host, bot_id, session_id, status, reply, error, updated_at";

fn inbound_from_row(row: &Row<'_>) -> rusqlite::Result<HubInbound> {
    let id: String = row.get(0)?;
    let bot: String = row.get(3)?;
    let session: String = row.get(4)?;
    let status: String = row.get(5)?;
    let updated: String = row.get(8)?;
    Ok(HubInbound {
        correlation_id: Uuid::parse_str(&id).unwrap_or_default(),
        token_id: row.get(1)?,
        from_host: row.get(2)?,
        bot_id: Uuid::parse_str(&bot).unwrap_or_default(),
        session_id: Uuid::parse_str(&session).unwrap_or_default(),
        status: HubRequestStatus::parse(&status),
        reply: row.get(6)?,
        error: row.get(7)?,
        updated_at: parse_rfc3339_or_now(&updated),
    })
}

impl Store {
    // -- hub side ------------------------------------------------------------

    pub fn insert_hub_request(&self, req: &HubRequest) -> Result<(), DbError> {
        let conn = self.lock_conn();
        conn.execute(
            &format!(
                "INSERT INTO hub_requests ({REQUEST_COLS}) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)"
            ),
            params![
                req.correlation_id.to_string(),
                req.host,
                req.bot,
                req.text,
                req.origin.as_ref().map(ToString::to_string),
                req.status.as_str(),
                req.reply,
                req.error,
                i64::from(req.delivered),
                req.created_at.to_rfc3339(),
                req.updated_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    /// Updates status, reply and error; returns the request when anything changed.
    pub fn update_hub_request(
        &self,
        correlation_id: Uuid,
        status: HubRequestStatus,
        reply: Option<&str>,
        error: Option<&str>,
    ) -> Result<Option<HubRequest>, DbError> {
        let conn = self.lock_conn();
        let changed = conn.execute(
            "UPDATE hub_requests SET status = ?2, reply = ?3, error = ?4, updated_at = ?5 \
             WHERE correlation_id = ?1 \
               AND (status IS NOT ?2 OR reply IS NOT ?3 OR error IS NOT ?4)",
            params![
                correlation_id.to_string(),
                status.as_str(),
                reply,
                error,
                Utc::now().to_rfc3339(),
            ],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        conn.query_row(
            &format!("SELECT {REQUEST_COLS} FROM hub_requests WHERE correlation_id = ?1"),
            params![correlation_id.to_string()],
            request_from_row,
        )
        .optional()
        .map_err(DbError::from)
    }

    pub fn mark_hub_request_delivered(&self, correlation_id: Uuid) -> Result<(), DbError> {
        let conn = self.lock_conn();
        conn.execute(
            "UPDATE hub_requests SET delivered = 1 WHERE correlation_id = ?1",
            params![correlation_id.to_string()],
        )?;
        Ok(())
    }

    pub fn get_hub_request(&self, correlation_id: Uuid) -> Result<Option<HubRequest>, DbError> {
        let conn = self.lock_conn();
        conn.query_row(
            &format!("SELECT {REQUEST_COLS} FROM hub_requests WHERE correlation_id = ?1"),
            params![correlation_id.to_string()],
            request_from_row,
        )
        .optional()
        .map_err(DbError::from)
    }

    /// Requests that still need a poll (open) or a delivery (finished, undelivered).
    pub fn list_pending_hub_requests(&self) -> Result<Vec<HubRequest>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT {REQUEST_COLS} FROM hub_requests \
             WHERE status IN ('queued', 'running') OR delivered = 0 \
             ORDER BY created_at"
        ))?;
        let rows = stmt.query_map([], request_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
    }

    /// Most recent requests, newest first.
    pub fn list_hub_requests(&self, limit: u32) -> Result<Vec<HubRequest>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT {REQUEST_COLS} FROM hub_requests ORDER BY created_at DESC LIMIT ?1"
        ))?;
        let rows = stmt.query_map(params![i64::from(limit.clamp(1, 500))], request_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
    }

    // -- peer side -----------------------------------------------------------

    /// Records a submitted message; `false` when the correlation id already exists
    /// (idempotent resubmission).
    pub fn insert_hub_inbound(&self, inbound: &HubInbound) -> Result<bool, DbError> {
        let conn = self.lock_conn();
        let now = Utc::now().to_rfc3339();
        let inserted = conn.execute(
            &format!(
                "INSERT OR IGNORE INTO hub_inbound ({INBOUND_COLS}, created_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)"
            ),
            params![
                inbound.correlation_id.to_string(),
                inbound.token_id,
                inbound.from_host,
                inbound.bot_id.to_string(),
                inbound.session_id.to_string(),
                inbound.status.as_str(),
                inbound.reply,
                inbound.error,
                now,
            ],
        )?;
        Ok(inserted > 0)
    }

    pub fn get_hub_inbound(&self, correlation_id: Uuid) -> Result<Option<HubInbound>, DbError> {
        let conn = self.lock_conn();
        conn.query_row(
            &format!("SELECT {INBOUND_COLS} FROM hub_inbound WHERE correlation_id = ?1"),
            params![correlation_id.to_string()],
            inbound_from_row,
        )
        .optional()
        .map_err(DbError::from)
    }

    pub fn update_hub_inbound(
        &self,
        correlation_id: Uuid,
        status: HubRequestStatus,
        reply: Option<&str>,
        error: Option<&str>,
    ) -> Result<(), DbError> {
        let conn = self.lock_conn();
        conn.execute(
            "UPDATE hub_inbound SET status = ?2, reply = ?3, error = ?4, updated_at = ?5 \
             WHERE correlation_id = ?1",
            params![
                correlation_id.to_string(),
                status.as_str(),
                reply,
                error,
                Utc::now().to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    /// Inbound messages that are not finished yet.
    pub fn list_open_hub_inbound(&self) -> Result<Vec<HubInbound>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT {INBOUND_COLS} FROM hub_inbound WHERE status IN ('queued', 'running')"
        ))?;
        let rows = stmt.query_map([], inbound_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
    }

    /// Drops finished requests and inbound replies older than the retention window.
    pub fn prune_hub(&self) -> Result<usize, DbError> {
        let cutoff = (Utc::now() - Duration::days(RETENTION_DAYS)).to_rfc3339();
        let conn = self.lock_conn();
        let a = conn.execute(
            "DELETE FROM hub_requests WHERE status IN ('done', 'failed') AND delivered = 1 \
             AND updated_at < ?1",
            params![cutoff],
        )?;
        let b = conn.execute(
            "DELETE FROM hub_inbound WHERE status IN ('done', 'failed') AND updated_at < ?1",
            params![cutoff],
        )?;
        Ok(a + b)
    }
}

/// SQL of schema step v23.
pub(super) const HUB_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS hub_requests (
    correlation_id TEXT PRIMARY KEY,
    host TEXT NOT NULL,
    bot TEXT NOT NULL,
    text TEXT NOT NULL,
    origin TEXT,
    status TEXT NOT NULL,
    reply TEXT,
    error TEXT,
    delivered INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_hub_requests_open ON hub_requests(status, delivered);
CREATE INDEX IF NOT EXISTS idx_hub_requests_created ON hub_requests(created_at DESC);
CREATE TABLE IF NOT EXISTS hub_inbound (
    correlation_id TEXT PRIMARY KEY,
    token_id TEXT NOT NULL,
    from_host TEXT NOT NULL,
    bot_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    status TEXT NOT NULL,
    reply TEXT,
    error TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_hub_inbound_status ON hub_inbound(status);
";

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        (dir, store)
    }

    fn request() -> HubRequest {
        let now = Utc::now();
        HubRequest {
            correlation_id: Uuid::new_v4(),
            host: "mini".to_owned(),
            bot: "coder".to_owned(),
            text: "run the benchmarks".to_owned(),
            origin: Some(DeliveryTarget::channel(
                hespa_proto::ChannelKind::Telegram,
                "42",
            )),
            status: HubRequestStatus::Queued,
            reply: None,
            error: None,
            delivered: false,
            created_at: now,
            updated_at: now,
        }
    }

    #[test]
    fn requests_round_trip_and_update_only_on_change() {
        let (_dir, store) = store();
        let req = request();
        store.insert_hub_request(&req).unwrap();
        let loaded = store.get_hub_request(req.correlation_id).unwrap().unwrap();
        assert_eq!(loaded.origin, req.origin);
        assert_eq!(loaded.status, HubRequestStatus::Queued);

        assert!(
            store
                .update_hub_request(req.correlation_id, HubRequestStatus::Queued, None, None)
                .unwrap()
                .is_none()
        );
        let done = store
            .update_hub_request(req.correlation_id, HubRequestStatus::Done, Some("ok"), None)
            .unwrap()
            .unwrap();
        assert_eq!(done.reply.as_deref(), Some("ok"));
        assert_eq!(
            store.list_pending_hub_requests().unwrap().len(),
            1,
            "undelivered"
        );
        store
            .mark_hub_request_delivered(req.correlation_id)
            .unwrap();
        assert!(store.list_pending_hub_requests().unwrap().is_empty());
        assert_eq!(store.list_hub_requests(10).unwrap().len(), 1);
    }

    #[test]
    fn inbound_is_idempotent() {
        let (_dir, store) = store();
        let inbound = HubInbound {
            correlation_id: Uuid::new_v4(),
            token_id: "t1".to_owned(),
            from_host: "laptop".to_owned(),
            bot_id: Uuid::new_v4(),
            session_id: Uuid::new_v4(),
            status: HubRequestStatus::Queued,
            reply: None,
            error: None,
            updated_at: Utc::now(),
        };
        assert!(store.insert_hub_inbound(&inbound).unwrap());
        assert!(!store.insert_hub_inbound(&inbound).unwrap());
        assert_eq!(store.list_open_hub_inbound().unwrap().len(), 1);
        store
            .update_hub_inbound(
                inbound.correlation_id,
                HubRequestStatus::Done,
                Some("reply"),
                None,
            )
            .unwrap();
        let row = store
            .get_hub_inbound(inbound.correlation_id)
            .unwrap()
            .unwrap();
        assert_eq!(row.to_reply().reply.as_deref(), Some("reply"));
        assert!(store.list_open_hub_inbound().unwrap().is_empty());
        assert_eq!(store.prune_hub().unwrap(), 0, "fresh rows are kept");
    }
}
