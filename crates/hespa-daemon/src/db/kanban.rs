//! Multi-Agent Kanban Board persistence (`kanban_tasks`, `kanban_links`, `kanban_comments`).

use std::collections::{HashMap, HashSet};

use chrono::Utc;
use hespa_proto::{
    DEFAULT_KANBAN_BOARD, DEFAULT_KANBAN_MAX_RETRIES, KanbanBoardSettings, KanbanComment,
    KanbanShipState, KanbanStatus, KanbanTask, KanbanWorkspaceMode,
};
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

use super::{DbError, Store, parse_rfc3339_or_now};

/// Input spec for creating a new Kanban task in SQLite.
#[derive(Debug, Clone)]
pub struct CreateKanbanSpec {
    pub board: Option<String>,
    pub title: String,
    pub body: String,
    pub assignee_bot_id: Option<Uuid>,
    pub reviewer_bot_id: Option<Uuid>,
    pub workspace_mode: KanbanWorkspaceMode,
    pub parent_ids: Vec<Uuid>,
    pub goal_mode: bool,
    pub quality_gate_cmd: Option<String>,
    /// `quality_gate_cmd` was authored by an agent (MCP or `.hespa.toml`), not the operator.
    pub quality_gate_from_agent: bool,
}

/// Patch spec for updating an existing Kanban task.
#[derive(Debug, Clone, Default)]
pub struct UpdateKanbanPatch {
    pub status: Option<KanbanStatus>,
    pub assignee_bot_id: Option<Option<Uuid>>,
    pub reviewer_bot_id: Option<Option<Uuid>>,
    pub title: Option<String>,
    pub body: Option<String>,
    pub comment: Option<String>,
}

impl Store {
    pub fn list_kanban_tasks(&self, board: Option<&str>) -> Result<Vec<KanbanTask>, DbError> {
        let conn = self.lock_conn();
        let board_filter = board.map(str::trim).filter(|s| !s.is_empty());
        let links = load_all_kanban_links(&conn)?;
        let mut tasks = Vec::new();

        if let Some(b) = board_filter {
            let mut stmt = conn.prepare(
                "SELECT id, board, title, body, status, assignee_bot_id, reviewer_bot_id,
                        workspace_mode_json, worktree_path, session_id, pr_url, goal_mode,
                        quality_gate_cmd, artifacts_json, retries, max_retries, last_error,
                        created_at, updated_at, ship_json
                 FROM kanban_tasks
                 WHERE board = ?1
                 ORDER BY updated_at DESC, created_at DESC",
            )?;
            let rows = stmt.query_map(params![b], row_to_kanban_task)?;
            for row in rows {
                let mut task = row?;
                if let Some(parents) = links.get(&task.id) {
                    task.parent_ids = parents.clone();
                }
                tasks.push(task);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, board, title, body, status, assignee_bot_id, reviewer_bot_id,
                        workspace_mode_json, worktree_path, session_id, pr_url, goal_mode,
                        quality_gate_cmd, artifacts_json, retries, max_retries, last_error,
                        created_at, updated_at, ship_json
                 FROM kanban_tasks
                 ORDER BY updated_at DESC, created_at DESC",
            )?;
            let rows = stmt.query_map([], row_to_kanban_task)?;
            for row in rows {
                let mut task = row?;
                if let Some(parents) = links.get(&task.id) {
                    task.parent_ids = parents.clone();
                }
                tasks.push(task);
            }
        }
        Ok(tasks)
    }

    pub fn get_kanban_task(&self, task_id: Uuid) -> Result<KanbanTask, DbError> {
        let conn = self.lock_conn();
        get_kanban_task_inner(&conn, task_id)
    }

    pub fn get_kanban_task_by_session(
        &self,
        session_id: Uuid,
    ) -> Result<Option<KanbanTask>, DbError> {
        let conn = self.lock_conn();
        let maybe_id: Option<String> = conn
            .query_row(
                "SELECT id FROM kanban_tasks WHERE session_id = ?1 ORDER BY updated_at DESC LIMIT 1",
                params![session_id.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        match maybe_id.and_then(|s| Uuid::parse_str(&s).ok()) {
            Some(tid) => Ok(Some(get_kanban_task_inner(&conn, tid)?)),
            None => Ok(None),
        }
    }

    pub fn create_kanban_task(&self, spec: &CreateKanbanSpec) -> Result<KanbanTask, DbError> {
        self.create_kanban_task_with_status(spec, KanbanStatus::Todo)
    }

    /// Creates one task in `status` (`Todo` or `Planned`).
    pub fn create_kanban_task_with_status(
        &self,
        spec: &CreateKanbanSpec,
        status: KanbanStatus,
    ) -> Result<KanbanTask, DbError> {
        self.validate_kanban_spec_bots(spec)?;
        let conn = self.lock_conn();
        let tx = conn.unchecked_transaction()?;
        let task_id = insert_kanban_task_tx(&tx, spec, status, &[])?;
        let task = get_kanban_task_inner(&tx, task_id)?;
        tx.commit()?;
        Ok(task)
    }

    /// Creates a whole DAG atomically: every task or none. `parents[i]` lists, for item
    /// `i`, indices of EARLIER items it depends on (in addition to `spec.parent_ids`,
    /// which must reference existing tasks).
    pub fn create_kanban_tasks_batch(
        &self,
        items: &[(CreateKanbanSpec, Vec<usize>)],
        status: KanbanStatus,
    ) -> Result<Vec<KanbanTask>, DbError> {
        for (spec, _) in items {
            self.validate_kanban_spec_bots(spec)?;
        }
        let conn = self.lock_conn();
        let tx = conn.unchecked_transaction()?;
        let mut ids: Vec<Uuid> = Vec::with_capacity(items.len());
        for (idx, (spec, parents)) in items.iter().enumerate() {
            let mut batch_parents = Vec::with_capacity(parents.len());
            for &p in parents {
                if p >= idx {
                    return Err(DbError::InvalidInput(format!(
                        "task #{idx} depends on #{p}, which is not an earlier task in the batch"
                    )));
                }
                batch_parents.push(ids[p]);
            }
            ids.push(insert_kanban_task_tx(&tx, spec, status, &batch_parents)?);
        }
        let mut tasks = Vec::with_capacity(ids.len());
        for id in &ids {
            tasks.push(get_kanban_task_inner(&tx, *id)?);
        }
        tx.commit()?;
        Ok(tasks)
    }

    fn validate_kanban_spec_bots(&self, spec: &CreateKanbanSpec) -> Result<(), DbError> {
        if let Some(bot_id) = spec.assignee_bot_id {
            let _ = self.get_bot(bot_id)?;
        }
        if let Some(rev_id) = spec.reviewer_bot_id {
            let _ = self.get_bot(rev_id)?;
        }
        Ok(())
    }

    /// Moves every `Planned` task of `board` to `Todo`; returns how many moved.
    pub fn release_planned_kanban_tasks(&self, board: &str) -> Result<usize, DbError> {
        let conn = self.lock_conn();
        let n = conn.execute(
            "UPDATE kanban_tasks SET status = 'todo', updated_at = ?1
             WHERE board = ?2 AND status = 'planned'",
            params![Utc::now().to_rfc3339(), board],
        )?;
        Ok(n)
    }

    /// Deletes every `Planned` task of `board`; returns how many were removed.
    pub fn delete_planned_kanban_tasks(&self, board: &str) -> Result<usize, DbError> {
        let conn = self.lock_conn();
        let n = conn.execute(
            "DELETE FROM kanban_tasks WHERE board = ?1 AND status = 'planned'",
            params![board],
        )?;
        Ok(n)
    }

    pub fn count_planned_kanban_tasks(&self, board: &str) -> Result<u32, DbError> {
        let conn = self.lock_conn();
        let n: i64 = conn.query_row(
            "SELECT COUNT(*) FROM kanban_tasks WHERE board = ?1 AND status = 'planned'",
            params![board],
            |row| row.get(0),
        )?;
        Ok(u32::try_from(n.max(0)).unwrap_or(u32::MAX))
    }

    pub fn update_kanban_task(
        &self,
        task_id: Uuid,
        patch: &UpdateKanbanPatch,
    ) -> Result<KanbanTask, DbError> {
        if let Some(Some(bot_id)) = patch.assignee_bot_id {
            let _ = self.get_bot(bot_id)?;
        }
        if let Some(Some(rev_id)) = patch.reviewer_bot_id {
            let _ = self.get_bot(rev_id)?;
        }

        let conn = self.lock_conn();
        let tx = conn.unchecked_transaction()?;
        let mut task = get_kanban_task_inner(&tx, task_id)?;

        if let Some(status) = patch.status {
            task.status = status;
        }
        if let Some(assignee) = patch.assignee_bot_id {
            task.assignee_bot_id = assignee;
        }
        if let Some(reviewer) = patch.reviewer_bot_id {
            task.reviewer_bot_id = reviewer;
        }
        if let Some(ref title) = patch.title {
            let clean = title.trim();
            if clean.is_empty() {
                return Err(DbError::InvalidInput(
                    "kanban task title cannot be empty".to_owned(),
                ));
            }
            task.title = clean.to_owned();
        }
        if let Some(ref body) = patch.body {
            task.body = body.clone();
        }

        let now = Utc::now();
        let ts = now.to_rfc3339();
        tx.execute(
            "UPDATE kanban_tasks
             SET title = ?1, body = ?2, status = ?3, assignee_bot_id = ?4, reviewer_bot_id = ?5, updated_at = ?6
             WHERE id = ?7",
            params![
                task.title,
                task.body,
                task.status.as_str(),
                task.assignee_bot_id.map(|u| u.to_string()),
                task.reviewer_bot_id.map(|u| u.to_string()),
                ts,
                task_id.to_string(),
            ],
        )?;

        if let Some(ref comment_body) = patch.comment
            && !comment_body.trim().is_empty()
        {
            tx.execute(
                "INSERT INTO kanban_comments (task_id, author, body, created_at)
                 VALUES (?1, 'user', ?2, ?3)",
                params![task_id.to_string(), comment_body.trim(), ts],
            )?;
        }

        let updated = get_kanban_task_inner(&tx, task_id)?;
        tx.commit()?;
        Ok(updated)
    }

    /// Updates runtime execution fields (status, session, worktree, artifacts, retries, error).
    #[allow(clippy::too_many_arguments)]
    pub fn set_kanban_runtime_state(
        &self,
        task_id: Uuid,
        status: KanbanStatus,
        session_id: Option<Uuid>,
        worktree_path: Option<&str>,
        artifacts: &[String],
        retries: u32,
        last_error: Option<&str>,
    ) -> Result<KanbanTask, DbError> {
        let artifacts_json = serde_json::to_string(artifacts)?;
        let now = Utc::now().to_rfc3339();
        let conn = self.lock_conn();
        let affected = conn.execute(
            "UPDATE kanban_tasks
             SET status = ?1,
                 session_id = ?2,
                 worktree_path = ?3,
                 artifacts_json = ?4,
                 retries = ?5,
                 last_error = ?6,
                 updated_at = ?7
             WHERE id = ?8",
            params![
                status.as_str(),
                session_id.map(|u| u.to_string()),
                worktree_path,
                artifacts_json,
                i64::from(retries),
                last_error,
                now,
                task_id.to_string(),
            ],
        )?;
        if affected == 0 {
            return Err(DbError::KanbanTaskNotFound(task_id));
        }
        get_kanban_task_inner(&conn, task_id)
    }

    pub fn set_kanban_pr_url(&self, task_id: Uuid, pr_url: &str) -> Result<KanbanTask, DbError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.lock_conn();
        let affected = conn.execute(
            "UPDATE kanban_tasks SET pr_url = ?1, updated_at = ?2 WHERE id = ?3",
            params![pr_url.trim(), now, task_id.to_string()],
        )?;
        if affected == 0 {
            return Err(DbError::KanbanTaskNotFound(task_id));
        }
        get_kanban_task_inner(&conn, task_id)
    }

    /// Persists the ship pipeline state of a task without touching its status.
    pub fn set_kanban_ship_state(
        &self,
        task_id: Uuid,
        ship: &KanbanShipState,
    ) -> Result<KanbanTask, DbError> {
        let ship_json = serde_json::to_string(ship)?;
        let now = Utc::now().to_rfc3339();
        let conn = self.lock_conn();
        let affected = conn.execute(
            "UPDATE kanban_tasks SET ship_json = ?1, updated_at = ?2 WHERE id = ?3",
            params![ship_json, now, task_id.to_string()],
        )?;
        if affected == 0 {
            return Err(DbError::KanbanTaskNotFound(task_id));
        }
        get_kanban_task_inner(&conn, task_id)
    }

    /// Per-board (per-epic) ship overrides; an unknown board yields empty overrides.
    pub fn get_kanban_board_settings(&self, board: &str) -> Result<KanbanBoardSettings, DbError> {
        let name = normalize_board_name(board);
        let conn = self.lock_conn();
        let raw: Option<String> = conn
            .query_row(
                "SELECT settings_json FROM kanban_board_settings WHERE board = ?1",
                params![name],
                |row| row.get(0),
            )
            .optional()?;
        let mut settings = raw
            .as_deref()
            .and_then(|r| serde_json::from_str::<KanbanBoardSettings>(r).ok())
            .unwrap_or_default();
        settings.board = name;
        Ok(settings)
    }

    pub fn set_kanban_board_settings(
        &self,
        settings: &KanbanBoardSettings,
    ) -> Result<KanbanBoardSettings, DbError> {
        let mut clean = settings.clone();
        clean.board = normalize_board_name(&settings.board);
        if let Some(labels) = clean.labels.as_mut() {
            labels.retain(|l| !l.trim().is_empty());
            for l in labels.iter_mut() {
                *l = l.trim().to_owned();
            }
        }
        let json = serde_json::to_string(&clean)?;
        let now = Utc::now().to_rfc3339();
        let conn = self.lock_conn();
        conn.execute(
            "INSERT INTO kanban_board_settings (board, settings_json, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(board) DO UPDATE SET settings_json = excluded.settings_json,
                                              updated_at = excluded.updated_at",
            params![clean.board, json, now],
        )?;
        Ok(clean)
    }

    pub fn find_kanban_task_by_branch(&self, branch: &str) -> Result<Option<KanbanTask>, DbError> {
        let trimmed = branch.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let leaf = trimmed.strip_prefix("hespa/").unwrap_or(trimmed);
        if leaf.is_empty() || leaf.contains('/') || leaf.contains('\\') || leaf.contains("..") {
            return Ok(None);
        }
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(
            "SELECT id, worktree_path
             FROM kanban_tasks
             WHERE worktree_path IS NOT NULL
             ORDER BY updated_at DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (id_str, wt_path) = row?;
            let path_leaf = std::path::Path::new(&wt_path)
                .file_name()
                .and_then(|n| n.to_str());
            if path_leaf == Some(leaf)
                && let Ok(tid) = Uuid::parse_str(&id_str)
            {
                return Ok(Some(get_kanban_task_inner(&conn, tid)?));
            }
        }
        Ok(None)
    }

    pub fn find_kanban_task_by_pr_url(&self, pr_url: &str) -> Result<Option<KanbanTask>, DbError> {
        let needle = pr_url.trim().trim_end_matches('/');
        if needle.is_empty() {
            return Ok(None);
        }
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(
            "SELECT id, pr_url
             FROM kanban_tasks
             WHERE pr_url IS NOT NULL
             ORDER BY updated_at DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (id_str, existing_url) = row?;
            if existing_url
                .trim()
                .trim_end_matches('/')
                .eq_ignore_ascii_case(needle)
                && let Ok(tid) = Uuid::parse_str(&id_str)
            {
                return Ok(Some(get_kanban_task_inner(&conn, tid)?));
            }
        }
        Ok(None)
    }

    pub fn add_kanban_comment(
        &self,
        task_id: Uuid,
        author: &str,
        body: &str,
    ) -> Result<KanbanComment, DbError> {
        let clean_body = body.trim();
        if clean_body.is_empty() {
            return Err(DbError::InvalidInput(
                "kanban comment body cannot be empty".to_owned(),
            ));
        }
        let clean_author = author.trim();
        let final_author = if clean_author.is_empty() {
            "user"
        } else {
            clean_author
        };

        let now = Utc::now();
        let ts = now.to_rfc3339();
        let conn = self.lock_conn();
        let tx = conn.unchecked_transaction()?;
        let _ = get_kanban_task_inner(&tx, task_id)?;
        tx.execute(
            "INSERT INTO kanban_comments (task_id, author, body, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![task_id.to_string(), final_author, clean_body, ts],
        )?;
        let id = tx.last_insert_rowid();
        let _ = tx.execute(
            "UPDATE kanban_tasks SET updated_at = ?1 WHERE id = ?2",
            params![ts, task_id.to_string()],
        );
        tx.commit()?;

        Ok(KanbanComment {
            id,
            task_id,
            author: final_author.to_owned(),
            body: clean_body.to_owned(),
            created_at: now,
        })
    }

    pub fn list_kanban_comments(&self, task_id: Uuid) -> Result<Vec<KanbanComment>, DbError> {
        let conn = self.lock_conn();
        let _ = get_kanban_task_inner(&conn, task_id)?;
        let mut stmt = conn.prepare(
            "SELECT id, task_id, author, body, created_at
             FROM kanban_comments
             WHERE task_id = ?1
             ORDER BY id ASC",
        )?;
        let rows = stmt.query_map(params![task_id.to_string()], row_to_kanban_comment)?;
        let mut comments = Vec::new();
        for row in rows {
            comments.push(row?);
        }
        Ok(comments)
    }

    pub fn delete_kanban_task(&self, task_id: Uuid) -> Result<(), DbError> {
        let conn = self.lock_conn();
        let affected = conn.execute(
            "DELETE FROM kanban_tasks WHERE id = ?1",
            params![task_id.to_string()],
        )?;
        if affected == 0 {
            return Err(DbError::KanbanTaskNotFound(task_id));
        }
        Ok(())
    }

    pub fn count_open_kanban_tasks(&self) -> Result<usize, DbError> {
        let conn = self.lock_conn();
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM kanban_tasks WHERE status NOT IN ('done', 'archived')",
            [],
            |row| row.get(0),
        )?;
        Ok(usize::try_from(count.max(0)).unwrap_or(0))
    }

    /// Promotes every `Todo` task (optionally restricted to `board`) whose `parent_ids`
    /// are all `Done` to `Ready`, returning the promoted tasks.
    pub fn promote_ready_kanban_tasks(
        &self,
        board: Option<&str>,
    ) -> Result<Vec<KanbanTask>, DbError> {
        let conn = self.lock_conn();
        let tx = conn.unchecked_transaction()?;

        let mut done_ids: HashSet<Uuid> = HashSet::new();
        {
            let mut stmt = tx.prepare("SELECT id FROM kanban_tasks WHERE status = 'done'")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            for row in rows {
                if let Ok(id) = Uuid::parse_str(&row?) {
                    done_ids.insert(id);
                }
            }
        }

        let links = load_all_kanban_links(&tx)?;
        let board_filter = board.map(str::trim).filter(|s| !s.is_empty());

        let mut todo_ids: Vec<Uuid> = Vec::new();
        if let Some(b) = board_filter {
            let mut stmt =
                tx.prepare("SELECT id FROM kanban_tasks WHERE status = 'todo' AND board = ?1")?;
            let rows = stmt.query_map(params![b], |r| r.get::<_, String>(0))?;
            for row in rows {
                if let Ok(id) = Uuid::parse_str(&row?) {
                    todo_ids.push(id);
                }
            }
        } else {
            let mut stmt = tx.prepare("SELECT id FROM kanban_tasks WHERE status = 'todo'")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            for row in rows {
                if let Ok(id) = Uuid::parse_str(&row?) {
                    todo_ids.push(id);
                }
            }
        }

        let now_str = Utc::now().to_rfc3339();
        let mut promoted = Vec::new();
        for tid in todo_ids {
            let parents = links.get(&tid).map(Vec::as_slice).unwrap_or(&[]);
            if parents.iter().all(|pid| done_ids.contains(pid)) {
                tx.execute(
                    "UPDATE kanban_tasks SET status = 'ready', updated_at = ?1 WHERE id = ?2",
                    params![now_str, tid.to_string()],
                )?;
                promoted.push(get_kanban_task_inner(&tx, tid)?);
            }
        }

        tx.commit()?;
        Ok(promoted)
    }
}

pub(super) fn normalize_board_name(board: &str) -> String {
    let trimmed = board.trim();
    if trimmed.is_empty() {
        DEFAULT_KANBAN_BOARD.to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn load_all_kanban_links(conn: &Connection) -> Result<HashMap<Uuid, Vec<Uuid>>, DbError> {
    let mut map: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    let mut stmt =
        conn.prepare("SELECT task_id, parent_id FROM kanban_links ORDER BY parent_id ASC")?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    for row in rows {
        let (tid_str, pid_str) = row?;
        if let (Ok(tid), Ok(pid)) = (Uuid::parse_str(&tid_str), Uuid::parse_str(&pid_str)) {
            map.entry(tid).or_default().push(pid);
        }
    }
    Ok(map)
}

/// Inserts one task (with its parent links) inside `tx`; `extra_parents` are batch
/// siblings created in the same transaction.
fn insert_kanban_task_tx(
    tx: &Connection,
    spec: &CreateKanbanSpec,
    status: KanbanStatus,
    extra_parents: &[Uuid],
) -> Result<Uuid, DbError> {
    let title = spec.title.trim();
    if title.is_empty() {
        return Err(DbError::InvalidInput(
            "kanban task title cannot be empty".to_owned(),
        ));
    }
    let board = spec
        .board
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_KANBAN_BOARD)
        .to_owned();
    let quality_gate_cmd = spec
        .quality_gate_cmd
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let mut unique_parents = Vec::with_capacity(spec.parent_ids.len() + extra_parents.len());
    for &pid in spec.parent_ids.iter().chain(extra_parents) {
        if !unique_parents.contains(&pid) {
            unique_parents.push(pid);
        }
    }
    // Verify all parent tasks exist before linking.
    for &pid in &unique_parents {
        let exists: bool = tx
            .query_row(
                "SELECT 1 FROM kanban_tasks WHERE id = ?1",
                params![pid.to_string()],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false);
        if !exists {
            return Err(DbError::KanbanTaskNotFound(pid));
        }
    }

    let task_id = Uuid::new_v4();
    let ws_mode_json = serde_json::to_string(&spec.workspace_mode)?;
    let ts = Utc::now().to_rfc3339();
    tx.execute(
        "INSERT INTO kanban_tasks (
            id, board, title, body, status, assignee_bot_id, reviewer_bot_id,
            workspace_mode_json, worktree_path, session_id, pr_url, goal_mode,
            quality_gate_cmd, artifacts_json, retries, max_retries, last_error,
            created_at, updated_at, quality_gate_from_agent
         ) VALUES (?1, ?2, ?3, ?4, ?13, ?5, ?6, ?7, NULL, NULL, NULL, ?8, ?9, '[]', 0, ?10, NULL, ?11, ?11, ?12)",
        params![
            task_id.to_string(),
            board,
            title,
            spec.body,
            spec.assignee_bot_id.map(|u| u.to_string()),
            spec.reviewer_bot_id.map(|u| u.to_string()),
            ws_mode_json,
            i64::from(spec.goal_mode),
            quality_gate_cmd,
            i64::from(DEFAULT_KANBAN_MAX_RETRIES),
            ts,
            i64::from(spec.quality_gate_from_agent && quality_gate_cmd.is_some()),
            status.as_str(),
        ],
    )?;
    for &pid in &unique_parents {
        tx.execute(
            "INSERT OR IGNORE INTO kanban_links (task_id, parent_id) VALUES (?1, ?2)",
            params![task_id.to_string(), pid.to_string()],
        )?;
    }
    Ok(task_id)
}

fn get_kanban_task_inner(conn: &Connection, task_id: Uuid) -> Result<KanbanTask, DbError> {
    let mut task = conn
        .query_row(
            "SELECT id, board, title, body, status, assignee_bot_id, reviewer_bot_id,
                    workspace_mode_json, worktree_path, session_id, pr_url, goal_mode,
                    quality_gate_cmd, artifacts_json, retries, max_retries, last_error,
                    created_at, updated_at, ship_json
             FROM kanban_tasks WHERE id = ?1",
            params![task_id.to_string()],
            row_to_kanban_task,
        )
        .optional()?
        .ok_or(DbError::KanbanTaskNotFound(task_id))?;

    let mut stmt = conn
        .prepare("SELECT parent_id FROM kanban_links WHERE task_id = ?1 ORDER BY parent_id ASC")?;
    let rows = stmt.query_map(params![task_id.to_string()], |r| r.get::<_, String>(0))?;
    let mut parents = Vec::new();
    for row in rows {
        if let Ok(pid) = Uuid::parse_str(&row?) {
            parents.push(pid);
        }
    }
    task.parent_ids = parents;
    Ok(task)
}

pub(super) fn row_to_kanban_task(row: &rusqlite::Row<'_>) -> rusqlite::Result<KanbanTask> {
    let id_str: String = row.get(0)?;
    let board: String = row.get(1)?;
    let title: String = row.get(2)?;
    let body: String = row.get(3)?;
    let status_str: String = row.get(4)?;
    let assignee_str: Option<String> = row.get(5)?;
    let reviewer_str: Option<String> = row.get(6)?;
    let ws_mode_json: String = row.get(7)?;
    let worktree_path: Option<String> = row.get(8)?;
    let session_str: Option<String> = row.get(9)?;
    let pr_url: Option<String> = row.get(10)?;
    let goal_mode_i64: i64 = row.get(11)?;
    let quality_gate_cmd: Option<String> = row.get(12)?;
    let artifacts_json: String = row.get(13)?;
    let retries_i64: i64 = row.get(14)?;
    let max_retries_i64: i64 = row.get(15)?;
    let last_error: Option<String> = row.get(16)?;
    let created_str: String = row.get(17)?;
    let updated_str: String = row.get(18)?;
    let ship_json: Option<String> = row.get(19)?;

    Ok(KanbanTask {
        id: Uuid::parse_str(&id_str).unwrap_or_else(|_| Uuid::nil()),
        board,
        title,
        body,
        status: KanbanStatus::parse_str(&status_str),
        assignee_bot_id: assignee_str.and_then(|s| Uuid::parse_str(&s).ok()),
        reviewer_bot_id: reviewer_str.and_then(|s| Uuid::parse_str(&s).ok()),
        workspace_mode: serde_json::from_str::<KanbanWorkspaceMode>(&ws_mode_json)
            .unwrap_or_default(),
        worktree_path,
        session_id: session_str.and_then(|s| Uuid::parse_str(&s).ok()),
        pr_url,
        goal_mode: goal_mode_i64 != 0,
        quality_gate_cmd,
        parent_ids: Vec::new(),
        artifacts: serde_json::from_str::<Vec<String>>(&artifacts_json).unwrap_or_default(),
        retries: u32::try_from(retries_i64.max(0)).unwrap_or(0),
        max_retries: u32::try_from(max_retries_i64.max(0)).unwrap_or(DEFAULT_KANBAN_MAX_RETRIES),
        last_error,
        ship: ship_json
            .as_deref()
            .and_then(|raw| serde_json::from_str::<KanbanShipState>(raw).ok())
            .unwrap_or_default(),
        created_at: parse_rfc3339_or_now(&created_str),
        updated_at: parse_rfc3339_or_now(&updated_str),
    })
}

fn row_to_kanban_comment(row: &rusqlite::Row<'_>) -> rusqlite::Result<KanbanComment> {
    let id: i64 = row.get(0)?;
    let task_id_str: String = row.get(1)?;
    let author: String = row.get(2)?;
    let body: String = row.get(3)?;
    let created_str: String = row.get(4)?;

    Ok(KanbanComment {
        id,
        task_id: Uuid::parse_str(&task_id_str).unwrap_or_else(|_| Uuid::nil()),
        author,
        body,
        created_at: parse_rfc3339_or_now(&created_str),
    })
}
