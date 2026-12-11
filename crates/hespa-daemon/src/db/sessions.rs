//! Session lifecycle, durable event log, FTS5 history search, durable inbox,
//! and Git turn checkpoints (`/rewind`).

use chrono::{DateTime, Utc};
use hespa_proto::{
    Attachment, Checkpoint, ContextUsage, EventPayload, InboxMode, ParkKind, ReviewDraft,
    SearchHit, Session, SessionEvent, SessionKind, SessionPark, SessionStatus,
};
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

use super::{DbError, InboxItem, Store, parse_rfc3339_or_now};

/// A tail window of a session's history (see [`Store::tail_events`]).
#[derive(Debug, Clone, PartialEq)]
pub struct TailWindow {
    pub events: Vec<SessionEvent>,
    /// Lowest seq in `events`, or `after_seq + 1` when it is empty.
    pub start_seq: i64,
    pub has_older: bool,
    /// Events between `after_seq` and `start_seq` were skipped.
    pub reset: bool,
    /// The latest `session_init` before `start_seq` (at most one event).
    pub context: Vec<SessionEvent>,
}

/// A window of a session's history around a seq (see [`Store::events_around`]).
#[derive(Debug, Clone, PartialEq)]
pub struct AroundWindow {
    pub events: Vec<SessionEvent>,
    /// Lowest seq in `events`, or the requested seq when it is empty.
    pub start_seq: i64,
    pub has_older: bool,
    /// Durable events after the last one in `events` exist.
    pub has_newer: bool,
    /// The latest `session_init` before `start_seq` (at most one event).
    pub context: Vec<SessionEvent>,
}

/// `(interrupted (session_id, bot_id) pairs, running Kanban task ids)` found at boot.
pub type BootRecoveryRows = (Vec<(Uuid, Uuid)>, Vec<Uuid>);

impl Store {
    pub fn list_sessions(&self, bot_id: Uuid) -> Result<Vec<Session>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(
            "SELECT id, bot_id, kind, engine_session_id, title, status, parent_id, worktree_path, unread_count, last_seq, pinned, archived, created_at, updated_at, context_used_tokens, context_window_tokens, parked_until, park_kind, park_reason
             FROM sessions WHERE bot_id = ?1
             ORDER BY
               CASE WHEN kind = 'main' THEN 0 ELSE 1 END,
               archived ASC,
               pinned DESC,
               CASE WHEN status IN ('running', 'waiting_permission') THEN 0 ELSE 1 END,
               CASE WHEN unread_count > 0 THEN 0 ELSE 1 END,
               updated_at DESC",
        )?;
        let rows = stmt.query_map(params![bot_id.to_string()], row_to_session)?;
        let mut sessions = Vec::new();
        for row in rows {
            sessions.push(row?);
        }
        Ok(sessions)
    }

    pub fn get_session(&self, session_id: Uuid) -> Result<Session, DbError> {
        let conn = self.lock_conn();
        conn.query_row(
            "SELECT id, bot_id, kind, engine_session_id, title, status, parent_id, worktree_path, unread_count, last_seq, pinned, archived, created_at, updated_at, context_used_tokens, context_window_tokens, parked_until, park_kind, park_reason
             FROM sessions WHERE id = ?1",
            params![session_id.to_string()],
            row_to_session,
        )
        .optional()?
        .ok_or(DbError::SessionNotFound(session_id))
    }

    /// Renames a thread/session cleanly (rejecting empty titles).
    pub fn rename_session(&self, session_id: Uuid, title: &str) -> Result<Session, DbError> {
        let clean = title.trim();
        if clean.is_empty() {
            return Err(DbError::InvalidInput(
                "session title cannot be empty".to_owned(),
            ));
        }
        let now = Utc::now().to_rfc3339();
        {
            let conn = self.lock_conn();
            let changed = conn.execute(
                "UPDATE sessions SET title = ?1, updated_at = ?2 WHERE id = ?3",
                params![clean, now, session_id.to_string()],
            )?;
            if changed == 0 {
                return Err(DbError::SessionNotFound(session_id));
            }
        }
        self.get_session(session_id)
    }

    /// Pins or unpins a thread at the top of its bot's sidebar list.
    pub fn set_session_pinned(&self, session_id: Uuid, pinned: bool) -> Result<Session, DbError> {
        {
            let conn = self.lock_conn();
            let changed = conn.execute(
                "UPDATE sessions SET pinned = ?1 WHERE id = ?2",
                params![i64::from(pinned), session_id.to_string()],
            )?;
            if changed == 0 {
                return Err(DbError::SessionNotFound(session_id));
            }
        }
        self.get_session(session_id)
    }

    /// Archives or unarchives a non-main thread (automatically clears `pinned` when archiving).
    pub fn set_session_archived(
        &self,
        session_id: Uuid,
        archived: bool,
    ) -> Result<Session, DbError> {
        let existing = self.get_session(session_id)?;
        if existing.kind == SessionKind::Main && archived {
            return Err(DbError::InvalidInput(
                "cannot archive a bot's Main session".to_owned(),
            ));
        }
        {
            let conn = self.lock_conn();
            if archived {
                conn.execute(
                    "UPDATE sessions SET archived = 1, pinned = 0 WHERE id = ?1",
                    params![session_id.to_string()],
                )?;
            } else {
                conn.execute(
                    "UPDATE sessions SET archived = 0 WHERE id = ?1",
                    params![session_id.to_string()],
                )?;
            }
        }
        self.get_session(session_id)
    }

    /// Permanently deletes a non-main thread and its FTS index entries. Returns `(bot_id, session_id)`.
    pub fn delete_session(&self, session_id: Uuid) -> Result<(Uuid, Uuid), DbError> {
        let existing = self.get_session(session_id)?;
        if existing.kind == SessionKind::Main {
            return Err(DbError::InvalidInput(
                "cannot delete a bot's Main session (use /clear instead)".to_owned(),
            ));
        }
        let sid_str = session_id.to_string();
        let conn = self.lock_conn();
        let _ = conn.execute(
            "DELETE FROM events_fts WHERE session_id = ?1",
            params![&sid_str],
        );
        let _ = conn.execute(
            "UPDATE kanban_tasks SET session_id = NULL WHERE session_id = ?1",
            params![&sid_str],
        );
        let deleted = conn.execute("DELETE FROM sessions WHERE id = ?1", params![&sid_str])?;
        if deleted == 0 {
            return Err(DbError::SessionNotFound(session_id));
        }
        Ok((existing.bot_id, session_id))
    }

    pub fn create_thread(&self, bot_id: Uuid, title: &str) -> Result<Session, DbError> {
        self.create_thread_with_worktree(bot_id, title, None)
    }

    pub fn create_thread_with_worktree(
        &self,
        bot_id: Uuid,
        title: &str,
        worktree_path: Option<&str>,
    ) -> Result<Session, DbError> {
        self.create_thread_with_id_and_worktree(Uuid::new_v4(), bot_id, title, worktree_path)
    }

    pub fn create_thread_with_id_and_worktree(
        &self,
        id: Uuid,
        bot_id: Uuid,
        title: &str,
        worktree_path: Option<&str>,
    ) -> Result<Session, DbError> {
        // Verify bot exists and find its main session as parent.
        let _ = self.get_bot(bot_id)?;
        let sessions = self.list_sessions(bot_id)?;
        let parent_id = sessions
            .iter()
            .find(|s| s.kind == SessionKind::Main)
            .map(|s| s.id);

        let now = Utc::now();
        let wt = worktree_path
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let thread = Session {
            context: None,
            id,
            bot_id,
            kind: SessionKind::Thread,
            engine_session_id: Uuid::new_v4(),
            title: title.trim().to_owned(),
            status: SessionStatus::Idle,
            parent_id,
            worktree_path: wt,
            unread_count: 0,
            parked: None,
            last_seq: 0,
            pinned: false,
            archived: false,
            created_at: now,
            updated_at: now,
        };

        let conn = self.lock_conn();
        conn.execute(
            "INSERT INTO sessions (id, bot_id, kind, engine_session_id, title, status, parent_id, worktree_path, unread_count, last_seq, engine_started, pinned, archived, created_at, updated_at)
             VALUES (?1, ?2, 'thread', ?3, ?4, 'idle', ?5, ?6, 0, 0, 0, 0, 0, ?7, ?7)",
            params![
                thread.id.to_string(),
                thread.bot_id.to_string(),
                thread.engine_session_id.to_string(),
                thread.title,
                thread.parent_id.map(|u| u.to_string()),
                thread.worktree_path,
                now.to_rfc3339(),
            ],
        )?;
        Ok(thread)
    }

    /// Creates a new thread forked from an existing session's engine conversation.
    pub fn create_forked_session(
        &self,
        parent_session_id: Uuid,
        title: &str,
    ) -> Result<Session, DbError> {
        let parent = self.get_session(parent_session_id)?;
        let now = Utc::now();
        let clean_title = title.trim();
        let final_title = if clean_title.is_empty() {
            format!("Fork of {}", parent.title)
        } else {
            clean_title.to_owned()
        };

        let forked = Session {
            context: None,
            id: Uuid::new_v4(),
            bot_id: parent.bot_id,
            kind: SessionKind::Thread,
            engine_session_id: Uuid::new_v4(),
            title: final_title,
            status: SessionStatus::Idle,
            parent_id: Some(parent.id),
            worktree_path: parent.worktree_path.clone(),
            unread_count: 0,
            parked: None,
            last_seq: 0,
            pinned: false,
            archived: false,
            created_at: now,
            updated_at: now,
        };

        let conn = self.lock_conn();
        conn.execute(
            "INSERT INTO sessions (id, bot_id, kind, engine_session_id, title, status, parent_id, worktree_path, fork_from_engine_session_id, unread_count, last_seq, engine_started, pinned, archived, created_at, updated_at)
             VALUES (?1, ?2, 'thread', ?3, ?4, 'idle', ?5, ?6, ?7, 0, 0, 0, 0, 0, ?8, ?8)",
            params![
                forked.id.to_string(),
                forked.bot_id.to_string(),
                forked.engine_session_id.to_string(),
                forked.title,
                forked.parent_id.map(|u| u.to_string()),
                forked.worktree_path,
                parent.engine_session_id.to_string(),
                now.to_rfc3339(),
            ],
        )?;
        Ok(forked)
    }

    /// Creates a thread forked from `parent_session_id` at event `at_seq`: it copies the
    /// parent's events up to and including `at_seq` (keeping their sequence numbers and
    /// search index) and starts a fresh engine conversation (no native engine fork, which
    /// would also carry the later messages). `fork_context` is handed to the engine with
    /// the fork's first message (see [`Self::take_fork_context`]).
    pub fn create_forked_session_at(
        &self,
        parent_session_id: Uuid,
        title: &str,
        at_seq: i64,
        fork_context: &str,
    ) -> Result<Session, DbError> {
        let parent = self.get_session(parent_session_id)?;
        let now = Utc::now();
        let now_str = now.to_rfc3339();
        let clean_title = title.trim();
        let final_title = if clean_title.is_empty() {
            format!("Fork of {} at #{at_seq}", parent.title)
        } else {
            clean_title.to_owned()
        };
        let mut forked = Session {
            context: None,
            id: Uuid::new_v4(),
            bot_id: parent.bot_id,
            kind: SessionKind::Thread,
            engine_session_id: Uuid::new_v4(),
            title: final_title,
            status: SessionStatus::Idle,
            parent_id: Some(parent.id),
            worktree_path: parent.worktree_path.clone(),
            unread_count: 0,
            parked: None,
            last_seq: 0,
            pinned: false,
            archived: false,
            created_at: now,
            updated_at: now,
        };
        let new_id = forked.id.to_string();
        let parent_id = parent.id.to_string();

        let conn = self.lock_conn();
        let tx = conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO sessions (id, bot_id, kind, engine_session_id, title, status, parent_id, worktree_path, fork_context, unread_count, last_seq, engine_started, pinned, archived, created_at, updated_at)
             VALUES (?1, ?2, 'thread', ?3, ?4, 'idle', ?5, ?6, ?7, 0, 0, 0, 0, 0, ?8, ?8)",
            params![
                new_id,
                forked.bot_id.to_string(),
                forked.engine_session_id.to_string(),
                forked.title,
                parent_id,
                forked.worktree_path,
                fork_context,
                now_str,
            ],
        )?;
        tx.execute(
            "INSERT INTO events (session_id, seq, ts, payload_json, event_kind)
             SELECT ?1, seq, ts, payload_json, event_kind FROM events
              WHERE session_id = ?2 AND seq <= ?3 ORDER BY seq",
            params![new_id, parent_id, at_seq],
        )?;
        tx.execute(
            "INSERT INTO events_fts (session_id, bot_id, seq, ts, content)
             SELECT ?1, bot_id, seq, ts, content FROM events_fts
              WHERE session_id = ?2 AND seq <= ?3",
            params![new_id, parent_id, at_seq],
        )?;
        let last_seq: i64 = tx.query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM events WHERE session_id = ?1",
            params![new_id],
            |row| row.get(0),
        )?;
        tx.execute(
            "UPDATE sessions SET last_seq = ?1 WHERE id = ?2",
            params![last_seq, new_id],
        )?;
        tx.commit()?;
        forked.last_seq = last_seq;
        Ok(forked)
    }

    /// The conversation a "fork from here" thread still has to hand to its engine, if any.
    pub fn fork_context(&self, session_id: Uuid) -> Result<Option<String>, DbError> {
        let conn = self.lock_conn();
        let raw: Option<String> = conn
            .query_row(
                "SELECT fork_context FROM sessions WHERE id = ?1",
                params![session_id.to_string()],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(DbError::SessionNotFound(session_id))?;
        Ok(raw.filter(|s| !s.trim().is_empty()))
    }

    /// Clears the fork context once it reached the engine.
    pub fn clear_fork_context(&self, session_id: Uuid) -> Result<(), DbError> {
        let conn = self.lock_conn();
        conn.execute(
            "UPDATE sessions SET fork_context = NULL WHERE id = ?1",
            params![session_id.to_string()],
        )?;
        Ok(())
    }

    /// The unsent diff review of a session (empty when there is none).
    pub fn review_draft(&self, session_id: Uuid) -> Result<ReviewDraft, DbError> {
        let conn = self.lock_conn();
        let raw: Option<String> = conn
            .query_row(
                "SELECT draft_json FROM review_drafts WHERE session_id = ?1",
                params![session_id.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        Ok(raw.map_or_else(ReviewDraft::default, |json| {
            crate::config_validate::parse_stored_or_default(
                "hespa.db",
                &format!("review_drafts.{session_id}"),
                &json,
            )
        }))
    }

    /// Stores the unsent diff review of a session (an empty draft deletes it) and
    /// returns it as stored (with `updated_at`).
    pub fn save_review_draft(
        &self,
        session_id: Uuid,
        draft: &ReviewDraft,
    ) -> Result<ReviewDraft, DbError> {
        let _ = self.get_session(session_id)?;
        let conn = self.lock_conn();
        if draft.is_empty() {
            conn.execute(
                "DELETE FROM review_drafts WHERE session_id = ?1",
                params![session_id.to_string()],
            )?;
            return Ok(ReviewDraft::default());
        }
        let now = Utc::now();
        let stored = ReviewDraft {
            updated_at: Some(now),
            ..draft.clone()
        };
        conn.execute(
            "INSERT INTO review_drafts (session_id, draft_json, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(session_id) DO UPDATE SET draft_json = excluded.draft_json, updated_at = excluded.updated_at",
            params![
                session_id.to_string(),
                serde_json::to_string(&stored)?,
                now.to_rfc3339()
            ],
        )?;
        Ok(stored)
    }

    pub fn fork_from_engine_session_id(&self, session_id: Uuid) -> Result<Option<Uuid>, DbError> {
        let conn = self.lock_conn();
        let raw: Option<String> = conn
            .query_row(
                "SELECT fork_from_engine_session_id FROM sessions WHERE id = ?1",
                params![session_id.to_string()],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(DbError::SessionNotFound(session_id))?;
        Ok(raw.and_then(|s| Uuid::parse_str(&s).ok()))
    }

    pub fn is_engine_started(&self, session_id: Uuid) -> Result<bool, DbError> {
        let conn = self.lock_conn();
        let flag: i64 = conn
            .query_row(
                "SELECT engine_started FROM sessions WHERE id = ?1",
                params![session_id.to_string()],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(DbError::SessionNotFound(session_id))?;
        Ok(flag != 0)
    }

    pub fn mark_engine_started(&self, session_id: Uuid) -> Result<(), DbError> {
        let conn = self.lock_conn();
        conn.execute(
            "UPDATE sessions SET engine_started = 1 WHERE id = ?1",
            params![session_id.to_string()],
        )?;
        Ok(())
    }

    /// Rotates `engine_session_id`, resets `engine_started = 0` (and clears any
    /// stale `fork_from_engine_session_id`), updates `updated_at`, and returns
    /// the refreshed `Session`.
    pub fn reset_session_engine_context(&self, session_id: Uuid) -> Result<Session, DbError> {
        let new_engine_session_id = Uuid::new_v4();
        let now = Utc::now().to_rfc3339();
        let affected = {
            let conn = self.lock_conn();
            conn.execute(
                "UPDATE sessions
                 SET engine_session_id = ?1,
                     engine_started = 0,
                     fork_from_engine_session_id = NULL,
                     context_used_tokens = NULL,
                     context_window_tokens = NULL,
                     updated_at = ?2
                 WHERE id = ?3",
                params![
                    new_engine_session_id.to_string(),
                    now,
                    session_id.to_string()
                ],
            )?
        };
        if affected == 0 {
            return Err(DbError::SessionNotFound(session_id));
        }
        self.get_session(session_id)
    }

    /// Stores the latest context-window fill of a session (`None` clears it). Leaves
    /// `updated_at` untouched so the meter never reorders the sidebar.
    pub fn update_session_context(
        &self,
        session_id: Uuid,
        context: Option<ContextUsage>,
    ) -> Result<Session, DbError> {
        let to_i64 = |n: u64| i64::try_from(n).unwrap_or(i64::MAX);
        let affected = {
            let conn = self.lock_conn();
            conn.execute(
                "UPDATE sessions SET context_used_tokens = ?1, context_window_tokens = ?2 WHERE id = ?3",
                params![
                    context.map(|c| to_i64(c.used_tokens)),
                    context.map(|c| to_i64(c.window_tokens)),
                    session_id.to_string()
                ],
            )?
        };
        if affected == 0 {
            return Err(DbError::SessionNotFound(session_id));
        }
        self.get_session(session_id)
    }

    pub fn update_session_status(
        &self,
        session_id: Uuid,
        status: SessionStatus,
    ) -> Result<Session, DbError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.lock_conn();
        conn.execute(
            "UPDATE sessions SET status = ?1, updated_at = ?2 WHERE id = ?3",
            params![status.as_str(), now, session_id.to_string()],
        )?;
        drop(conn);
        self.get_session(session_id)
    }

    pub fn increment_unread(&self, session_id: Uuid) -> Result<Session, DbError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.lock_conn();
        conn.execute(
            "UPDATE sessions SET unread_count = unread_count + 1, updated_at = ?1 WHERE id = ?2",
            params![now, session_id.to_string()],
        )?;
        drop(conn);
        self.get_session(session_id)
    }

    pub fn mark_read(&self, session_id: Uuid) -> Result<Session, DbError> {
        let conn = self.lock_conn();
        conn.execute(
            "UPDATE sessions SET unread_count = 0 WHERE id = ?1",
            params![session_id.to_string()],
        )?;
        drop(conn);
        self.get_session(session_id)
    }

    pub fn clear_session_worktree(&self, session_id: Uuid) -> Result<Session, DbError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.lock_conn();
        conn.execute(
            "UPDATE sessions SET worktree_path = NULL, updated_at = ?1 WHERE id = ?2",
            params![now, session_id.to_string()],
        )?;
        drop(conn);
        self.get_session(session_id)
    }

    /// Appends a durable event with a monotonic per-session sequence number and
    /// indexes searchable text in FTS5 atomically.
    pub fn append_event(
        &self,
        session_id: Uuid,
        bot_id: Uuid,
        payload: EventPayload,
    ) -> Result<SessionEvent, DbError> {
        let now = Utc::now();
        let now_str = now.to_rfc3339();
        let sid_str = session_id.to_string();
        let payload_json = serde_json::to_string(&payload)?;
        let event_kind = event_payload_kind(&payload);
        let searchable = payload.searchable_text();

        let conn = self.lock_conn();
        let tx = conn.unchecked_transaction()?;
        let (next_seq, session_bot_id): (i64, String) = tx
            .query_row(
                "SELECT last_seq + 1, bot_id FROM sessions WHERE id = ?1",
                params![sid_str],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or(DbError::SessionNotFound(session_id))?;

        tx.execute(
            "INSERT INTO events (session_id, seq, ts, payload_json, event_kind) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![sid_str, next_seq, now_str, payload_json, event_kind],
        )?;
        // Daily usage totals behind the Quota view (kept when history is pruned).
        if let EventPayload::TurnComplete { usage, .. } = &payload {
            use super::retention::to_i64;
            tx.execute(
                "INSERT INTO usage_daily (bot_id, day, turns, cost_usd, input_tokens, output_tokens,
                                          cache_read_tokens, cache_creation_tokens)
                 VALUES (?1, ?2, 1, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT (bot_id, day) DO UPDATE SET
                    turns = turns + 1,
                    cost_usd = cost_usd + excluded.cost_usd,
                    input_tokens = input_tokens + excluded.input_tokens,
                    output_tokens = output_tokens + excluded.output_tokens,
                    cache_read_tokens = cache_read_tokens + excluded.cache_read_tokens,
                    cache_creation_tokens = cache_creation_tokens + excluded.cache_creation_tokens",
                params![
                    session_bot_id,
                    now.format("%Y-%m-%d").to_string(),
                    usage.cost_usd,
                    to_i64(usage.input_tokens),
                    to_i64(usage.output_tokens),
                    to_i64(usage.cache_read_tokens),
                    to_i64(usage.cache_creation_tokens),
                ],
            )?;
        }
        tx.execute(
            "UPDATE sessions SET last_seq = ?1, updated_at = ?2 WHERE id = ?3",
            params![next_seq, now_str, sid_str],
        )?;

        if let Some(content) = searchable
            && !content.trim().is_empty()
        {
            tx.execute(
                "INSERT INTO events_fts (session_id, bot_id, seq, ts, content) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![sid_str, bot_id.to_string(), next_seq, now_str, content],
            )?;
        }

        tx.commit()?;

        Ok(SessionEvent {
            seq: next_seq,
            session_id,
            ts: now,
            payload,
        })
    }

    /// Returns all durable events strictly after `after_seq` in ascending order.
    pub fn replay_events(
        &self,
        session_id: Uuid,
        after_seq: i64,
    ) -> Result<Vec<SessionEvent>, DbError> {
        let conn = self.lock_conn();
        query_events(&conn, session_id, after_seq.saturating_add(1), i64::MAX)
    }

    /// The newest durable events after `after_seq`: about `tail` of them, widened back to
    /// the `user_message` that opened their turn (looking at most `tail` events further),
    /// so a window rarely starts in the middle of a turn. Every query walks the
    /// `(session_id, seq)` index from the newest end.
    pub fn tail_events(
        &self,
        session_id: Uuid,
        after_seq: i64,
        tail: u32,
    ) -> Result<TailWindow, DbError> {
        let sid = session_id.to_string();
        let conn = self.lock_conn();
        let cutoff: Option<i64> = if tail == 0 {
            // No events wanted: the window starts after the newest one.
            conn.query_row(
                "SELECT MAX(seq) FROM events WHERE session_id = ?1 AND seq > ?2",
                params![sid, after_seq],
                |row| row.get::<_, Option<i64>>(0),
            )?
            .map(|newest| newest.saturating_add(1))
        } else {
            conn.query_row(
                "SELECT seq FROM events WHERE session_id = ?1 AND seq > ?2
                 ORDER BY seq DESC LIMIT 1 OFFSET ?3",
                params![sid, after_seq, i64::from(tail) - 1],
                |row| row.get(0),
            )
            .optional()?
        };
        let start_seq = match cutoff {
            // Everything after `after_seq` fits into the window.
            None => after_seq.saturating_add(1),
            Some(cutoff) if tail == 0 => cutoff,
            Some(cutoff) => {
                // `+event_kind` keeps the planner on the (session_id, seq) index.
                let turn_start: Option<i64> = conn.query_row(
                    "SELECT MAX(seq) FROM events
                     WHERE session_id = ?1 AND seq <= ?2 AND seq > ?3
                       AND +event_kind = 'user_message'",
                    params![
                        sid,
                        cutoff,
                        after_seq.max(cutoff.saturating_sub(i64::from(tail)))
                    ],
                    |row| row.get(0),
                )?;
                turn_start.unwrap_or(cutoff)
            }
        };
        let events = query_events(&conn, session_id, start_seq, i64::MAX)?;
        let start_seq = events.first().map_or(start_seq, |e| e.seq);
        let reset = start_seq > after_seq.saturating_add(1)
            && events_exist_between(&conn, &sid, after_seq, start_seq)?;
        let has_older = events_exist_between(&conn, &sid, i64::MIN, start_seq)?;
        let context = if has_older {
            latest_event_of_kind(&conn, session_id, "session_init", start_seq)?
                .into_iter()
                .collect()
        } else {
            Vec::new()
        };
        Ok(TailWindow {
            events,
            start_seq,
            has_older,
            reset,
            context,
        })
    }

    /// A page of durable events older than `before_seq`, ascending: the newest `limit` of
    /// them, extended down to `down_to_seq` when that is lower. Returns the events and
    /// whether even older ones exist.
    pub fn events_before(
        &self,
        session_id: Uuid,
        before_seq: i64,
        limit: u32,
        down_to_seq: Option<i64>,
    ) -> Result<(Vec<SessionEvent>, bool), DbError> {
        let sid = session_id.to_string();
        let conn = self.lock_conn();
        let page_floor: i64 = if limit == 0 {
            before_seq
        } else {
            conn.query_row(
                "SELECT seq FROM events WHERE session_id = ?1 AND seq < ?2
                 ORDER BY seq DESC LIMIT 1 OFFSET ?3",
                params![sid, before_seq, i64::from(limit) - 1],
                |row| row.get(0),
            )
            .optional()?
            .unwrap_or(i64::MIN)
        };
        let floor = down_to_seq.map_or(page_floor, |down| down.min(page_floor));
        let events = query_events(&conn, session_id, floor, before_seq)?;
        let first = events.first().map_or(before_seq.min(floor), |e| e.seq);
        let has_older = events_exist_between(&conn, &sid, i64::MIN, first)?;
        Ok((events, has_older))
    }

    /// A page of durable events newer than `after_seq`, ascending: the oldest `limit` of
    /// them. Returns the events and whether even newer ones exist.
    pub fn events_after(
        &self,
        session_id: Uuid,
        after_seq: i64,
        limit: u32,
    ) -> Result<(Vec<SessionEvent>, bool), DbError> {
        let sid = session_id.to_string();
        let conn = self.lock_conn();
        if limit == 0 {
            let has_newer = events_exist_between(&conn, &sid, after_seq, i64::MAX)?;
            return Ok((Vec::new(), has_newer));
        }
        // The first seq past the page: it exists exactly when newer events follow.
        let page_ceiling: Option<i64> = conn
            .query_row(
                "SELECT seq FROM events WHERE session_id = ?1 AND seq > ?2
                 ORDER BY seq ASC LIMIT 1 OFFSET ?3",
                params![sid, after_seq, i64::from(limit)],
                |row| row.get(0),
            )
            .optional()?;
        let events = query_events(
            &conn,
            session_id,
            after_seq.saturating_add(1),
            page_ceiling.unwrap_or(i64::MAX),
        )?;
        let has_newer = page_ceiling.is_some();
        Ok((events, has_newer))
    }

    /// A window of durable events around `seq`: up to `radius` before it and `radius`
    /// from it on (for jumps to a message outside the loaded history).
    pub fn events_around(
        &self,
        session_id: Uuid,
        seq: i64,
        radius: u32,
    ) -> Result<AroundWindow, DbError> {
        let (mut events, has_older) = self.events_before(session_id, seq, radius, None)?;
        let (newer, has_newer) =
            self.events_after(session_id, seq.saturating_sub(1), radius.max(1))?;
        events.extend(newer);
        let start_seq = events.first().map_or(seq, |e| e.seq);
        let context = if has_older {
            let conn = self.lock_conn();
            latest_event_of_kind(&conn, session_id, "session_init", start_seq)?
                .into_iter()
                .collect()
        } else {
            Vec::new()
        };
        Ok(AroundWindow {
            events,
            start_seq,
            has_older,
            has_newer,
            context,
        })
    }

    /// Inserts an idempotent inbox entry. Returns `Ok(Some(item))` if newly
    /// inserted or `Ok(None)` if `delivery_id` was already recorded.
    pub fn enqueue_inbox(
        &self,
        session_id: Uuid,
        delivery_id: Uuid,
        text: &str,
        mode: InboxMode,
        attachments: &[Attachment],
    ) -> Result<Option<InboxItem>, DbError> {
        let now = Utc::now().to_rfc3339();
        let mode_str = match mode {
            InboxMode::Queue => "queue",
            InboxMode::Steer => "steer",
        };
        let attachments_json = serde_json::to_string(attachments)?;
        let conn = self.lock_conn();
        let affected = conn.execute(
            "INSERT OR IGNORE INTO inbox (session_id, delivery_id, text, mode, attachments_json, status, attempts, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 'pending', 0, ?6)",
            params![
                session_id.to_string(),
                delivery_id.to_string(),
                text,
                mode_str,
                attachments_json,
                now
            ],
        )?;
        if affected == 0 {
            return Ok(None);
        }
        let id = conn.last_insert_rowid();
        Ok(Some(InboxItem {
            id,
            session_id,
            delivery_id,
            text: text.to_owned(),
            mode,
            attachments: attachments.to_vec(),
        }))
    }

    /// Claims the next pending inbox entry for `session_id` atomically.
    pub fn claim_next_inbox(&self, session_id: Uuid) -> Result<Option<InboxItem>, DbError> {
        let conn = self.lock_conn();
        let next: Option<(i64, String, String, String, String)> = conn
            .query_row(
                "SELECT id, delivery_id, text, mode, attachments_json FROM inbox
                 WHERE session_id = ?1 AND status = 'pending'
                 ORDER BY id ASC LIMIT 1",
                params![session_id.to_string()],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .optional()?;

        let Some((id, delivery_str, text, mode_str, attachments_json)) = next else {
            return Ok(None);
        };
        conn.execute(
            "UPDATE inbox SET status = 'running', attempts = attempts + 1 WHERE id = ?1",
            params![id],
        )?;

        let delivery_id = Uuid::parse_str(&delivery_str).unwrap_or_else(|_| Uuid::new_v4());
        let mode = if mode_str == "steer" {
            InboxMode::Steer
        } else {
            InboxMode::Queue
        };
        let attachments: Vec<Attachment> =
            serde_json::from_str(&attachments_json).unwrap_or_default();
        Ok(Some(InboxItem {
            id,
            session_id,
            delivery_id,
            text,
            mode,
            attachments,
        }))
    }

    /// Atomically claims one specific `'pending'` inbox entry (`pending -> running`).
    /// Returns `false` if it was already claimed, e.g. by the inbox pump.
    pub fn claim_inbox_item(&self, inbox_id: i64) -> Result<bool, DbError> {
        let conn = self.lock_conn();
        let affected = conn.execute(
            "UPDATE inbox SET status = 'running', attempts = attempts + 1
             WHERE id = ?1 AND status = 'pending'",
            params![inbox_id],
        )?;
        Ok(affected == 1)
    }

    /// The `delivery_id` of one inbox entry, if it exists.
    pub fn inbox_delivery_id(&self, inbox_id: i64) -> Result<Option<Uuid>, DbError> {
        let conn = self.lock_conn();
        let raw: Option<String> = conn
            .query_row(
                "SELECT delivery_id FROM inbox WHERE id = ?1",
                params![inbox_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(raw.and_then(|s| Uuid::parse_str(&s).ok()))
    }

    /// Status (`pending`/`running`/`done`/`failed`) of the inbox entry for `delivery_id`.
    #[cfg(test)]
    pub(crate) fn inbox_status(&self, delivery_id: Uuid) -> Option<String> {
        let conn = self.lock_conn();
        conn.query_row(
            "SELECT status FROM inbox WHERE delivery_id = ?1",
            params![delivery_id.to_string()],
            |row| row.get(0),
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn complete_inbox(&self, inbox_id: i64, succeeded: bool) -> Result<(), DbError> {
        let status = if succeeded { "done" } else { "failed" };
        let conn = self.lock_conn();
        conn.execute(
            "UPDATE inbox SET status = ?1 WHERE id = ?2",
            params![status, inbox_id],
        )?;
        Ok(())
    }

    /// Marks any `'running'` inbox rows for `session_id` as `'failed'`, returning
    /// the number of rows updated.
    pub fn fail_running_inbox_for_session(&self, session_id: Uuid) -> Result<usize, DbError> {
        let conn = self.lock_conn();
        let affected = conn.execute(
            "UPDATE inbox SET status = 'failed' WHERE session_id = ?1 AND status = 'running'",
            params![session_id.to_string()],
        )?;
        Ok(affected)
    }

    /// Recovers state left in `'running'` (or `'waiting_permission'`) after an unclean
    /// daemon crash/restart:
    /// - Captures distinct `(session_id, bot_id)` pairs that had `'running'` inbox rows.
    /// - Marks those crashed `'running'` inbox rows `'failed'` (leaving truly queued `'pending'`
    ///   rows untouched so follow-up messages still drain cleanly).
    /// - Resets any `'running'` / `'waiting_permission'` sessions back to `'idle'`.
    ///
    /// Kanban tasks left `'running'` are returned untouched: the manager either sends them
    /// a continuation prompt (`[autopilot] resume_after_restart`) or blocks them with
    /// [`Store::block_kanban_after_restart`].
    ///
    /// Returns `(interrupted_sessions, running_kanban_task_ids)`.
    pub fn recover_interrupted_on_boot(&self) -> Result<BootRecoveryRows, DbError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.lock_conn();
        let tx = conn.unchecked_transaction()?;

        let mut interrupted = Vec::new();
        {
            let mut stmt = tx.prepare(
                "SELECT DISTINCT i.session_id, s.bot_id
                 FROM inbox i
                 INNER JOIN sessions s ON s.id = i.session_id
                 WHERE i.status = 'running'",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (sid_str, bid_str) = row?;
                if let (Ok(sid), Ok(bid)) = (Uuid::parse_str(&sid_str), Uuid::parse_str(&bid_str)) {
                    interrupted.push((sid, bid));
                }
            }
        }
        let mut running_kanban = Vec::new();
        {
            let mut stmt =
                tx.prepare("SELECT id FROM kanban_tasks WHERE status = 'running' ORDER BY id")?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            for row in rows {
                if let Ok(id) = Uuid::parse_str(&row?) {
                    running_kanban.push(id);
                }
            }
        }

        tx.execute(
            "UPDATE inbox SET status = 'failed' WHERE status = 'running'",
            [],
        )?;
        tx.execute(
            "UPDATE sessions
             SET status = 'idle', updated_at = ?1
             WHERE status IN ('running', 'waiting_permission')",
            params![now],
        )?;

        tx.commit()?;
        Ok((interrupted, running_kanban))
    }

    /// Moves the given still-`'running'` Kanban tasks to `'blocked'` with an explanatory
    /// `last_error` (restart resume disabled or exhausted). Returns the number blocked.
    pub fn block_kanban_after_restart(
        &self,
        task_ids: &[Uuid],
        reason: &str,
    ) -> Result<usize, DbError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.lock_conn();
        let mut blocked = 0;
        for id in task_ids {
            blocked += conn.execute(
                "UPDATE kanban_tasks
                 SET status = 'blocked', last_error = ?1, updated_at = ?2
                 WHERE id = ?3 AND status = 'running'",
                params![reason, now, id.to_string()],
            )?;
        }
        Ok(blocked)
    }

    /// Returns distinct session IDs that currently have `'pending'` inbox rows,
    /// ordered by earliest row ID.
    pub fn list_sessions_with_pending_inbox(&self) -> Result<Vec<Uuid>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(
            "SELECT session_id
             FROM inbox
             WHERE status = 'pending'
             GROUP BY session_id
             ORDER BY MIN(id) ASC",
        )?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            if let Ok(sid) = Uuid::parse_str(&row?) {
                out.push(sid);
            }
        }
        Ok(out)
    }

    /// Full-text search over persisted events using SQLite FTS5.
    /// Returns verbatim excerpts with source metadata — never LLM synthesis.
    /// Falls back to safely quoted literal terms if raw FTS5 syntax fails.
    pub fn search_history(
        &self,
        query: &str,
        bot_id: Option<Uuid>,
        limit: u32,
    ) -> Result<Vec<SearchHit>, DbError> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.lock_conn();
        let limit_i64 = i64::from(limit.min(100));

        match query_events_fts(&conn, trimmed, bot_id, limit_i64) {
            Ok(hits) => Ok(hits),
            Err(_) => {
                let escaped = quote_fts_terms(trimmed);
                if escaped.is_empty() {
                    return Ok(Vec::new());
                }
                query_events_fts(&conn, &escaped, bot_id, limit_i64)
            }
        }
    }

    // =========================================================================
    // Turn Checkpoints (`/rewind`)
    // =========================================================================

    pub fn create_checkpoint(
        &self,
        session_id: Uuid,
        seq: i64,
        git_head: &str,
        stash_ref: Option<&str>,
        label: &str,
    ) -> Result<Checkpoint, DbError> {
        let _ = self.get_session(session_id)?;
        let now = Utc::now();
        let checkpoint = Checkpoint {
            id: Uuid::new_v4(),
            session_id,
            seq,
            git_head: git_head.trim().to_owned(),
            stash_ref: stash_ref
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            label: label.trim().to_owned(),
            created_at: now,
        };
        let conn = self.lock_conn();
        conn.execute(
            "INSERT INTO checkpoints (id, session_id, seq, git_head, stash_ref, label, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                checkpoint.id.to_string(),
                checkpoint.session_id.to_string(),
                checkpoint.seq,
                checkpoint.git_head,
                checkpoint.stash_ref,
                checkpoint.label,
                checkpoint.created_at.to_rfc3339(),
            ],
        )?;
        Ok(checkpoint)
    }

    pub fn list_checkpoints(&self, session_id: Uuid) -> Result<Vec<Checkpoint>, DbError> {
        let _ = self.get_session(session_id)?;
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(
            "SELECT id, session_id, seq, git_head, stash_ref, label, created_at
             FROM checkpoints
             WHERE session_id = ?1
             ORDER BY created_at DESC, seq DESC",
        )?;
        let rows = stmt.query_map(params![session_id.to_string()], row_to_checkpoint)?;
        let mut cps = Vec::new();
        for row in rows {
            cps.push(row?);
        }
        Ok(cps)
    }

    /// Deletes the session's checkpoints beyond the newest `keep`; returns their ids.
    pub fn prune_checkpoints(&self, session_id: Uuid, keep: usize) -> Result<Vec<Uuid>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(
            "SELECT id FROM checkpoints
             WHERE session_id = ?1
             ORDER BY created_at DESC, seq DESC
             LIMIT -1 OFFSET ?2",
        )?;
        let offset = i64::try_from(keep).unwrap_or(i64::MAX);
        let ids: Vec<String> = stmt
            .query_map(params![session_id.to_string(), offset], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        drop(stmt);
        for id in &ids {
            conn.execute("DELETE FROM checkpoints WHERE id = ?1", params![id])?;
        }
        Ok(ids
            .iter()
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect())
    }

    pub fn get_checkpoint(&self, checkpoint_id: Uuid) -> Result<Checkpoint, DbError> {
        let conn = self.lock_conn();
        conn.query_row(
            "SELECT id, session_id, seq, git_head, stash_ref, label, created_at
             FROM checkpoints
             WHERE id = ?1",
            params![checkpoint_id.to_string()],
            row_to_checkpoint,
        )
        .optional()?
        .ok_or(DbError::CheckpointNotFound(checkpoint_id))
    }
}

/// Durable events with `from_seq <= seq < before_seq`, ascending.
fn query_events(
    conn: &Connection,
    session_id: Uuid,
    from_seq: i64,
    before_seq: i64,
) -> Result<Vec<SessionEvent>, DbError> {
    let mut stmt = conn.prepare_cached(
        "SELECT seq, ts, payload_json FROM events
         WHERE session_id = ?1 AND seq >= ?2 AND seq < ?3
         ORDER BY seq ASC",
    )?;
    let rows = stmt.query_map(
        params![session_id.to_string(), from_seq, before_seq],
        |row| {
            let seq: i64 = row.get(0)?;
            let ts_str: String = row.get(1)?;
            let payload_json: String = row.get(2)?;
            Ok((seq, ts_str, payload_json))
        },
    )?;
    let mut events = Vec::new();
    for row in rows {
        let (seq, ts_str, payload_json) = row?;
        events.push(SessionEvent {
            seq,
            session_id,
            ts: parse_rfc3339_or_now(&ts_str),
            payload: serde_json::from_str(&payload_json)?,
        });
    }
    Ok(events)
}

/// Whether a durable event with `after < seq < before` exists.
fn events_exist_between(
    conn: &Connection,
    sid: &str,
    after: i64,
    before: i64,
) -> Result<bool, DbError> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM events WHERE session_id = ?1 AND seq > ?2 AND seq < ?3 LIMIT 1",
            params![sid, after, before],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

/// The newest durable event of `kind` with `seq < before_seq`.
fn latest_event_of_kind(
    conn: &Connection,
    session_id: Uuid,
    kind: &str,
    before_seq: i64,
) -> Result<Option<SessionEvent>, DbError> {
    let row: Option<(i64, String, String)> = conn
        .query_row(
            "SELECT seq, ts, payload_json FROM events
             WHERE session_id = ?1 AND seq < ?2 AND +event_kind = ?3
             ORDER BY seq DESC LIMIT 1",
            params![session_id.to_string(), before_seq, kind],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    row.map(|(seq, ts_str, payload_json)| {
        Ok(SessionEvent {
            seq,
            session_id,
            ts: parse_rfc3339_or_now(&ts_str),
            payload: serde_json::from_str(&payload_json)?,
        })
    })
    .transpose()
}

fn event_payload_kind(payload: &EventPayload) -> &'static str {
    match payload {
        EventPayload::UserMessage { .. } => "user_message",
        EventPayload::TextDelta { .. } => "text_delta",
        EventPayload::ThinkingDelta { .. } => "thinking_delta",
        EventPayload::AssistantThinking { .. } => "assistant_thinking",
        EventPayload::AssistantText { .. } => "assistant_text",
        EventPayload::ToolCall { .. } => "tool_call",
        EventPayload::ToolResult { .. } => "tool_result",
        EventPayload::PermissionRequest { .. } => "permission_request",
        EventPayload::PermissionDecision { .. } => "permission_decision",
        EventPayload::PermissionCancelled { .. } => "permission_cancelled",
        EventPayload::TurnStarted { .. } => "turn_started",
        EventPayload::SessionInit { .. } => "session_init",
        EventPayload::RateLimit { .. } => "rate_limit",
        EventPayload::BackgroundTasksChanged { .. } => "background_tasks_changed",
        EventPayload::SubagentActivity { .. } => "subagent_activity",
        EventPayload::TaskStarted { .. } => "task_started",
        EventPayload::TaskProgress { .. } => "task_progress",
        EventPayload::TaskFinished { .. } => "task_finished",
        EventPayload::TurnComplete { .. } => "turn_complete",
        EventPayload::Error { .. } => "error",
        EventPayload::SystemNotice { .. } => "system_notice",
        EventPayload::GoalStatusChanged { .. } => "goal_status_changed",
        EventPayload::LoopTick { .. } => "loop_tick",
        EventPayload::Deliverables { .. } => "deliverables",
        EventPayload::ContextUsage { .. } => "context_usage",
        EventPayload::ContextCompacted { .. } => "context_compacted",
        EventPayload::TaskListUpdated { .. } => "task_list_updated",
        EventPayload::ToolImage { .. } => "tool_image",
    }
}

fn query_events_fts(
    conn: &Connection,
    fts_query: &str,
    bot_id: Option<Uuid>,
    limit_i64: i64,
) -> Result<Vec<SearchHit>, DbError> {
    let mut hits = Vec::new();
    if let Some(bid) = bot_id {
        let mut stmt = conn.prepare(
            "SELECT session_id, bot_id, seq, ts, snippet(events_fts, 4, '[', ']', '…', 20)
             FROM events_fts
             WHERE events_fts MATCH ?1 AND bot_id = ?2
             ORDER BY rank LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![fts_query, bid.to_string(), limit_i64], row_to_hit)?;
        for row in rows {
            hits.push(row?);
        }
    } else {
        let mut stmt = conn.prepare(
            "SELECT session_id, bot_id, seq, ts, snippet(events_fts, 4, '[', ']', '…', 20)
             FROM events_fts
             WHERE events_fts MATCH ?1
             ORDER BY rank LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![fts_query, limit_i64], row_to_hit)?;
        for row in rows {
            hits.push(row?);
        }
    }
    Ok(hits)
}

fn quote_fts_terms(query: &str) -> String {
    query
        .split_whitespace()
        .map(|w| w.replace('"', ""))
        .filter(|w| !w.is_empty())
        .map(|w| format!("\"{w}\""))
        .collect::<Vec<_>>()
        .join(" ")
}

fn row_to_session(row: &rusqlite::Row<'_>) -> rusqlite::Result<Session> {
    let id_str: String = row.get(0)?;
    let bot_id_str: String = row.get(1)?;
    let kind_str: String = row.get(2)?;
    let engine_sid_str: String = row.get(3)?;
    let title: String = row.get(4)?;
    let status_str: String = row.get(5)?;
    let parent_str: Option<String> = row.get(6)?;
    let worktree_path: Option<String> = row.get(7)?;
    let unread_i64: i64 = row.get(8)?;
    let last_seq: i64 = row.get(9)?;
    let pinned_i64: i64 = row.get(10)?;
    let archived_i64: i64 = row.get(11)?;
    let created_str: String = row.get(12)?;
    let updated_str: String = row.get(13)?;
    let context_used: Option<i64> = row.get(14)?;
    let context_window: Option<i64> = row.get(15)?;
    let parked_until: Option<String> = row.get(16)?;
    let park_kind: Option<String> = row.get(17)?;
    let park_reason: Option<String> = row.get(18)?;
    let parked = parked_until
        .and_then(|raw| DateTime::parse_from_rfc3339(&raw).ok())
        .map(|until| SessionPark {
            kind: ParkKind::parse_str(park_kind.as_deref().unwrap_or_default()),
            until: until.with_timezone(&Utc),
            reason: park_reason.unwrap_or_default(),
        });
    let context = match (context_used, context_window) {
        (Some(used), Some(window)) => Some(ContextUsage {
            used_tokens: u64::try_from(used.max(0)).unwrap_or(0),
            window_tokens: u64::try_from(window.max(0)).unwrap_or(0),
        }),
        _ => None,
    };

    let kind = if kind_str == "thread" {
        SessionKind::Thread
    } else {
        SessionKind::Main
    };
    let status = match status_str.as_str() {
        "running" => SessionStatus::Running,
        "waiting_permission" => SessionStatus::WaitingPermission,
        "done" => SessionStatus::Done,
        "error" => SessionStatus::Error,
        _ => SessionStatus::Idle,
    };

    Ok(Session {
        context,
        id: Uuid::parse_str(&id_str).unwrap_or_else(|_| Uuid::nil()),
        bot_id: Uuid::parse_str(&bot_id_str).unwrap_or_else(|_| Uuid::nil()),
        kind,
        engine_session_id: Uuid::parse_str(&engine_sid_str).unwrap_or_else(|_| Uuid::nil()),
        title,
        status,
        parent_id: parent_str.and_then(|s| Uuid::parse_str(&s).ok()),
        worktree_path,
        unread_count: u32::try_from(unread_i64.max(0)).unwrap_or(0),
        parked,
        last_seq,
        pinned: pinned_i64 != 0,
        archived: archived_i64 != 0,
        created_at: parse_rfc3339_or_now(&created_str),
        updated_at: parse_rfc3339_or_now(&updated_str),
    })
}

fn row_to_hit(row: &rusqlite::Row<'_>) -> rusqlite::Result<SearchHit> {
    let sid_str: String = row.get(0)?;
    let bid_str: String = row.get(1)?;
    let seq: i64 = row.get(2)?;
    let ts_str: String = row.get(3)?;
    let snippet: String = row.get(4)?;

    Ok(SearchHit {
        session_id: Uuid::parse_str(&sid_str).unwrap_or_else(|_| Uuid::nil()),
        bot_id: Uuid::parse_str(&bid_str).unwrap_or_else(|_| Uuid::nil()),
        seq,
        ts: parse_rfc3339_or_now(&ts_str),
        snippet,
    })
}

fn row_to_checkpoint(row: &rusqlite::Row<'_>) -> rusqlite::Result<Checkpoint> {
    let id_str: String = row.get(0)?;
    let sid_str: String = row.get(1)?;
    let seq: i64 = row.get(2)?;
    let git_head: String = row.get(3)?;
    let stash_ref: Option<String> = row.get(4)?;
    let label: String = row.get(5)?;
    let created_str: String = row.get(6)?;

    Ok(Checkpoint {
        id: Uuid::parse_str(&id_str).unwrap_or_else(|_| Uuid::nil()),
        session_id: Uuid::parse_str(&sid_str).unwrap_or_else(|_| Uuid::nil()),
        seq,
        git_head,
        stash_ref,
        label,
        created_at: parse_rfc3339_or_now(&created_str),
    })
}
