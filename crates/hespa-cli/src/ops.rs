//! First-run onboarding wizard (`hespa onboard`), interactive channel DM pairing
//! (`hespa pairing`).

use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use hespa_engine::router::MultiEngineFactory;
use hespa_proto::{
    AuthMode, ChannelKind, ClientFrame, CreateBotSpec, EngineKind, PermissionMode, ReasoningEffort,
    ServerFrame,
};
use serde_json::json;

use crate::client::{connect_and_hello, recv_frame, send_frame};
use crate::config::{load_or_create_config, save_config};
use crate::service;

// ============================================================================
// `hespa pairing`
// ============================================================================

#[derive(Debug, Subcommand)]
pub enum PairingAction {
    /// List pending DM pairing codes from the running daemon.
    List,
    /// Approve a pending 8-char pairing code and persist the ID into `config.toml`.
    Approve {
        /// Optional channel hint (`telegram`, `discord`, `slack`, `matrix`, `signal`, `email`) or the 8-char pairing code directly.
        first: String,
        /// Optional 8-char pairing code when `<channel>` is given first (`hespa pairing approve slack ABCD1234`).
        second: Option<String>,
    },
    /// Reject a pending pairing code.
    Reject {
        /// Optional channel hint (`telegram`, `discord`, `slack`, `matrix`, `signal`, `email`) or the 8-char pairing code directly.
        first: String,
        /// Optional 8-char pairing code when `<channel>` is given first.
        second: Option<String>,
    },
}

fn resolve_pairing_code_arg(first: &str, second: Option<&str>) -> String {
    match second {
        Some(code) if !code.trim().is_empty() => code.trim().to_ascii_uppercase(),
        _ => first.trim().to_ascii_uppercase(),
    }
}

/// Runs `hespa pairing {list, approve, reject}`.
pub async fn run_pairing_command(
    ws_url: &str,
    config_path: &Path,
    action: PairingAction,
    json_output: bool,
) -> Result<()> {
    let mut ws = connect_and_hello(ws_url).await?;
    match action {
        PairingAction::List => {
            send_frame(&mut ws, &ClientFrame::ListPairingCodes).await?;
            let codes = loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::PairingCodes { codes } => break codes,
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            };
            if json_output {
                println!("{}", serde_json::to_string_pretty(&codes)?);
                return Ok(());
            }
            if codes.is_empty() {
                println!("No pending pairing requests.");
                return Ok(());
            }
            println!(
                "{:<10} {:<10} {:<20} {:<20} EXPIRES",
                "CODE", "CHANNEL", "EXTERNAL ID", "USER"
            );
            for c in codes {
                println!(
                    "{:<10} {:<10} {:<20} {:<20} {}",
                    c.code,
                    c.channel.as_str(),
                    c.external_id,
                    c.display_name,
                    c.expires_at.to_rfc3339(),
                );
            }
            Ok(())
        }
        PairingAction::Approve { first, second } => {
            let code = resolve_pairing_code_arg(&first, second.as_deref());
            send_frame(
                &mut ws,
                &ClientFrame::ApprovePairingCode { code: code.clone() },
            )
            .await?;
            let (approved, channel, external_id, persisted, persist_error) = loop {
                match crate::client::recv_matching(&mut ws, |f| {
                    matches!(f, ServerFrame::PairingResolved { .. })
                })
                .await?
                {
                    ServerFrame::PairingResolved {
                        code: resolved_code,
                        approved,
                        channel,
                        external_id,
                        persisted,
                        persist_error,
                    } if resolved_code.eq_ignore_ascii_case(&code) => {
                        break (approved, channel, external_id, persisted, persist_error);
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            };
            if !approved {
                bail!("pairing code `{code}` was not approved");
            }
            if let Some(err) = persist_error {
                bail!(
                    "approved {} pairing `{code}` ({external_id}), but the daemon could not save it to config.toml: {err}",
                    channel.as_str()
                );
            }
            // The daemon persists approvals itself; only a daemon that does not know its
            // config path (embedded/older daemons) leaves the write to this client.
            if !persisted {
                persist_approved_pairing_to_config(config_path, channel, &external_id)?;
            }
            if json_output {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "code": code,
                        "approved": true,
                        "channel": channel.as_str(),
                        "external_id": external_id,
                        "config_path": config_path.display().to_string(),
                    }))?
                );
            } else {
                println!(
                    "Approved {} pairing `{code}` ({external_id}) and saved allowlist to {}.",
                    channel.as_str(),
                    config_path.display()
                );
            }
            Ok(())
        }
        PairingAction::Reject { first, second } => {
            let code = resolve_pairing_code_arg(&first, second.as_deref());
            send_frame(
                &mut ws,
                &ClientFrame::RejectPairingCode { code: code.clone() },
            )
            .await?;
            loop {
                match crate::client::recv_matching(&mut ws, |f| {
                    matches!(f, ServerFrame::PairingResolved { .. })
                })
                .await?
                {
                    ServerFrame::PairingResolved {
                        code: resolved_code,
                        ..
                    } if resolved_code.eq_ignore_ascii_case(&code) => break,
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            }
            if json_output {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({ "code": code, "approved": false }))?
                );
            } else {
                println!("Rejected pairing code `{code}`.");
            }
            Ok(())
        }
    }
}

/// Persists an approved channel `external_id` into the `config.toml` allowlist using the same
/// format-preserving, backup-ring-rotating writer as the daemon.
pub fn persist_approved_pairing_to_config(
    config_path: &Path,
    channel: ChannelKind,
    external_id: &str,
) -> Result<()> {
    hespa_daemon::config_file::persist_pairing_allowlist(config_path, channel, external_id)
        .map(|_| ())
        .map_err(anyhow::Error::msg)
}

// ============================================================================
// `hespa onboard` / `hespa setup` Interactive First-Run Wizard
// ============================================================================

/// Options controlling `hespa onboard` / `hespa setup` execution.
#[derive(Debug, Clone, Default)]
pub struct OnboardOptions {
    /// Non-interactive mode: accept safe recommended defaults without prompting.
    pub yes: bool,
    /// Skip offering to install missing engine CLIs or optional power tools.
    pub skip_install: bool,
    /// Skip offering to launch the TUI at the end of the wizard.
    pub no_launch: bool,
    /// Routine recipes to create on the first bot (`--recipe`, repeatable).
    pub recipes: Vec<String>,
    /// Permission mode of the starter bot(s) (`--permissions`); asked when unset.
    pub permissions: Option<PermissionMode>,
}

/// Result returned by `run_onboard_wizard` so callers can seamlessly launch TUI.
#[derive(Debug, Clone)]
pub struct OnboardOutcome {
    pub launch_tui: bool,
    pub theme: String,
}

/// Built-in Hespa UX themes (strict parity across TUI and Web PWA).
pub const BUILTIN_THEMES: &[&str] = &["neutral", "obsidian", "slate", "light"];

/// Official install & login guidance for an engine CLI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineInstallGuide {
    pub display_name: &'static str,
    pub install_display: &'static str,
    pub login_display: Option<&'static str>,
    pub requires_npm: bool,
    pub auto_installable: bool,
}

/// Supported OS package managers for optional power-tool installation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageManager {
    Brew,
    Apt,
    Dnf,
}

impl PackageManager {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Brew => "brew",
            Self::Apt => "apt-get",
            Self::Dnf => "dnf",
        }
    }
}

/// Returns whether bare `hespa` should automatically invoke the first-run wizard.
#[must_use]
pub const fn should_auto_onboard(
    config_existed_before: bool,
    demo: bool,
    no_onboard: bool,
    has_explicit_url: bool,
    is_interactive_tty: bool,
) -> bool {
    !config_existed_before && !demo && !no_onboard && !has_explicit_url && is_interactive_tty
}

/// Normalizes a theme selection (accepting built-in names, aliases, or an existing TOML path).
pub fn normalize_theme_choice(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("neutral")
        || trimmed.eq_ignore_ascii_case("dark")
    {
        return Ok("neutral".to_owned());
    }
    if trimmed.eq_ignore_ascii_case("obsidian") || trimmed.eq_ignore_ascii_case("oled") {
        return Ok("obsidian".to_owned());
    }
    if trimmed.eq_ignore_ascii_case("slate") {
        return Ok("slate".to_owned());
    }
    if trimmed.eq_ignore_ascii_case("light") {
        return Ok("light".to_owned());
    }
    if Path::new(trimmed).is_file() {
        return Ok(trimmed.to_owned());
    }
    bail!(
        "unknown theme `{trimmed}` (choose one of: {} or an existing .toml theme path)",
        BUILTIN_THEMES.join(", ")
    );
}

/// Returns the official install & login metadata for a supported engine CLI.
#[must_use]
pub const fn engine_install_guide(engine: EngineKind) -> EngineInstallGuide {
    match engine {
        EngineKind::ClaudeCode => EngineInstallGuide {
            display_name: "Claude Code",
            install_display: EngineKind::ClaudeCode.install_command(),
            login_display: EngineKind::ClaudeCode.sign_in_command(),
            requires_npm: false,
            auto_installable: true,
        },
        EngineKind::Codex => EngineInstallGuide {
            display_name: "Codex CLI",
            install_display: EngineKind::Codex.install_command(),
            login_display: EngineKind::Codex.sign_in_command(),
            requires_npm: true,
            auto_installable: true,
        },
        EngineKind::Antigravity => EngineInstallGuide {
            display_name: "Antigravity CLI",
            install_display: EngineKind::Antigravity.install_command(),
            login_display: EngineKind::Antigravity.sign_in_command(),
            requires_npm: false,
            auto_installable: false,
        },
        EngineKind::Gemini => EngineInstallGuide {
            display_name: "Gemini CLI",
            install_display: EngineKind::Gemini.install_command(),
            login_display: EngineKind::Gemini.sign_in_command(),
            requires_npm: true,
            auto_installable: true,
        },
        EngineKind::Acp => EngineInstallGuide {
            display_name: "ACP agent",
            install_display: EngineKind::Acp.install_command(),
            login_display: EngineKind::Acp.sign_in_command(),
            requires_npm: false,
            auto_installable: false,
        },
    }
}

/// Returns a clean starter bot handle for a detected engine CLI.
#[must_use]
pub const fn starter_bot_name(engine: EngineKind, is_primary: bool) -> &'static str {
    if is_primary {
        return "main";
    }
    match engine {
        EngineKind::ClaudeCode => "claude",
        EngineKind::Codex => "codex",
        EngineKind::Antigravity => "agy",
        EngineKind::Gemini => "gemini",
        EngineKind::Acp => "acp",
    }
}

/// Builds a transparent package-manager install command for missing optional media tools.
#[must_use]
pub fn build_media_tools_install_cmd(
    pm: PackageManager,
    missing_yt_dlp: bool,
    missing_ffmpeg: bool,
    missing_poppler: bool,
) -> Option<(String, Vec<String>)> {
    let mut pkgs: Vec<&str> = Vec::new();
    if missing_yt_dlp {
        pkgs.push("yt-dlp");
    }
    if missing_ffmpeg {
        pkgs.push("ffmpeg");
    }
    if missing_poppler {
        match pm {
            PackageManager::Brew => pkgs.push("poppler"),
            PackageManager::Apt | PackageManager::Dnf => pkgs.push("poppler-utils"),
        }
    }
    if pkgs.is_empty() {
        return None;
    }
    let (program, args) = match pm {
        PackageManager::Brew => {
            let mut a = vec!["install".to_owned()];
            a.extend(pkgs.into_iter().map(str::to_owned));
            ("brew".to_owned(), a)
        }
        PackageManager::Apt => {
            let mut a = vec!["apt-get".to_owned(), "install".to_owned(), "-y".to_owned()];
            a.extend(pkgs.into_iter().map(str::to_owned));
            ("sudo".to_owned(), a)
        }
        PackageManager::Dnf => {
            let mut a = vec!["dnf".to_owned(), "install".to_owned(), "-y".to_owned()];
            a.extend(pkgs.into_iter().map(str::to_owned));
            ("sudo".to_owned(), a)
        }
    };
    Some((program, args))
}

fn detect_package_manager() -> Option<PackageManager> {
    if detect_binary("brew") {
        Some(PackageManager::Brew)
    } else if detect_binary("apt-get") {
        Some(PackageManager::Apt)
    } else if detect_binary("dnf") {
        Some(PackageManager::Dnf)
    } else {
        None
    }
}

pub(crate) fn prompt_line(prompt: &str, default: &str, auto_accept: bool) -> Result<String> {
    if auto_accept || !io::stdin().is_terminal() {
        return Ok(default.to_owned());
    }
    print!("{prompt} [{default}]: ");
    io::stdout().flush()?;
    let mut buf = String::new();
    io::stdin().read_line(&mut buf)?;
    let trimmed = buf.trim();
    if trimmed.is_empty() {
        Ok(default.to_owned())
    } else {
        Ok(trimmed.to_owned())
    }
}

pub(crate) fn prompt_yes_no(prompt: &str, default_yes: bool, auto_accept: bool) -> Result<bool> {
    if auto_accept || !io::stdin().is_terminal() {
        return Ok(default_yes);
    }
    let hint = if default_yes { "Y/n" } else { "y/N" };
    print!("{prompt} [{hint}]: ");
    io::stdout().flush()?;
    let mut buf = String::new();
    io::stdin().read_line(&mut buf)?;
    let trimmed = buf.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        Ok(default_yes)
    } else {
        Ok(matches!(trimmed.as_str(), "y" | "yes"))
    }
}

/// Detects whether a binary is runnable via PATH.
#[must_use]
pub fn detect_binary(bin: &str) -> bool {
    Command::new(bin)
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn run_engine_installer(engine: EngineKind) -> Result<bool> {
    match engine {
        EngineKind::ClaudeCode => {
            let status = if detect_binary("curl") && detect_binary("bash") {
                Command::new("bash")
                    .args(["-c", "curl -fsSL https://claude.ai/install.sh | bash"])
                    .status()
                    .context("failed invoking official Claude Code installer")?
            } else if detect_binary("npm") {
                Command::new("npm")
                    .args(["install", "-g", "@anthropic-ai/claude-code"])
                    .status()
                    .context("failed invoking npm for Claude Code")?
            } else {
                println!("  Neither `curl`+`bash` nor `npm` was found on PATH.");
                return Ok(false);
            };
            Ok(status.success())
        }
        EngineKind::Codex => {
            if !detect_binary("npm") {
                println!("  `npm` is required to install Codex CLI (install Node.js 20+ first).");
                return Ok(false);
            }
            let status = Command::new("npm")
                .args(["install", "-g", "@openai/codex"])
                .status()
                .context("failed invoking npm for Codex CLI")?;
            Ok(status.success())
        }
        EngineKind::Gemini => {
            if !detect_binary("npm") {
                println!("  `npm` is required to install Gemini CLI.");
                return Ok(false);
            }
            let status = Command::new("npm")
                .args(["install", "-g", "@google/gemini-cli"])
                .status()
                .context("failed invoking npm for Gemini CLI")?;
            Ok(status.success())
        }
        EngineKind::Antigravity => {
            println!("  Install `agy` using the official Google Antigravity CLI installer.");
            Ok(false)
        }
        EngineKind::Acp => {
            println!("  Install an ACP agent (e.g. `opencode`, `goose`) and put it on PATH.");
            Ok(false)
        }
    }
}

fn run_engine_login(engine: EngineKind, bin: &str) -> Result<bool> {
    let status = match engine {
        EngineKind::ClaudeCode => Command::new(bin)
            .args(["auth", "login"])
            .status()
            .with_context(|| format!("failed invoking `{bin} auth login`"))?,
        EngineKind::Codex => Command::new(bin)
            .arg("login")
            .status()
            .with_context(|| format!("failed invoking `{bin} login`"))?,
        EngineKind::Antigravity | EngineKind::Gemini | EngineKind::Acp => return Ok(true),
    };
    Ok(status.success())
}

fn has_codex_auth() -> bool {
    if std::env::var("OPENAI_API_KEY")
        .ok()
        .is_some_and(|v| !v.trim().is_empty())
    {
        return true;
    }
    directories::BaseDirs::new()
        .map(|b| b.home_dir().join(".codex").join("auth.json").is_file())
        .unwrap_or(false)
}

/// Step 1 line for OpenAI-compatible endpoint bots (they run on OpenCode).
fn print_endpoint_status(engines: &[hespa_proto::EngineAvailability]) {
    match hespa_proto::endpoint_readiness(engines) {
        hespa_proto::EngineReadiness::NotInstalled => println!(
            "  ✗ {:<16} needs OpenCode — install: {}",
            "Endpoint bots",
            hespa_proto::OPENCODE_INSTALL_COMMAND
        ),
        hespa_proto::EngineReadiness::Unknown => {}
        _ => println!(
            "  ✓ {:<16} ready (OpenAI-compatible: Venice, OpenRouter, Ollama, LM Studio… via OpenCode)",
            "Endpoint bots"
        ),
    }
}

/// Runs the interactive `hespa onboard` / `hespa setup` first-run wizard.
#[allow(clippy::too_many_arguments)]
pub async fn run_onboard_wizard(
    config_path: &Path,
    data_dir: &Path,
    bots_dir: &Path,
    ws_url: &str,
    claude_bin: &str,
    agy_bin: &str,
    opts: OnboardOptions,
) -> Result<OnboardOutcome> {
    let interactive = !opts.yes && io::stdin().is_terminal();

    println!(
        "\n==================================================\n  Hespa v{} — Guided Setup & Onboarding\n==================================================\n",
        env!("CARGO_PKG_VERSION")
    );

    let mut cfg = load_or_create_config(config_path)?;
    if !agy_bin.is_empty() {
        cfg.agy_bin = agy_bin.to_owned();
    }

    // ── Step 1/5: Engine CLI Discovery, Install Missing, Auth Check ──────────
    println!("Step 1/5 · Engine CLIs (auto-detect, install & sign-in)");
    let factory = MultiEngineFactory::from_binaries(
        claude_bin,
        cfg.pin_claude_version.clone(),
        &cfg.codex_bin,
        &cfg.gemini_bin,
    )
    .with_agy_bin(cfg.agy_bin.clone());
    let mut engines = factory.detect_all_engines().await;

    let mut installed_any_now = false;
    let print_engines = |list: &[hespa_proto::EngineAvailability]| {
        for e in list
            .iter()
            .filter(|e| e.available || e.engine != EngineKind::Gemini)
        {
            let guide = engine_install_guide(e.engine);
            if e.available {
                let ver = e.version.as_deref().unwrap_or("ready");
                let models_part = if e.models.is_empty() {
                    String::new()
                } else {
                    let noun = if e.models.len() == 1 {
                        "model"
                    } else {
                        "models"
                    };
                    format!(" · {} {noun}", e.models.len())
                };
                match e.engine.fix_command(e.readiness()) {
                    Some(login) => println!(
                        "  ◐ {:<16} installed ({ver}{models_part}), no sign-in detected — sign in: {login}",
                        guide.display_name
                    ),
                    None => println!("  ✓ {:<16} ready ({ver}{models_part})", guide.display_name),
                }
            } else {
                println!(
                    "  ✗ {:<16} missing  — install: {}",
                    guide.display_name, guide.install_display
                );
            }
        }
    };

    print_engines(&engines);
    print_endpoint_status(&engines);

    let ready_count = engines
        .iter()
        .filter(|e| e.available && e.engine != EngineKind::Gemini)
        .count();

    if interactive && !opts.skip_install {
        let missing_installable: Vec<EngineKind> = engines
            .iter()
            .filter(|e| {
                !e.available
                    && e.engine != EngineKind::Gemini
                    && engine_install_guide(e.engine).auto_installable
            })
            .map(|e| e.engine)
            .collect();

        if !missing_installable.is_empty() {
            println!();
            for (idx, eng) in missing_installable.iter().copied().enumerate() {
                let guide = engine_install_guide(eng);
                let default_yes = ready_count == 0 && idx == 0;
                println!("  Official installer: {}", guide.install_display);
                if prompt_yes_no(
                    &format!("  Install {} now?", guide.display_name),
                    default_yes,
                    opts.yes,
                )? {
                    match run_engine_installer(eng) {
                        Ok(true) => {
                            println!("  ✓ Installed {}.", guide.display_name);
                            installed_any_now = true;
                        }
                        Ok(false) => {
                            println!(
                                "  ⚠ {} installer did not complete cleanly.",
                                guide.display_name
                            );
                        }
                        Err(err) => {
                            println!("  ⚠ Could not run {} installer: {err}", guide.display_name);
                        }
                    }
                }
            }
        }
    }

    if installed_any_now {
        println!("\n  Re-scanning engine CLIs...");
        engines = factory.detect_all_engines().await;
        print_engines(&engines);
    }

    // Auth readiness checks for installed CLIs.
    let mut signed_in_now = false;
    if interactive {
        if engines
            .iter()
            .any(|e| e.engine == EngineKind::ClaudeCode && e.available)
            && let Ok(report) =
                hespa_engine::pin::verify_claude_compatibility(claude_bin, None).await
            && !report.logged_in
            && prompt_yes_no(
                "\n  Claude Code is installed but not logged in. Run `claude auth login` now?",
                true,
                opts.yes,
            )?
        {
            let _ = run_engine_login(EngineKind::ClaudeCode, claude_bin);
            signed_in_now = true;
        }
        if engines
            .iter()
            .any(|e| e.engine == EngineKind::Codex && e.available)
            && !has_codex_auth()
            && prompt_yes_no(
                "\n  Codex CLI is installed without cached login or OPENAI_API_KEY. Run `codex login` now?",
                false,
                opts.yes,
            )?
        {
            let _ = run_engine_login(EngineKind::Codex, &cfg.codex_bin);
            signed_in_now = true;
        }
    }
    if signed_in_now {
        engines = factory.detect_all_engines().await;
    }

    let ready_engines: Vec<EngineKind> = engines
        .iter()
        .filter(|e| e.available && !matches!(e.engine, EngineKind::Gemini | EngineKind::Acp))
        .map(|e| e.engine)
        .collect();

    // ── Step 2/5: Optional Power Tools & Private Remote Access ───────────────
    println!("\nStep 2/5 · Optional Power Tools (Playbooks, Sandboxes, Tailscale)");
    let pb_root = hespa_daemon::playbooks::resolve_playbooks_root(data_dir, &cfg.playbooks);
    let pb_caps = hespa_daemon::playbooks::detect_capabilities(&pb_root, &cfg.playbooks);
    println!(
        "  Media tools : yt-dlp={} | ffmpeg={} | voice={} | pdftotext={} | pdftoppm={} | unzip={}",
        if pb_caps.yt_dlp { "ready" } else { "missing" },
        if pb_caps.ffmpeg { "ready" } else { "missing" },
        if pb_caps.whisper_cli {
            "ready"
        } else {
            "missing"
        },
        if pb_caps.pdftotext {
            "ready"
        } else {
            "missing"
        },
        if pb_caps.pdftoppm { "ready" } else { "missing" },
        if pb_caps.unzip { "ready" } else { "missing" },
    );

    if interactive
        && !opts.skip_install
        && let Some(pm) = detect_package_manager()
        && let Some((program, args)) = build_media_tools_install_cmd(
            pm,
            !pb_caps.yt_dlp,
            !pb_caps.ffmpeg,
            !pb_caps.pdftotext || !pb_caps.pdftoppm,
        )
    {
        let preview = format!("{program} {}", args.join(" "));
        println!(
            "  Optional Playbooks media bundle via {}: `{preview}`",
            pm.name()
        );
        if prompt_yes_no(
            "  Install missing Playbooks media tools now?",
            false,
            opts.yes,
        )? {
            let status = Command::new(&program).args(&args).status();
            match status {
                Ok(s) if s.success() => println!("  ✓ Installed Playbooks media tools."),
                Ok(_) => println!("  ⚠ Media tools installation exited non-zero; continuing."),
                Err(err) => println!("  ⚠ Could not launch `{program}`: {err}"),
            }
        }
    }

    let docker_ok = detect_binary("docker");
    let podman_ok = detect_binary("podman");
    let tailscale_ok = detect_binary("tailscale");
    println!(
        "  Sandboxes   : podman={} | docker={}",
        if podman_ok { "ready" } else { "missing" },
        if docker_ok { "ready" } else { "missing" },
    );
    println!(
        "  Tailscale   : {}",
        if tailscale_ok {
            "installed (private HTTPS Web PWA supported)"
        } else {
            "not found"
        }
    );

    // ── Step 3/5: Theme, Network Bind & Background Service ───────────────────
    println!("\nStep 3/5 · Appearance, Network & Background Service");
    // A typo asks again instead of ending the wizard (non-interactive runs keep failing).
    let (bind_input, parsed_bind) = loop {
        let input = prompt_line("  Daemon bind address", &cfg.daemon_bind, opts.yes)?;
        match input.parse::<std::net::SocketAddr>() {
            Ok(addr) => break (input, addr),
            Err(_) if !opts.yes && io::stdin().is_terminal() => {
                println!("  `{input}` is not an address with a port (for example 127.0.0.1:7420).");
            }
            Err(err) => {
                return Err(anyhow::anyhow!(err))
                    .with_context(|| format!("invalid daemon bind address `{input}`"));
            }
        }
    };
    cfg.daemon_bind = bind_input;

    let theme_prompt = format!("  Theme ({})", BUILTIN_THEMES.join(" / "));
    let theme_input = prompt_line(&theme_prompt, &cfg.theme, opts.yes)?;
    cfg.theme = normalize_theme_choice(&theme_input)?;

    if docker_ok || podman_ok {
        let current_img = cfg
            .sandbox_image
            .as_deref()
            .unwrap_or("hespa-sandbox:latest");
        let img = prompt_line("  Default container sandbox image", current_img, opts.yes)?;
        cfg.sandbox_image = (!img.trim().is_empty()).then_some(img);
    }

    save_config(config_path, &cfg)?;
    println!("  ✓ Saved validated config to {}.", config_path.display());

    let mut tailscale_url: Option<String> = None;
    if interactive
        && tailscale_ok
        && parsed_bind.ip().is_loopback()
        && prompt_yes_no(
            &format!(
                "  Expose Hespa Web PWA privately on your Tailnet via `tailscale serve --bg --https=7420 http://127.0.0.1:{}`?",
                parsed_bind.port()
            ),
            false,
            opts.yes,
        )?
    {
        let target = format!("http://127.0.0.1:{}", parsed_bind.port());
        match Command::new("tailscale")
            .args(["serve", "--bg", "--https=7420", &target])
            .status()
        {
            Ok(s) if s.success() => {
                println!("  ✓ Configured private Tailscale Serve on HTTPS port 7420.");
                tailscale_url = Some("https://<your-tailscale-host>:7420/".to_owned());
            }
            Ok(_) => println!("  ⚠ `tailscale serve` exited non-zero; you can configure it later."),
            Err(err) => println!("  ⚠ Failed running `tailscale serve`: {err}"),
        }
    }

    if prompt_yes_no(
        "  Install Hespa as a 24/7 OS background service (launchd/systemd)?",
        false,
        opts.yes,
    )? {
        match service::install_service(&cfg.daemon_bind, data_dir) {
            Ok(path) => println!("  ✓ Installed OS background service: {}", path.display()),
            Err(err) => println!("  ⚠ Skipped service install: {err}"),
        }
    }

    // ── Step 4/5: Start Local Daemon & Provision Starter Bot(s) ──────────────
    println!("\nStep 4/5 · Daemon & Starter Bots");
    let local_ws = crate::daemon_ctl::local_ws_url(parsed_bind);
    let effective_ws = if ws_url.trim().is_empty() {
        local_ws.as_str()
    } else {
        ws_url
    };

    let mut ws_conn = connect_and_hello(effective_ws).await.ok();
    if ws_conn.is_none() && parsed_bind.ip().is_loopback() {
        println!("  Starting local Hespa daemon on {}...", cfg.daemon_bind);
        match crate::daemon_ctl::start_background_daemon(
            parsed_bind,
            data_dir,
            &cfg,
            claude_bin,
            cfg.pin_claude_version.as_deref(),
        )
        .await
        {
            Ok(pid) => {
                println!("  ✓ Daemon running (pid={pid}).");
                ws_conn = connect_and_hello(&local_ws).await.ok();
            }
            Err(err) => {
                println!("  ⚠ Could not start daemon automatically: {err}");
            }
        }
    } else if ws_conn.is_some() {
        println!("  ✓ Connected to running Hespa daemon.");
    }

    let mut created_bots: Vec<String> = Vec::new();
    let mut created_routines: Vec<String> = Vec::new();
    if let Some(mut ws) = ws_conn {
        send_frame(&mut ws, &ClientFrame::ListBots).await?;
        let existing_bots = loop {
            match recv_frame(&mut ws).await? {
                ServerFrame::Bots { bots } => break bots,
                ServerFrame::Error { .. } => break Vec::new(),
                _ => {}
            }
        };

        if !existing_bots.is_empty() {
            println!(
                "  ✓ Existing bots preserved ({}).",
                existing_bots
                    .iter()
                    .map(|b| format!("@{}", b.name))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        } else if ready_engines.len() > 1
            && prompt_yes_no(
                &format!(
                    "  Detected {} installed engines. Auto-create a starter bot for each?",
                    ready_engines.len()
                ),
                true,
                opts.yes,
            )?
        {
            let permissions =
                crate::onboard_bot::choose_permission_mode(opts.permissions, interactive)?;
            for (idx, engine) in ready_engines.iter().copied().enumerate() {
                if let Some(msg) = hespa_proto::readiness_message(
                    engine.display_name(),
                    hespa_proto::engine_readiness(&engines, engine),
                    engine.fix_command(hespa_proto::engine_readiness(&engines, engine)),
                ) {
                    println!("  ⚠ {msg}");
                }
                let bot_name = starter_bot_name(engine, idx == 0).to_owned();
                let ws_path = bots_dir.join(&bot_name);
                fs::create_dir_all(&ws_path)?;
                if let Some(label) =
                    create_starter_bot(&mut ws, &bot_name, engine, &ws_path, permissions).await?
                {
                    created_bots.push(label);
                }
            }
        } else if prompt_yes_no("  Create your first starter bot now?", true, opts.yes)? {
            use crate::onboard_bot::StarterEngine;
            match crate::onboard_bot::choose_starter_engine(&engines, interactive)? {
                None if interactive => println!("  Skipped the starter bot."),
                None => crate::onboard_bot::print_no_engine_hint(),
                Some(engine) => {
                    let bot_name = prompt_line("  Bot name", "main", opts.yes)?;
                    let default_ws = bots_dir.join(&bot_name).display().to_string();
                    let ws_input = prompt_line("  Bot workspace directory", &default_ws, opts.yes)?;
                    let ws_path = PathBuf::from(&ws_input);
                    fs::create_dir_all(&ws_path)?;
                    let permissions =
                        crate::onboard_bot::choose_permission_mode(opts.permissions, interactive)?;
                    let label = match engine {
                        StarterEngine::Cli(engine) => {
                            create_starter_bot(&mut ws, &bot_name, engine, &ws_path, permissions)
                                .await?
                        }
                        StarterEngine::Endpoint => {
                            crate::onboard_bot::create_endpoint_starter_bot(
                                &mut ws,
                                &bot_name,
                                &ws_path,
                                permissions,
                            )
                            .await?
                        }
                    };
                    created_bots.extend(label);
                }
            }
        }

        // Ready-made routines (recipe gallery) for the first bot.
        created_routines =
            onboard_recipe_gallery(&mut ws, &existing_bots, &opts.recipes, interactive).await?;
    }

    // ── Step 5/5: Ready Summary & Optional TUI Launch ────────────────────────
    let connect_addr = crate::daemon_ctl::normalize_local_bind_addr(parsed_bind);
    println!("\nStep 5/5 · Ready!");
    println!("  Config      : {}", config_path.display());
    println!("  Data dir    : {}", data_dir.display());
    println!("  Theme       : {}", cfg.theme);
    println!("  Web PWA     : http://{connect_addr}/");
    if let Some(ts) = tailscale_url {
        println!(
            "  Tailscale   : {ts} (auth token in {}/auth.token)",
            data_dir.display()
        );
    }
    if !created_bots.is_empty() {
        println!("  Starter bots: {}", created_bots.join(", "));
    }
    if !created_routines.is_empty() {
        println!("  Routines    : {}", created_routines.join(", "));
    }
    println!(
        "  Shortcuts   : `/` commands · `Ctrl+K` palette · `Ctrl+P` inbox · `/theme` · `/kanban` · `/routines`"
    );
    println!();

    let launch_tui = if opts.no_launch || !interactive {
        false
    } else {
        prompt_yes_no("Launch Hespa TUI now?", true, opts.yes)?
    };

    Ok(OnboardOutcome {
        launch_tui,
        theme: cfg.theme,
    })
}

/// Parses a gallery pick: comma/space separated numbers (1-based) or recipe ids,
/// `all`, or empty (= none).
pub fn parse_recipe_selection(
    input: &str,
    gallery: &[hespa_proto::GalleryRecipe],
) -> Result<Vec<String>> {
    let trimmed = input.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        return Ok(Vec::new());
    }
    if trimmed.eq_ignore_ascii_case("all") {
        return Ok(gallery.iter().map(|r| r.id.clone()).collect());
    }
    let mut out: Vec<String> = Vec::new();
    for token in trimmed.split(|c: char| c == ',' || c.is_whitespace()) {
        let token = token.trim();
        if token.is_empty() {
            continue;
        }
        let id = if let Ok(n) = token.parse::<usize>() {
            gallery
                .get(n.wrapping_sub(1))
                .map(|r| r.id.clone())
                .with_context(|| format!("no recipe number {n} (1-{})", gallery.len()))?
        } else {
            gallery
                .iter()
                .find(|r| r.id.eq_ignore_ascii_case(token))
                .map(|r| r.id.clone())
                .with_context(|| format!("unknown recipe `{token}`"))?
        };
        if !out.contains(&id) {
            out.push(id);
        }
    }
    Ok(out)
}

/// Onboarding step: offer the recipe gallery and create the picked routines on the
/// first bot. `--recipe` picks win over the interactive prompt.
async fn onboard_recipe_gallery(
    ws: &mut crate::client::WsStream,
    existing_bots: &[hespa_proto::Bot],
    flagged: &[String],
    interactive: bool,
) -> Result<Vec<String>> {
    let gallery = hespa_proto::builtin_gallery();
    let picks = if !flagged.is_empty() {
        parse_recipe_selection(&flagged.join(","), &gallery)?
    } else if interactive {
        println!("\n  Ready-made routines (optional; edit or remove later with `hespa job`):");
        for (i, r) in gallery.iter().enumerate() {
            println!(
                "    {}. {:<24} {:<38} {}",
                i + 1,
                r.name,
                r.schedule_label,
                r.description
            );
        }
        loop {
            let answer = prompt_line(
                "  Pick routines (numbers or ids, comma-separated; Enter skips)",
                "",
                false,
            )?;
            match parse_recipe_selection(&answer, &gallery) {
                Ok(p) => break p,
                Err(err) => println!("  ⚠ {err}"),
            }
        }
    } else {
        Vec::new()
    };
    if picks.is_empty() {
        return Ok(Vec::new());
    }

    // Target: the first existing bot, otherwise the first bot created in this run.
    let target = if let Some(bot) = existing_bots.first() {
        Some(bot.clone())
    } else {
        send_frame(ws, &ClientFrame::ListBots).await?;
        loop {
            match recv_frame(ws).await? {
                ServerFrame::Bots { bots } => break bots.into_iter().next(),
                ServerFrame::Error { .. } => break None,
                _ => {}
            }
        }
    };
    let Some(bot) = target else {
        println!(
            "  ⚠ No bot to attach routines to; create one, then run `hespa job from-recipe <id> --bot <bot>`."
        );
        return Ok(Vec::new());
    };
    let mut created = Vec::new();
    for id in picks {
        let Some(recipe) = gallery.iter().find(|r| r.id == id) else {
            continue;
        };
        match crate::catalog_cmd::apply_gallery_recipe(ws, recipe, bot.id).await {
            Ok((job, is_new)) => {
                print!(
                    "  ✓ {}",
                    crate::catalog_cmd::format_created_job(&job, &bot.name, is_new)
                );
                if is_new {
                    created.push(job.name);
                }
            }
            Err(err) => println!("  ⚠ Could not create routine `{id}`: {err}"),
        }
    }
    Ok(created)
}

async fn create_starter_bot(
    ws: &mut crate::client::WsStream,
    bot_name: &str,
    engine: EngineKind,
    ws_path: &Path,
    permissions: PermissionMode,
) -> Result<Option<String>> {
    send_frame(
        ws,
        &ClientFrame::CreateBot {
            spec: CreateBotSpec {
                acp: None,
                name: bot_name.to_owned(),
                engine,
                model: None,
                effort: ReasoningEffort::Default,
                auth_mode: AuthMode::Subscription,
                workspace_path: ws_path.display().to_string(),
                persona: String::new(),
                permissions,
            },
        },
    )
    .await?;
    loop {
        match crate::client::recv_matching(ws, |f| matches!(f, ServerFrame::BotCreated { .. }))
            .await?
        {
            ServerFrame::BotCreated { bot, .. } => {
                println!(
                    "  ✓ Created bot `@{}` ({}) at {}.",
                    bot.name,
                    bot.engine.display_name(),
                    bot.workspace_path
                );
                return Ok(Some(format!(
                    "@{} ({})",
                    bot.name,
                    bot.engine.display_name()
                )));
            }
            ServerFrame::Error { message, .. } => {
                println!("  ⚠ Could not create bot `@{bot_name}`: {message}");
                return Ok(None);
            }
            _ => {}
        }
    }
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{last_good_path, load_config_readonly};
    use hespa_proto::HespaConfig;

    #[test]
    fn parse_recipe_selection_accepts_numbers_ids_all_and_empty() -> Result<()> {
        let gallery = hespa_proto::builtin_gallery();
        assert!(parse_recipe_selection("", &gallery)?.is_empty());
        assert!(parse_recipe_selection(" none ", &gallery)?.is_empty());
        assert_eq!(
            parse_recipe_selection("all", &gallery)?.len(),
            gallery.len()
        );
        assert_eq!(
            parse_recipe_selection("1, ci-triage 1", &gallery)?,
            vec!["morning-briefing".to_owned(), "ci-triage".to_owned()]
        );
        assert!(parse_recipe_selection("0", &gallery).is_err());
        assert!(parse_recipe_selection("99", &gallery).is_err());
        assert!(parse_recipe_selection("nope", &gallery).is_err());
        Ok(())
    }

    #[test]
    fn persist_approved_pairing_updates_all_three_channels_and_creates_last_good() -> Result<()> {
        let root = std::env::temp_dir().join(format!("hespa-pair-{}", uuid::Uuid::new_v4()));
        let cfg_path = root.join("config.toml");
        save_config(&cfg_path, &HespaConfig::default())?;

        persist_approved_pairing_to_config(&cfg_path, ChannelKind::Telegram, "123456")?;
        persist_approved_pairing_to_config(&cfg_path, ChannelKind::Discord, "987654321")?;
        persist_approved_pairing_to_config(&cfg_path, ChannelKind::Slack, "D012345")?;

        let cfg = load_config_readonly(&cfg_path)?;
        assert_eq!(
            cfg.telegram.as_ref().map(|t| t.allowed_chat_ids.as_slice()),
            Some(&[123456][..])
        );
        assert_eq!(
            cfg.discord.as_ref().map(|d| d.allowed_channel_ids.clone()),
            Some(vec!["987654321".to_owned()])
        );
        assert_eq!(
            cfg.slack.as_ref().map(|s| s.allowed_channel_ids.clone()),
            Some(vec!["D012345".to_owned()])
        );
        assert!(last_good_path(&cfg_path).exists());
        let _ = fs::remove_dir_all(&root);
        Ok(())
    }

    #[test]
    fn resolve_pairing_code_arg_accepts_optional_channel_prefix() {
        assert_eq!(resolve_pairing_code_arg("abcd1234", None), "ABCD1234");
        assert_eq!(
            resolve_pairing_code_arg("slack", Some("slk99887")),
            "SLK99887"
        );
    }

    #[test]
    fn normalize_theme_choice_accepts_builtin_themes_aliases_and_rejects_unknown() -> Result<()> {
        assert_eq!(normalize_theme_choice("")?, "neutral");
        assert_eq!(normalize_theme_choice("dark")?, "neutral");
        assert_eq!(normalize_theme_choice("oled")?, "obsidian");
        assert_eq!(normalize_theme_choice("slate")?, "slate");
        assert_eq!(normalize_theme_choice("light")?, "light");
        assert!(normalize_theme_choice("forest").is_err());
        assert!(normalize_theme_choice("sand").is_err());
        assert!(normalize_theme_choice("unknown-theme-xyz").is_err());
        Ok(())
    }

    #[test]
    fn onboarding_helpers_cover_install_guides_media_bundles_and_auto_trigger() {
        assert!(should_auto_onboard(false, false, false, false, true));
        assert!(!should_auto_onboard(true, false, false, false, true));
        assert!(!should_auto_onboard(false, true, false, false, true));
        assert!(!should_auto_onboard(false, false, true, false, true));
        assert!(!should_auto_onboard(false, false, false, true, true));
        assert!(!should_auto_onboard(false, false, false, false, false));

        assert!(engine_install_guide(EngineKind::ClaudeCode).auto_installable);
        assert!(engine_install_guide(EngineKind::Codex).requires_npm);
        assert!(!engine_install_guide(EngineKind::Antigravity).auto_installable);

        assert_eq!(starter_bot_name(EngineKind::ClaudeCode, true), "main");
        assert_eq!(starter_bot_name(EngineKind::Codex, false), "codex");
        assert_eq!(starter_bot_name(EngineKind::Antigravity, false), "agy");

        let (prog, args) =
            build_media_tools_install_cmd(PackageManager::Brew, true, true, true).unwrap();
        assert_eq!(prog, "brew");
        assert_eq!(args, vec!["install", "yt-dlp", "ffmpeg", "poppler"]);

        let (prog_apt, args_apt) =
            build_media_tools_install_cmd(PackageManager::Apt, false, true, true).unwrap();
        assert_eq!(prog_apt, "sudo");
        assert_eq!(
            args_apt,
            vec!["apt-get", "install", "-y", "ffmpeg", "poppler-utils"]
        );
        assert!(build_media_tools_install_cmd(PackageManager::Brew, false, false, false).is_none());
    }
}
