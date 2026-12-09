//! The updater state machine: periodic checks, download & verify, idle-gated
//! apply, and status publishing.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use hespa_proto::{AppliedUpdate, InstallMethod, UpdateConfig, UpdatePhase, UpdateStatus};
use semver::Version;
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;
use tracing::{info, warn};

use super::install::{InstallProbe, detect_install_method, manual_command};
use super::release::{
    LatestRelease, ReleaseInfo, ReleaseSource, newer_stable_version, parse_version,
    resolve_api_base, resolve_repo,
};
use super::state::{self, PendingVerification, PersistedState, StagedBinary};
use super::verify::{
    SIG_ASSET, SUMS_ASSET, extract_hespa_binary, verify_archive_checksum, verify_signature,
    version_output_matches,
};
use super::{
    BUILD_TARGET, CURRENT_VERSION, ENV_DISABLE_AUTOUPDATE, ENV_DISABLE_UPDATE_CHECK,
    ENV_UPDATE_API_URL, MAX_NOTES_BYTES, RELEASE_PUBLIC_KEY, UpdateError, config_edit, env_flag,
    truncate_notes,
};
use crate::manager::SessionManager;

/// Hard cap for a release archive download.
pub const MAX_ARCHIVE_BYTES: u64 = 200 * 1024 * 1024;
/// Hard cap for the extracted `hespa` binary.
pub const MAX_BINARY_BYTES: u64 = 400 * 1024 * 1024;
const MAX_SMALL_ASSET_BYTES: u64 = 1024 * 1024;
/// Interval between background checks.
pub const CHECK_INTERVAL: Duration = Duration::from_secs(12 * 60 * 60);
/// How often an idle-gated apply re-checks whether the daemon became idle.
pub const IDLE_RECHECK: Duration = Duration::from_secs(60);

/// Requests sent to the updater task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateCommand {
    Check,
    Apply,
    SetAuto(bool),
    AckNotes,
    /// The daemon is listening again after a restart.
    MarkHealthy,
}

/// Effective behavior after combining config, environment, and install method.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpdatePolicy {
    /// Whether the daemon may contact GitHub for update checks at all.
    pub check: bool,
    /// Whether verified updates are downloaded and applied without being asked.
    pub auto: bool,
}

impl UpdatePolicy {
    /// Env opt-outs always win over `config.toml`; only standalone installs auto-apply;
    /// source builds never check.
    #[must_use]
    pub fn resolve(
        cfg: &UpdateConfig,
        env_disable_check: bool,
        env_disable_auto: bool,
        method: InstallMethod,
    ) -> Self {
        let check = cfg.check && !env_disable_check && method != InstallMethod::Dev;
        let auto = check && cfg.auto && !env_disable_auto && method == InstallMethod::Standalone;
        Self { check, auto }
    }
}

/// What the updater needs from its environment (the daemon, or the CLI when no daemon runs).
#[async_trait]
pub trait UpdateHost: Send + Sync {
    /// `Some(reason)` while a turn, permission prompt, or dispatch is in flight.
    async fn busy_reason(&self) -> Option<String>;
    /// Snapshots the databases into `dir` before the binary is swapped.
    async fn pre_update_backup(&self, dir: PathBuf) -> Result<(), String>;
    /// Publishes a status change to clients.
    fn publish(&self, status: UpdateStatus);
    /// Shows a desktop/ntfy notification (best effort).
    fn notify(&self, title: &str, body: &str);
}

/// Static configuration of an [`Updater`].
#[derive(Debug, Clone)]
pub struct UpdaterOptions {
    pub data_dir: PathBuf,
    /// `config.toml` that `SetAuto` persists into (`None` = in-memory only).
    pub config_path: Option<PathBuf>,
    pub config: UpdateConfig,
    pub env_disable_check: bool,
    pub env_disable_auto: bool,
    /// Canonical path of the running binary (captured before any swap).
    pub exe: PathBuf,
    pub install_method: InstallMethod,
    pub repo: String,
    /// GitHub-compatible API base for `releases/latest` (mirror/test override).
    pub api_base: String,
    pub target: String,
    pub public_key: String,
    pub current_version: String,
    pub first_check_delay: Duration,
    pub check_interval: Duration,
    pub idle_recheck: Duration,
    pub max_archive_bytes: u64,
}

impl UpdaterOptions {
    /// Options for the running process: probes the install method and reads env opt-outs.
    #[must_use]
    pub fn detect(data_dir: &Path, config_path: Option<PathBuf>, config: &UpdateConfig) -> Self {
        let probe = InstallProbe::current().ok();
        let install_method = probe
            .as_ref()
            .map_or(InstallMethod::ReadOnly, detect_install_method);
        let exe = probe.map(|p| p.exe).unwrap_or_default();
        let repo = resolve_repo(config.repo.as_deref()).unwrap_or_default();
        let api_base = resolve_api_base(
            std::env::var(ENV_UPDATE_API_URL).ok().as_deref(),
            config.api_base_url.as_deref(),
        );
        Self {
            data_dir: data_dir.to_path_buf(),
            config_path,
            config: config.clone(),
            env_disable_check: env_flag(ENV_DISABLE_UPDATE_CHECK),
            env_disable_auto: env_flag(ENV_DISABLE_AUTOUPDATE),
            exe,
            install_method,
            repo,
            api_base,
            target: BUILD_TARGET.to_owned(),
            public_key: RELEASE_PUBLIC_KEY.to_owned(),
            current_version: CURRENT_VERSION.to_owned(),
            first_check_delay: jittered_first_check(),
            check_interval: CHECK_INTERVAL,
            idle_recheck: IDLE_RECHECK,
            max_archive_bytes: MAX_ARCHIVE_BYTES,
        }
    }

    /// Release source for these options (GitHub or the configured mirror).
    #[must_use]
    pub fn github_source(&self) -> super::GithubSource {
        super::GithubSource::with_api_base(&self.repo, &self.api_base)
    }

    #[must_use]
    pub fn policy(&self) -> UpdatePolicy {
        UpdatePolicy::resolve(
            &self.config,
            self.env_disable_check,
            self.env_disable_auto,
            self.install_method,
        )
    }
}

/// First background check 2–10 minutes after start (jittered so restarts do not align).
#[must_use]
pub fn jittered_first_check() -> Duration {
    let jitter = (uuid::Uuid::new_v4().as_u128() % 481) as u64;
    Duration::from_secs(120 + jitter)
}

/// Handle to a spawned updater task.
#[derive(Debug, Clone)]
pub struct UpdaterHandle {
    pub commands: mpsc::Sender<UpdateCommand>,
    /// Becomes `Some(exe)` once a new binary is installed and the daemon must re-exec.
    pub restart: watch::Receiver<Option<PathBuf>>,
}

/// The updater state machine. Owned by a single task; driven through [`UpdateCommand`]s.
pub struct Updater {
    opts: UpdaterOptions,
    source: Arc<dyn ReleaseSource>,
    host: Arc<dyn UpdateHost>,
    state: PersistedState,
    phase: UpdatePhase,
    error: Option<String>,
    apply_requested: bool,
    restarting: bool,
    last_published: Option<UpdateStatus>,
    restart_tx: watch::Sender<Option<PathBuf>>,
}

impl std::fmt::Debug for Updater {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Updater")
            .field("phase", &self.phase)
            .field("install_method", &self.opts.install_method)
            .finish_non_exhaustive()
    }
}

impl Updater {
    #[must_use]
    pub fn new(
        opts: UpdaterOptions,
        source: Arc<dyn ReleaseSource>,
        host: Arc<dyn UpdateHost>,
    ) -> (Self, watch::Receiver<Option<PathBuf>>) {
        let state = state::load(&opts.data_dir);
        let (restart_tx, restart_rx) = watch::channel(None);
        let mut updater = Self {
            opts,
            source,
            host,
            error: state.last_error.clone(),
            state,
            phase: UpdatePhase::Idle,
            apply_requested: false,
            restarting: false,
            last_published: None,
            restart_tx,
        };
        updater.phase = updater.initial_phase();
        (updater, restart_rx)
    }

    fn initial_phase(&self) -> UpdatePhase {
        if !self.opts.policy().check {
            return UpdatePhase::Disabled;
        }
        match self.newer_version() {
            Some(v) if self.staged_for(&v).is_some() => UpdatePhase::Ready,
            Some(_) => UpdatePhase::Available,
            None if self.state.last_checked_at.is_some() => UpdatePhase::UpToDate,
            None => UpdatePhase::Idle,
        }
    }

    /// Spawns the updater loop and returns its handle.
    #[must_use]
    pub fn spawn(self, restart: watch::Receiver<Option<PathBuf>>) -> UpdaterHandle {
        let (tx, rx) = mpsc::channel(32);
        tokio::spawn(self.run(rx));
        UpdaterHandle {
            commands: tx,
            restart,
        }
    }

    async fn run(mut self, mut rx: mpsc::Receiver<UpdateCommand>) {
        self.publish();
        let mut next_check = Instant::now() + self.opts.first_check_delay;
        loop {
            if self.restarting {
                // Keep answering nothing; the daemon is about to re-exec.
                return;
            }
            let waiting_for_idle = self.apply_requested
                && matches!(self.phase, UpdatePhase::Ready | UpdatePhase::WaitingForIdle);
            let checks = self.opts.policy().check;
            tokio::select! {
                cmd = rx.recv() => match cmd {
                    Some(cmd) => self.handle(cmd).await,
                    None => return,
                },
                () = tokio::time::sleep_until(next_check), if checks => {
                    self.check_and_auto_apply().await;
                    next_check = Instant::now() + self.opts.check_interval;
                }
                () = tokio::time::sleep(self.opts.idle_recheck), if waiting_for_idle => {
                    self.try_apply().await;
                }
            }
        }
    }

    /// Current status snapshot.
    #[must_use]
    pub fn status(&self) -> UpdateStatus {
        let policy = self.opts.policy();
        let release = self.state.release.as_ref();
        let latest_version = release
            .filter(|r| !r.draft && !r.prerelease)
            .and_then(ReleaseInfo::version)
            .map(|v| v.to_string());
        UpdateStatus {
            current_version: self.opts.current_version.clone(),
            latest_version,
            phase: self.phase,
            install_method: self.opts.install_method,
            auto_update: self.opts.config.auto && !self.opts.env_disable_auto,
            can_self_update: self.opts.install_method == InstallMethod::Standalone && policy.check,
            manual_command: manual_command(
                self.opts.install_method,
                &self.opts.repo,
                &self.opts.exe,
            ),
            release_notes: release
                .and_then(|r| r.body.as_deref())
                .filter(|b| !b.trim().is_empty())
                .map(|b| truncate_notes(b, MAX_NOTES_BYTES)),
            release_url: release.and_then(|r| r.html_url.clone()),
            last_checked_at: self.state.last_checked_at,
            error: self.error.clone(),
            just_updated: self.state.just_updated.clone(),
        }
    }

    fn publish(&mut self) {
        let status = self.status();
        if self.last_published.as_ref() != Some(&status) {
            self.last_published = Some(status.clone());
            self.host.publish(status);
        }
    }

    fn set_phase(&mut self, phase: UpdatePhase) {
        self.phase = phase;
        self.publish();
    }

    fn fail(&mut self, message: String) {
        warn!(error = %message, "self-update failed");
        self.error = Some(message);
        self.apply_requested = false;
        self.set_phase(UpdatePhase::Error);
    }

    fn persist(&self) {
        if let Err(err) = state::save(&self.opts.data_dir, &self.state) {
            warn!(error = %err, "failed saving update state");
        }
    }

    fn newer_version(&self) -> Option<Version> {
        self.state
            .release
            .as_ref()
            .and_then(|r| newer_stable_version(&self.opts.current_version, r))
    }

    fn staged_for(&self, version: &Version) -> Option<&StagedBinary> {
        self.state
            .staged
            .as_ref()
            .filter(|s| parse_version(&s.version).as_ref() == Some(version) && s.path.is_file())
    }

    /// Handles one client or daemon request.
    pub async fn handle(&mut self, cmd: UpdateCommand) {
        match cmd {
            UpdateCommand::Check => {
                if let Some(reason) = self.disabled_reason() {
                    self.error = Some(reason);
                    self.set_phase(UpdatePhase::Disabled);
                    return;
                }
                self.check_and_auto_apply().await;
            }
            UpdateCommand::Apply => self.apply_now().await,
            UpdateCommand::SetAuto(enabled) => self.set_auto(enabled).await,
            UpdateCommand::AckNotes => {
                if self.state.just_updated.take().is_some() {
                    self.persist();
                }
                self.publish();
            }
            UpdateCommand::MarkHealthy => self.mark_healthy(),
        }
    }

    fn disabled_reason(&self) -> Option<String> {
        if self.opts.policy().check {
            return None;
        }
        Some(if self.opts.install_method == InstallMethod::Dev {
            "Update checks are off for source builds (`target/` directory).".to_owned()
        } else if self.opts.env_disable_check {
            format!("Update checks are disabled by {ENV_DISABLE_UPDATE_CHECK}.")
        } else {
            "Update checks are disabled (`[update] check = false` in config.toml).".to_owned()
        })
    }

    async fn check_and_auto_apply(&mut self) {
        let Some(version) = self.check().await else {
            return;
        };
        let policy = self.opts.policy();
        let skipped = self
            .state
            .skipped_version
            .as_deref()
            .and_then(parse_version)
            .is_some_and(|s| s == version);
        if !policy.auto || skipped {
            return;
        }
        if self.ensure_staged(&version).await {
            self.apply_requested = true;
            self.try_apply().await;
        }
    }

    /// Looks up the latest release. Returns the newer version, if any.
    pub async fn check(&mut self) -> Option<Version> {
        self.set_phase(UpdatePhase::Checking);
        let etag = self
            .state
            .etag
            .clone()
            .filter(|_| self.state.release.is_some());
        let mut result = self.source.latest(etag.as_deref()).await;
        if matches!(result, Ok(LatestRelease::NotModified)) && self.state.release.is_none() {
            result = self.source.latest(None).await;
        }
        match result {
            Ok(LatestRelease::NotModified) => {}
            Ok(LatestRelease::NoRelease) => {
                self.state.release = None;
                self.state.etag = None;
            }
            Ok(LatestRelease::Fresh { release, etag }) => {
                self.state.release = Some(*release);
                self.state.etag = etag;
            }
            Err(err) => {
                self.persist();
                self.fail(format!("Update check failed: {err}"));
                return None;
            }
        }
        self.state.last_checked_at = Some(Utc::now());
        self.state.last_error = None;
        self.error = None;
        let newer = self.newer_version();
        let phase = match &newer {
            Some(v) if self.staged_for(v).is_some() => UpdatePhase::Ready,
            Some(_) => UpdatePhase::Available,
            None => {
                self.discard_staged();
                UpdatePhase::UpToDate
            }
        };
        self.persist();
        self.set_phase(phase);
        newer
    }

    fn discard_staged(&mut self) {
        if let Some(staged) = self.state.staged.take() {
            let _ = std::fs::remove_file(&staged.path);
        }
    }

    async fn apply_now(&mut self) {
        if let Some(reason) = self.disabled_reason() {
            self.error = Some(reason);
            self.set_phase(UpdatePhase::Disabled);
            return;
        }
        if self.opts.install_method != InstallMethod::Standalone {
            let cmd = manual_command(self.opts.install_method, &self.opts.repo, &self.opts.exe)
                .unwrap_or_default();
            self.error = Some(format!(
                "This {} install cannot update itself. Run: {cmd}",
                install_label(self.opts.install_method)
            ));
            self.publish();
            return;
        }
        let version = match self.newer_version() {
            Some(v) => Some(v),
            None => self.check().await,
        };
        let Some(version) = version else {
            return;
        };
        if self.ensure_staged(&version).await {
            self.apply_requested = true;
            self.try_apply().await;
        }
    }

    async fn set_auto(&mut self, enabled: bool) {
        self.opts.config.auto = enabled;
        let mut error = None;
        if let Some(path) = &self.opts.config_path
            && let Err(err) = config_edit::set_update_auto(path, enabled)
        {
            error = Some(format!("Could not save `[update] auto`: {err}"));
        }
        if enabled && self.opts.env_disable_auto && error.is_none() {
            error = Some(format!(
                "{ENV_DISABLE_AUTOUPDATE} is set; automatic updates stay off for this daemon."
            ));
        }
        if !enabled && self.apply_requested && self.phase == UpdatePhase::WaitingForIdle {
            // Turning auto-update off cancels a pending automatic apply.
            self.apply_requested = false;
            self.phase = UpdatePhase::Ready;
        }
        self.error = error;
        self.publish();
        if enabled
            && self.phase == UpdatePhase::Available
            && self.opts.policy().auto
            && let Some(version) = self.newer_version()
            && self.ensure_staged(&version).await
        {
            self.apply_requested = true;
            self.try_apply().await;
        }
    }

    /// Ensures a verified binary for `version` is staged. Returns `true` when ready.
    pub async fn ensure_staged(&mut self, version: &Version) -> bool {
        if self.staged_for(version).is_some() {
            if self.phase != UpdatePhase::Ready {
                self.set_phase(UpdatePhase::Ready);
            }
            return true;
        }
        self.error = None;
        self.set_phase(UpdatePhase::Downloading);
        match self.download_and_stage(version).await {
            Ok(staged) => {
                info!(version = %staged.version, "staged verified Hespa update");
                if self
                    .state
                    .staged
                    .as_ref()
                    .is_some_and(|old| old.path != staged.path)
                {
                    self.discard_staged();
                }
                self.state.staged = Some(staged);
                self.persist();
                self.set_phase(UpdatePhase::Ready);
                true
            }
            Err(err) => {
                self.fail(format!("Update to v{version} failed: {err}"));
                false
            }
        }
    }

    async fn download_and_stage(&self, version: &Version) -> Result<StagedBinary, UpdateError> {
        let release = self
            .state
            .release
            .clone()
            .ok_or_else(|| UpdateError::Metadata("no release information".to_owned()))?;
        let archive_name = release.archive_name(&self.opts.target);
        let archive_asset = release.asset(&archive_name).ok_or_else(|| {
            UpdateError::Metadata(format!(
                "release {} has no build for {} ({archive_name})",
                release.tag_name, self.opts.target
            ))
        })?;
        let sums_asset = release
            .asset(SUMS_ASSET)
            .ok_or_else(|| UpdateError::Metadata(format!("release lacks {SUMS_ASSET}")))?;
        let sig_asset = release.asset(SIG_ASSET).ok_or_else(|| {
            UpdateError::Signature(format!(
                "release {} is not signed ({SIG_ASSET} missing); refusing to install it automatically",
                release.tag_name
            ))
        })?;

        let sig = self
            .source
            .download(&sig_asset.browser_download_url, MAX_SMALL_ASSET_BYTES)
            .await?;
        let sums = self
            .source
            .download(&sums_asset.browser_download_url, MAX_SMALL_ASSET_BYTES)
            .await?;
        let sig_text = String::from_utf8(sig)
            .map_err(|_| UpdateError::Signature("signature file is not UTF-8".to_owned()))?;
        verify_signature(&sums, &sig_text, &self.opts.public_key)?;
        let sums_text = String::from_utf8(sums)
            .map_err(|_| UpdateError::Checksum(format!("{SUMS_ASSET} is not UTF-8")))?;

        if archive_asset.size > self.opts.max_archive_bytes {
            return Err(UpdateError::TooLarge {
                limit: self.opts.max_archive_bytes,
            });
        }
        let archive = self
            .source
            .download(
                &archive_asset.browser_download_url,
                self.opts.max_archive_bytes,
            )
            .await?;

        let dest = state::staged_dir(&self.opts.data_dir).join(format!("hespa-{version}"));
        let dest_clone = dest.clone();
        tokio::task::spawn_blocking(move || -> Result<(), UpdateError> {
            verify_archive_checksum(&sums_text, &archive_name, &archive)?;
            extract_hespa_binary(&archive, &dest_clone, MAX_BINARY_BYTES)
        })
        .await
        .map_err(|e| UpdateError::Archive(format!("extraction task failed: {e}")))??;

        let expected = version.to_string();
        if let Err(err) = self_check(&dest, &expected).await {
            let _ = std::fs::remove_file(&dest);
            return Err(err);
        }
        Ok(StagedBinary {
            version: expected,
            path: dest,
        })
    }

    /// Applies the staged update once the host is idle. Returns `true` when the
    /// binary was swapped and a restart was requested.
    pub async fn try_apply(&mut self) -> bool {
        if !matches!(self.phase, UpdatePhase::Ready | UpdatePhase::WaitingForIdle) {
            return false;
        }
        if let Some(reason) = self.host.busy_reason().await {
            if self.phase != UpdatePhase::WaitingForIdle {
                info!(%reason, "update ready; waiting until Hespa is idle");
            }
            self.set_phase(UpdatePhase::WaitingForIdle);
            return false;
        }
        self.apply().await
    }

    async fn apply(&mut self) -> bool {
        let Some(staged) = self.state.staged.clone().filter(|s| s.path.is_file()) else {
            self.fail("The staged update binary is missing; check again.".to_owned());
            return false;
        };
        self.set_phase(UpdatePhase::Applying);

        let backups = self.opts.data_dir.join("backups");
        let mut backup_dir = backups.join(format!("pre-update-v{}", staged.version));
        if backup_dir.exists() {
            backup_dir = backups.join(format!(
                "pre-update-v{}-{}",
                staged.version,
                Utc::now().format("%Y%m%d-%H%M%S")
            ));
        }
        if let Err(err) = self.host.pre_update_backup(backup_dir).await {
            self.fail(format!(
                "Pre-update backup failed; update not applied: {err}"
            ));
            return false;
        }
        let data_dir = self.opts.data_dir.clone();
        let _ =
            tokio::task::spawn_blocking(move || crate::backup::prune_managed_backups(&data_dir))
                .await;

        let exe = self.opts.exe.clone();
        let new_bin = staged.path.clone();
        let swap = tokio::task::spawn_blocking(move || state::install_binary(&exe, &new_bin))
            .await
            .map_err(|e| std::io::Error::other(e.to_string()))
            .and_then(|r| r);
        if let Err(err) = swap {
            self.fail(format!(
                "Could not replace {}: {err}",
                self.opts.exe.display()
            ));
            return false;
        }

        let release = self.state.release.as_ref();
        self.state.pending_verification = Some(PendingVerification {
            from_version: self.opts.current_version.clone(),
            to_version: staged.version.clone(),
            boot_attempts: 0,
            release_notes: release
                .and_then(|r| r.body.as_deref())
                .filter(|b| !b.trim().is_empty())
                .map(|b| truncate_notes(b, MAX_NOTES_BYTES)),
            release_url: release.and_then(|r| r.html_url.clone()),
        });
        self.discard_staged();
        self.state.just_updated = None;
        self.persist();
        info!(
            from = %self.opts.current_version,
            to = %staged.version,
            "installed update; restarting Hespa"
        );
        self.apply_requested = false;
        self.restarting = true;
        let _ = self.restart_tx.send(Some(self.opts.exe.clone()));
        true
    }

    /// Called once the (possibly updated) daemon is listening again.
    pub fn mark_healthy(&mut self) {
        let Some(pending) = self.state.pending_verification.clone() else {
            return;
        };
        let same = parse_version(&pending.to_version) == parse_version(&self.opts.current_version);
        self.state.pending_verification = None;
        if same {
            let applied = AppliedUpdate {
                from_version: pending.from_version.clone(),
                to_version: pending.to_version.clone(),
                release_notes: pending.release_notes,
                release_url: pending.release_url,
            };
            self.state.just_updated = Some(applied);
            self.state.skipped_version = None;
            self.host.notify(
                "Hespa updated",
                &format!(
                    "Hespa was updated from v{} to v{}.",
                    pending.from_version, pending.to_version
                ),
            );
            if matches!(self.phase, UpdatePhase::Available | UpdatePhase::Ready)
                && self.newer_version().is_none()
            {
                self.phase = UpdatePhase::UpToDate;
            }
        }
        self.persist();
        self.publish();
    }
}

fn install_label(method: InstallMethod) -> &'static str {
    match method {
        InstallMethod::Standalone => "standalone",
        InstallMethod::Cargo => "cargo",
        InstallMethod::Homebrew => "Homebrew",
        InstallMethod::Dev => "source",
        InstallMethod::ReadOnly => "read-only",
    }
}

/// Runs `<staged> --version` (15 s timeout) and requires it to report `expected`.
pub(crate) async fn self_check(binary: &Path, expected: &str) -> Result<(), UpdateError> {
    let mut cmd = tokio::process::Command::new(binary);
    cmd.arg("--version")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    // The staged binary was just written; on Linux another thread's fork may still hold
    // its write descriptor for a moment (ETXTBSY), so retry that case briefly.
    let fut = hespa_engine::output_with_busy_retry(&mut cmd);
    let output = tokio::time::timeout(Duration::from_secs(15), fut)
        .await
        .map_err(|_| UpdateError::SelfCheck("`--version` timed out".to_owned()))?
        .map_err(|e| UpdateError::SelfCheck(format!("could not run staged binary: {e}")))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    if !output.status.success() || !version_output_matches(&stdout, expected) {
        return Err(UpdateError::SelfCheck(format!(
            "expected version {expected}, got `{}`",
            stdout.trim()
        )));
    }
    Ok(())
}

// ============================================================================
// Daemon integration
// ============================================================================

/// [`UpdateHost`] backed by the daemon's [`SessionManager`] (held weakly).
#[derive(Debug, Clone)]
pub struct ManagerHost(pub Weak<SessionManager>);

#[async_trait]
impl UpdateHost for ManagerHost {
    async fn busy_reason(&self) -> Option<String> {
        match self.0.upgrade() {
            Some(mgr) => mgr.busy_reason().await,
            None => Some("daemon is shutting down".to_owned()),
        }
    }

    async fn pre_update_backup(&self, dir: PathBuf) -> Result<(), String> {
        let mgr = self
            .0
            .upgrade()
            .ok_or_else(|| "daemon is shutting down".to_owned())?;
        mgr.backup_databases_to(dir).await.map(|_| ())
    }

    fn publish(&self, status: UpdateStatus) {
        if let Some(mgr) = self.0.upgrade() {
            mgr.set_update_status(status);
        }
    }

    fn notify(&self, title: &str, body: &str) {
        if let Some(mgr) = self.0.upgrade() {
            mgr.notify(title, body);
        }
    }
}

impl SessionManager {
    /// Spawns the self-updater for this daemon and wires its commands and status
    /// into the WebSocket API. Returns the restart signal receiver.
    pub fn start_updater(
        self: &Arc<Self>,
        opts: UpdaterOptions,
        source: Arc<dyn ReleaseSource>,
    ) -> UpdaterHandle {
        let host: Arc<dyn UpdateHost> = Arc::new(ManagerHost(Arc::downgrade(self)));
        let (updater, restart) = Updater::new(opts, source, host);
        self.set_update_status(updater.status());
        let handle = updater.spawn(restart);
        self.attach_updater(handle.commands.clone());
        handle
    }
}

/// [`UpdateHost`] that is always idle and publishes nowhere (offline status, CLI).
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopHost;

#[async_trait]
impl UpdateHost for NoopHost {
    async fn busy_reason(&self) -> Option<String> {
        None
    }

    async fn pre_update_backup(&self, _dir: PathBuf) -> Result<(), String> {
        Ok(())
    }

    fn publish(&self, _status: UpdateStatus) {}

    fn notify(&self, _title: &str, _body: &str) {}
}

/// Status from local state only (no network), e.g. for `hespa doctor`.
#[must_use]
pub fn offline_status(opts: UpdaterOptions) -> UpdateStatus {
    let source: Arc<dyn ReleaseSource> = Arc::new(opts.github_source());
    let (updater, _rx) = Updater::new(opts, source, Arc::new(NoopHost));
    updater.status()
}
