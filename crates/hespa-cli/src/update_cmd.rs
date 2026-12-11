//! `hespa update`: check for, apply, or roll back self-updates.
//!
//! With a running daemon the request goes through it (so the update waits until
//! no turn is running and the daemon restarts itself). Without a daemon the
//! binary is updated in place directly.

use std::io::{IsTerminal, Write};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use hespa_daemon::update::{self, InstallProbe, UpdateHost, Updater, UpdaterOptions, state};
use hespa_proto::{
    ClientFrame, HespaConfig, InstallMethod, ServerFrame, UpdatePhase, UpdateStatus,
};
use tokio::net::TcpStream;

use crate::client::{WsStream, connect_and_hello, recv_any_frame, send_frame};
use crate::daemon_ctl::{normalize_local_bind_addr, stop_background_daemon};
use crate::service;

/// Options of `hespa update`.
#[derive(Debug, Clone, Copy, Default)]
pub struct UpdateArgs {
    pub check_only: bool,
    pub rollback: bool,
    pub yes: bool,
    pub json: bool,
}

/// Entry point for `hespa update`.
pub async fn run_update_command(
    ws_url: &str,
    data_dir: &Path,
    config_path: &Path,
    cfg: &HespaConfig,
    args: UpdateArgs,
) -> Result<()> {
    let bind: SocketAddr = cfg
        .daemon_bind
        .parse()
        .context("invalid daemon_bind in config.toml")?;
    if args.rollback {
        return run_rollback(data_dir, bind, args).await;
    }
    let daemon_running = TcpStream::connect(normalize_local_bind_addr(bind))
        .await
        .is_ok()
        || ws_url_reachable(ws_url).await;
    if daemon_running {
        return run_via_daemon(ws_url, args).await;
    }
    // A daemon started with another `--bind` is not reachable at the configured address;
    // replacing the binary under it would leave it running the old build.
    if let Some(pid) = live_daemon_pid(data_dir) {
        bail!(
            "a Hespa daemon is running (pid {pid}) but not on {bind}: pass `--url ws://<its address>/ws` so it updates itself, or stop it first (`hespa daemon stop`)"
        );
    }
    run_standalone(data_dir, config_path, cfg, args).await
}

/// Whether the daemon `--url` points at accepts connections.
async fn ws_url_reachable(ws_url: &str) -> bool {
    let Some(rest) = ws_url
        .strip_prefix("ws://")
        .or_else(|| ws_url.strip_prefix("wss://"))
    else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or_default();
    if authority.is_empty() {
        return false;
    }
    let addr = if authority.contains(':') {
        authority.to_owned()
    } else if ws_url.starts_with("wss://") {
        format!("{authority}:443")
    } else {
        format!("{authority}:80")
    };
    tokio::time::timeout(Duration::from_secs(2), TcpStream::connect(addr))
        .await
        .is_ok_and(|r| r.is_ok())
}

/// The pid in `daemon.pid` when that process is alive (Unix; `None` elsewhere).
fn live_daemon_pid(data_dir: &Path) -> Option<u32> {
    let pid: u32 = std::fs::read_to_string(crate::config::pid_file_path(data_dir))
        .ok()?
        .trim()
        .parse()
        .ok()?;
    if pid == std::process::id() {
        return None;
    }
    #[cfg(unix)]
    {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
            .then_some(pid)
    }
    #[cfg(not(unix))]
    {
        None
    }
}

fn print_status(status: &UpdateStatus) {
    println!("Current version : v{}", status.current_version);
    match &status.latest_version {
        Some(latest) => println!("Latest release  : v{latest}"),
        None => println!("Latest release  : unknown"),
    }
    println!("Status          : {}", phase_label(status.phase));
    println!("Install method  : {}", install_label(status.install_method));
    println!(
        "Auto-update     : {}",
        if status.auto_update { "on" } else { "off" }
    );
    if let Some(err) = &status.error {
        println!("Note            : {err}");
    }
}

fn print_notes(status: &UpdateStatus) {
    if let Some(notes) = status.release_notes.as_deref().filter(|n| !n.is_empty()) {
        println!("\nRelease notes:\n{notes}");
    }
    if let Some(url) = &status.release_url {
        println!("\n{url}");
    }
}

fn phase_label(phase: UpdatePhase) -> &'static str {
    match phase {
        UpdatePhase::Disabled => "update checks disabled",
        UpdatePhase::Idle => "not checked yet",
        UpdatePhase::Checking => "checking",
        UpdatePhase::UpToDate => "up to date",
        UpdatePhase::Available => "update available",
        UpdatePhase::Downloading => "downloading",
        UpdatePhase::Ready => "verified update ready",
        UpdatePhase::WaitingForIdle => "waiting until Hespa is idle",
        UpdatePhase::Applying => "applying",
        UpdatePhase::Error => "error",
    }
}

fn install_label(method: InstallMethod) -> &'static str {
    match method {
        InstallMethod::Standalone => "standalone (self-updating)",
        InstallMethod::Cargo => "cargo install",
        InstallMethod::Homebrew => "Homebrew",
        InstallMethod::Dev => "source build",
        InstallMethod::ReadOnly => "read-only directory",
    }
}

fn update_available(status: &UpdateStatus) -> bool {
    matches!(
        status.phase,
        UpdatePhase::Available
            | UpdatePhase::Downloading
            | UpdatePhase::Ready
            | UpdatePhase::WaitingForIdle
            | UpdatePhase::Applying
    )
}

fn print_json(status: &UpdateStatus) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(status)?);
    Ok(())
}

fn confirm(question: &str, yes: bool) -> Result<bool> {
    if yes {
        return Ok(true);
    }
    if !std::io::stdin().is_terminal() {
        bail!("refusing to update without confirmation; re-run with `--yes`");
    }
    print!("{question} [y/N] ");
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    Ok(matches!(line.trim(), "y" | "Y" | "yes" | "YES" | "Yes"))
}

/// Explains why nothing will be installed. Returns `true` when the caller should stop.
fn report_not_installable(status: &UpdateStatus, args: UpdateArgs) -> Result<bool> {
    if !update_available(status) {
        if args.json {
            print_json(status)?;
        } else if status.phase == UpdatePhase::Error || status.phase == UpdatePhase::Disabled {
            print_status(status);
        } else {
            println!("Hespa v{} is up to date.", status.current_version);
        }
        return Ok(true);
    }
    if args.check_only {
        if args.json {
            print_json(status)?;
        } else {
            print_status(status);
            print_notes(status);
            if let Some(cmd) = &status.manual_command {
                println!("\nUpdate with:\n  {cmd}");
            } else if status.auto_update {
                println!("\nAuto-update is on: it will be installed when Hespa is idle.");
            } else {
                println!("\nInstall it with `hespa update`.");
            }
        }
        return Ok(true);
    }
    if !status.can_self_update {
        if args.json {
            print_json(status)?;
        } else {
            print_status(status);
            print_notes(status);
            if let Some(cmd) = &status.manual_command {
                println!("\nThis install cannot update itself. Update with:\n  {cmd}");
            }
        }
        return Ok(true);
    }
    Ok(false)
}

// ----------------------------------------------------------------------------
// Through the running daemon
// ----------------------------------------------------------------------------

async fn next_status(ws: &mut WsStream, timeout: Duration) -> Result<UpdateStatus> {
    let fut = async {
        loop {
            match recv_any_frame(ws).await? {
                ServerFrame::UpdateStatus { status } => return Ok(status),
                ServerFrame::Error { code, message } if code == "invalid_frame" => {
                    bail!(
                        "the running daemon does not support updates yet ({message}); restart it with `hespa daemon stop && hespa daemon start`"
                    )
                }
                _ => {}
            }
        }
    };
    tokio::time::timeout(timeout, fut)
        .await
        .context("timed out waiting for the daemon's update status")?
}

async fn run_via_daemon(ws_url: &str, args: UpdateArgs) -> Result<()> {
    let mut ws = connect_and_hello(ws_url).await?;
    let initial = next_status(&mut ws, Duration::from_secs(10)).await?;
    if initial.phase == UpdatePhase::Disabled {
        return report_not_installable(&initial, args).map(|_| ());
    }

    send_frame(&mut ws, &ClientFrame::CheckForUpdate).await?;
    let mut seen_checking = initial.phase == UpdatePhase::Checking;
    let status = loop {
        let status = next_status(&mut ws, Duration::from_secs(90)).await?;
        match status.phase {
            UpdatePhase::Checking => seen_checking = true,
            UpdatePhase::Disabled | UpdatePhase::Error => break status,
            _ if seen_checking => break status,
            _ => {}
        }
    };
    if report_not_installable(&status, args)? {
        return Ok(());
    }
    if !args.json {
        print_status(&status);
        print_notes(&status);
        println!();
    }
    let latest = status.latest_version.clone().unwrap_or_default();
    if !confirm(&format!("Update Hespa to v{latest} now?"), args.yes)? {
        println!("Update cancelled.");
        return Ok(());
    }

    send_frame(&mut ws, &ClientFrame::ApplyUpdate).await?;
    let mut last_phase = None;
    loop {
        let status = match next_status(&mut ws, Duration::from_secs(1800)).await {
            Ok(s) => s,
            // The daemon closes the socket when it re-execs into the new binary.
            Err(_) if last_phase == Some(UpdatePhase::Applying) => break,
            Err(err) => return Err(err),
        };
        if last_phase != Some(status.phase) && !args.json {
            match status.phase {
                UpdatePhase::Downloading => println!("Downloading and verifying v{latest}..."),
                UpdatePhase::Ready => println!("Verified update staged."),
                UpdatePhase::WaitingForIdle => println!(
                    "Waiting until running turns, permission prompts, and jobs finish \
                     (Ctrl+C leaves the update scheduled)..."
                ),
                UpdatePhase::Applying => println!("Backing up databases and restarting..."),
                _ => {}
            }
        }
        if status.phase == UpdatePhase::Error {
            bail!(
                "{}",
                status.error.unwrap_or_else(|| "update failed".to_owned())
            );
        }
        if status.error.is_some() && status.phase == UpdatePhase::Available {
            // e.g. a non-standalone install refused to apply.
            bail!("{}", status.error.unwrap_or_default());
        }
        last_phase = Some(status.phase);
    }
    drop(ws);

    // Wait for the restarted daemon and report its version.
    for _ in 0..120 {
        tokio::time::sleep(Duration::from_millis(500)).await;
        if let Ok(mut ws) = connect_and_hello(ws_url).await
            && let Ok(status) = next_status(&mut ws, Duration::from_secs(5)).await
        {
            if args.json {
                print_json(&status)?;
            } else {
                println!(
                    "Hespa daemon restarted on v{}. Restart open TUI sessions to use it as well.",
                    status.current_version
                );
            }
            return Ok(());
        }
    }
    bail!(
        "the daemon did not come back after the update; check the daemon log or run `hespa update --rollback`"
    )
}

// ----------------------------------------------------------------------------
// Without a daemon
// ----------------------------------------------------------------------------

#[derive(Debug)]
struct CliHost {
    data_dir: std::path::PathBuf,
    config_path: std::path::PathBuf,
}

#[async_trait]
impl UpdateHost for CliHost {
    async fn busy_reason(&self) -> Option<String> {
        None
    }

    async fn pre_update_backup(&self, dir: std::path::PathBuf) -> Result<(), String> {
        // No daemon owns the databases right now; snapshot them via `VACUUM INTO`.
        crate::backup::snapshot_to_dir(&self.data_dir, &self.config_path, &dir)
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    fn publish(&self, _status: UpdateStatus) {}

    fn notify(&self, _title: &str, _body: &str) {}
}

async fn run_standalone(
    data_dir: &Path,
    config_path: &Path,
    cfg: &HespaConfig,
    args: UpdateArgs,
) -> Result<()> {
    let mut opts = UpdaterOptions::detect(data_dir, Some(config_path.to_path_buf()), &cfg.update);
    // An explicit `hespa update` is a user request, not a background check.
    opts.config.check = true;
    opts.env_disable_check = false;
    let exe = opts.exe.clone();
    let host: Arc<dyn UpdateHost> = Arc::new(CliHost {
        data_dir: data_dir.to_path_buf(),
        config_path: config_path.to_path_buf(),
    });
    let source = Arc::new(opts.github_source());
    let (mut updater, _restart) = Updater::new(opts, source, host);
    if updater.status().phase == UpdatePhase::Disabled {
        return report_not_installable(&updater.status(), args).map(|_| ());
    }

    let newer = updater.check().await;
    let status = updater.status();
    if report_not_installable(&status, args)? {
        return Ok(());
    }
    let Some(version) = newer else {
        return Ok(());
    };
    if !args.json {
        print_status(&status);
        print_notes(&status);
        println!();
    }
    if !confirm(&format!("Update Hespa to v{version} now?"), args.yes)? {
        println!("Update cancelled.");
        return Ok(());
    }
    if !args.json {
        println!("Downloading and verifying v{version}...");
    }
    if !updater.ensure_staged(&version).await || !updater.try_apply().await {
        let status = updater.status();
        bail!(
            "{}",
            status.error.unwrap_or_else(|| "update failed".to_owned())
        );
    }
    if args.json {
        print_json(&updater.status())?;
    } else {
        println!(
            "Updated {} to v{version} (previous binary kept at {}).",
            exe.display(),
            state::prev_path(&exe).display()
        );
    }
    Ok(())
}

// ----------------------------------------------------------------------------
// Rollback
// ----------------------------------------------------------------------------

async fn binary_version(path: &Path) -> Option<String> {
    let out = tokio::process::Command::new(path)
        .arg("--version")
        .output()
        .await
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.split_whitespace().last().map(str::to_owned)
}

async fn run_rollback(data_dir: &Path, bind: SocketAddr, args: UpdateArgs) -> Result<()> {
    let exe = InstallProbe::current()
        .context("could not resolve the running hespa binary")?
        .exe;
    let prev = state::prev_path(&exe);
    if !prev.is_file() {
        bail!(
            "no previous binary found at {} (nothing to roll back to)",
            prev.display()
        );
    }
    let prev_version = binary_version(&prev)
        .await
        .unwrap_or_else(|| "unknown".to_owned());
    if !confirm(
        &format!(
            "Roll back {} from v{} to v{prev_version}?",
            exe.display(),
            update::CURRENT_VERSION
        ),
        args.yes,
    )? {
        println!("Rollback cancelled.");
        return Ok(());
    }
    state::swap_with_prev(&exe).with_context(|| format!("failed restoring {}", prev.display()))?;

    let mut st = state::load(data_dir);
    st.pending_verification = None;
    st.just_updated = None;
    st.staged = None;
    st.skipped_version = Some(update::CURRENT_VERSION.to_owned());
    st.last_error = None;
    state::save(data_dir, &st).context("failed saving update state")?;

    let restarted = restart_daemon_if_running(&exe, data_dir, bind).await?;
    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "rolled_back_from": update::CURRENT_VERSION,
                "rolled_back_to": prev_version,
                "binary": exe.display().to_string(),
                "daemon_restarted": restarted,
            }))?
        );
    } else {
        println!(
            "Rolled back to v{prev_version}. v{} will not be installed automatically again.",
            update::CURRENT_VERSION
        );
        if restarted {
            println!("Restarted the Hespa daemon.");
        }
    }
    Ok(())
}

/// Restarts a running daemon so the restored binary at `exe` takes effect.
async fn restart_daemon_if_running(exe: &Path, data_dir: &Path, bind: SocketAddr) -> Result<bool> {
    if service::restart_service(exe)? {
        return Ok(true);
    }
    let connect = normalize_local_bind_addr(bind);
    if TcpStream::connect(connect).await.is_err() {
        return Ok(false);
    }
    stop_background_daemon(data_dir).await?;
    for _ in 0..40 {
        if TcpStream::connect(connect).await.is_err() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    // Spawn the restored binary itself (this process still runs the replaced one).
    let status = tokio::process::Command::new(exe)
        .arg("--data-dir")
        .arg(data_dir)
        .args(["daemon", "--bind", &bind.to_string(), "start"])
        .status()
        .await
        .with_context(|| format!("failed starting {}", exe.display()))?;
    if !status.success() {
        bail!("`hespa daemon start` exited with {status}");
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_live_daemon_pid_is_detected() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(live_daemon_pid(tmp.path()), None);
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        std::fs::write(
            crate::config::pid_file_path(tmp.path()),
            child.id().to_string(),
        )
        .unwrap();
        assert_eq!(live_daemon_pid(tmp.path()), Some(child.id()));
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(live_daemon_pid(tmp.path()), None);
    }

    #[tokio::test]
    async fn ws_urls_without_a_listener_are_unreachable() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(ws_url_reachable(&format!("ws://127.0.0.1:{port}/ws")).await);
        drop(listener);
        // A test running in parallel may bind a freed port again: one of a few freed
        // ports is enough.
        let mut unreachable = !ws_url_reachable(&format!("ws://127.0.0.1:{port}/ws")).await;
        for _ in 0..4 {
            if unreachable {
                break;
            }
            let port = std::net::TcpListener::bind("127.0.0.1:0")
                .unwrap()
                .local_addr()
                .unwrap()
                .port();
            unreachable = !ws_url_reachable(&format!("ws://127.0.0.1:{port}/ws")).await;
        }
        assert!(unreachable);
        assert!(!ws_url_reachable("http://127.0.0.1/ws").await);
    }
}
