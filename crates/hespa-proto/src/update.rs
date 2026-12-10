//! Self-update status contract shared by the daemon, TUI, Web PWA, and CLI.
//!
//! The daemon owns the update state machine (check → download → verify →
//! ready → wait for idle → apply) and pushes an [`UpdateStatus`] snapshot to
//! every client right after the handshake and on every change.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Lifecycle phase of the daemon's self-updater.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum UpdatePhase {
    /// Update checks are disabled (env opt-out, `[update] check = false`, or a dev build).
    Disabled,
    /// Checks are enabled but none has completed yet.
    #[default]
    Idle,
    /// A release lookup is in flight.
    Checking,
    /// The running version is the latest published release.
    UpToDate,
    /// A newer release exists (not yet downloaded, or not self-updatable).
    Available,
    /// The new release is being downloaded and verified.
    Downloading,
    /// A verified binary is staged and can be applied.
    Ready,
    /// Apply was requested; waiting until no turn, permission prompt, or dispatch is in flight.
    WaitingForIdle,
    /// The binary is being swapped and the daemon is restarting.
    Applying,
    /// The last check, download, verification, or apply failed (see `error`).
    Error,
}

/// How the running `hespa` binary was installed; decides whether it may self-replace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum InstallMethod {
    /// Release tarball / `install.sh` in a user-writable directory: self-updates.
    #[default]
    Standalone,
    /// `cargo install`: reports updates and prints the cargo command.
    Cargo,
    /// Homebrew: reports updates and prints the brew command.
    Homebrew,
    /// Built from a source checkout (`target/`): never checks for updates.
    Dev,
    /// Installed into a directory the daemon cannot write: reports updates only.
    ReadOnly,
}

/// Details of an update that was applied before the current daemon start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct AppliedUpdate {
    pub from_version: String,
    pub to_version: String,
    /// Markdown release notes (truncated to roughly 8 KiB).
    #[serde(default)]
    pub release_notes: Option<String>,
    #[serde(default)]
    pub release_url: Option<String>,
}

/// Snapshot of the daemon's self-update state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct UpdateStatus {
    /// Version of the running daemon (clients compare this with their own version).
    pub current_version: String,
    /// Latest published release version, once known.
    #[serde(default)]
    pub latest_version: Option<String>,
    #[serde(default)]
    pub phase: UpdatePhase,
    #[serde(default)]
    pub install_method: InstallMethod,
    /// Whether updates are downloaded and applied automatically (when idle).
    #[serde(default)]
    pub auto_update: bool,
    /// Whether this install may replace its own binary (only `Standalone`).
    #[serde(default)]
    pub can_self_update: bool,
    /// Shell command the user should run when the binary cannot self-update.
    #[serde(default)]
    pub manual_command: Option<String>,
    /// Markdown release notes of `latest_version` (truncated to roughly 8 KiB).
    #[serde(default)]
    pub release_notes: Option<String>,
    #[serde(default)]
    pub release_url: Option<String>,
    #[serde(default)]
    pub last_checked_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub error: Option<String>,
    /// Set after a successful update until a client sends `ack_update_notes`.
    #[serde(default)]
    pub just_updated: Option<AppliedUpdate>,
}

/// `[update]` section of `config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct UpdateConfig {
    /// Download and apply new releases automatically when idle (default `true`).
    #[serde(default = "default_true")]
    pub auto: bool,
    /// Periodically check GitHub Releases for new versions (default `true`).
    /// When `false`, the daemon never contacts the network for updates.
    #[serde(default = "default_true")]
    pub check: bool,
    /// Optional `owner/name` GitHub repository to pull releases from (for forks).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    /// Optional GitHub-compatible API base URL for release lookups (mirrors,
    /// air-gapped setups; default `https://api.github.com`). Plain `http://` is
    /// only accepted for loopback hosts. `HESPA_UPDATE_API_URL` overrides it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_base_url: Option<String>,
}

const fn default_true() -> bool {
    true
}

impl Default for UpdateConfig {
    fn default() -> Self {
        Self {
            auto: true,
            check: true,
            repo: None,
            api_base_url: None,
        }
    }
}
