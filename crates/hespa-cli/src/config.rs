//! Configuration loading, path resolution, and `hespa config` display.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use directories::{BaseDirs, ProjectDirs};
use hespa_proto::HespaConfig;
use serde_json::json;

// The rolling backup ring is shared with the daemon (which writes approved pairings), so every
// `config.toml` writer rotates `config.toml.bak.1..5` and `config.toml.last-good` identically.
#[cfg(test)]
use hespa_daemon::config_file::{CONFIG_BACKUP_RING_SIZE, backup_ring_path};
pub use hespa_daemon::config_file::{last_good_path, rotate_config_backup_ring};

/// Captures a `config.toml.last-good` snapshot of the current on-disk config if it exists and is valid TOML.
pub fn save_last_good_backup(config_path: &Path) -> Result<()> {
    hespa_daemon::config_file::save_last_good_backup(config_path)
        .with_context(|| format!("failed backing up {}", config_path.display()))
}

/// Resolves a secret token from either a plain environment variable name or a
/// `secret:<ref>` reference hydrated through `secret_cmd` (e.g. `op read {ref}`,
/// `bws secret get {ref}`, `pass show {ref}`).
///
/// Executes `secret_cmd` directly via argv (never `sh -c`) so `<ref>` cannot
/// inject shell metacharacters.
pub fn resolve_secret_value(env_or_ref: &str, secret_cmd: Option<&str>) -> Result<Option<String>> {
    let trimmed = env_or_ref.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if let Some(secret_ref) = trimmed.strip_prefix("secret:") {
        let reference = secret_ref.trim();
        if reference.is_empty() {
            bail!("empty secret reference in `{trimmed}`");
        }
        let Some(cmd_template) = secret_cmd.map(str::trim).filter(|s| !s.is_empty()) else {
            bail!(
                "secret reference `{trimmed}` requires `secret_cmd` to be set in config.toml \
                 (e.g. `secret_cmd = \"op read {{ref}}\"`)"
            );
        };
        let tokens = split_cmd_tokens(cmd_template);
        let Some((program, rest)) = tokens.split_first() else {
            bail!("`secret_cmd` in config.toml is empty");
        };
        let mut had_placeholder = false;
        let mut args: Vec<String> = rest
            .iter()
            .map(|tok| {
                if tok.contains("{ref}") {
                    had_placeholder = true;
                    tok.replace("{ref}", reference)
                } else {
                    tok.clone()
                }
            })
            .collect();
        if !had_placeholder {
            args.push(reference.to_owned());
        }
        let output = Command::new(program)
            .args(&args)
            .output()
            .with_context(|| format!("failed executing secret_cmd `{program}`"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            bail!(
                "secret_cmd `{program}` failed (status {}): {stderr}",
                output.status
            );
        }
        let val = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        return Ok((!val.is_empty()).then_some(val));
    }

    if let Some(val) = std::env::var(trimmed)
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
    {
        return Ok(Some(val));
    }
    // Fallback: `<data_dir>/secrets.env` (written by `hespa import --include-secrets`).
    Ok(crate::client::cli_data_dir()
        .and_then(|dir| lookup_secrets_env(&secrets_env_path(&dir), trimmed)))
}

/// `<data_dir>/secrets.env`: `KEY=VALUE` lines, mode 0600.
pub fn secrets_env_path(data_dir: &Path) -> PathBuf {
    data_dir.join("secrets.env")
}

/// Reads `key` from a `secrets.env` file. Files readable by group/others are ignored.
pub fn lookup_secrets_env(path: &Path, key: &str) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o077 != 0 {
            tracing::warn!(
                path = %path.display(),
                "ignoring secrets.env: it must not be readable by group/others (chmod 600)"
            );
            return None;
        }
    }
    #[cfg(not(unix))]
    let _ = meta;
    let content = fs::read_to_string(path).ok()?;
    content.lines().find_map(|line| {
        let line = line.trim();
        let (k, v) = line.split_once('=')?;
        (k.trim() == key)
            .then(|| v.trim().trim_matches('"').to_owned())
            .filter(|v| !v.is_empty())
    })
}

/// Merges `values` into `secrets.env` (created with mode 0600). Existing keys with the
/// same value are left alone; returns how many keys were added or changed.
pub fn merge_secrets_env(
    path: &Path,
    values: &std::collections::BTreeMap<String, String>,
) -> Result<usize> {
    let existing = fs::read_to_string(path).unwrap_or_default();
    let mut lines: Vec<String> = existing.lines().map(str::to_owned).collect();
    let mut changed = 0usize;
    for (key, value) in values {
        if value.contains('\n') {
            bail!("secret for {key} contains a newline");
        }
        let entry = format!("{key}={value}");
        match lines
            .iter()
            .position(|l| l.split_once('=').is_some_and(|(k, _)| k.trim() == key))
        {
            Some(i) if lines[i] == entry => {}
            Some(i) => {
                lines[i] = entry;
                changed += 1;
            }
            None => {
                lines.push(entry);
                changed += 1;
            }
        }
    }
    if changed == 0 {
        return Ok(0);
    }
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut body = String::from(
        "# Hespa secrets (KEY=VALUE). Read by the daemon for channel tokens when the\n# environment variable is not set. Keep this file private (mode 0600).\n",
    );
    for l in lines
        .iter()
        .filter(|l| !l.starts_with("# Hespa secrets") && !l.starts_with("# environment variable"))
    {
        body.push_str(l);
        body.push('\n');
    }
    write_private(path, &body)?;
    Ok(changed)
}

fn write_private(path: &Path, body: &str) -> Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut f = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .with_context(|| format!("failed writing {}", path.display()))?;
        f.set_permissions(fs::Permissions::from_mode(0o600))?;
        f.write_all(body.as_bytes())?;
    }
    #[cfg(not(unix))]
    fs::write(path, body).with_context(|| format!("failed writing {}", path.display()))?;
    Ok(())
}

fn split_cmd_tokens(template: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    for ch in template.chars() {
        match ch {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            c if c.is_whitespace() && !in_single && !in_double => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

/// Resolves the config file path, honoring `HESPA_CONFIG`, then
/// `$XDG_CONFIG_HOME/hespa/config.toml`, then `~/.config/hespa/config.toml`.
pub fn resolve_config_path() -> Result<PathBuf> {
    resolve_config_path_with(
        std::env::var("HESPA_CONFIG").ok().as_deref(),
        std::env::var("XDG_CONFIG_HOME").ok().as_deref(),
    )
}

/// Daemon log format: `HESPA_LOG_FORMAT` (`text` / `json`), else `[log] format` of the
/// config file, else text. Read before the config is loaded so the logger exists first.
pub fn daemon_log_format() -> hespa_proto::LogFormat {
    if let Some(format) = std::env::var("HESPA_LOG_FORMAT")
        .ok()
        .as_deref()
        .and_then(hespa_proto::LogFormat::parse)
    {
        return format;
    }
    resolve_config_path()
        .ok()
        .and_then(|path| fs::read_to_string(path).ok())
        .map(|raw| log_format_from_toml(&raw))
        .unwrap_or_default()
}

/// `[log] format` of a config file's text (text when missing or unreadable).
fn log_format_from_toml(raw: &str) -> hespa_proto::LogFormat {
    raw.parse::<toml::Table>()
        .ok()
        .and_then(|table| {
            table
                .get("log")?
                .get("format")?
                .as_str()
                .and_then(hespa_proto::LogFormat::parse)
        })
        .unwrap_or_default()
}

fn resolve_config_path_with(
    hespa_config_env: Option<&str>,
    xdg_config_home_env: Option<&str>,
) -> Result<PathBuf> {
    if let Some(explicit) = hespa_config_env.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(PathBuf::from(explicit));
    }
    if let Some(xdg) = xdg_config_home_env.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(PathBuf::from(xdg).join("hespa").join("config.toml"));
    }
    let base = BaseDirs::new().context("could not resolve home directory")?;
    Ok(base
        .home_dir()
        .join(".config")
        .join("hespa")
        .join("config.toml"))
}

/// Loads `config.toml` without creating or modifying it on disk when missing.
///
/// Used by read-only commands (`doctor`, `config`, `tui --demo`).
pub fn load_config_readonly(path: &Path) -> Result<HespaConfig> {
    if path.exists() {
        let raw = fs::read_to_string(path)
            .with_context(|| format!("failed reading {}", path.display()))?;
        let parsed: HespaConfig =
            toml::from_str(&raw).with_context(|| format!("invalid TOML in {}", path.display()))?;
        return Ok(parsed);
    }
    Ok(HespaConfig::default())
}

/// Loads `config.toml`, creating it with defaults if it does not exist yet.
pub fn load_or_create_config(path: &Path) -> Result<HespaConfig> {
    if path.exists() {
        return load_config_readonly(path);
    }
    let cfg = HespaConfig::default();
    save_config(path, &cfg)?;
    Ok(cfg)
}

/// Persists `cfg` as pretty-printed TOML, rotating the 5-file rolling backup ring
/// (`config.toml.bak.1..5`) and maintaining `config.toml.last-good`.
pub fn save_config(path: &Path, cfg: &HespaConfig) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let serialized = toml::to_string_pretty(cfg)?;
    if path.exists() {
        rotate_config_backup_ring(path)?;
    }
    let tmp_path = {
        let mut os = path.as_os_str().to_os_string();
        os.push(".tmp");
        PathBuf::from(os)
    };
    if fs::write(&tmp_path, &serialized).is_ok() {
        if fs::rename(&tmp_path, path).is_err() {
            fs::write(path, &serialized)?;
            let _ = fs::remove_file(&tmp_path);
        }
    } else {
        fs::write(path, &serialized)?;
    }
    let lg = last_good_path(path);
    if !lg.exists() {
        let _ = fs::write(lg, &serialized);
    }
    Ok(())
}

/// Returns a TUI hook that persists theme changes back into `config.toml`.
pub fn make_theme_saver(config_path: PathBuf) -> hespa_tui::ThemeChangeHook {
    Arc::new(move |new_theme: &str| {
        if let Ok(mut cfg) = load_or_create_config(&config_path) {
            cfg.theme = new_theme.to_owned();
            let _ = save_config(&config_path, &cfg);
        }
    })
}

/// Resolves the Hespa data directory (SQLite databases, shared files, daemon PID/log).
pub fn resolve_data_dir(explicit: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(dir) = explicit {
        return Ok(dir);
    }
    let proj = ProjectDirs::from("dev", "hespa", "hespa")
        .context("could not resolve OS data directory for hespa")?;
    Ok(proj.data_local_dir().to_path_buf())
}

/// Resolves the default directory where new bot workspaces are created.
pub fn resolve_bots_dir(cfg: &HespaConfig) -> Result<PathBuf> {
    if let Some(custom) = &cfg.bots_dir {
        return Ok(PathBuf::from(custom));
    }
    let base = BaseDirs::new().context("could not resolve home directory")?;
    Ok(base.home_dir().join("hespa").join("bots"))
}

/// Returns the local machine's hostname for daemon identification.
pub fn host_name() -> String {
    if let Ok(name) = std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .map(|s| s.trim().to_owned())
        && !name.is_empty()
    {
        return name;
    }
    if let Ok(out) = Command::new("hostname").output()
        && out.status.success()
    {
        let name = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if !name.is_empty() {
            return name;
        }
    }
    if let Ok(raw) = fs::read_to_string("/etc/hostname") {
        let name = raw.trim().to_owned();
        if !name.is_empty() {
            return name;
        }
    }
    "localhost".to_owned()
}

/// Path to the daemon PID file inside `data_dir`.
pub fn pid_file_path(data_dir: &Path) -> PathBuf {
    data_dir.join("daemon.pid")
}

/// Builds a structured JSON summary of active Hespa configuration.
pub fn config_summary_json(
    config_path: &Path,
    data_dir: &Path,
    bots_dir: &Path,
    cfg: &HespaConfig,
) -> serde_json::Value {
    json!({
        "config_path": config_path.display().to_string(),
        "config_exists": config_path.exists(),
        "data_dir": data_dir.display().to_string(),
        "shared_user_md": data_dir.join("shared/USER.md").display().to_string(),
        "knowledge_dir": data_dir.join("shared/KNOWLEDGE").display().to_string(),
        "bots_dir": bots_dir.display().to_string(),
        "daemon_log": data_dir.join("daemon.log").display().to_string(),
        "daemon_bind": cfg.daemon_bind,
        "web_ui": format!("http://{}/", cfg.daemon_bind),
        "theme": cfg.theme,
        "engines": {
            "claude_bin": cfg.claude_bin,
            "codex_bin": cfg.codex_bin,
            "gemini_bin": cfg.gemini_bin,
            "agy_bin": cfg.agy_bin,
        },
        "notifications": {
            "desktop": cfg.notifications.desktop,
            "ntfy_url": cfg
                .notifications
                .ntfy_url
                .as_deref()
                .map(hespa_daemon::notify::redact_ntfy_url),
            "web_push": cfg.notifications.web_push,
            "quiet_hours": cfg.notifications.quiet_hours,
            "timezone": cfg.notifications.timezone,
            "long_turn_secs": cfg.notifications.long_turn_secs,
            "quiet_hours_mode": cfg.notifications.quiet_hours_mode,
            "urgent_bypasses_quiet_hours": cfg.notifications.urgent_bypasses_quiet_hours,
            "escalation": cfg.notifications.escalation,
        },
        "remote": {
            "public_url": cfg.remote.public_url,
            "session_days": cfg.remote.session_days,
        },
        "telegram_configured": cfg.telegram.is_some(),
        "discord_configured": cfg.discord.is_some(),
        "slack_configured": cfg.slack.is_some(),
        "matrix_configured": cfg.matrix.is_some(),
        "signal_configured": cfg.signal.is_some(),
        "email_configured": cfg.email.is_some(),
        "channels": crate::channels_cmd::channels_config_json(cfg, None),
        "sandbox_image": cfg.sandbox_image,
        "collect_debounce_ms": cfg.collect_debounce_ms,
        "secret_cmd_configured": cfg.secret_cmd.is_some(),
        "auto_confirm_memory": cfg.auto_confirm_memory,
        "auto_confirm_evolution": cfg.auto_confirm_evolution,
        "allow_cross_bot_history": cfg.allow_cross_bot_history,
        "network": {
            "fetch_via_proxy": cfg.network.fetch_via_proxy,
        },
    })
}

/// Prints the active Hespa configuration summary (`hespa config`).
pub fn print_config(
    config_path: &Path,
    data_dir: &Path,
    bots_dir: &Path,
    cfg: &HespaConfig,
    json_output: bool,
) -> Result<()> {
    if json_output {
        let payload = config_summary_json(config_path, data_dir, bots_dir, cfg);
        println!("{}", serde_json::to_string_pretty(&payload)?);
        return Ok(());
    }
    println!(
        "Config file    : {}{}",
        config_path.display(),
        if config_path.exists() {
            ""
        } else {
            " (not created yet — using defaults)"
        }
    );
    println!("Data directory : {}", data_dir.display());
    println!(
        "Shared USER.md : {}",
        data_dir.join("shared/USER.md").display()
    );
    println!(
        "Knowledge dir  : {}",
        data_dir.join("shared/KNOWLEDGE").display()
    );
    println!("Default bots   : {}", bots_dir.display());
    println!("Daemon log     : {}", data_dir.join("daemon.log").display());
    println!("Web PWA        : http://{}/", cfg.daemon_bind);
    println!(
        "Engines        : claude={}, codex={}, gemini={}, agy={}",
        cfg.claude_bin, cfg.codex_bin, cfg.gemini_bin, cfg.agy_bin
    );
    println!(
        "Notifications  : desktop={}, ntfy={}",
        cfg.notifications.desktop,
        cfg.notifications
            .ntfy_url
            .as_deref()
            .map_or_else(|| "off".to_owned(), hespa_daemon::notify::redact_ntfy_url)
    );
    println!(
        "Phone access   : web_push={}, quiet_hours={}, public_url={}",
        cfg.notifications.web_push,
        cfg.notifications.quiet_hours.as_deref().unwrap_or("off"),
        cfg.remote.public_url.as_deref().unwrap_or("auto")
    );
    println!("Channels       :");
    for line in crate::channels_cmd::channel_config_lines(cfg, None) {
        println!("{line}");
    }
    println!(
        "Sandbox image  : {}",
        cfg.sandbox_image
            .as_deref()
            .unwrap_or("default (hespa-sandbox:latest)")
    );
    println!(
        "Collect window : {}",
        if cfg.collect_debounce_ms == 0 {
            "off".to_owned()
        } else {
            format!("{}ms", cfg.collect_debounce_ms)
        }
    );
    println!(
        "Secret helper  : {}",
        if cfg.secret_cmd.is_some() {
            "configured (secret_cmd)"
        } else {
            "env vars only"
        }
    );
    println!(
        "Auto-confirm   : memory={}, evolution={}",
        if cfg.auto_confirm_memory { "on" } else { "off" },
        if cfg.auto_confirm_evolution {
            "on"
        } else {
            "off"
        }
    );
    println!(
        "Cross-bot MCP  : all_bots={}",
        if cfg.allow_cross_bot_history {
            "allowed"
        } else {
            "own bot only"
        }
    );
    println!(
        "Remote fetches : {}",
        if cfg.network.fetch_via_proxy {
            "via system proxy (no DNS pinning)"
        } else {
            "direct, DNS-pinned"
        }
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_format_is_read_from_the_log_section() {
        use hespa_proto::LogFormat;
        assert_eq!(
            log_format_from_toml("[log]\nformat = \"json\"\n"),
            LogFormat::Json
        );
        assert_eq!(
            log_format_from_toml("[log]\nmax_size_mb = 5\n"),
            LogFormat::Text
        );
        assert_eq!(log_format_from_toml("not toml ["), LogFormat::Text);
    }

    #[test]
    fn load_or_create_config_roundtrip() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("hespa-cli-cfg-{}", uuid::Uuid::new_v4()));
        let cfg_path = dir.join("config.toml");

        // Read-only load does NOT create the file.
        let ro = load_config_readonly(&cfg_path)?;
        assert!(!cfg_path.exists());
        assert_eq!(ro.theme, "neutral");

        let created = load_or_create_config(&cfg_path)?;
        assert!(cfg_path.exists());
        assert_eq!(created.theme, "neutral");

        let mut updated = created;
        updated.theme = "light".to_owned();
        save_config(&cfg_path, &updated)?;

        let reloaded = load_or_create_config(&cfg_path)?;
        assert_eq!(reloaded.theme, "light");
        assert_eq!(
            reloaded.quota_throttle_pct, None,
            "new files omit the deprecated key"
        );

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn resolve_config_path_honors_hespa_config_and_xdg() -> Result<()> {
        assert_eq!(
            resolve_config_path_with(Some("/custom/hespa.toml"), Some("/xdg"))?,
            PathBuf::from("/custom/hespa.toml")
        );
        assert_eq!(
            resolve_config_path_with(None, Some("/xdg/config"))?,
            PathBuf::from("/xdg/config/hespa/config.toml")
        );
        Ok(())
    }

    #[test]
    fn engine_env_passthrough_parses_from_config_toml() -> Result<()> {
        let cfg: HespaConfig =
            toml::from_str("[engine]\nenv_passthrough = [\"GH_TOKEN\", \"KUBECONFIG\"]\n")?;
        assert_eq!(cfg.engine.env_passthrough, vec!["GH_TOKEN", "KUBECONFIG"]);
        let empty: HespaConfig = toml::from_str("")?;
        assert!(empty.engine.env_passthrough.is_empty());
        Ok(())
    }

    #[test]
    fn resolve_bots_dir_honors_custom_override() -> Result<()> {
        let cfg = HespaConfig {
            bots_dir: Some("/tmp/custom-hespa-bots".to_owned()),
            ..HespaConfig::default()
        };
        assert_eq!(
            resolve_bots_dir(&cfg)?,
            PathBuf::from("/tmp/custom-hespa-bots")
        );
        Ok(())
    }

    #[test]
    fn pid_file_path_appends_daemon_pid() {
        let path = pid_file_path(Path::new("/var/lib/hespa"));
        assert_eq!(path, PathBuf::from("/var/lib/hespa/daemon.pid"));
    }

    #[test]
    fn save_config_maintains_five_file_backup_ring_and_last_good() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("hespa-ring-{}", uuid::Uuid::new_v4()));
        let cfg_path = dir.join("config.toml");

        for i in 0..7u64 {
            let cfg = HespaConfig {
                collect_debounce_ms: i * 100,
                ..HespaConfig::default()
            };
            save_config(&cfg_path, &cfg)?;
        }

        // Latest file has 600ms; bak.1..bak.5 hold 500, 400, 300, 200, 100.
        let current = load_config_readonly(&cfg_path)?;
        assert_eq!(current.collect_debounce_ms, 600);
        for slot in 1..=CONFIG_BACKUP_RING_SIZE {
            let bak = backup_ring_path(&cfg_path, slot);
            assert!(bak.exists(), "expected backup slot {slot} to exist");
            let parsed = load_config_readonly(&bak)?;
            assert_eq!(parsed.collect_debounce_ms, (6 - slot as u64) * 100);
        }
        assert!(last_good_path(&cfg_path).exists());
        assert!(!backup_ring_path(&cfg_path, 6).exists());

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn resolve_secret_value_hydrates_secret_ref_via_secret_cmd() -> Result<()> {
        // Missing secret_cmd fails clearly for secret:<ref>.
        let err = resolve_secret_value("secret:op://vault/item/token", None)
            .expect_err("secret ref without secret_cmd must fail");
        assert!(err.to_string().contains("secret_cmd"));

        // Echo helper verifies `{ref}` substitution without shell invocation.
        let resolved = resolve_secret_value("secret:hespa/slack/token", Some("printf %s {ref}"))?;
        assert_eq!(resolved.as_deref(), Some("hespa/slack/token"));

        // Without `{ref}`, reference is appended as final argument.
        let appended = resolve_secret_value("secret:my-token-key", Some("printf %s"))?;
        assert_eq!(appended.as_deref(), Some("my-token-key"));
        Ok(())
    }

    #[test]
    fn config_summary_json_includes_auto_confirm_flags() {
        let mut cfg = HespaConfig::default();
        let default_json = config_summary_json(
            Path::new("/tmp/config.toml"),
            Path::new("/tmp/data"),
            Path::new("/tmp/bots"),
            &cfg,
        );
        assert_eq!(default_json["auto_confirm_memory"], json!(true));
        assert_eq!(default_json["auto_confirm_evolution"], json!(true));

        cfg.auto_confirm_memory = false;
        cfg.auto_confirm_evolution = false;
        let custom_json = config_summary_json(
            Path::new("/tmp/config.toml"),
            Path::new("/tmp/data"),
            Path::new("/tmp/bots"),
            &cfg,
        );
        assert_eq!(custom_json["auto_confirm_memory"], json!(false));
        assert_eq!(custom_json["auto_confirm_evolution"], json!(false));
    }
}
