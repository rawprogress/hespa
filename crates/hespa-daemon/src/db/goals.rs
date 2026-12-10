//! Session Goals (`/goal`) and Recurring Session Loops (`/loop`) persistence.

use chrono::{DateTime, Utc};
use hespa_proto::{GoalContract, GoalStatus, LoopStatus, QualityGate, SessionGoal, SessionLoop};
use rusqlite::{OptionalExtension, params};
use uuid::Uuid;

use super::{DbError, Store, parse_rfc3339_or_now};

impl Store {
    // =========================================================================
    // Session Goals
    // =========================================================================

    pub fn get_session_goal(&self, session_id: Uuid) -> Result<Option<SessionGoal>, DbError> {
        let conn = self.lock_conn();
        conn.query_row(
            "SELECT id, session_id, objective, contract_json, subgoals_json, quality_gates_json,
                    max_turns, turns_used, status, last_gate_summary, created_at, updated_at,
                    staged_gates_json
             FROM session_goals WHERE session_id = ?1",
            params![session_id.to_string()],
            row_to_goal,
        )
        .optional()
        .map_err(DbError::from)
    }

    pub fn list_active_goals(&self) -> Result<Vec<SessionGoal>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(
            "SELECT id, session_id, objective, contract_json, subgoals_json, quality_gates_json,
                    max_turns, turns_used, status, last_gate_summary, created_at, updated_at,
                    staged_gates_json
             FROM session_goals
             WHERE status IN ('active', 'paused')
             ORDER BY updated_at DESC",
        )?;
        let rows = stmt.query_map([], row_to_goal)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn upsert_session_goal(&self, goal: &SessionGoal) -> Result<SessionGoal, DbError> {
        let _ = self.get_session(goal.session_id)?;
        let contract_json = serde_json::to_string(&goal.contract)?;
        let subgoals_json = serde_json::to_string(&goal.subgoals)?;
        let quality_gates_json = serde_json::to_string(&goal.quality_gates)?;
        let staged_gates_json = serde_json::to_string(&goal.staged_gates)?;

        let conn = self.lock_conn();
        conn.execute(
            "INSERT INTO session_goals (
                id, session_id, objective, contract_json, subgoals_json, quality_gates_json,
                max_turns, turns_used, status, last_gate_summary, created_at, updated_at,
                staged_gates_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT(session_id) DO UPDATE SET
                id = excluded.id,
                objective = excluded.objective,
                contract_json = excluded.contract_json,
                subgoals_json = excluded.subgoals_json,
                quality_gates_json = excluded.quality_gates_json,
                max_turns = excluded.max_turns,
                turns_used = excluded.turns_used,
                status = excluded.status,
                last_gate_summary = excluded.last_gate_summary,
                created_at = excluded.created_at,
                updated_at = excluded.updated_at,
                staged_gates_json = excluded.staged_gates_json",
            params![
                goal.id.to_string(),
                goal.session_id.to_string(),
                goal.objective,
                contract_json,
                subgoals_json,
                quality_gates_json,
                i64::from(goal.max_turns),
                i64::from(goal.turns_used),
                goal.status.as_str(),
                goal.last_gate_summary,
                goal.created_at.to_rfc3339(),
                goal.updated_at.to_rfc3339(),
                staged_gates_json,
            ],
        )?;
        Ok(goal.clone())
    }

    pub fn update_session_goal(&self, goal: &SessionGoal) -> Result<SessionGoal, DbError> {
        let contract_json = serde_json::to_string(&goal.contract)?;
        let subgoals_json = serde_json::to_string(&goal.subgoals)?;
        let quality_gates_json = serde_json::to_string(&goal.quality_gates)?;
        let staged_gates_json = serde_json::to_string(&goal.staged_gates)?;

        let conn = self.lock_conn();
        let affected = conn.execute(
            "UPDATE session_goals
             SET staged_gates_json = ?11,
                 objective = ?1,
                 contract_json = ?2,
                 subgoals_json = ?3,
                 quality_gates_json = ?4,
                 max_turns = ?5,
                 turns_used = ?6,
                 status = ?7,
                 last_gate_summary = ?8,
                 updated_at = ?9
             WHERE session_id = ?10",
            params![
                goal.objective,
                contract_json,
                subgoals_json,
                quality_gates_json,
                i64::from(goal.max_turns),
                i64::from(goal.turns_used),
                goal.status.as_str(),
                goal.last_gate_summary,
                goal.updated_at.to_rfc3339(),
                goal.session_id.to_string(),
                staged_gates_json,
            ],
        )?;
        if affected == 0 {
            return Err(DbError::GoalNotFound(goal.session_id));
        }
        Ok(goal.clone())
    }

    pub fn delete_session_goal(&self, session_id: Uuid) -> Result<bool, DbError> {
        let conn = self.lock_conn();
        let affected = conn.execute(
            "DELETE FROM session_goals WHERE session_id = ?1",
            params![session_id.to_string()],
        )?;
        Ok(affected > 0)
    }

    // =========================================================================
    // Session Loops
    // =========================================================================

    pub fn get_session_loop(&self, session_id: Uuid) -> Result<Option<SessionLoop>, DbError> {
        let conn = self.lock_conn();
        conn.query_row(
            "SELECT id, session_id, prompt, interval_secs, current_delay_secs, max_ticks,
                    ticks_fired, next_run_at, status, last_reply_hash, created_at, updated_at
             FROM session_loops WHERE session_id = ?1",
            params![session_id.to_string()],
            row_to_loop,
        )
        .optional()
        .map_err(DbError::from)
    }

    pub fn list_active_loops(&self) -> Result<Vec<SessionLoop>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(
            "SELECT id, session_id, prompt, interval_secs, current_delay_secs, max_ticks,
                    ticks_fired, next_run_at, status, last_reply_hash, created_at, updated_at
             FROM session_loops
             WHERE status IN ('active', 'paused')
             ORDER BY next_run_at ASC",
        )?;
        let rows = stmt.query_map([], row_to_loop)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn list_due_loops(&self, now: DateTime<Utc>) -> Result<Vec<SessionLoop>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(
            "SELECT id, session_id, prompt, interval_secs, current_delay_secs, max_ticks,
                    ticks_fired, next_run_at, status, last_reply_hash, created_at, updated_at
             FROM session_loops
             WHERE status = 'active'
             ORDER BY next_run_at ASC",
        )?;
        let rows = stmt.query_map([], row_to_loop)?;
        let mut due = Vec::new();
        for row in rows {
            let lp = row?;
            if lp.next_run_at <= now {
                due.push(lp);
            }
        }
        Ok(due)
    }

    pub fn upsert_session_loop(&self, session_loop: &SessionLoop) -> Result<SessionLoop, DbError> {
        let _ = self.get_session(session_loop.session_id)?;
        let interval_i64 = session_loop
            .interval_secs
            .and_then(|v| i64::try_from(v).ok());
        let delay_i64 = i64::try_from(session_loop.current_delay_secs).unwrap_or(60);

        let conn = self.lock_conn();
        conn.execute(
            "INSERT INTO session_loops (
                id, session_id, prompt, interval_secs, current_delay_secs, max_ticks,
                ticks_fired, next_run_at, status, last_reply_hash, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(session_id) DO UPDATE SET
                id = excluded.id,
                prompt = excluded.prompt,
                interval_secs = excluded.interval_secs,
                current_delay_secs = excluded.current_delay_secs,
                max_ticks = excluded.max_ticks,
                ticks_fired = excluded.ticks_fired,
                next_run_at = excluded.next_run_at,
                status = excluded.status,
                last_reply_hash = excluded.last_reply_hash,
                created_at = excluded.created_at,
                updated_at = excluded.updated_at",
            params![
                session_loop.id.to_string(),
                session_loop.session_id.to_string(),
                session_loop.prompt,
                interval_i64,
                delay_i64,
                i64::from(session_loop.max_ticks),
                i64::from(session_loop.ticks_fired),
                session_loop.next_run_at.to_rfc3339(),
                session_loop.status.as_str(),
                session_loop.last_reply_hash,
                session_loop.created_at.to_rfc3339(),
                session_loop.updated_at.to_rfc3339(),
            ],
        )?;
        Ok(session_loop.clone())
    }

    pub fn update_session_loop(&self, session_loop: &SessionLoop) -> Result<SessionLoop, DbError> {
        let interval_i64 = session_loop
            .interval_secs
            .and_then(|v| i64::try_from(v).ok());
        let delay_i64 = i64::try_from(session_loop.current_delay_secs).unwrap_or(60);

        let conn = self.lock_conn();
        let affected = conn.execute(
            "UPDATE session_loops
             SET prompt = ?1,
                 interval_secs = ?2,
                 current_delay_secs = ?3,
                 max_ticks = ?4,
                 ticks_fired = ?5,
                 next_run_at = ?6,
                 status = ?7,
                 last_reply_hash = ?8,
                 updated_at = ?9
             WHERE session_id = ?10",
            params![
                session_loop.prompt,
                interval_i64,
                delay_i64,
                i64::from(session_loop.max_ticks),
                i64::from(session_loop.ticks_fired),
                session_loop.next_run_at.to_rfc3339(),
                session_loop.status.as_str(),
                session_loop.last_reply_hash,
                session_loop.updated_at.to_rfc3339(),
                session_loop.session_id.to_string(),
            ],
        )?;
        if affected == 0 {
            return Err(DbError::LoopNotFound(session_loop.session_id));
        }
        Ok(session_loop.clone())
    }

    pub fn delete_session_loop(&self, session_id: Uuid) -> Result<bool, DbError> {
        let conn = self.lock_conn();
        let affected = conn.execute(
            "DELETE FROM session_loops WHERE session_id = ?1",
            params![session_id.to_string()],
        )?;
        Ok(affected > 0)
    }
}

pub(super) fn row_to_goal(row: &rusqlite::Row<'_>) -> rusqlite::Result<SessionGoal> {
    let id_str: String = row.get(0)?;
    let sid_str: String = row.get(1)?;
    let objective: String = row.get(2)?;
    let contract_json: String = row.get(3)?;
    let subgoals_json: String = row.get(4)?;
    let gates_json: String = row.get(5)?;
    let max_turns_i64: i64 = row.get(6)?;
    let turns_used_i64: i64 = row.get(7)?;
    let status_str: String = row.get(8)?;
    let last_gate_summary: Option<String> = row.get(9)?;
    let created_str: String = row.get(10)?;
    let updated_str: String = row.get(11)?;
    let staged_json: String = row.get(12)?;

    Ok(SessionGoal {
        id: Uuid::parse_str(&id_str).unwrap_or_else(|_| Uuid::nil()),
        session_id: Uuid::parse_str(&sid_str).unwrap_or_else(|_| Uuid::nil()),
        objective,
        contract: serde_json::from_str::<GoalContract>(&contract_json).unwrap_or_default(),
        subgoals: serde_json::from_str::<Vec<String>>(&subgoals_json).unwrap_or_default(),
        quality_gates: serde_json::from_str::<Vec<String>>(&gates_json).unwrap_or_default(),
        staged_gates: serde_json::from_str::<Vec<QualityGate>>(&staged_json).unwrap_or_default(),
        max_turns: u32::try_from(max_turns_i64.max(0)).unwrap_or(20),
        turns_used: u32::try_from(turns_used_i64.max(0)).unwrap_or(0),
        status: GoalStatus::parse_str(&status_str),
        last_gate_summary,
        created_at: parse_rfc3339_or_now(&created_str),
        updated_at: parse_rfc3339_or_now(&updated_str),
    })
}

fn row_to_loop(row: &rusqlite::Row<'_>) -> rusqlite::Result<SessionLoop> {
    let id_str: String = row.get(0)?;
    let sid_str: String = row.get(1)?;
    let prompt: String = row.get(2)?;
    let interval_i64: Option<i64> = row.get(3)?;
    let delay_i64: i64 = row.get(4)?;
    let max_ticks_i64: i64 = row.get(5)?;
    let ticks_fired_i64: i64 = row.get(6)?;
    let next_run_str: String = row.get(7)?;
    let status_str: String = row.get(8)?;
    let last_reply_hash: Option<String> = row.get(9)?;
    let created_str: String = row.get(10)?;
    let updated_str: String = row.get(11)?;

    Ok(SessionLoop {
        id: Uuid::parse_str(&id_str).unwrap_or_else(|_| Uuid::nil()),
        session_id: Uuid::parse_str(&sid_str).unwrap_or_else(|_| Uuid::nil()),
        prompt,
        interval_secs: interval_i64.and_then(|v| u64::try_from(v).ok()),
        current_delay_secs: u64::try_from(delay_i64.max(1)).unwrap_or(60),
        max_ticks: u32::try_from(max_ticks_i64.max(0)).unwrap_or(50),
        ticks_fired: u32::try_from(ticks_fired_i64.max(0)).unwrap_or(0),
        next_run_at: parse_rfc3339_or_now(&next_run_str),
        status: LoopStatus::parse_str(&status_str),
        last_reply_hash,
        created_at: parse_rfc3339_or_now(&created_str),
        updated_at: parse_rfc3339_or_now(&updated_str),
    })
}
