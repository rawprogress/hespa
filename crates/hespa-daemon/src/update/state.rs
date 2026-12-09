//! Persisted updater state (`<data_dir>/update/state.json`), atomic binary
//! swaps, and the boot-time rollback guard.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use hespa_proto::AppliedUpdate;
use serde::{Deserialize, Serialize};
use tracing::{error, info, warn};

use super::release::{ReleaseInfo, parse_version};

/// Boots of a freshly applied binary allowed before rolling back to `hespa.prev`.
pub const MAX_BOOT_ATTEMPTS: u32 = 3;

/// A verified binary waiting in `<data_dir>/update/staged/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedBinary {
    pub version: String,
    pub path: PathBuf,
}

/// An applied update whose new binary has not yet reached a healthy state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingVerification {
    pub from_version: String,
    pub to_version: String,
    #[serde(default)]
    pub boot_attempts: u32,
    #[serde(default)]
    pub release_notes: Option<String>,
    #[serde(default)]
    pub release_url: Option<String>,
}

/// Everything the updater remembers across restarts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedState {
    #[serde(default)]
    pub last_checked_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub etag: Option<String>,
    #[serde(default)]
    pub release: Option<ReleaseInfo>,
    #[serde(default)]
    pub staged: Option<StagedBinary>,
    #[serde(default)]
    pub pending_verification: Option<PendingVerification>,
    #[serde(default)]
    pub just_updated: Option<AppliedUpdate>,
    /// A version that failed to boot and was rolled back; never auto-installed again.
    #[serde(default)]
    pub skipped_version: Option<String>,
    #[serde(default)]
    pub last_error: Option<String>,
}

#[must_use]
pub fn update_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("update")
}

#[must_use]
pub fn state_path(data_dir: &Path) -> PathBuf {
    update_dir(data_dir).join("state.json")
}

#[must_use]
pub fn staged_dir(data_dir: &Path) -> PathBuf {
    update_dir(data_dir).join("staged")
}

/// Loads `state.json`, falling back to defaults when missing or unreadable.
#[must_use]
pub fn load(data_dir: &Path) -> PersistedState {
    let path = state_path(data_dir);
    match fs::read(&path) {
        Ok(raw) => serde_json::from_slice(&raw).unwrap_or_else(|err| {
            warn!(path = %path.display(), error = %err, "ignoring unreadable update state");
            PersistedState::default()
        }),
        Err(_) => PersistedState::default(),
    }
}

/// Atomically writes `state.json` (temp file + rename).
pub fn save(data_dir: &Path, state: &PersistedState) -> std::io::Result<()> {
    let dir = update_dir(data_dir);
    fs::create_dir_all(&dir)?;
    let path = state_path(data_dir);
    let tmp = dir.join(format!(".state.json.tmp.{}", std::process::id()));
    let raw = serde_json::to_vec_pretty(state).map_err(std::io::Error::other)?;
    {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(&raw)?;
        file.sync_all()?;
    }
    fs::rename(&tmp, &path)
}

/// `hespa.prev` next to the executable (keeps the previous binary for rollback).
#[must_use]
pub fn prev_path(exe: &Path) -> PathBuf {
    let name = exe
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "hespa".to_owned());
    exe.with_file_name(format!("{name}.prev"))
}

fn sibling_tmp(exe: &Path, tag: &str) -> PathBuf {
    let name = exe
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "hespa".to_owned());
    exe.with_file_name(format!(".{name}.{tag}.{}", std::process::id()))
}

/// Installs `new_binary` at `exe`, keeping the current binary as `hespa.prev`.
///
/// The new file is copied next to `exe` first (same filesystem), so the final
/// `rename` over `exe` is atomic and a running process is never corrupted.
pub fn install_binary(exe: &Path, new_binary: &Path) -> std::io::Result<()> {
    let new_tmp = sibling_tmp(exe, "new");
    let prev_tmp = sibling_tmp(exe, "prev");
    let result = (|| {
        fs::copy(new_binary, &new_tmp)?;
        super::verify::set_executable(&new_tmp)?;
        fs::copy(exe, &prev_tmp)?;
        super::verify::set_executable(&prev_tmp)?;
        fs::rename(&prev_tmp, prev_path(exe))?;
        fs::rename(&new_tmp, exe)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&new_tmp);
        let _ = fs::remove_file(&prev_tmp);
    }
    result
}

/// Swaps `hespa.prev` back into place; the replaced binary becomes the new `hespa.prev`.
pub fn swap_with_prev(exe: &Path) -> std::io::Result<()> {
    let prev = prev_path(exe);
    if !prev.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("no previous binary at {}", prev.display()),
        ));
    }
    let cur_tmp = sibling_tmp(exe, "cur");
    let result = (|| {
        fs::copy(exe, &cur_tmp)?;
        super::verify::set_executable(&cur_tmp)?;
        fs::rename(&prev, exe)?;
        fs::rename(&cur_tmp, &prev)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&cur_tmp);
    }
    result
}

/// What the startup guard should do for the running version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BootDecision {
    /// No update awaiting verification.
    Normal,
    /// Booting a freshly applied binary; this is attempt number `attempt`.
    Verifying { attempt: u32 },
    /// The new binary failed to become healthy too often: restore `hespa.prev`.
    Rollback,
    /// Pending state does not belong to this binary (old binary still running, or stale).
    Stale,
}

/// Pure decision over the persisted state (no I/O).
#[must_use]
pub fn decide_boot(state: &PersistedState, running_version: &str) -> BootDecision {
    let Some(pending) = &state.pending_verification else {
        return BootDecision::Normal;
    };
    let same = |a: &str, b: &str| match (parse_version(a), parse_version(b)) {
        (Some(x), Some(y)) => x == y,
        _ => a == b,
    };
    if !same(&pending.to_version, running_version) {
        return BootDecision::Stale;
    }
    if pending.boot_attempts >= MAX_BOOT_ATTEMPTS {
        BootDecision::Rollback
    } else {
        BootDecision::Verifying {
            attempt: pending.boot_attempts.saturating_add(1),
        }
    }
}

/// Outcome of [`startup_guard`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartupAction {
    Continue,
    /// `hespa.prev` was restored at `exe`; the caller should exec it.
    ExecRolledBack {
        exe: PathBuf,
    },
}

/// Runs early in daemon startup: counts boot attempts of a freshly applied
/// binary and rolls back to `hespa.prev` after [`MAX_BOOT_ATTEMPTS`] failures.
pub fn startup_guard(data_dir: &Path, exe: &Path, running_version: &str) -> StartupAction {
    let mut state = load(data_dir);
    match decide_boot(&state, running_version) {
        BootDecision::Normal => StartupAction::Continue,
        BootDecision::Verifying { attempt } => {
            if let Some(p) = state.pending_verification.as_mut() {
                p.boot_attempts = attempt;
            }
            info!(attempt, "booting freshly updated Hespa binary");
            if let Err(err) = save(data_dir, &state) {
                warn!(error = %err, "failed recording update boot attempt");
            }
            StartupAction::Continue
        }
        BootDecision::Stale => {
            if let Some(p) = state.pending_verification.take() {
                state.last_error = Some(format!(
                    "Update to v{} did not complete; still running v{running_version}.",
                    p.to_version
                ));
            }
            let _ = save(data_dir, &state);
            StartupAction::Continue
        }
        BootDecision::Rollback => {
            let pending = state.pending_verification.take();
            let (from, to) = pending
                .map(|p| (p.from_version, p.to_version))
                .unwrap_or_default();
            match swap_with_prev(exe) {
                Ok(()) => {
                    error!(
                        failed = %to,
                        restored = %from,
                        "updated binary failed to start {MAX_BOOT_ATTEMPTS} times; rolled back"
                    );
                    state.skipped_version = Some(to.clone());
                    state.last_error = Some(format!(
                        "v{to} failed to start {MAX_BOOT_ATTEMPTS} times and was rolled back to v{from}."
                    ));
                    let _ = save(data_dir, &state);
                    StartupAction::ExecRolledBack {
                        exe: exe.to_path_buf(),
                    }
                }
                Err(err) => {
                    error!(error = %err, "automatic rollback failed");
                    state.last_error = Some(format!("Automatic rollback to v{from} failed: {err}"));
                    let _ = save(data_dir, &state);
                    StartupAction::Continue
                }
            }
        }
    }
}
