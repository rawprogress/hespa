//! `hespa backup` and `hespa restore`.
//!
//! Databases are never copied as raw files while they may be in use:
//! - With a running daemon (it holds `<data_dir>/daemon.lock`), `hespa backup` asks the
//!   daemon for a consistent `VACUUM INTO` snapshot over the WebSocket API.
//! - Without a daemon, the CLI takes the data-dir lock itself and runs `VACUUM INTO`.
//!
//! `hespa restore` refuses to run underneath a live daemon (unless `--stop-daemon` is
//! passed), keeps holding the data-dir lock while it works, writes a pre-restore undo
//! point first, verifies every restored database before swapping it in, and removes the
//! target's stale `-wal`/`-shm` files so they can never be replayed onto restored data.
//! A daemon it stopped is started again afterwards with the same binary and bind
//! address when those can be read from the running process.

use std::fs::{self, File};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use hespa_daemon::backup::{
    BACKUPS_DIR_NAME, DATABASE_FILES, snapshot_databases_offline, try_lock_data_dir,
    verify_database,
};
use hespa_daemon::tool_images::TOOL_IMAGES_DIR;
use hespa_proto::{ClientFrame, HespaConfig, ServerFrame};
use serde_json::json;

use crate::client::{WsStream, connect_and_hello, recv_frame, send_frame};
use crate::config::save_last_good_backup;

/// Plain (non-database) directories that are part of a snapshot. `tool-images/` holds
/// the files behind Image deliverables in `hespa.db`, so restored history keeps them.
const BACKUP_DIRS: &[&str] = &["shared", "playbooks", TOOL_IMAGES_DIR];

/// Upper bound for a daemon-side snapshot of large databases.
const DAEMON_BACKUP_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// How long `--stop-daemon` waits for the daemon to release the data-dir lock.
const STOP_DAEMON_WAIT: Duration = Duration::from_secs(20);

/// How the databases inside a snapshot were captured (recorded in the manifest).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DbCapture {
    /// `VACUUM INTO` performed by the running daemon.
    Daemon,
    /// `VACUUM INTO` performed by the CLI while holding the data-dir lock.
    Offline,
    /// Byte copy of `*.db` + `*.db-wal` while holding the data-dir lock (undo points).
    RawLocked,
}

impl DbCapture {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Daemon => "daemon-vacuum-into",
            Self::Offline => "offline-vacuum-into",
            Self::RawLocked => "raw-copy-locked",
        }
    }
}

fn is_tar_gz_path(path: &Path) -> bool {
    let lower = path
        .file_name()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    lower.ends_with(".tar.gz") || lower.ends_with(".tgz")
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<usize> {
    if !src.exists() {
        return Ok(0);
    }
    fs::create_dir_all(dst)?;
    let mut count = 0usize;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        if file_type.is_dir() {
            count += copy_dir_recursive(&src_path, &dst_path)?;
        } else if file_type.is_file() {
            fs::copy(&src_path, &dst_path)
                .with_context(|| format!("failed copying {}", src_path.display()))?;
            count += 1;
        }
    }
    Ok(count)
}

fn unix_timestamp_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn remove_if_exists(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err).with_context(|| format!("failed removing {}", path.display())),
    }
}

/// Copies `config.toml`, `shared/`, `playbooks/` and `tool-images/` (no databases) into
/// `dest_dir`.
fn copy_plain_files(data_dir: &Path, config_path: &Path, dest_dir: &Path) -> Result<usize> {
    let mut copied = 0usize;
    if config_path.is_file() {
        fs::copy(config_path, dest_dir.join("config.toml"))
            .with_context(|| format!("failed copying {}", config_path.display()))?;
        copied += 1;
    }
    for dir_name in BACKUP_DIRS {
        let src = data_dir.join(dir_name);
        if src.is_dir() {
            copied += copy_dir_recursive(&src, &dest_dir.join(dir_name))?;
        }
    }
    Ok(copied)
}

fn write_manifest(
    dest_dir: &Path,
    files_copied: usize,
    databases: &[String],
    capture: DbCapture,
) -> Result<()> {
    let manifest = json!({
        "hespa_version": env!("CARGO_PKG_VERSION"),
        "created_at_epoch_secs": unix_timestamp_secs(),
        "files_copied": files_copied,
        "databases": databases,
        "database_capture": capture.as_str(),
    });
    fs::write(
        dest_dir.join("backup-manifest.json"),
        serde_json::to_string_pretty(&manifest)?,
    )?;
    Ok(())
}

/// Offline snapshot: databases via `VACUUM INTO`, plus config, `shared/`, `playbooks/`,
/// `tool-images/`.
///
/// Callers must make sure no daemon owns `data_dir` (hold [`try_lock_data_dir`]).
pub(crate) fn snapshot_to_dir(
    data_dir: &Path,
    config_path: &Path,
    dest_dir: &Path,
) -> Result<usize> {
    fs::create_dir_all(dest_dir)?;
    let databases = snapshot_databases_offline(data_dir, dest_dir).map_err(|e| anyhow!(e))?;
    let files = databases.len() + copy_plain_files(data_dir, config_path, dest_dir)?;
    write_manifest(dest_dir, files, &databases, DbCapture::Offline)?;
    Ok(files)
}

/// Byte-exact undo point: `*.db` and `*.db-wal` are copied as a consistent pair, which
/// is only safe because the caller holds the data-dir lock (no writer can exist). This
/// also preserves databases that are too damaged for `VACUUM INTO`.
fn raw_snapshot_locked(
    _lock: &File,
    data_dir: &Path,
    config_path: &Path,
    dest_dir: &Path,
) -> Result<usize> {
    fs::create_dir_all(dest_dir)?;
    let mut databases = Vec::new();
    let mut files = 0usize;
    for name in DATABASE_FILES {
        let db = data_dir.join(name);
        if !db.is_file() {
            continue;
        }
        fs::copy(&db, dest_dir.join(name))
            .with_context(|| format!("failed copying {}", db.display()))?;
        files += 1;
        let wal = data_dir.join(format!("{name}-wal"));
        if wal.is_file() {
            fs::copy(&wal, dest_dir.join(format!("{name}-wal")))
                .with_context(|| format!("failed copying {}", wal.display()))?;
            files += 1;
        }
        databases.push((*name).to_owned());
    }
    files += copy_plain_files(data_dir, config_path, dest_dir)?;
    write_manifest(dest_dir, files, &databases, DbCapture::RawLocked)?;
    Ok(files)
}

/// Asks the running daemon for a `VACUUM INTO` snapshot of both databases and returns
/// the daemon-chosen snapshot directory plus the database files in it.
pub(crate) async fn request_daemon_db_snapshot(
    ws: &mut WsStream,
) -> Result<(PathBuf, Vec<String>)> {
    send_frame(ws, &ClientFrame::BackupDatabases).await?;
    let wait = async {
        loop {
            match recv_frame(ws).await? {
                ServerFrame::DatabasesBackedUp { dir, files } => {
                    return Ok((PathBuf::from(dir), files));
                }
                ServerFrame::Error { code, message } => {
                    let hint = if code == "request_failed" {
                        ""
                    } else {
                        " (the daemon may be older than this CLI: upgrade it, or stop it and retry)"
                    };
                    bail!("daemon backup failed ({code}): {message}{hint}");
                }
                _ => {}
            }
        }
    };
    tokio::time::timeout(DAEMON_BACKUP_TIMEOUT, wait)
        .await
        .map_err(|_| anyhow!("timed out waiting for the daemon to finish the backup"))?
}

/// Moves a file, falling back to copy + remove across file systems.
fn move_file(src: &Path, dst: &Path) -> Result<()> {
    if fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    fs::copy(src, dst).with_context(|| format!("failed copying {}", src.display()))?;
    fs::remove_file(src).with_context(|| format!("failed removing {}", src.display()))?;
    Ok(())
}

/// Takes the daemon's database snapshot and completes it with the plain files.
async fn snapshot_via_daemon(
    ws_url: &str,
    data_dir: &Path,
    config_path: &Path,
    dest_dir: &Path,
) -> Result<usize> {
    let mut ws = connect_and_hello(ws_url).await.with_context(|| {
        format!(
            "a Hespa daemon owns {} but is not reachable at {ws_url}; pass `--url` for its address or stop it to back up offline",
            data_dir.display()
        )
    })?;
    let (snap_dir, databases) = request_daemon_db_snapshot(&mut ws).await?;

    // The daemon only writes below its own `<data_dir>/backups/`; refuse anything else
    // (e.g. a different daemon answering on this URL).
    let backups_root = fs::canonicalize(data_dir.join(BACKUPS_DIR_NAME)).ok();
    let snap_canon = fs::canonicalize(&snap_dir).ok();
    match (backups_root, snap_canon) {
        (Some(root), Some(snap)) if snap.starts_with(&root) => {}
        _ => bail!(
            "daemon at {ws_url} wrote its snapshot to {}, which is not inside {}; is it serving a different data directory?",
            snap_dir.display(),
            data_dir.display()
        ),
    }

    fs::create_dir_all(dest_dir)?;
    let result = (|| -> Result<usize> {
        for name in &databases {
            if !DATABASE_FILES.contains(&name.as_str()) {
                bail!("daemon returned unexpected snapshot file `{name}`");
            }
            move_file(&snap_dir.join(name), &dest_dir.join(name))?;
        }
        let files = databases.len() + copy_plain_files(data_dir, config_path, dest_dir)?;
        write_manifest(dest_dir, files, &databases, DbCapture::Daemon)?;
        Ok(files)
    })();
    let _ = fs::remove_dir_all(&snap_dir);
    result
}

/// Snapshots `hespa.db`, `memory.db`, `config.toml`, `shared/`, `playbooks/` and
/// `tool-images/` into a
/// directory or `.tar.gz` archive. Uses the running daemon when there is one.
pub async fn run_backup(
    ws_url: &str,
    data_dir: &Path,
    config_path: &Path,
    dest: &Path,
    json_output: bool,
) -> Result<()> {
    if !data_dir.is_dir() {
        bail!("Hespa data directory {} does not exist", data_dir.display());
    }
    let archive = is_tar_gz_path(dest);
    let stage_dir = if archive {
        std::env::temp_dir().join(format!("hespa-backup-stage-{}", uuid::Uuid::new_v4()))
    } else {
        dest.to_path_buf()
    };

    let snapshot = async {
        let lock = try_lock_data_dir(data_dir).with_context(|| {
            format!("failed checking the daemon lock in {}", data_dir.display())
        })?;
        match lock {
            Some(lock) => {
                let files = snapshot_to_dir(data_dir, config_path, &stage_dir)?;
                drop(lock);
                Ok::<_, anyhow::Error>((files, DbCapture::Offline))
            }
            None => {
                let files = snapshot_via_daemon(ws_url, data_dir, config_path, &stage_dir).await?;
                Ok((files, DbCapture::Daemon))
            }
        }
    };
    let (files_copied, capture) = match snapshot.await {
        Ok(v) => v,
        Err(err) => {
            if archive {
                let _ = fs::remove_dir_all(&stage_dir);
            }
            return Err(err.context("backup failed"));
        }
    };

    if archive {
        if let Some(parent) = dest.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let status = Command::new("tar")
            .arg("-czf")
            .arg(dest)
            .arg("-C")
            .arg(&stage_dir)
            .arg(".")
            .status()
            .context("failed invoking `tar` to build backup archive");
        let _ = fs::remove_dir_all(&stage_dir);
        let status = status?;
        if !status.success() {
            bail!("`tar -czf` failed with status {status}");
        }
    }

    if json_output {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "destination": dest.display().to_string(),
                "files_copied": files_copied,
                "database_capture": capture.as_str(),
            }))?
        );
    } else {
        let via = match capture {
            DbCapture::Daemon => "via running daemon",
            _ => "offline",
        };
        println!(
            "Backup complete ({files_copied} files, databases {via}) -> {}",
            dest.display()
        );
    }
    Ok(())
}

/// What is known about a daemon `--stop-daemon` stopped, used to start it again.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct StoppedDaemon {
    /// Binary the daemon ran from, if it could be determined.
    pub exe: Option<PathBuf>,
    /// `--bind` address the daemon was started with, if any.
    pub bind: Option<SocketAddr>,
    /// `--pin-claude` value the daemon was started with, if any.
    pub pin_claude: Option<String>,
}

/// Context needed to start a stopped daemon again after a restore.
#[derive(Debug, Clone, Copy)]
pub struct DaemonRestart<'a> {
    /// Bind address a daemon without explicit `--bind` uses (`daemon_bind`).
    pub default_bind: Option<SocketAddr>,
    pub cfg: &'a HespaConfig,
    pub claude_bin: &'a str,
}

/// Extracts the binary, `--bind`, and `--pin-claude` from a daemon command line
/// (`ps -o args=` output). Binary paths containing spaces are not recognized.
fn parse_daemon_command_line(args: &str) -> StoppedDaemon {
    let tokens: Vec<&str> = args.split_whitespace().collect();
    let flag_value = |flag: &str| -> Option<&str> {
        tokens.iter().enumerate().find_map(|(i, tok)| {
            if *tok == flag {
                tokens.get(i + 1).copied()
            } else {
                tok.strip_prefix(flag)
                    .and_then(|rest| rest.strip_prefix('='))
            }
        })
    };
    StoppedDaemon {
        exe: tokens
            .first()
            .map(PathBuf::from)
            .filter(|p| p.is_absolute() && p.is_file()),
        bind: flag_value("--bind").and_then(|v| v.parse().ok()),
        pin_claude: flag_value("--pin-claude").map(str::to_owned),
    }
}

/// Best-effort inspection of a running daemon process (before it is stopped).
fn inspect_daemon_process(pid: &str) -> StoppedDaemon {
    let args = Command::new("ps")
        .args(["-o", "args=", "-p", pid])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .unwrap_or_default();
    let mut info = parse_daemon_command_line(&args);
    if info.exe.is_none() {
        // Linux: the kernel knows the exact executable even if argv[0] is relative.
        info.exe = fs::read_link(format!("/proc/{pid}/exe"))
            .ok()
            .filter(|p| p.is_file());
    }
    info
}

/// Reads the daemon PID from `daemon.pid`.
fn read_daemon_pid(data_dir: &Path) -> Result<String> {
    let pid_path = crate::config::pid_file_path(data_dir);
    fs::read_to_string(&pid_path)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
        .ok_or_else(|| {
            anyhow!(
                "a daemon holds {} but no PID file was found at {}; stop it manually (or its OS service) and retry",
                data_dir.display(),
                pid_path.display()
            )
        })
}

/// Sends `SIGTERM` to `pid` (Unix only).
fn signal_daemon_stop(pid: &str) -> Result<()> {
    if cfg!(unix) {
        let status = Command::new("kill")
            .args(["-TERM", pid])
            .status()
            .context("failed invoking kill")?;
        if !status.success() {
            bail!("failed to signal daemon pid {pid}; stop it manually and retry");
        }
        Ok(())
    } else {
        bail!("stop the daemon (pid {pid}) manually on this platform and retry")
    }
}

/// Acquires exclusive ownership of `data_dir`, optionally stopping a running daemon.
/// Returns the lock and, if a daemon was stopped, what is known about it.
async fn acquire_data_dir_for_restore(
    data_dir: &Path,
    stop_daemon: bool,
) -> Result<(File, Option<StoppedDaemon>)> {
    if let Some(lock) = try_lock_data_dir(data_dir)? {
        return Ok((lock, None));
    }
    if !stop_daemon {
        bail!(
            "a Hespa daemon is running on {}; restoring underneath it would corrupt its databases. \
             Stop it first (`hespa daemon stop`, or the OS service via `hespa service`) or re-run with `--stop-daemon`.",
            data_dir.display()
        );
    }
    let pid = read_daemon_pid(data_dir)?;
    let info = inspect_daemon_process(&pid);
    signal_daemon_stop(&pid)?;
    let deadline = tokio::time::Instant::now() + STOP_DAEMON_WAIT;
    loop {
        if let Some(lock) = try_lock_data_dir(data_dir)? {
            return Ok((lock, Some(info)));
        }
        if tokio::time::Instant::now() >= deadline {
            bail!(
                "the daemon did not release {} within {}s; if it runs as an OS service it may have been restarted. \
                 Stop the service (`hespa service uninstall` or launchctl/systemctl) and retry.",
                data_dir.display(),
                STOP_DAEMON_WAIT.as_secs()
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Starts a daemon `--stop-daemon` stopped, with its original binary, bind address and
/// Claude pin when known. Returns the bind address it was started on.
async fn restart_stopped_daemon(
    stopped: &StoppedDaemon,
    restart: &DaemonRestart<'_>,
    data_dir: &Path,
) -> Result<SocketAddr> {
    let bind = stopped
        .bind
        .or(restart.default_bind)
        .ok_or_else(|| anyhow!("could not determine the daemon's bind address"))?;
    let addr = crate::daemon_ctl::normalize_local_bind_addr(bind);
    if tokio::net::TcpStream::connect(addr).await.is_ok() {
        bail!("{bind} is already in use by another process; not starting the daemon there");
    }
    let pin = stopped
        .pin_claude
        .clone()
        .or_else(|| restart.cfg.pin_claude_version.clone());
    crate::daemon_ctl::start_background_daemon_with_exe(
        stopped.exe.as_deref(),
        bind,
        data_dir,
        restart.cfg,
        restart.claude_bin,
        pin.as_deref(),
    )
    .await?;
    Ok(bind)
}

/// Restores a Hespa snapshot from a directory or `.tar.gz` archive.
///
/// Refuses to run while a daemon owns `data_dir` unless `stop_daemon` is set, saves a
/// pre-restore undo point under `<data_dir>/undo-restore-<timestamp>/`, and returns it.
///
/// When `stop_daemon` stopped a running daemon and `restart` is given, the daemon is
/// started again afterwards (even if the restore failed, so the user is not left
/// without one); if that is impossible a hint is printed instead.
pub async fn run_restore(
    data_dir: &Path,
    config_path: &Path,
    src: &Path,
    stop_daemon: bool,
    restart: Option<DaemonRestart<'_>>,
    json_output: bool,
) -> Result<PathBuf> {
    if !src.exists() {
        bail!("backup source does not exist: {}", src.display());
    }
    let (lock, stopped) = acquire_data_dir_for_restore(data_dir, stop_daemon).await?;
    let restored = restore_locked(&lock, data_dir, config_path, src);
    drop(lock);

    let restarted: Option<Result<SocketAddr>> = match (&stopped, &restart) {
        (Some(info), Some(ctx)) => Some(restart_stopped_daemon(info, ctx, data_dir).await),
        _ => None,
    };
    let restart_hint = || {
        if stopped.is_some() {
            eprintln!("Start the daemon again with `hespa daemon start` (or `hespa`).");
        }
    };
    if let Some(Err(err)) = &restarted {
        eprintln!("Could not restart the stopped daemon: {err:#}");
        restart_hint();
    } else if restarted.is_none() {
        restart_hint();
    }

    let (undo_dir, restored_files) = restored?;
    if json_output {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "source": src.display().to_string(),
                "restored_files": restored_files,
                "undo_point": undo_dir.display().to_string(),
                "daemon_stopped": stopped.is_some(),
                "daemon_restarted_on": restarted
                    .as_ref()
                    .and_then(|r| r.as_ref().ok())
                    .map(ToString::to_string),
            }))?
        );
    } else {
        println!(
            "Restored {restored_files} files from {}.\nPre-restore undo snapshot saved at: {}",
            src.display(),
            undo_dir.display()
        );
        if let Some(Ok(bind)) = &restarted {
            println!("Restarted the Hespa daemon on {bind}.");
        }
    }
    Ok(undo_dir)
}

/// Restore body; `lock` proves no daemon can own `data_dir` meanwhile.
fn restore_locked(
    lock: &File,
    data_dir: &Path,
    config_path: &Path,
    src: &Path,
) -> Result<(PathBuf, usize)> {
    // 1. Automatic pre-restore undo point.
    let undo_dir = data_dir.join(format!("undo-restore-{}", unix_timestamp_secs()));
    raw_snapshot_locked(lock, data_dir, config_path, &undo_dir)
        .with_context(|| format!("failed writing undo point {}", undo_dir.display()))?;

    // 2. Stage archive extraction if restoring from .tar.gz/.tgz.
    let mut temp_extract: Option<PathBuf> = None;
    let source_dir = if is_tar_gz_path(src) && src.is_file() {
        let stage =
            std::env::temp_dir().join(format!("hespa-restore-stage-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&stage)?;
        let status = Command::new("tar")
            .arg("-xzf")
            .arg(src)
            .arg("-C")
            .arg(&stage)
            .status()
            .context("failed invoking `tar` to extract backup archive")?;
        if !status.success() {
            let _ = fs::remove_dir_all(&stage);
            bail!("`tar -xzf` failed with status {status}");
        }
        temp_extract = Some(stage.clone());
        stage
    } else if src.is_dir() {
        src.to_path_buf()
    } else {
        bail!(
            "unsupported backup source `{}` (expected directory or .tar.gz archive)",
            src.display()
        );
    };

    let result = restore_from_dir(data_dir, config_path, &source_dir);
    if let Some(stage) = temp_extract {
        let _ = fs::remove_dir_all(stage);
    }
    Ok((undo_dir, result?))
}

fn restore_from_dir(data_dir: &Path, config_path: &Path, source_dir: &Path) -> Result<usize> {
    let has_any = DATABASE_FILES
        .iter()
        .chain(["config.toml"].iter())
        .chain(BACKUP_DIRS.iter())
        .any(|name| source_dir.join(name).exists());
    if !has_any {
        bail!(
            "{} does not look like a Hespa backup (no databases, config.toml, shared/, playbooks/ or tool-images/)",
            source_dir.display()
        );
    }
    fs::create_dir_all(data_dir)?;

    // 2. Stage and verify every database before touching live state. A legacy backup
    //    may carry its own `-wal`; it is folded into the staged copy here.
    let mut staged: Vec<(&str, PathBuf)> = Vec::new();
    let stage_result = (|| -> Result<()> {
        for name in DATABASE_FILES {
            let candidate = source_dir.join(name);
            if !candidate.is_file() {
                continue;
            }
            let tmp = data_dir.join(format!(".{name}.restore-{}", uuid::Uuid::new_v4().simple()));
            staged.push((*name, tmp.clone()));
            fs::copy(&candidate, &tmp)
                .with_context(|| format!("failed staging {}", candidate.display()))?;
            let src_wal = source_dir.join(format!("{name}-wal"));
            if src_wal.is_file() {
                fs::copy(&src_wal, sidecar(&tmp, "-wal"))?;
            }
            verify_database(&tmp)
                .map_err(|e| anyhow!("backup database {name} is not usable: {e}"))?;
        }
        Ok(())
    })();
    if let Err(err) = stage_result {
        for (_, tmp) in &staged {
            discard_staged(tmp);
        }
        return Err(err);
    }

    // 3. Swap staged databases in. Stale `-wal`/`-shm` of the target must go first, or
    //    SQLite would replay the old WAL frames onto the restored database.
    let mut restored_files = 0usize;
    for (name, tmp) in &staged {
        let target = data_dir.join(name);
        remove_if_exists(&data_dir.join(format!("{name}-wal")))?;
        remove_if_exists(&data_dir.join(format!("{name}-shm")))?;
        fs::rename(tmp, &target)
            .with_context(|| format!("failed placing restored {}", target.display()))?;
        discard_staged(tmp);
        restored_files += 1;
    }

    let backup_cfg = source_dir.join("config.toml");
    if backup_cfg.is_file() {
        save_last_good_backup(config_path)?;
        if let Some(parent) = config_path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(&backup_cfg, config_path)?;
        restored_files += 1;
    }

    for dir_name in BACKUP_DIRS {
        let candidate = source_dir.join(dir_name);
        if candidate.is_dir() {
            restored_files += copy_dir_recursive(&candidate, &data_dir.join(dir_name))?;
        }
    }
    Ok(restored_files)
}

fn sidecar(db: &Path, suffix: &str) -> PathBuf {
    let mut raw = db.as_os_str().to_os_string();
    raw.push(suffix);
    PathBuf::from(raw)
}

/// Removes a staged database copy and its SQLite sidecar files.
fn discard_staged(tmp: &Path) {
    let _ = fs::remove_file(tmp);
    let _ = fs::remove_file(sidecar(tmp, "-wal"));
    let _ = fs::remove_file(sidecar(tmp, "-shm"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{load_config_readonly, save_config};
    use hespa_proto::HespaConfig;
    use rusqlite::Connection;

    fn make_db(path: &Path, value: &str) {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(
            "PRAGMA journal_mode = WAL; CREATE TABLE IF NOT EXISTS kv (v TEXT); DELETE FROM kv;",
        )
        .unwrap();
        conn.execute("INSERT INTO kv (v) VALUES (?1)", [value])
            .unwrap();
    }

    fn read_db(path: &Path) -> String {
        Connection::open(path)
            .unwrap()
            .query_row("SELECT v FROM kv", [], |r| r.get(0))
            .unwrap()
    }

    fn cfg_with_theme(path: &Path, theme: &str) {
        save_config(
            path,
            &HespaConfig {
                theme: theme.to_owned(),
                ..HespaConfig::default()
            },
        )
        .unwrap();
    }

    #[tokio::test]
    async fn offline_backup_and_restore_roundtrip_creates_pre_restore_undo_point() {
        let root = tempfile::tempdir().unwrap();
        let data_dir = root.path().join("data");
        let cfg_path = root.path().join("config.toml");
        let backup_dir = root.path().join("snapshot");

        fs::create_dir_all(data_dir.join("shared/KNOWLEDGE")).unwrap();
        fs::create_dir_all(data_dir.join("playbooks/rust")).unwrap();
        make_db(&data_dir.join("hespa.db"), "db-v1");
        make_db(&data_dir.join("memory.db"), "mem-v1");
        fs::write(data_dir.join("shared/USER.md"), "user-v1").unwrap();
        fs::write(data_dir.join("playbooks/rust/PLAYBOOK.md"), "pb-v1").unwrap();
        let image_rel = Path::new(TOOL_IMAGES_DIR).join("session-1/shot.png");
        fs::create_dir_all(data_dir.join(&image_rel).parent().unwrap()).unwrap();
        fs::write(data_dir.join(&image_rel), b"png-v1").unwrap();
        cfg_with_theme(&cfg_path, "neutral");

        // No daemon: the URL is never contacted.
        run_backup(
            "ws://127.0.0.1:9/ws",
            &data_dir,
            &cfg_path,
            &backup_dir,
            false,
        )
        .await
        .unwrap();
        let manifest = fs::read_to_string(backup_dir.join("backup-manifest.json")).unwrap();
        assert!(manifest.contains("offline-vacuum-into"));
        assert!(!backup_dir.join("hespa.db-wal").exists());
        assert!(!backup_dir.join("hespa.db-shm").exists());
        assert_eq!(read_db(&backup_dir.join("hespa.db")), "db-v1");
        assert_eq!(fs::read(backup_dir.join(&image_rel)).unwrap(), b"png-v1");

        // Mutate live state before restoring (and corrupt the main DB outright).
        fs::write(data_dir.join("hespa.db"), b"db-v2-corrupt").unwrap();
        fs::remove_dir_all(data_dir.join(TOOL_IMAGES_DIR)).unwrap();
        make_db(&data_dir.join("memory.db"), "mem-v2");
        fs::write(data_dir.join("shared/USER.md"), "user-v2").unwrap();
        cfg_with_theme(&cfg_path, "light");

        let undo_dir = run_restore(&data_dir, &cfg_path, &backup_dir, false, None, false)
            .await
            .unwrap();
        // The undo point preserves the pre-restore bytes, even the corrupt ones.
        assert_eq!(
            fs::read(undo_dir.join("hespa.db")).unwrap(),
            b"db-v2-corrupt"
        );
        assert_eq!(read_db(&undo_dir.join("memory.db")), "mem-v2");

        assert_eq!(read_db(&data_dir.join("hespa.db")), "db-v1");
        assert_eq!(read_db(&data_dir.join("memory.db")), "mem-v1");
        assert_eq!(
            fs::read_to_string(data_dir.join("shared/USER.md")).unwrap(),
            "user-v1"
        );
        assert_eq!(load_config_readonly(&cfg_path).unwrap().theme, "neutral");
        // Image deliverables recorded in the restored `hespa.db` point at their files again.
        assert_eq!(fs::read(data_dir.join(&image_rel)).unwrap(), b"png-v1");
    }

    #[tokio::test]
    async fn restore_drops_stale_wal_and_shm_of_the_target() {
        let root = tempfile::tempdir().unwrap();
        let data_dir = root.path().join("data");
        fs::create_dir_all(&data_dir).unwrap();
        let cfg_path = root.path().join("config.toml");
        let backup_dir = root.path().join("snapshot");

        make_db(&data_dir.join("memory.db"), "old");
        run_backup(
            "ws://127.0.0.1:9/ws",
            &data_dir,
            &cfg_path,
            &backup_dir,
            false,
        )
        .await
        .unwrap();

        // Live DB moves on and leaves un-checkpointed frames in its WAL (writer still open).
        let writer = Connection::open(data_dir.join("memory.db")).unwrap();
        writer
            .execute_batch("PRAGMA wal_autocheckpoint = 0; UPDATE kv SET v = 'newer';")
            .unwrap();
        let live_wal = data_dir.join("memory.db-wal");
        assert!(live_wal.is_file());
        let stale_wal = fs::read(&live_wal).unwrap();
        let stale_shm = fs::read(data_dir.join("memory.db-shm")).unwrap();
        drop(writer);
        // Simulate a crash: the WAL/SHM pair from before survives on disk.
        fs::write(&live_wal, &stale_wal).unwrap();
        fs::write(data_dir.join("memory.db-shm"), &stale_shm).unwrap();

        run_restore(&data_dir, &cfg_path, &backup_dir, false, None, false)
            .await
            .unwrap();
        assert!(!data_dir.join("memory.db-wal").exists());
        assert!(!data_dir.join("memory.db-shm").exists());
        assert_eq!(read_db(&data_dir.join("memory.db")), "old");
        // No staging leftovers.
        let leftovers: Vec<_> = fs::read_dir(&data_dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains(".restore-"))
            .collect();
        assert!(leftovers.is_empty());
    }

    #[tokio::test]
    async fn restore_folds_legacy_backup_wal_into_restored_database() {
        let root = tempfile::tempdir().unwrap();
        let data_dir = root.path().join("data");
        fs::create_dir_all(&data_dir).unwrap();
        let cfg_path = root.path().join("config.toml");
        let legacy = root.path().join("legacy");
        fs::create_dir_all(&legacy).unwrap();

        // Legacy backups were raw copies of `*.db` + `*.db-wal`.
        let conn = Connection::open(legacy.join("hespa.db")).unwrap();
        conn.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;
             CREATE TABLE kv (v TEXT); INSERT INTO kv VALUES ('from-wal');",
        )
        .unwrap();
        let wal = fs::read(legacy.join("hespa.db-wal")).unwrap();
        let main = fs::read(legacy.join("hespa.db")).unwrap();
        drop(conn);
        fs::write(legacy.join("hespa.db"), main).unwrap();
        fs::write(legacy.join("hespa.db-wal"), wal).unwrap();
        let _ = fs::remove_file(legacy.join("hespa.db-shm"));

        run_restore(&data_dir, &cfg_path, &legacy, false, None, false)
            .await
            .unwrap();
        assert_eq!(read_db(&data_dir.join("hespa.db")), "from-wal");
        assert!(!data_dir.join("hespa.db-wal").exists());
    }

    #[tokio::test]
    async fn restore_rejects_corrupt_backup_without_touching_live_state() {
        let root = tempfile::tempdir().unwrap();
        let data_dir = root.path().join("data");
        fs::create_dir_all(&data_dir).unwrap();
        let cfg_path = root.path().join("config.toml");
        make_db(&data_dir.join("hespa.db"), "live");
        let bad = root.path().join("bad");
        fs::create_dir_all(&bad).unwrap();
        fs::write(bad.join("hespa.db"), b"garbage").unwrap();

        let err = run_restore(&data_dir, &cfg_path, &bad, false, None, false)
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains("not usable"), "{err:#}");
        assert_eq!(read_db(&data_dir.join("hespa.db")), "live");

        let empty = root.path().join("empty");
        fs::create_dir_all(&empty).unwrap();
        let err = run_restore(&data_dir, &cfg_path, &empty, false, None, false)
            .await
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("does not look like a Hespa backup")
        );
    }

    #[test]
    fn daemon_command_line_yields_binary_bind_and_pin() {
        let exe = std::env::current_exe().unwrap();
        let line = format!(
            "{} --data-dir /srv/hespa --claude-bin claude daemon --bind 127.0.0.1:17501 --pin-claude=2.1.336 run",
            exe.display()
        );
        let info = parse_daemon_command_line(&line);
        assert_eq!(info.exe.as_deref(), Some(exe.as_path()));
        assert_eq!(info.bind, Some("127.0.0.1:17501".parse().unwrap()));
        assert_eq!(info.pin_claude.as_deref(), Some("2.1.336"));

        // Relative argv[0] and no flags: nothing is guessed.
        let bare = parse_daemon_command_line("hespa daemon run");
        assert_eq!(bare, StoppedDaemon::default());
        assert_eq!(parse_daemon_command_line(""), StoppedDaemon::default());
    }

    #[tokio::test]
    async fn restart_refuses_a_bind_address_that_is_already_taken() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let cfg = HespaConfig::default();
        let restart = DaemonRestart {
            default_bind: None,
            cfg: &cfg,
            claude_bin: "claude",
        };
        let tmp = tempfile::tempdir().unwrap();
        let taken = StoppedDaemon {
            bind: Some(addr),
            ..StoppedDaemon::default()
        };
        let err = restart_stopped_daemon(&taken, &restart, tmp.path())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("already in use"), "{err}");
        let unknown = restart_stopped_daemon(&StoppedDaemon::default(), &restart, tmp.path())
            .await
            .unwrap_err();
        assert!(unknown.to_string().contains("bind address"), "{unknown}");
    }

    #[tokio::test]
    async fn restore_refuses_while_a_daemon_owns_the_data_dir() {
        let root = tempfile::tempdir().unwrap();
        let data_dir = root.path().join("data");
        let cfg_path = root.path().join("config.toml");
        let backup_dir = root.path().join("snapshot");
        fs::create_dir_all(&backup_dir).unwrap();
        make_db(&backup_dir.join("hespa.db"), "backup");

        let store = hespa_daemon::db::Store::open(&data_dir).unwrap();
        let err = run_restore(&data_dir, &cfg_path, &backup_dir, false, None, false)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("daemon is running"), "{err}");
        assert!(
            !fs::read_dir(&data_dir)
                .unwrap()
                .filter_map(Result::ok)
                .any(|e| e.file_name().to_string_lossy().starts_with("undo-restore-")),
            "refused restore must not write anything"
        );
        drop(store);
    }

    #[tokio::test]
    async fn backup_goes_through_running_daemon_and_surfaces_unreachable_daemon() {
        use hespa_engine::replay::ReplayEngineFactory;
        use std::sync::Arc;

        let root = tempfile::tempdir().unwrap();
        let data_dir = root.path().join("data");
        let cfg_path = root.path().join("config.toml");
        cfg_with_theme(&cfg_path, "neutral");
        let store = Arc::new(hespa_daemon::db::Store::open(&data_dir).unwrap());
        let mgr = hespa_daemon::manager::SessionManager::new(
            Arc::clone(&store),
            Arc::new(ReplayEngineFactory::builtin_fixture()),
            None,
            "test".to_owned(),
        );

        // Never fall back to the real user data dir for the auth token in tests.
        crate::client::set_cli_data_dir(root.path().to_path_buf());

        // A daemon owns the data dir but is not reachable: the error is surfaced, and
        // no raw copy happens behind its back.
        let dest = root.path().join("unreachable");
        let err = run_backup("ws://127.0.0.1:9/ws", &data_dir, &cfg_path, &dest, false)
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains("not reachable"), "{err:#}");
        assert!(!dest.join("hespa.db").exists());

        // Reachable daemon: the databases come from its VACUUM INTO snapshot.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let server = tokio::spawn(hespa_daemon::server::serve(addr, Arc::clone(&mgr)));
        let ws_url = format!("ws://{addr}/ws");
        let mut connected = false;
        for _ in 0..50 {
            if tokio::net::TcpStream::connect(addr).await.is_ok() {
                connected = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(connected);

        let (raw, _) = tokio_tungstenite::connect_async(ws_url.as_str())
            .await
            .unwrap();
        let mut ws = WsStream::from(raw);
        send_frame(
            &mut ws,
            &ClientFrame::Hello {
                protocol_version: hespa_proto::PROTOCOL_VERSION,
                client_name: "backup-test".to_owned(),
                client_version: "0.0.0".to_owned(),
                features: Vec::new(),
            },
        )
        .await
        .unwrap();
        assert!(matches!(
            recv_frame(&mut ws).await.unwrap(),
            ServerFrame::HelloAck { .. }
        ));
        let (dir, files) = request_daemon_db_snapshot(&mut ws).await.unwrap();
        assert!(dir.starts_with(&data_dir));
        assert!(files.contains(&"hespa.db".to_owned()));
        verify_database(&dir.join("hespa.db")).unwrap();
        drop(ws);

        // A full backup through the daemon also carries the stored tool images.
        let image_rel = Path::new(TOOL_IMAGES_DIR).join("session-1/shot.png");
        fs::create_dir_all(data_dir.join(&image_rel).parent().unwrap()).unwrap();
        fs::write(data_dir.join(&image_rel), b"png-live").unwrap();
        let dest = root.path().join("via-daemon");
        run_backup(&ws_url, &data_dir, &cfg_path, &dest, false)
            .await
            .unwrap();
        let manifest = fs::read_to_string(dest.join("backup-manifest.json")).unwrap();
        assert!(manifest.contains("daemon-vacuum-into"), "{manifest}");
        verify_database(&dest.join("hespa.db")).unwrap();
        assert_eq!(fs::read(dest.join(&image_rel)).unwrap(), b"png-live");
        server.abort();
    }
}
