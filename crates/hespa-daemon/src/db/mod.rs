//! Single-owner hardened SQLite store with WAL, FULLFSYNC, FTS5, and exclusive
//! data-directory locking via stdlib `File::try_lock`.

mod attendance;
mod audit;
mod autopilot;
mod bots;
mod channel_chats;
mod cockpit;
mod engine_quota;
mod evolution;
mod goals;
mod hooks;
pub mod hub;
mod identity;
mod jobs;
mod kanban;
mod migrations;
mod persona_file;
mod plans;
mod retention;
mod rooms;
mod sessions;
pub use sessions::{AroundWindow, TailWindow};
#[cfg(test)]
mod paging_tests;
#[cfg(test)]
mod tests;
mod trust;
mod user_core;
mod v04;

use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::{DateTime, Utc};
use hespa_proto::{Attachment, InboxMode};
use rusqlite::Connection;
use thiserror::Error;
use uuid::Uuid;

pub use autopilot::ParkedJobRunRow;
pub use bots::{BotUpdate, persona_filename};
pub use channel_chats::MAX_CHANNEL_CHATS;
pub(crate) use jobs::normalize_schedule_spec;
pub use kanban::{CreateKanbanSpec, UpdateKanbanPatch};
pub(crate) use persona_file::is_unmanaged_persona_text;
pub use persona_file::{PERSONA_END, PERSONA_START};
pub use retention::{DbPageStats, SessionPrune};
pub(crate) use user_core::all_persona_filenames;
pub use user_core::{USER_CORE_END, USER_CORE_START};

/// Hard maximum size in bytes for `shared/USER.md`.
pub const USER_CORE_MAX_BYTES: usize = 4096;

/// Hard maximum size in bytes for per-job persistent scratchpads (64 KiB).
pub const JOB_SCRATCH_MAX_BYTES: usize = 64 * 1024;

#[derive(Debug, Error)]
pub enum DbError {
    #[error("data directory `{0}` is already locked by another hespa daemon")]
    AlreadyLocked(PathBuf),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("SQLite error: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("bot not found: {0}")]
    BotNotFound(Uuid),
    #[error("session not found: {0}")]
    SessionNotFound(Uuid),
    #[error("job not found: {0}")]
    JobNotFound(Uuid),
    #[error("job run not found: {0}")]
    JobRunNotFound(Uuid),
    #[error("postfach item not found: {0}")]
    PostfachNotFound(Uuid),
    #[error("proposal not found: {0}")]
    ProposalNotFound(Uuid),
    #[error("proposal already resolved: {0}")]
    ProposalAlreadyResolved(Uuid),
    #[error("library item not found: {0}")]
    LibraryItemNotFound(Uuid),
    #[error("host not found: {0}")]
    HostNotFound(Uuid),
    #[error("room not found: {0}")]
    RoomNotFound(Uuid),
    #[error("room with name `{0}` already exists")]
    DuplicateRoomName(String),
    #[error("checkpoint not found: {0}")]
    CheckpointNotFound(Uuid),
    #[error("goal not found for session: {0}")]
    GoalNotFound(Uuid),
    #[error("loop not found for session: {0}")]
    LoopNotFound(Uuid),
    #[error("kanban task not found: {0}")]
    KanbanTaskNotFound(Uuid),
    #[error("hook not found: {0}")]
    HookNotFound(String),
    #[error("deliverable not found: {0}")]
    DeliverableNotFound(String),
    #[error("bot with name `{0}` already exists")]
    DuplicateBotName(String),
    #[error("invalid schedule: {0}")]
    InvalidSchedule(String),
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error(
        "shared/USER.md budget exceeded ({current} + {addition} > {limit} bytes); trim USER.md before approving"
    )]
    UserCoreBudgetExceeded {
        current: usize,
        addition: usize,
        limit: usize,
    },
    #[error("pairing code not found or expired: {0}")]
    PairingCodeNotFound(String),
    #[error("evolution candidate not found: {0}")]
    EvolutionCandidateNotFound(Uuid),
    #[error("evolution campaign not found: {0}")]
    EvolutionCampaignNotFound(Uuid),
    #[error("evolution variant not found: {0}")]
    EvolutionVariantNotFound(Uuid),
    #[error("rate limit exceeded: {0}")]
    RateLimited(String),
    #[error("database schema version {found} is newer than supported version {supported}")]
    SchemaTooNew { found: i64, supported: i64 },
    #[error("schema migration to version {version} failed and was rolled back: {source}")]
    Migration {
        version: i64,
        #[source]
        source: rusqlite::Error,
    },
    #[error(
        "pre-migration backup of schema version {version} failed, refusing to migrate (free disk space or fix permissions of `<data_dir>/backups`): {message}"
    )]
    PreMigrationBackup { version: i64, message: String },
}

/// Durable inbox entry stored before engine dispatch.
#[derive(Debug, Clone)]
pub struct InboxItem {
    pub id: i64,
    pub session_id: Uuid,
    pub delivery_id: Uuid,
    pub text: String,
    pub mode: InboxMode,
    pub attachments: Vec<Attachment>,
}

/// Single-owner SQLite store guarded by an OS file lock.
#[derive(Debug)]
pub struct Store {
    /// Held for the lifetime of the store so no second daemon can touch this DB.
    _lock_file: File,
    data_dir: PathBuf,
    conn: Mutex<Connection>,
}

impl Store {
    /// Opens (and initializes/migrates) the SQLite store inside `data_dir`.
    pub fn open(data_dir: &Path) -> Result<Self, DbError> {
        fs::create_dir_all(data_dir)?;

        let lock_path = data_dir.join("daemon.lock");
        let lock_file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)?;
        lock_file
            .try_lock()
            .map_err(|_| DbError::AlreadyLocked(data_dir.to_path_buf()))?;

        let db_path = data_dir.join("hespa.db");
        let conn = Connection::open(&db_path)?;

        // SQLite hardening checklist.
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = FULL;
            PRAGMA foreign_keys = ON;
            PRAGMA busy_timeout = 5000;
            ",
        )?;
        #[cfg(target_os = "macos")]
        {
            conn.execute_batch("PRAGMA checkpoint_fullfsync = ON;")?;
        }

        // New databases use incremental auto-vacuum so maintenance can return freed pages
        // to the file system in small steps. The WAL switch above already wrote the file
        // header, so the mode takes effect with a (still instant) VACUUM of the empty file.
        let fresh: i64 = conn.query_row(
            "SELECT (SELECT user_version FROM pragma_user_version) = 0
                AND NOT EXISTS (SELECT 1 FROM sqlite_master)",
            [],
            |row| row.get(0),
        )?;
        if fresh != 0 {
            conn.execute_batch("PRAGMA auto_vacuum = INCREMENTAL; VACUUM;")?;
        }

        migrations::migrate(&conn, &db_path)?;

        // Boot recovery of crashed 'running' turns, session statuses, and orphaned
        // Kanban tasks is performed by `Store::recover_interrupted_on_boot()` during
        // `SessionManager::new` so interrupted sessions receive a clean SystemNotice
        // and crashed prompts are never blindly re-dispatched.

        // Ensure shared user core exists (stays strictly concise and user-owned).
        let shared_dir = data_dir.join("shared");
        fs::create_dir_all(&shared_dir)?;
        let user_md = shared_dir.join("USER.md");
        if !user_md.exists() {
            fs::write(
                &user_md,
                "# User Core (shared across Hespa bots)\n\n\
                 - Keep this file concise (under 4 KB). Hespa copies it into every bot's persona file.\n\
                 - Add stable preferences, communication style, and high-level context here.\n",
            )?;
        }

        Ok(Self {
            _lock_file: lock_file,
            data_dir: data_dir.to_path_buf(),
            conn: Mutex::new(conn),
        })
    }

    /// Test-only [`Store::open`] for reopening a data dir whose previous `Store` was just
    /// dropped. Dropping releases the lock, but a child process that a concurrently running
    /// test forks at that moment shares the lock file's descriptor until its `exec` closes it,
    /// so an immediate reopen can briefly see `AlreadyLocked`. Retries for up to 5 s;
    /// production locking is unchanged.
    #[cfg(test)]
    pub(crate) fn reopen_after_drop(data_dir: &Path) -> Result<Self, DbError> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            match Self::open(data_dir) {
                Err(DbError::AlreadyLocked(_)) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                other => return other,
            }
        }
    }

    /// Test-only raw connection access for setting up fixtures from other modules.
    #[cfg(test)]
    pub(crate) fn test_conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.lock_conn()
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn runtime_dir(&self) -> PathBuf {
        self.data_dir.join("run")
    }

    pub fn shared_user_md_path(&self) -> PathBuf {
        self.data_dir.join("shared").join("USER.md")
    }

    /// Creates a consistent, atomic online SQLite backup at `dest` using `VACUUM INTO`.
    /// Safe while the daemon is live and handling concurrent reads/writes under WAL mode.
    pub fn backup_to(&self, dest: &Path) -> Result<(), DbError> {
        if let Some(parent) = dest.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }

        let file_name = dest
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                DbError::InvalidInput(format!("invalid backup destination `{}`", dest.display()))
            })?;
        let tmp_name = format!(".{file_name}.tmp.{}", Uuid::new_v4().simple());
        let tmp_path = dest.with_file_name(tmp_name);
        let tmp_str = tmp_path.to_str().ok_or_else(|| {
            DbError::InvalidInput("backup destination path is not valid UTF-8".to_owned())
        })?;

        let result = {
            let conn = self.lock_conn();
            conn.execute("VACUUM INTO ?1", rusqlite::params![tmp_str])
        };

        if let Err(err) = result {
            let _ = fs::remove_file(&tmp_path);
            return Err(DbError::Sql(err));
        }

        if let Err(err) = fs::rename(&tmp_path, dest) {
            let _ = fs::remove_file(&tmp_path);
            return Err(DbError::Io(err));
        }
        Ok(())
    }

    pub(super) fn lock_conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        match self.conn.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}

pub(super) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub(super) fn parse_rfc3339_or_now(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s)
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now())
}

pub(super) fn parse_opt_rfc3339(s: Option<String>) -> Option<DateTime<Utc>> {
    s.and_then(|raw| DateTime::parse_from_rfc3339(&raw).ok())
        .map(|dt| dt.with_timezone(&Utc))
}
