//! Epic plans: a board's DAG of `planned` Kanban tasks gated by operator approval.

use chrono::Utc;
use hespa_proto::{KanbanPlan, KanbanPlanStatus};
use rusqlite::{OptionalExtension, params};
use uuid::Uuid;

use super::kanban::normalize_board_name;
use super::{DbError, Store, parse_rfc3339_or_now};

const PLAN_COLUMNS: &str =
    "p.board, p.status, p.session_id, p.feedback, p.created_at, p.updated_at,
     (SELECT COUNT(*) FROM kanban_tasks t WHERE t.board = p.board AND t.status = 'planned')";

impl Store {
    pub fn get_kanban_plan(&self, board: &str) -> Result<Option<KanbanPlan>, DbError> {
        let board = normalize_board_name(board);
        let conn = self.lock_conn();
        let plan = conn
            .query_row(
                &format!("SELECT {PLAN_COLUMNS} FROM kanban_plans p WHERE p.board = ?1"),
                params![board],
                row_to_plan,
            )
            .optional()?;
        Ok(plan)
    }

    /// Every plan, open ones (drafting / pending) first, newest first within a group.
    pub fn list_kanban_plans(&self) -> Result<Vec<KanbanPlan>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT {PLAN_COLUMNS} FROM kanban_plans p
             ORDER BY CASE WHEN p.status IN ('drafting', 'pending') THEN 0 ELSE 1 END,
                      p.updated_at DESC"
        ))?;
        let rows = stmt.query_map([], row_to_plan)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// The open (drafting / pending) plan written by `session_id`, if any.
    pub fn open_kanban_plan_for_session(
        &self,
        session_id: Uuid,
    ) -> Result<Option<KanbanPlan>, DbError> {
        let conn = self.lock_conn();
        let plan = conn
            .query_row(
                &format!(
                    "SELECT {PLAN_COLUMNS} FROM kanban_plans p
                     WHERE p.session_id = ?1 AND p.status IN ('drafting', 'pending')
                     ORDER BY p.updated_at DESC LIMIT 1"
                ),
                params![session_id.to_string()],
                row_to_plan,
            )
            .optional()?;
        Ok(plan)
    }

    /// Creates or updates the plan of `board`. `session_id: None` keeps the stored session;
    /// `feedback` replaces the stored feedback.
    pub fn upsert_kanban_plan(
        &self,
        board: &str,
        status: KanbanPlanStatus,
        session_id: Option<Uuid>,
        feedback: Option<&str>,
    ) -> Result<KanbanPlan, DbError> {
        let board = normalize_board_name(board);
        let now = Utc::now().to_rfc3339();
        {
            let conn = self.lock_conn();
            conn.execute(
                "INSERT INTO kanban_plans (board, status, session_id, feedback, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5)
                 ON CONFLICT(board) DO UPDATE SET
                    status = excluded.status,
                    session_id = COALESCE(excluded.session_id, kanban_plans.session_id),
                    feedback = excluded.feedback,
                    updated_at = excluded.updated_at",
                params![
                    board,
                    status.as_str(),
                    session_id.map(|id| id.to_string()),
                    feedback,
                    now
                ],
            )?;
        }
        self.get_kanban_plan(&board)?
            .ok_or_else(|| DbError::InvalidInput(format!("plan for board `{board}` vanished")))
    }
}

fn row_to_plan(row: &rusqlite::Row<'_>) -> rusqlite::Result<KanbanPlan> {
    let status: String = row.get(1)?;
    let session: Option<String> = row.get(2)?;
    let created: String = row.get(4)?;
    let updated: String = row.get(5)?;
    let count: i64 = row.get(6)?;
    Ok(KanbanPlan {
        board: row.get(0)?,
        status: KanbanPlanStatus::parse_str(&status),
        session_id: session.and_then(|s| Uuid::parse_str(&s).ok()),
        task_count: u32::try_from(count.max(0)).unwrap_or(u32::MAX),
        feedback: row.get(3)?,
        created_at: parse_rfc3339_or_now(&created),
        updated_at: parse_rfc3339_or_now(&updated),
    })
}
