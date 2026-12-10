//! Autopilot resilience persistence: parked sessions (rate-limit sit-out), the
//! restart-resume counter and per-worktree port blocks.

use std::path::Path;

use chrono::{DateTime, Utc};
use hespa_proto::{AutopilotStop, AutopilotStopKind, JobDelivery, Session, SessionPark};
use rusqlite::{OptionalExtension, params};
use uuid::Uuid;

use super::{DbError, Store};

/// A scheduled job run whose session sits out a rate limit, persisted so a daemon
/// restart while waiting keeps the run (and its delivery) instead of failing it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParkedJobRunRow {
    pub session_id: Uuid,
    pub run_id: Uuid,
    /// The job this run belongs to (`None` for rows parked before schema v20).
    pub job_id: Option<Uuid>,
    pub job_name: String,
    pub bot_id: Uuid,
    pub delivery: JobDelivery,
    pub started_at: DateTime<Utc>,
    pub nothing_to_do: bool,
    pub nothing_to_do_reason: Option<String>,
    pub thread_done_summary: Option<String>,
}

impl Store {
    /// Stores (or replaces) the parked job run of `row.session_id`.
    pub fn save_parked_job_run(&self, row: &ParkedJobRunRow) -> Result<(), DbError> {
        let delivery = serde_json::to_string(&row.delivery)?;
        self.lock_conn().execute(
            "INSERT OR REPLACE INTO parked_job_runs
                (session_id, run_id, job_name, bot_id, delivery, started_at,
                 nothing_to_do, nothing_to_do_reason, thread_done_summary, job_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                row.session_id.to_string(),
                row.run_id.to_string(),
                row.job_name,
                row.bot_id.to_string(),
                delivery,
                row.started_at.to_rfc3339(),
                row.nothing_to_do,
                row.nothing_to_do_reason,
                row.thread_done_summary,
                row.job_id.map(|id| id.to_string()),
            ],
        )?;
        Ok(())
    }

    /// Forgets the parked job run of `session_id` (no-op when there is none).
    pub fn delete_parked_job_run(&self, session_id: Uuid) -> Result<(), DbError> {
        self.lock_conn().execute(
            "DELETE FROM parked_job_runs WHERE session_id = ?1",
            params![session_id.to_string()],
        )?;
        Ok(())
    }

    /// Every persisted parked job run; unreadable rows are skipped.
    pub fn list_parked_job_runs(&self) -> Result<Vec<ParkedJobRunRow>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(
            "SELECT session_id, run_id, job_name, bot_id, delivery, started_at,
                    nothing_to_do, nothing_to_do_reason, thread_done_summary, job_id
             FROM parked_job_runs",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, bool>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, Option<String>>(8)?,
                row.get::<_, Option<String>>(9)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (sid, run, job_name, bot, delivery, started, ntd, ntd_reason, done, job) = row?;
            let (Ok(session_id), Ok(run_id), Ok(bot_id), Ok(delivery), Ok(started_at)) = (
                Uuid::parse_str(&sid),
                Uuid::parse_str(&run),
                Uuid::parse_str(&bot),
                serde_json::from_str::<JobDelivery>(&delivery),
                DateTime::parse_from_rfc3339(&started),
            ) else {
                continue;
            };
            out.push(ParkedJobRunRow {
                session_id,
                run_id,
                job_id: job.as_deref().and_then(|j| Uuid::parse_str(j).ok()),
                job_name,
                bot_id,
                delivery,
                started_at: started_at.with_timezone(&Utc),
                nothing_to_do: ntd,
                nothing_to_do_reason: ntd_reason,
                thread_done_summary: done,
            });
        }
        Ok(out)
    }

    /// Parks `session_id` until `park.until` (or clears the park with `None`).
    pub fn set_session_park(
        &self,
        session_id: Uuid,
        park: Option<&SessionPark>,
    ) -> Result<Session, DbError> {
        {
            let conn = self.lock_conn();
            let affected = conn.execute(
                "UPDATE sessions SET parked_until = ?1, park_kind = ?2, park_reason = ?3
                 WHERE id = ?4",
                params![
                    park.map(|p| p.until.to_rfc3339()),
                    park.map(|p| p.kind.as_str()),
                    park.map(|p| p.reason.clone()),
                    session_id.to_string(),
                ],
            )?;
            if affected == 0 {
                return Err(DbError::SessionNotFound(session_id));
            }
        }
        self.get_session(session_id)
    }

    /// Parked sessions whose resume time is at or before `now`, earliest first.
    pub fn list_due_parked_sessions(&self, now: DateTime<Utc>) -> Result<Vec<Uuid>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(
            "SELECT id, parked_until FROM sessions WHERE parked_until IS NOT NULL
             ORDER BY parked_until ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, until) = row?;
            let due = DateTime::parse_from_rfc3339(&until)
                .map(|t| t.with_timezone(&Utc) <= now)
                .unwrap_or(true);
            if due && let Ok(id) = Uuid::parse_str(&id) {
                out.push(id);
            }
        }
        Ok(out)
    }

    /// Every parked session id (earliest resume first).
    pub fn list_parked_session_ids(&self) -> Result<Vec<Uuid>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(
            "SELECT id FROM sessions WHERE parked_until IS NOT NULL ORDER BY parked_until ASC",
        )?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            if let Ok(id) = Uuid::parse_str(&row?) {
                out.push(id);
            }
        }
        Ok(out)
    }

    /// Records (or clears with `None`) why the autopilot stopped `session_id`'s run.
    pub fn set_autopilot_stop(
        &self,
        session_id: Uuid,
        stop: Option<&AutopilotStop>,
    ) -> Result<(), DbError> {
        let affected = self.lock_conn().execute(
            "UPDATE sessions SET autopilot_stop = ?1, autopilot_stop_detail = ?2,
                                 autopilot_stop_at = ?3
             WHERE id = ?4",
            params![
                stop.map(|s| s.kind.as_str()),
                stop.map(|s| s.detail.clone()),
                stop.map(|s| s.at.to_rfc3339()),
                session_id.to_string(),
            ],
        )?;
        if affected == 0 {
            return Err(DbError::SessionNotFound(session_id));
        }
        Ok(())
    }

    /// The recorded autopilot stop of `session_id`, if any.
    pub fn autopilot_stop(&self, session_id: Uuid) -> Result<Option<AutopilotStop>, DbError> {
        Ok(self
            .list_autopilot_stops_where(Some(session_id))?
            .into_iter()
            .next()
            .map(|(_, stop)| stop))
    }

    /// Every session with a recorded autopilot stop, oldest first.
    pub fn list_autopilot_stops(&self) -> Result<Vec<(Uuid, AutopilotStop)>, DbError> {
        self.list_autopilot_stops_where(None)
    }

    fn list_autopilot_stops_where(
        &self,
        session_id: Option<Uuid>,
    ) -> Result<Vec<(Uuid, AutopilotStop)>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(
            "SELECT id, autopilot_stop, autopilot_stop_detail, autopilot_stop_at FROM sessions
             WHERE autopilot_stop IS NOT NULL AND (?1 IS NULL OR id = ?1)
             ORDER BY autopilot_stop_at ASC",
        )?;
        let rows = stmt.query_map(params![session_id.map(|s| s.to_string())], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, kind, detail, at) = row?;
            let (Ok(id), Some(kind)) = (Uuid::parse_str(&id), AutopilotStopKind::parse_str(&kind))
            else {
                continue;
            };
            let at = at
                .and_then(|t| DateTime::parse_from_rfc3339(&t).ok())
                .map_or_else(Utc::now, |t| t.with_timezone(&Utc));
            out.push((
                id,
                AutopilotStop {
                    kind,
                    detail: detail.unwrap_or_default(),
                    at,
                },
            ));
        }
        Ok(out)
    }

    /// Consecutive restart resumes recorded for `session_id`.
    pub fn restart_resumes(&self, session_id: Uuid) -> Result<u32, DbError> {
        let conn = self.lock_conn();
        let n: Option<i64> = conn
            .query_row(
                "SELECT restart_resumes FROM sessions WHERE id = ?1",
                params![session_id.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        Ok(n.map_or(0, |n| u32::try_from(n.max(0)).unwrap_or(u32::MAX)))
    }

    /// Sets the consecutive restart-resume counter of `session_id`.
    pub fn set_restart_resumes(&self, session_id: Uuid, count: u32) -> Result<(), DbError> {
        let conn = self.lock_conn();
        conn.execute(
            "UPDATE sessions SET restart_resumes = ?1 WHERE id = ?2 AND restart_resumes != ?1",
            params![i64::from(count), session_id.to_string()],
        )?;
        Ok(())
    }

    /// Whether `session_id` has a queued (`'pending'`) inbox entry.
    pub fn has_pending_inbox(&self, session_id: Uuid) -> Result<bool, DbError> {
        let conn = self.lock_conn();
        let found: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM inbox WHERE session_id = ?1 AND status = 'pending' LIMIT 1",
                params![session_id.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        Ok(found.is_some())
    }

    /// Returns the port-block slot of `worktree_path`, allocating the lowest free slot
    /// below `max_slots` on first use. Slots of worktrees that no longer exist on disk
    /// are reclaimed first. `None` when every slot is taken.
    pub fn allocate_worktree_port_slot(
        &self,
        worktree_path: &str,
        max_slots: u32,
    ) -> Result<Option<u32>, DbError> {
        let conn = self.lock_conn();
        let tx = conn.unchecked_transaction()?;
        let existing: Option<i64> = tx
            .query_row(
                "SELECT slot FROM worktree_ports WHERE worktree_path = ?1",
                params![worktree_path],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(slot) = existing {
            return Ok(u32::try_from(slot).ok());
        }
        let mut taken: Vec<(String, i64, String)> = Vec::new();
        {
            let mut stmt = tx.prepare(
                "SELECT worktree_path, slot, created_at FROM worktree_ports ORDER BY slot",
            )?;
            let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
            for row in rows {
                taken.push(row?);
            }
        }
        // A slot is allocated just before its worktree is created: keep fresh entries.
        let grace = Utc::now() - chrono::Duration::minutes(10);
        let mut used = std::collections::HashSet::new();
        for (path, slot, created) in taken {
            let fresh =
                DateTime::parse_from_rfc3339(&created).is_ok_and(|t| t.with_timezone(&Utc) > grace);
            if fresh || Path::new(&path).exists() {
                used.insert(slot);
            } else {
                tx.execute(
                    "DELETE FROM worktree_ports WHERE worktree_path = ?1",
                    params![path],
                )?;
            }
        }
        let Some(slot) = (0..i64::from(max_slots)).find(|s| !used.contains(s)) else {
            tx.commit()?;
            return Ok(None);
        };
        tx.execute(
            "INSERT INTO worktree_ports (worktree_path, slot, created_at) VALUES (?1, ?2, ?3)",
            params![worktree_path, slot, Utc::now().to_rfc3339()],
        )?;
        tx.commit()?;
        Ok(u32::try_from(slot).ok())
    }

    /// Releases the port-block slot of `worktree_path` (no-op when it has none).
    pub fn release_worktree_port_slot(&self, worktree_path: &str) -> Result<(), DbError> {
        let conn = self.lock_conn();
        conn.execute(
            "DELETE FROM worktree_ports WHERE worktree_path = ?1",
            params![worktree_path],
        )?;
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use hespa_proto::{
        AuthMode, CreateBotSpec, EngineKind, ParkKind, PermissionMode, ReasoningEffort,
    };

    use super::*;

    fn store_with_session() -> (tempfile::TempDir, Store, Uuid) {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(tmp.path()).unwrap();
        let (_bot, main) = store
            .create_bot(&CreateBotSpec {
                acp: None,
                name: "parker".to_owned(),
                engine: EngineKind::ClaudeCode,
                workspace_path: tmp.path().join("ws").to_string_lossy().into_owned(),
                persona: String::new(),
                model: None,
                effort: ReasoningEffort::Default,
                auth_mode: AuthMode::Subscription,
                permissions: PermissionMode::BypassPermissions,
            })
            .unwrap();
        (tmp, store, main.id)
    }

    #[test]
    fn park_round_trips_and_lists_due_sessions() {
        let (_tmp, store, sid) = store_with_session();
        let until = Utc::now() + chrono::Duration::minutes(30);
        let park = SessionPark {
            kind: ParkKind::RateLimit,
            until,
            reason: "usage limit reached".to_owned(),
        };
        let session = store.set_session_park(sid, Some(&park)).unwrap();
        let got = session.parked.unwrap();
        assert_eq!(got.reason, "usage limit reached");
        assert_eq!(got.until.timestamp(), until.timestamp());
        assert!(
            store
                .list_due_parked_sessions(Utc::now())
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            store
                .list_due_parked_sessions(until + chrono::Duration::seconds(1))
                .unwrap(),
            vec![sid]
        );
        let cleared = store.set_session_park(sid, None).unwrap();
        assert!(cleared.parked.is_none());
        assert!(
            store
                .list_due_parked_sessions(until + chrono::Duration::hours(1))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn restart_resume_counter_and_pending_inbox() {
        let (_tmp, store, sid) = store_with_session();
        assert_eq!(store.restart_resumes(sid).unwrap(), 0);
        store.set_restart_resumes(sid, 2).unwrap();
        assert_eq!(store.restart_resumes(sid).unwrap(), 2);
        assert!(!store.has_pending_inbox(sid).unwrap());
        store
            .enqueue_inbox(
                sid,
                Uuid::new_v4(),
                "hi",
                hespa_proto::InboxMode::Queue,
                &[],
            )
            .unwrap();
        assert!(store.has_pending_inbox(sid).unwrap());
    }

    #[test]
    fn worktree_port_slots_are_stable_unique_and_reclaimed() {
        let (tmp, store, _sid) = store_with_session();
        let a = tmp.path().join("wt-a");
        let b = tmp.path().join("wt-b");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let a = a.to_string_lossy().into_owned();
        let b = b.to_string_lossy().into_owned();
        assert_eq!(store.allocate_worktree_port_slot(&a, 4).unwrap(), Some(0));
        assert_eq!(store.allocate_worktree_port_slot(&b, 4).unwrap(), Some(1));
        assert_eq!(store.allocate_worktree_port_slot(&a, 4).unwrap(), Some(0));
        store.release_worktree_port_slot(&a).unwrap();
        let c = tmp.path().join("wt-c");
        std::fs::create_dir_all(&c).unwrap();
        let c = c.to_string_lossy().into_owned();
        assert_eq!(store.allocate_worktree_port_slot(&c, 4).unwrap(), Some(0));
        // A slot whose worktree vanished from disk is reclaimed (after the grace period).
        std::fs::remove_dir_all(&b).unwrap();
        store
            .lock_conn()
            .execute(
                "UPDATE worktree_ports SET created_at = '2000-01-01T00:00:00+00:00'",
                [],
            )
            .unwrap();
        let d = tmp.path().join("wt-d");
        std::fs::create_dir_all(&d).unwrap();
        let d = d.to_string_lossy().into_owned();
        assert_eq!(store.allocate_worktree_port_slot(&d, 4).unwrap(), Some(1));
        // Exhausted pool.
        assert_eq!(
            store
                .allocate_worktree_port_slot("/nonexistent/x", 2)
                .unwrap(),
            None
        );
    }
}
