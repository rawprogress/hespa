//! Self-updater: signed GitHub Releases, idle-gated apply, and boot-time rollback.
//!
//! The flow is check → download → verify (minisign signature over
//! `SHA256SUMS.txt`, then the archive's SHA-256) → stage → wait for idle →
//! pre-update database backup → atomic binary swap → re-exec. A startup guard
//! rolls back to `hespa.prev` when the new binary fails to come up three times.
//!
//! Only standalone installs (release tarball / `install.sh` in a writable
//! directory) ever replace their own binary. Cargo, Homebrew, read-only, and
//! source-checkout installs only report available updates.

pub mod config_edit;
pub mod install;
pub mod release;
pub mod service;
pub mod state;
pub mod verify;

#[cfg(test)]
mod tests;

use thiserror::Error;

pub use install::{InstallProbe, detect_install_method, manual_command};
pub use release::{GithubSource, LatestRelease, ReleaseAsset, ReleaseInfo, ReleaseSource};
pub use service::{
    NoopHost, UpdateCommand, UpdateHost, UpdatePolicy, Updater, UpdaterHandle, UpdaterOptions,
    offline_status,
};
pub use state::{BootDecision, StartupAction, startup_guard};

/// Version of the running binary.
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Target triple this binary was built for (selects the release archive).
pub const BUILD_TARGET: &str = env!("HESPA_BUILD_TARGET");

/// Embedded minisign public key that signs `SHA256SUMS.txt` of official releases.
pub const RELEASE_PUBLIC_KEY: &str = "RWQwCpJHimub+6+v4itpBB3IhqM0OH4oW2AAQaabpqbuLAv0O2dnM01a";

/// Disables every update check (no network access for updates at all).
pub const ENV_DISABLE_UPDATE_CHECK: &str = "HESPA_DISABLE_UPDATE_CHECK";

/// Keeps checking and notifying, but never downloads or applies automatically.
pub const ENV_DISABLE_AUTOUPDATE: &str = "HESPA_DISABLE_AUTOUPDATE";

/// Overrides the release API base URL (`[update] api_base_url`).
pub const ENV_UPDATE_API_URL: &str = "HESPA_UPDATE_API_URL";

/// Errors raised by the self-updater.
#[derive(Debug, Error)]
pub enum UpdateError {
    #[error("network error: {0}")]
    Network(String),
    #[error("GitHub API returned HTTP {status}: {message}")]
    Http { status: u16, message: String },
    #[error("invalid release metadata: {0}")]
    Metadata(String),
    #[error("signature verification failed: {0}")]
    Signature(String),
    #[error("checksum verification failed: {0}")]
    Checksum(String),
    #[error("download exceeds the {limit}-byte limit")]
    TooLarge { limit: u64 },
    #[error("release archive is invalid: {0}")]
    Archive(String),
    #[error("staged binary failed its self-check: {0}")]
    SelfCheck(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Returns `true` when the environment variable is set to a truthy value
/// (anything except empty, `0`, `false`, `no`, `off`).
#[must_use]
pub fn env_flag(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| is_truthy(&v))
}

fn is_truthy(raw: &str) -> bool {
    let v = raw.trim();
    !(v.is_empty()
        || v == "0"
        || v.eq_ignore_ascii_case("false")
        || v.eq_ignore_ascii_case("no")
        || v.eq_ignore_ascii_case("off"))
}

/// Truncates markdown release notes to roughly `max_bytes` on a char boundary.
#[must_use]
pub fn truncate_notes(notes: &str, max_bytes: usize) -> String {
    let trimmed = notes.trim();
    if trimmed.len() <= max_bytes {
        return trimmed.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n\n…", trimmed[..end].trim_end())
}

/// Maximum size of release notes carried in [`hespa_proto::UpdateStatus`].
pub const MAX_NOTES_BYTES: usize = 8 * 1024;
