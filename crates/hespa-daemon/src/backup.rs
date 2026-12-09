//! Consistent SQLite snapshots of `hespa.db` and `memory.db`.
//!
//! Every database snapshot uses SQLite's online `VACUUM INTO`, never a raw file copy,
//! so a snapshot is always a single self-contained database file that already includes
//! all committed WAL frames. While the daemon runs it owns both databases and serves
//! snapshots over the `backup_databases` WebSocket request; without a daemon the CLI
//! may call [`snapshot_databases_offline`] directly after taking the data-dir lock.

use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};

use chrono::Utc;
use uuid::Uuid;

/// SQLite database files that make up Hespa's persistent state, in snapshot order.
pub const DATABASE_FILES: &[&str] = &["hespa.db", "memory.db"];

/// Name of the per-data-dir lock file held by a running daemon.
pub const LOCK_FILE_NAME: &str = "daemon.lock";

/// Directory (inside `<data_dir>`) that holds daemon-made snapshots.
pub const BACKUPS_DIR_NAME: &str = "backups";

/// Tries to take the exclusive data-dir lock a running daemon holds.
///
/// Returns `Ok(Some(lock))` when no daemon owns `data_dir` (keep the handle alive for
/// as long as the databases must stay daemon-free) and `Ok(None)` when a daemon holds it.
pub fn try_lock_data_dir(data_dir: &Path) -> std::io::Result<Option<File>> {
    fs::create_dir_all(data_dir)?;
    let lock_file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(data_dir.join(LOCK_FILE_NAME))?;
    match lock_file.try_lock() {
        Ok(()) => Ok(Some(lock_file)),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(err)) => Err(err),
    }
}

/// Writes a consistent `VACUUM INTO` copy of the SQLite database `src` to `dest`.
///
/// The copy is written to a temporary sibling first and renamed into place, so `dest`
/// is either the complete snapshot or untouched.
pub fn vacuum_sqlite_file(src: &Path, dest: &Path) -> Result<(), String> {
    let conn = rusqlite::Connection::open(src)
        .map_err(|e| format!("failed opening `{}`: {e}", src.display()))?;
    conn.execute_batch("PRAGMA busy_timeout = 5000;")
        .map_err(|e| format!("failed configuring `{}`: {e}", src.display()))?;
    vacuum_into(&conn, dest)
}

/// Runs `VACUUM INTO` on an already open connection, atomically replacing `dest`.
pub fn vacuum_into(conn: &rusqlite::Connection, dest: &Path) -> Result<(), String> {
    if let Some(parent) = dest.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed creating `{}`: {e}", parent.display()))?;
    }
    let file_name = dest
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("invalid backup destination `{}`", dest.display()))?;
    let tmp_path = dest.with_file_name(format!(".{file_name}.tmp.{}", Uuid::new_v4().simple()));
    let tmp_str = tmp_path
        .to_str()
        .ok_or_else(|| "backup path is not valid UTF-8".to_owned())?;
    if let Err(err) = conn.execute("VACUUM INTO ?1", rusqlite::params![tmp_str]) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("VACUUM INTO `{}` failed: {err}", dest.display()));
    }
    if let Err(err) = fs::rename(&tmp_path, dest) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "failed moving snapshot to `{}`: {err}",
            dest.display()
        ));
    }
    Ok(())
}

/// Snapshots every existing database of `data_dir` into `dest_dir` via `VACUUM INTO`.
///
/// Only call this while no daemon owns `data_dir` (see [`try_lock_data_dir`]); with a
/// running daemon use the `backup_databases` WebSocket request instead. Returns the
/// file names written.
pub fn snapshot_databases_offline(data_dir: &Path, dest_dir: &Path) -> Result<Vec<String>, String> {
    fs::create_dir_all(dest_dir)
        .map_err(|e| format!("failed creating `{}`: {e}", dest_dir.display()))?;
    let mut written = Vec::new();
    for name in DATABASE_FILES {
        let src = data_dir.join(name);
        if src.is_file() {
            vacuum_sqlite_file(&src, &dest_dir.join(name))
                .map_err(|e| format!("failed backing up {name}: {e}"))?;
            written.push((*name).to_owned());
        }
    }
    Ok(written)
}

/// Verifies that `path` is a healthy SQLite database (`PRAGMA quick_check`) and folds
/// any sibling `-wal` into the main file, so the file is self-contained afterwards.
///
/// Only call this on files no daemon has open (e.g. a staged restore copy).
pub fn verify_database(path: &Path) -> Result<(), String> {
    let conn = rusqlite::Connection::open(path)
        .map_err(|e| format!("failed opening `{}`: {e}", path.display()))?;
    let verdict: String = conn
        .query_row("PRAGMA quick_check", [], |row| row.get(0))
        .map_err(|e| {
            format!(
                "`{}` is not a readable SQLite database: {e}",
                path.display()
            )
        })?;
    if verdict != "ok" {
        return Err(format!(
            "`{}` failed integrity check: {verdict}",
            path.display()
        ));
    }
    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
        .map_err(|e| format!("failed checkpointing `{}`: {e}", path.display()))?;
    conn.close()
        .map_err(|(_, e)| format!("failed closing `{}`: {e}", path.display()))?;
    Ok(())
}

/// Retention for Hespa-managed snapshot directories inside `<data_dir>/backups/`:
/// `(name prefix, newest directories kept)`. Groups are disjoint (`pre-migrate-v` does
/// not match `pre-migrate-memory-v`). Any other entry there (for example user-configured
/// auto-backup `auto-*` directories, which have their own `keep_last`) is never touched,
/// and neither are user-chosen `hespa backup` destinations or `undo-restore-*` points.
pub const BACKUP_RETENTION: &[(&str, usize)] = &[
    ("pre-migrate-v", 5),
    ("pre-migrate-memory-v", 5),
    ("online-", 10),
    ("pre-update-v", 3),
];

/// Applies [`BACKUP_RETENTION`] to `<data_dir>/backups/`, deleting the oldest directories
/// of each group beyond its limit (oldest by modification time, then by name). Returns
/// the number of removed directories; failures to remove are logged, never fatal.
pub fn prune_managed_backups(data_dir: &Path) -> usize {
    let root = data_dir.join(BACKUPS_DIR_NAME);
    let Ok(entries) = fs::read_dir(&root) else {
        return 0;
    };
    let mut dirs: Vec<(String, std::time::SystemTime, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
        dirs.push((name, mtime, entry.path()));
    }

    let mut removed = 0usize;
    for (prefix, keep) in BACKUP_RETENTION {
        let mut group: Vec<&(String, std::time::SystemTime, PathBuf)> = dirs
            .iter()
            .filter(|(name, _, _)| name.starts_with(prefix))
            .collect();
        if group.len() <= *keep {
            continue;
        }
        // Newest first.
        group.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0.cmp(&a.0)));
        for (_, _, path) in group.into_iter().skip(*keep) {
            match fs::remove_dir_all(path) {
                Ok(()) => removed += 1,
                Err(err) => tracing::warn!(
                    path = %path.display(),
                    error = %err,
                    "failed pruning old backup directory"
                ),
            }
        }
    }
    removed
}

/// Returns a fresh, not yet existing directory `<root>/<prefix>-<UTC timestamp>[-NN]`.
pub fn unique_timestamped_dir(root: &Path, prefix: &str) -> PathBuf {
    let ts = Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
    let first = root.join(format!("{prefix}-{ts}"));
    if !first.exists() {
        return first;
    }
    let mut idx = 1u32;
    loop {
        let candidate = root.join(format!("{prefix}-{ts}-{idx:02}"));
        if !candidate.exists() {
            return candidate;
        }
        idx = idx.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_dir_lock_is_exclusive_while_held() {
        let tmp = tempfile::tempdir().unwrap();
        let first = try_lock_data_dir(tmp.path()).unwrap();
        assert!(first.is_some());
        assert!(try_lock_data_dir(tmp.path()).unwrap().is_none());
        drop(first);
        assert!(try_lock_data_dir(tmp.path()).unwrap().is_some());
    }

    #[test]
    fn running_store_holds_the_data_dir_lock() {
        let tmp = tempfile::tempdir().unwrap();
        let store = crate::db::Store::open(tmp.path()).unwrap();
        assert!(try_lock_data_dir(tmp.path()).unwrap().is_none());
        drop(store);
        assert!(try_lock_data_dir(tmp.path()).unwrap().is_some());
    }

    #[test]
    fn offline_snapshot_includes_uncheckpointed_wal_frames() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        fs::create_dir_all(&data).unwrap();
        // Keep a writer open so committed rows stay in `-wal` (no checkpoint on close).
        let conn = rusqlite::Connection::open(data.join("memory.db")).unwrap();
        conn.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;
             CREATE TABLE t (v INTEGER); INSERT INTO t VALUES (1), (2), (3);",
        )
        .unwrap();
        assert!(data.join("memory.db-wal").is_file());

        let dest = tmp.path().join("snap");
        let files = snapshot_databases_offline(&data, &dest).unwrap();
        assert_eq!(files, vec!["memory.db".to_owned()]);
        assert!(!dest.join("memory.db-wal").exists());
        drop(conn);

        let copy = rusqlite::Connection::open(dest.join("memory.db")).unwrap();
        let n: i64 = copy
            .query_row("SELECT count(*) FROM t", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 3);
    }

    #[test]
    fn offline_snapshot_surfaces_corrupt_database_errors() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("hespa.db"), b"definitely not sqlite").unwrap();
        let err = snapshot_databases_offline(tmp.path(), &tmp.path().join("snap")).unwrap_err();
        assert!(err.contains("hespa.db"), "{err}");
    }

    #[test]
    fn prune_keeps_newest_per_group_and_ignores_foreign_entries() {
        use std::time::{Duration, SystemTime};

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join(BACKUPS_DIR_NAME);
        let base = SystemTime::now() - Duration::from_secs(10_000);
        let mk = |name: &str, age_rank: u64| {
            let dir = root.join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("hespa.db"), b"x").unwrap();
            File::open(&dir)
                .unwrap()
                .set_modified(base + Duration::from_secs(age_rank * 10))
                .unwrap();
        };
        // Version order deliberately disagrees with age order.
        for i in 0..8u64 {
            mk(&format!("pre-migrate-v{}-20260101T0000{i:02}Z", 20 - i), i);
            mk(&format!("pre-migrate-memory-v{i}-20260101T0000{i:02}Z"), i);
            mk(&format!("pre-update-v0.{}.0", 9 - i), i);
        }
        for i in 0..13u64 {
            mk(&format!("online-20260101T0000{i:02}Z"), i);
        }
        for i in 0..4u64 {
            mk(&format!("auto-2026010{i}-000000"), i);
        }
        fs::write(root.join("pre-update-note.txt"), b"file, not a dir").unwrap();

        let removed = prune_managed_backups(tmp.path());
        assert_eq!(removed, 3 + 3 + 5 + 3);

        let names: Vec<String> = fs::read_dir(&root)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        let count = |p: &str| names.iter().filter(|n| n.starts_with(p)).count();
        assert_eq!(count("pre-migrate-v"), 5);
        assert_eq!(count("pre-migrate-memory-v"), 5);
        assert_eq!(count("online-"), 10);
        assert_eq!(count("pre-update-v"), 3);
        assert_eq!(count("auto-"), 4, "foreign groups are untouched");
        assert!(names.contains(&"pre-update-note.txt".to_owned()));
        // The newest (by time) survive, regardless of the version in the name.
        assert!(names.contains(&"pre-migrate-v13-20260101T000007Z".to_owned()));
        assert!(!names.contains(&"pre-migrate-v20-20260101T000000Z".to_owned()));
        assert!(names.contains(&"pre-update-v0.2.0".to_owned()));
        assert!(!names.contains(&"pre-update-v0.9.0".to_owned()));

        // Idempotent, and a missing backups dir is fine.
        assert_eq!(prune_managed_backups(tmp.path()), 0);
        assert_eq!(prune_managed_backups(&tmp.path().join("nope")), 0);
    }

    #[test]
    fn unique_timestamped_dir_never_reuses_an_existing_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let a = unique_timestamped_dir(tmp.path(), "x");
        fs::create_dir_all(&a).unwrap();
        let b = unique_timestamped_dir(tmp.path(), "x");
        assert_ne!(a, b);
    }

    fn integrity_ok(path: &Path) -> bool {
        let conn = rusqlite::Connection::open(path).unwrap();
        let res: String = conn
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))
            .unwrap();
        res == "ok"
    }

    #[tokio::test]
    async fn websocket_backup_snapshots_both_databases_while_sessions_write() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::Duration;

        use futures_util::{SinkExt, StreamExt};
        use hespa_engine::replay::ReplayEngineFactory;
        use hespa_proto::{
            AuthMode, ClientFrame, CreateBotSpec, EngineKind, EpistemicState, EventPayload,
            PROTOCOL_VERSION, PermissionMode, ReasoningEffort, RememberFactSpec, ServerFrame,
        };
        use tokio_tungstenite::tungstenite::Message;

        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(crate::db::Store::open(tmp.path()).unwrap());
        let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
        let mgr = crate::manager::SessionManager::new(
            Arc::clone(&store),
            engine,
            None,
            "test".to_owned(),
        );
        let (bot, main) = mgr
            .create_bot(&CreateBotSpec {
                acp: None,
                name: "writer".to_owned(),
                engine: EngineKind::ClaudeCode,
                workspace_path: tmp.path().join("ws").to_string_lossy().into_owned(),
                persona: "Writes a lot".to_owned(),
                model: None,
                effort: ReasoningEffort::Default,
                auth_mode: AuthMode::Subscription,
                permissions: PermissionMode::BypassPermissions,
            })
            .unwrap();

        // Concurrent writers: session events into hespa.db and facts into memory.db.
        let stop = Arc::new(AtomicBool::new(false));
        let writer = {
            let stop = Arc::clone(&stop);
            let store = Arc::clone(&store);
            let mgr = Arc::clone(&mgr);
            std::thread::spawn(move || {
                let mut i = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    store
                        .append_event(
                            main.id,
                            bot.id,
                            EventPayload::SystemNotice {
                                message: format!("tick {i}"),
                            },
                        )
                        .unwrap();
                    mgr.remember_memory(&RememberFactSpec {
                        bot_id: Some(bot.id),
                        subject: format!("item{i}"),
                        predicate: "state".to_owned(),
                        object: format!("v{i}"),
                        valid_from: None,
                        source_session_id: None,
                        source_seq: None,
                        epistemic: EpistemicState::Confirmed,
                        base_salience: None,
                    })
                    .unwrap();
                    i += 1;
                }
                i
            })
        };

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let router = crate::server::build_router(Arc::clone(&mgr));
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws"))
            .await
            .unwrap();
        let send =
            |frame: &ClientFrame| Message::Text(serde_json::to_string(frame).unwrap().into());
        ws.send(send(&ClientFrame::Hello {
            protocol_version: PROTOCOL_VERSION,
            client_name: "backup-test".to_owned(),
            client_version: "0.0.0".to_owned(),
            features: Vec::new(),
        }))
        .await
        .unwrap();

        let mut snapshots = Vec::new();
        for _ in 0..3 {
            tokio::time::sleep(Duration::from_millis(30)).await;
            ws.send(send(&ClientFrame::BackupDatabases)).await.unwrap();
            let reply = loop {
                let msg = tokio::time::timeout(Duration::from_secs(20), ws.next())
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
                if let Message::Text(txt) = msg {
                    let frame: ServerFrame = serde_json::from_str(txt.as_str()).unwrap();
                    match frame {
                        ServerFrame::DatabasesBackedUp { dir, files } => break (dir, files),
                        ServerFrame::Error { code, message } => panic!("{code}: {message}"),
                        _ => {}
                    }
                }
            };
            snapshots.push(reply);
        }
        stop.store(true, Ordering::Relaxed);
        let written = writer.join().unwrap();
        assert!(written > 0);

        for (dir, files) in &snapshots {
            let dir = PathBuf::from(dir);
            assert!(
                dir.starts_with(tmp.path().join(BACKUPS_DIR_NAME)),
                "{}",
                dir.display()
            );
            assert_eq!(files, &vec!["hespa.db".to_owned(), "memory.db".to_owned()]);
            for f in files {
                assert!(integrity_ok(&dir.join(f)), "{f} snapshot is corrupt");
                assert!(!dir.join(format!("{f}-wal")).exists());
            }
        }
        // Snapshots are monotonic: a later snapshot never has fewer rows.
        let count = |dir: &str, db: &str, sql: &str| -> i64 {
            rusqlite::Connection::open(Path::new(dir).join(db))
                .unwrap()
                .query_row(sql, [], |r| r.get(0))
                .unwrap()
        };
        let events: Vec<i64> = snapshots
            .iter()
            .map(|(d, _)| count(d, "hespa.db", "SELECT count(*) FROM events"))
            .collect();
        let facts: Vec<i64> = snapshots
            .iter()
            .map(|(d, _)| count(d, "memory.db", "SELECT count(*) FROM memory_facts"))
            .collect();
        assert!(events.windows(2).all(|w| w[0] <= w[1]), "{events:?}");
        assert!(facts.windows(2).all(|w| w[0] <= w[1]), "{facts:?}");
    }
}
