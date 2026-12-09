//! Self-update client state: daemon `UpdateStatus` reducer, header badge model,
//! Updates modal actions, one-time "What's new" notice, and TUI ↔ daemon
//! version-mismatch detection.

use std::cmp::Ordering;

use chrono::Utc;
use hespa_proto::{InstallMethod, UpdatePhase, UpdateStatus};

use super::{AppState, Modal};

/// Version of the running TUI binary.
pub const TUI_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Selectable action row inside `Modal::Updates`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateAction {
    /// `ClientFrame::ApplyUpdate` (download if needed, wait for idle, restart).
    UpdateNow,
    /// `ClientFrame::CheckForUpdate`.
    CheckAgain,
    /// `ClientFrame::SetAutoUpdate { enabled: !auto_update }`.
    ToggleAuto,
    /// Copies `manual_command` to the system clipboard.
    CopyCommand,
    /// Hides the one-line TUI ↔ daemon version-mismatch notice.
    DismissNotice,
}

impl UpdateAction {
    /// Single-key shortcut shown right-aligned on the action row.
    pub const fn shortcut(self) -> &'static str {
        match self {
            Self::UpdateNow => "u",
            Self::CheckAgain => "c",
            Self::ToggleAuto => "a",
            Self::CopyCommand => "y",
            Self::DismissNotice => "d",
        }
    }
}

/// Subtle header badge describing an update that matters right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateBadge {
    /// `↑ v0.5.0` — a newer release is available or staged.
    Available(String),
    /// `updating…` — downloading, waiting for idle, or applying.
    Updating,
    /// Last check/download/apply failed.
    Error,
}

/// One-line notice shown when the TUI and daemon binaries run different versions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VersionMismatch {
    /// The daemon already runs a newer version than this TUI process.
    DaemonNewer { daemon: String },
    /// This TUI is newer; the daemon still runs the old binary.
    TuiNewer { daemon: String, auto_update: bool },
}

impl VersionMismatch {
    /// Stable key so a dismissed notice stays hidden until the versions change again.
    pub fn key(&self) -> String {
        match self {
            Self::DaemonNewer { daemon } => format!("daemon-newer:{daemon}:{TUI_VERSION}"),
            Self::TuiNewer {
                daemon,
                auto_update,
            } => {
                format!("tui-newer:{daemon}:{TUI_VERSION}:{auto_update}")
            }
        }
    }

    /// Human-readable one-line notice text.
    pub fn message(&self) -> String {
        match self {
            Self::DaemonNewer { daemon } => format!(
                "Hespa {} is running in the daemon — restart the TUI to use it",
                display_version(daemon)
            ),
            Self::TuiNewer {
                daemon,
                auto_update: true,
            } => format!(
                "Daemon still runs {} — it restarts automatically when idle",
                display_version(daemon)
            ),
            Self::TuiNewer {
                daemon,
                auto_update: false,
            } => format!(
                "Daemon still runs {} — restart it with `hespa daemon stop && hespa daemon start`",
                display_version(daemon)
            ),
        }
    }
}

/// Parsed `MAJOR.MINOR.PATCH[-pre]` version (leading `v` tolerated).
fn parse_version(raw: &str) -> Option<(u64, u64, u64, bool)> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    let core = trimmed.split(['-', '+']).next().unwrap_or(trimmed);
    let pre = trimmed[core.len()..].starts_with('-');
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().map_or(Some(0), |p| p.parse().ok())?;
    let patch = parts.next().map_or(Some(0), |p| p.parse().ok())?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch, pre))
}

/// Compares two semantic versions; `None` when either side is unparsable.
/// A pre-release sorts before the matching release (`0.5.0-rc.1 < 0.5.0`).
pub fn compare_versions(a: &str, b: &str) -> Option<Ordering> {
    let (a_maj, a_min, a_pat, a_pre) = parse_version(a)?;
    let (b_maj, b_min, b_pat, b_pre) = parse_version(b)?;
    Some(
        (a_maj, a_min, a_pat)
            .cmp(&(b_maj, b_min, b_pat))
            .then_with(|| b_pre.cmp(&a_pre)),
    )
}

/// Formats a version for display with exactly one leading `v`.
pub fn display_version(raw: &str) -> String {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    format!("v{trimmed}")
}

/// Next minor version used by the offline demo (`0.4.2` → `0.5.0`).
pub fn next_minor_version(raw: &str) -> String {
    match parse_version(raw) {
        Some((major, minor, _, _)) => format!("{major}.{}.0", minor.saturating_add(1)),
        None => "0.1.0".to_owned(),
    }
}

/// Plain-language phase label used in the Updates modal.
pub const fn update_phase_label(phase: UpdatePhase) -> &'static str {
    match phase {
        UpdatePhase::Disabled => "Update checks disabled",
        UpdatePhase::Idle => "Not checked yet",
        UpdatePhase::Checking => "Checking for updates…",
        UpdatePhase::UpToDate => "Up to date",
        UpdatePhase::Available => "Update available",
        UpdatePhase::Downloading => "Downloading…",
        UpdatePhase::Ready => "Ready to install",
        UpdatePhase::WaitingForIdle => "Installs as soon as agents are idle",
        UpdatePhase::Applying => "Installing and restarting…",
        UpdatePhase::Error => "Update failed",
    }
}

/// Plain-language install method label used in the Updates modal.
pub const fn install_method_label(method: InstallMethod) -> &'static str {
    match method {
        InstallMethod::Standalone => "standalone binary",
        InstallMethod::Cargo => "cargo install",
        InstallMethod::Homebrew => "Homebrew",
        InstallMethod::Dev => "development build",
        InstallMethod::ReadOnly => "read-only location",
    }
}

/// Explains why this install cannot replace itself (shown above `manual_command`).
pub const fn manual_update_hint(method: InstallMethod) -> &'static str {
    match method {
        InstallMethod::Cargo => "This install is managed by cargo. Update it with:",
        InstallMethod::Homebrew => "This install is managed by Homebrew. Update it with:",
        InstallMethod::Dev => {
            "This is a development build. Pull and rebuild from source to update."
        }
        InstallMethod::ReadOnly => "Hespa cannot write to its install location. Update it with:",
        InstallMethod::Standalone => "This install cannot update itself. Update it with:",
    }
}

/// Returns `true` while the daemon is actively downloading or installing an update.
pub const fn phase_is_updating(phase: UpdatePhase) -> bool {
    matches!(
        phase,
        UpdatePhase::Downloading | UpdatePhase::WaitingForIdle | UpdatePhase::Applying
    )
}

/// Sample release notes shown in `--demo` mode so the Updates modal can be explored offline.
const DEMO_RELEASE_NOTES: &str = "## Highlights\n\n\
- **Automatic updates** — Hespa downloads new releases in the background and restarts the daemon once every agent is idle.\n\
- **What's new** notice after each update, in the TUI, Web PWA, and CLI.\n\
- Version mismatch hints when the TUI and daemon run different builds.\n\n\
## Fixes\n\n\
- Smoother reconnects after a daemon restart.\n\
- `cargo` and Homebrew installs show the exact upgrade command instead of replacing themselves.\n";

impl AppState {
    /// Builds the offline demo update status: a newer release with sample notes.
    pub(super) fn demo_update_status() -> UpdateStatus {
        UpdateStatus {
            current_version: TUI_VERSION.to_owned(),
            latest_version: Some(next_minor_version(TUI_VERSION)),
            phase: UpdatePhase::Available,
            install_method: InstallMethod::Standalone,
            auto_update: true,
            can_self_update: true,
            manual_command: None,
            release_notes: Some(DEMO_RELEASE_NOTES.to_owned()),
            release_url: None,
            last_checked_at: Some(Utc::now()),
            error: None,
            just_updated: None,
        }
    }

    /// Applies a daemon `UpdateStatus` snapshot and queues the one-time "What's new" notice.
    pub fn apply_update_status(&mut self, status: UpdateStatus) {
        let fresh_notes = status.just_updated.as_ref().is_some_and(|applied| {
            self.whats_new_seen.as_deref() != Some(applied.to_version.as_str())
        });
        if status.just_updated.is_none()
            && let Modal::WhatsNew { .. } = self.modal
        {
            // Another client acknowledged the notes; close our copy too.
            self.modal = Modal::None;
        }
        self.update_status = Some(status);
        if fresh_notes {
            self.whats_new_pending = true;
            self.maybe_open_whats_new();
        }
    }

    /// Opens the queued "What's new" modal once nothing else is on screen.
    pub fn maybe_open_whats_new(&mut self) {
        if !self.whats_new_pending || self.modal != Modal::None || self.motion.intro.is_some() {
            return;
        }
        let Some(applied) = self
            .update_status
            .as_ref()
            .and_then(|s| s.just_updated.as_ref())
        else {
            self.whats_new_pending = false;
            return;
        };
        self.whats_new_seen = Some(applied.to_version.clone());
        self.whats_new_pending = false;
        self.modal = Modal::WhatsNew { scroll: 0 };
        self.trigger_modal_scrim();
    }

    /// Marks the "What's new" notice as read locally. Returns `true` when the daemon
    /// should be told via `ClientFrame::AckUpdateNotes` (live mode only).
    pub fn ack_whats_new_local(&mut self) -> bool {
        if let Modal::WhatsNew { .. } = self.modal {
            self.modal = Modal::None;
        }
        self.whats_new_pending = false;
        let had_notes = self
            .update_status
            .as_mut()
            .and_then(|s| s.just_updated.take())
            .is_some();
        had_notes && !self.demo_mode
    }

    /// Header badge for the current update phase (`None` = nothing worth showing).
    pub fn update_badge(&self) -> Option<UpdateBadge> {
        let status = self.update_status.as_ref()?;
        match status.phase {
            UpdatePhase::Available | UpdatePhase::Ready => status
                .latest_version
                .as_deref()
                .map(|v| UpdateBadge::Available(display_version(v))),
            UpdatePhase::Downloading | UpdatePhase::WaitingForIdle | UpdatePhase::Applying => {
                Some(UpdateBadge::Updating)
            }
            UpdatePhase::Error => Some(UpdateBadge::Error),
            UpdatePhase::Disabled
            | UpdatePhase::Idle
            | UpdatePhase::Checking
            | UpdatePhase::UpToDate => None,
        }
    }

    /// Version the daemon reports (`UpdateStatus` first, `HelloAck` as fallback).
    fn reported_daemon_version(&self) -> Option<&str> {
        if let Some(status) = &self.update_status
            && !status.current_version.trim().is_empty()
        {
            return Some(status.current_version.as_str());
        }
        (self.connected && !self.demo_mode).then_some(self.daemon_version.as_str())
    }

    /// Detects a TUI ↔ daemon version mismatch (independent of dismissal).
    pub fn version_mismatch(&self) -> Option<VersionMismatch> {
        let daemon = self.reported_daemon_version()?;
        let auto_update = self.update_status.as_ref().is_some_and(|s| s.auto_update);
        match compare_versions(daemon, TUI_VERSION)? {
            Ordering::Greater => Some(VersionMismatch::DaemonNewer {
                daemon: daemon.to_owned(),
            }),
            Ordering::Less => Some(VersionMismatch::TuiNewer {
                daemon: daemon.to_owned(),
                auto_update,
            }),
            Ordering::Equal => None,
        }
    }

    /// Mismatch notice that should currently be rendered (honors dismissal).
    pub fn visible_version_notice(&self) -> Option<VersionMismatch> {
        let mismatch = self.version_mismatch()?;
        (self.dismissed_version_notice.as_deref() != Some(mismatch.key().as_str()))
            .then_some(mismatch)
    }

    /// Hides the current mismatch notice until the versions change again.
    pub fn dismiss_version_notice(&mut self) -> bool {
        match self.version_mismatch() {
            Some(mismatch) => {
                self.dismissed_version_notice = Some(mismatch.key());
                true
            }
            None => false,
        }
    }

    /// Action rows shown in `Modal::Updates`, in display order.
    pub fn update_actions(&self) -> Vec<UpdateAction> {
        let mut actions = Vec::new();
        match &self.update_status {
            Some(status) => {
                let newer_known = status.latest_version.as_deref().is_some_and(|latest| {
                    compare_versions(latest, &status.current_version) == Some(Ordering::Greater)
                });
                let can_apply = status.can_self_update
                    && (matches!(status.phase, UpdatePhase::Available | UpdatePhase::Ready)
                        || (status.phase == UpdatePhase::Error && newer_known));
                if can_apply {
                    actions.push(UpdateAction::UpdateNow);
                }
                if !status.can_self_update
                    && status
                        .manual_command
                        .as_deref()
                        .is_some_and(|c| !c.trim().is_empty())
                {
                    actions.push(UpdateAction::CopyCommand);
                }
                if status.phase != UpdatePhase::Disabled {
                    actions.push(UpdateAction::CheckAgain);
                    actions.push(UpdateAction::ToggleAuto);
                }
            }
            None => actions.push(UpdateAction::CheckAgain),
        }
        if self.visible_version_notice().is_some() {
            actions.push(UpdateAction::DismissNotice);
        }
        actions
    }

    /// Label for an Updates modal action row.
    pub fn update_action_label(&self, action: UpdateAction) -> String {
        match action {
            UpdateAction::UpdateNow => {
                let target = self
                    .update_status
                    .as_ref()
                    .and_then(|s| s.latest_version.as_deref())
                    .map(display_version);
                match target {
                    Some(v) => format!("Update now to {v}"),
                    None => "Update now".to_owned(),
                }
            }
            UpdateAction::CheckAgain => "Check again".to_owned(),
            UpdateAction::ToggleAuto => {
                let on = self.update_status.as_ref().is_some_and(|s| s.auto_update);
                format!("Automatic updates: {}", if on { "on" } else { "off" })
            }
            UpdateAction::CopyCommand => "Copy update command".to_owned(),
            UpdateAction::DismissNotice => "Dismiss version notice".to_owned(),
        }
    }

    /// Demo-mode simulation of `ApplyUpdate` / `CheckForUpdate` / `SetAutoUpdate`.
    pub fn apply_demo_update_action(&mut self, action: UpdateAction) {
        let Some(status) = self.update_status.as_mut() else {
            return;
        };
        match action {
            UpdateAction::UpdateNow => {
                status.phase = UpdatePhase::WaitingForIdle;
                self.status_banner = Some(
                    "Demo: the update installs once agents are idle, then the daemon restarts"
                        .to_owned(),
                );
            }
            UpdateAction::CheckAgain => {
                status.last_checked_at = Some(Utc::now());
                if phase_is_updating(status.phase) {
                    self.status_banner = Some("Update already in progress".to_owned());
                } else {
                    status.phase = UpdatePhase::Available;
                    self.status_banner = Some("Demo: checked for updates".to_owned());
                }
            }
            UpdateAction::ToggleAuto => {
                status.auto_update = !status.auto_update;
                let on = status.auto_update;
                self.status_banner = Some(format!(
                    "Automatic updates {}",
                    if on { "enabled" } else { "disabled" }
                ));
            }
            UpdateAction::CopyCommand | UpdateAction::DismissNotice => {}
        }
    }
}
