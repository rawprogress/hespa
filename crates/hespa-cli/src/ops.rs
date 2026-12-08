//! First-run onboarding wizard (`hespa onboard`), interactive channel DM pairing
//! (`hespa pairing`), and snapshot backup/restore (`hespa backup` / `hespa restore`).

use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use hespa_engine::router::MultiEngineFactory;
use hespa_proto::{
    AuthMode, ChannelKind, ClientFrame, CreateBotSpec, DiscordConfig, EngineKind, PermissionMode,
    ReasoningEffort, ServerFrame, SlackConfig, TelegramConfig,
};
use serde_json::json;

use crate::client::{connect_and_hello, recv_frame, send_frame};
use crate::config::{load_or_create_config, save_config, save_last_good_backup};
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
        /// Optional channel hint (`telegram`, `discord`, `slack`) or the 8-char pairing code directly.
        first: String,
        /// Optional 8-char pairing code when `<channel>` is given first (`hespa pairing approve slack ABCD1234`).
        second: Option<String>,
    },
    /// Reject a pending pairing code.
    Reject {
        /// Optional channel hint (`telegram`, `discord`, `slack`) or the 8-char pairing code directly.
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
            let (approved, channel, external_id) = loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::PairingResolved {
                        code: resolved_code,
                        approved,
                        channel,
                        external_id,
                    } if resolved_code.eq_ignore_ascii_case(&code) => {
                        break (approved, channel, external_id);
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            };
            if !approved {
                bail!("pairing code `{code}` was not approved");
            }
            persist_approved_pairing_to_config(config_path, channel, &external_id)?;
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
                match recv_frame(&mut ws).await? {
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

/// Persists an approved channel `external_id` into `config.toml` allowlist,
/// writing a `config.toml.last-good` backup first.
pub fn persist_approved_pairing_to_config(
    config_path: &Path,
    channel: ChannelKind,
    external_id: &str,
) -> Result<()> {
    save_last_good_backup(config_path)?;
    let mut cfg = load_or_create_config(config_path)?;
    let ext = external_id.trim();
    if ext.is_empty() {
        bail!("cannot persist empty external_id for {}", channel.as_str());
    }

    match channel {
        ChannelKind::Telegram => {
            let chat_id: i64 = ext
                .parse()
                .with_context(|| format!("invalid Telegram chat_id `{ext}`"))?;
            let tg = cfg.telegram.get_or_insert_with(|| TelegramConfig {
                bot_token_env: "HESPA_TELEGRAM_BOT_TOKEN".to_owned(),
                allowed_chat_ids: Vec::new(),
                default_bot: "default".to_owned(),
                whisper_cmd: None,
                push_postfach: true,
            });
            if !tg.allowed_chat_ids.contains(&chat_id) {
                tg.allowed_chat_ids.push(chat_id);
            }
        }
        ChannelKind::Discord => {
            let dc = cfg.discord.get_or_insert_with(|| DiscordConfig {
                bot_token_env: "HESPA_DISCORD_BOT_TOKEN".to_owned(),
                allowed_channel_ids: Vec::new(),
                default_bot: "default".to_owned(),
                push_postfach: true,
            });
            if !dc.allowed_channel_ids.iter().any(|c| c.trim() == ext) {
                dc.allowed_channel_ids.push(ext.to_owned());
            }
        }
        ChannelKind::Slack => {
            let sl = cfg.slack.get_or_insert_with(|| SlackConfig {
                bot_token_env: "HESPA_SLACK_BOT_TOKEN".to_owned(),
                app_token_env: "HESPA_SLACK_APP_TOKEN".to_owned(),
                allowed_channel_ids: Vec::new(),
                default_bot: "default".to_owned(),
                push_postfach: true,
            });
            if !sl.allowed_channel_ids.iter().any(|c| c.trim() == ext) {
                sl.allowed_channel_ids.push(ext.to_owned());
            }
        }
    }

    save_config(config_path, &cfg)?;
    Ok(())
}

// ============================================================================
// `hespa onboard` Interactive First-Run Wizard
// ============================================================================

fn prompt_line(prompt: &str, default: &str) -> Result<String> {
    if !io::stdin().is_terminal() {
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

fn prompt_yes_no(prompt: &str, default_yes: bool) -> Result<bool> {
    if !io::stdin().is_terminal() {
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

/// Runs the interactive `hespa onboard` first-run setup wizard.
pub async fn run_onboard_wizard(
    config_path: &Path,
    data_dir: &Path,
    bots_dir: &Path,
    ws_url: &str,
    claude_bin: &str,
    agy_bin: &str,
) -> Result<()> {
    println!(
        "=== Hespa v{} Onboarding Wizard ===\n",
        env!("CARGO_PKG_VERSION")
    );

    let mut cfg = load_or_create_config(config_path)?;
    if !agy_bin.is_empty() {
        cfg.agy_bin = agy_bin.to_owned();
    }

    let factory = MultiEngineFactory::from_binaries(
        claude_bin,
        cfg.pin_claude_version.clone(),
        &cfg.codex_bin,
        &cfg.gemini_bin,
    )
    .with_agy_bin(cfg.agy_bin.clone());
    let engines = factory.detect_all_engines().await;
    println!("Detected Engine CLIs:");
    let mut first_ready_engine: Option<EngineKind> = None;
    for e in engines
        .iter()
        .filter(|e| e.available || e.engine != EngineKind::Gemini)
    {
        let status = if e.available {
            if first_ready_engine.is_none() {
                first_ready_engine = Some(e.engine);
            }
            let ver = e.version.as_deref().unwrap_or("unknown");
            if e.models.is_empty() {
                format!("ready ({ver})")
            } else {
                let noun = if e.models.len() == 1 {
                    "model"
                } else {
                    "models"
                };
                format!("ready ({ver} · {} {noun})", e.models.len())
            }
        } else {
            "not found".to_owned()
        };
        println!("  - {:<16}: {status}", e.engine.display_name());
    }

    let pb_root = hespa_daemon::playbooks::resolve_playbooks_root(data_dir, &cfg.playbooks);
    let pb_caps = hespa_daemon::playbooks::detect_capabilities(&pb_root, &cfg.playbooks);
    println!("\nDetected Playbooks Media Tools:");
    println!(
        "  yt-dlp={} | ffmpeg={} | whisper={} | pdftotext={} | pdftoppm={} | unzip={}",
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

    let docker_ok = detect_binary("docker");
    let podman_ok = detect_binary("podman");
    println!(
        "\nDetected Container Sandboxes: docker={} | podman={}\n",
        if docker_ok { "ready" } else { "missing" },
        if podman_ok { "ready" } else { "missing" },
    );

    // Interactive configuration prompts.
    let bind_input = prompt_line("Daemon bind address", &cfg.daemon_bind)?;
    let _validated_bind: std::net::SocketAddr = bind_input
        .parse()
        .with_context(|| format!("invalid daemon bind address `{bind_input}`"))?;
    cfg.daemon_bind = bind_input;

    let theme_input = prompt_line("TUI theme (neutral / light)", &cfg.theme)?;
    cfg.theme = theme_input;

    if docker_ok || podman_ok {
        let current_img = cfg
            .sandbox_image
            .as_deref()
            .unwrap_or("hespa-sandbox:latest");
        let img = prompt_line("Default container sandbox image", current_img)?;
        cfg.sandbox_image = (!img.trim().is_empty()).then_some(img);
    }

    save_config(config_path, &cfg)?;
    println!("\nSaved validated config to {}.", config_path.display());

    // Optionally create the first bot if the daemon is reachable.
    if let Ok(mut ws) = connect_and_hello(ws_url).await {
        send_frame(&mut ws, &ClientFrame::ListBots).await?;
        let existing_bots = loop {
            match recv_frame(&mut ws).await? {
                ServerFrame::Bots { bots } => break bots,
                ServerFrame::Error { .. } => break Vec::new(),
                _ => {}
            }
        };
        if existing_bots.is_empty()
            && prompt_yes_no(
                "Daemon is running with 0 bots. Create your first bot now?",
                true,
            )?
        {
            let bot_name = prompt_line("Bot name", "coder")?;
            let engine = first_ready_engine.unwrap_or(EngineKind::ClaudeCode);
            let ws_path = bots_dir.join(&bot_name);
            fs::create_dir_all(&ws_path)?;
            send_frame(
                &mut ws,
                &ClientFrame::CreateBot {
                    spec: CreateBotSpec {
                        name: bot_name.clone(),
                        engine,
                        model: None,
                        effort: ReasoningEffort::Default,
                        auth_mode: AuthMode::Subscription,
                        workspace_path: ws_path.display().to_string(),
                        persona: String::new(),
                        permissions: PermissionMode::BypassPermissions,
                    },
                },
            )
            .await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::BotCreated { bot, .. } => {
                    println!(
                        "Created bot `@{} ` ({}) at {}.",
                        bot.name,
                        bot.engine.display_name(),
                        bot.workspace_path
                    );
                }
                ServerFrame::Error { message, .. } => {
                    println!("Could not create bot: {message}");
                }
                _ => {}
            }
        }
    } else {
        println!(
            "Note: daemon is not running yet. Start it with `hespa daemon start` or just run `hespa`."
        );
    }

    if prompt_yes_no(
        "Install Hespa as a 24/7 OS background service (launchd/systemd)?",
        false,
    )? {
        match service::install_service(&cfg.daemon_bind, data_dir) {
            Ok(path) => println!("Installed OS background service: {}", path.display()),
            Err(err) => println!("Skipped service install: {err}"),
        }
    }

    println!(
        "\nOnboarding complete! Run `hespa` to launch the TUI or `hespa doctor` to inspect health."
    );
    Ok(())
}

// ============================================================================
// `hespa backup` & `hespa restore`
// ============================================================================

const BACKUP_DB_FILES: &[&str] = &[
    "hespa.db",
    "hespa.db-wal",
    "hespa.db-shm",
    "memory.db",
    "memory.db-wal",
    "memory.db-shm",
];

const BACKUP_DIRS: &[&str] = &["shared", "playbooks"];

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
            fs::copy(&src_path, &dst_path)?;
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

fn snapshot_to_dir(data_dir: &Path, config_path: &Path, dest_dir: &Path) -> Result<usize> {
    fs::create_dir_all(dest_dir)?;
    let mut files_copied = 0usize;

    for db_name in BACKUP_DB_FILES {
        let src = data_dir.join(db_name);
        if src.is_file() {
            fs::copy(&src, dest_dir.join(db_name))?;
            files_copied += 1;
        }
    }
    if config_path.is_file() {
        fs::copy(config_path, dest_dir.join("config.toml"))?;
        files_copied += 1;
    }
    for dir_name in BACKUP_DIRS {
        let src = data_dir.join(dir_name);
        if src.is_dir() {
            files_copied += copy_dir_recursive(&src, &dest_dir.join(dir_name))?;
        }
    }

    let manifest = json!({
        "hespa_version": env!("CARGO_PKG_VERSION"),
        "created_at_epoch_secs": unix_timestamp_secs(),
        "files_copied": files_copied,
    });
    fs::write(
        dest_dir.join("backup-manifest.json"),
        serde_json::to_string_pretty(&manifest)?,
    )?;
    Ok(files_copied)
}

/// Creates a clean snapshot of `hespa.db`, `memory.db`, `config.toml`, `shared/`,
/// and `playbooks/` into either a directory or a `.tar.gz` archive.
pub fn run_backup(
    data_dir: &Path,
    config_path: &Path,
    dest: &Path,
    json_output: bool,
) -> Result<()> {
    let files_copied = if is_tar_gz_path(dest) {
        let stage_dir =
            std::env::temp_dir().join(format!("hespa-backup-stage-{}", uuid::Uuid::new_v4()));
        let copied = snapshot_to_dir(data_dir, config_path, &stage_dir)?;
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
            .context("failed invoking `tar` to build backup archive")?;
        let _ = fs::remove_dir_all(&stage_dir);
        if !status.success() {
            bail!("`tar -czf` failed with status {status}");
        }
        copied
    } else {
        snapshot_to_dir(data_dir, config_path, dest)?
    };

    if json_output {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "destination": dest.display().to_string(),
                "files_copied": files_copied,
            }))?
        );
    } else {
        println!(
            "Backup complete ({files_copied} files) -> {}",
            dest.display()
        );
    }
    Ok(())
}

/// Restores a Hespa snapshot from a directory or `.tar.gz` archive, automatically
/// saving a pre-restore undo snapshot under `<data_dir>/undo-restore-<timestamp>/`.
pub fn run_restore(
    data_dir: &Path,
    config_path: &Path,
    src: &Path,
    json_output: bool,
) -> Result<PathBuf> {
    if !src.exists() {
        bail!("backup source does not exist: {}", src.display());
    }

    // 1. Automatic pre-restore undo point!
    let stamp = unix_timestamp_secs();
    let undo_dir = data_dir.join(format!("undo-restore-{stamp}"));
    let _ = snapshot_to_dir(data_dir, config_path, &undo_dir)?;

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

    fs::create_dir_all(data_dir)?;
    let mut restored_files = 0usize;

    for db_name in BACKUP_DB_FILES {
        let candidate = source_dir.join(db_name);
        if candidate.is_file() {
            fs::copy(&candidate, data_dir.join(db_name))?;
            restored_files += 1;
        }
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

    if let Some(stage) = temp_extract {
        let _ = fs::remove_dir_all(stage);
    }

    if json_output {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "source": src.display().to_string(),
                "restored_files": restored_files,
                "undo_point": undo_dir.display().to_string(),
            }))?
        );
    } else {
        println!(
            "Restored {restored_files} files from {}.\nPre-restore undo snapshot saved at: {}",
            src.display(),
            undo_dir.display()
        );
    }

    Ok(undo_dir)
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
    fn backup_and_restore_roundtrip_creates_pre_restore_undo_point() -> Result<()> {
        let root = std::env::temp_dir().join(format!("hespa-bak-{}", uuid::Uuid::new_v4()));
        let data_dir = root.join("data");
        let cfg_path = root.join("config.toml");
        let backup_dir = root.join("snapshot");

        fs::create_dir_all(data_dir.join("shared/KNOWLEDGE"))?;
        fs::create_dir_all(data_dir.join("playbooks/rust"))?;
        fs::write(data_dir.join("hespa.db"), b"db-v1")?;
        fs::write(data_dir.join("memory.db"), b"mem-v1")?;
        fs::write(data_dir.join("shared/USER.md"), "user-v1")?;
        fs::write(data_dir.join("playbooks/rust/PLAYBOOK.md"), "pb-v1")?;
        save_config(
            &cfg_path,
            &HespaConfig {
                theme: "neutral".to_owned(),
                ..HespaConfig::default()
            },
        )?;

        run_backup(&data_dir, &cfg_path, &backup_dir, false)?;
        assert!(backup_dir.join("backup-manifest.json").exists());

        // Mutate live state before restoring.
        fs::write(data_dir.join("hespa.db"), b"db-v2-corrupt")?;
        fs::write(data_dir.join("shared/USER.md"), "user-v2")?;
        save_config(
            &cfg_path,
            &HespaConfig {
                theme: "light".to_owned(),
                ..HespaConfig::default()
            },
        )?;

        let undo_dir = run_restore(&data_dir, &cfg_path, &backup_dir, false)?;
        assert!(undo_dir.exists());
        assert_eq!(fs::read(undo_dir.join("hespa.db"))?, b"db-v2-corrupt");
        assert_eq!(fs::read(data_dir.join("hespa.db"))?, b"db-v1");
        assert_eq!(
            fs::read_to_string(data_dir.join("shared/USER.md"))?,
            "user-v1"
        );
        assert_eq!(load_config_readonly(&cfg_path)?.theme, "neutral");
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
}
