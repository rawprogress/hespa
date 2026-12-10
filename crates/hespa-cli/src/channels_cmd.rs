//! Channel bridges: `hespa channels` (live status from the daemon), the configured-channel
//! summary shared by `hespa doctor` / `hespa config`, and `signal-cli` auto-detection.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use chrono::{DateTime, Utc};
use hespa_daemon::channel_status::ConfiguredChannel;
use hespa_proto::{
    ChannelKind, ChannelStatus, ClientFrame, HespaConfig, ServerFrame, SignalConfig,
};
use serde_json::json;

use crate::client::{connect_and_hello, recv_frame, send_frame};

/// Default `signal-cli` executable name looked up on `PATH`.
pub const SIGNAL_CLI: &str = "signal-cli";

/// How the Signal bridge reaches `signal-cli`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignalBackend {
    /// A running `signal-cli daemon --http` (`[signal] http_url`).
    Http(String),
    /// `signal-cli jsonRpc` spawned from this executable.
    Cli(PathBuf),
    /// Neither: the bridge can't start. Holds the user-facing reason.
    Missing(String),
}

impl SignalBackend {
    /// Detects the Signal backend using the process `PATH`.
    pub fn detect(cfg: &SignalConfig) -> Self {
        Self::detect_with_path(cfg, std::env::var_os("PATH").as_deref())
    }

    /// Detects the Signal backend against an explicit `PATH` value (testable).
    pub fn detect_with_path(cfg: &SignalConfig, path_var: Option<&OsStr>) -> Self {
        if let Some(url) = cfg
            .http_url
            .as_deref()
            .map(str::trim)
            .filter(|u| !u.is_empty())
        {
            return Self::Http(url.to_owned());
        }
        let program = cfg
            .cli_path
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty());
        match program {
            Some(program) => match find_executable(program, path_var) {
                Some(path) => Self::Cli(path),
                None => Self::Missing(format!(
                    "signal-cli `{program}` (from [signal] cli_path) not found; install it or set [signal] http_url"
                )),
            },
            None => match find_executable(SIGNAL_CLI, path_var) {
                Some(path) => Self::Cli(path),
                None => Self::Missing(
                    "signal-cli not found on PATH; install it or set [signal] http_url".to_owned(),
                ),
            },
        }
    }

    /// One-line description for `hespa doctor` / `hespa config`.
    pub fn describe(&self) -> String {
        match self {
            Self::Http(url) => format!("signal-cli daemon at {}", redact_url(url)),
            Self::Cli(path) => format!("signal-cli {}", path.display()),
            Self::Missing(reason) => reason.clone(),
        }
    }
}

fn is_executable(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Resolves `program` to an executable: paths (containing a separator) are checked as-is,
/// bare names are searched on `path_var`.
pub fn find_executable(program: &str, path_var: Option<&OsStr>) -> Option<PathBuf> {
    let candidate = Path::new(program);
    if candidate.components().count() > 1 || candidate.is_absolute() {
        return is_executable(candidate).then(|| candidate.to_path_buf());
    }
    std::env::split_paths(path_var?)
        .map(|dir| dir.join(program))
        .find(|p| is_executable(p))
}

/// Drops `user:password@` credentials from a URL for display.
pub fn redact_url(url: &str) -> String {
    let url = url.trim();
    let (scheme, rest) = match url.split_once("://") {
        Some((scheme, rest)) => (Some(scheme), rest),
        None => (None, url),
    };
    let (authority, path) = match rest.find('/') {
        Some(idx) => rest.split_at(idx),
        None => (rest, ""),
    };
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    match scheme {
        Some(scheme) => format!("{scheme}://{host}{path}"),
        None => format!("{host}{path}"),
    }
}

/// The configured channel bridges with their allowlist and route counts (daemon startup).
pub fn configured_channels(cfg: &HespaConfig) -> Vec<ConfiguredChannel> {
    let entry = |channel: ChannelKind, allowed: Vec<String>| ConfiguredChannel {
        channel,
        allowed,
        routes: hespa_proto::routes_for(&cfg.routes, channel).len(),
    };
    let ids = |list: &[String]| list.to_vec();
    let mut out = Vec::new();
    if let Some(c) = &cfg.telegram {
        let allowed = c.allowed_chat_ids.iter().map(ToString::to_string).collect();
        out.push(entry(ChannelKind::Telegram, allowed));
    }
    if let Some(c) = &cfg.discord {
        out.push(entry(ChannelKind::Discord, ids(&c.allowed_channel_ids)));
    }
    if let Some(c) = &cfg.slack {
        out.push(entry(ChannelKind::Slack, ids(&c.allowed_channel_ids)));
    }
    if let Some(c) = &cfg.matrix {
        out.push(entry(ChannelKind::Matrix, ids(&c.allowed_room_ids)));
    }
    if let Some(c) = &cfg.signal {
        out.push(entry(ChannelKind::Signal, ids(&c.allowed_chat_ids)));
    }
    if let Some(c) = &cfg.email {
        out.push(entry(ChannelKind::Email, ids(&c.allowed_senders)));
    }
    out
}

fn allowed_noun(channel: ChannelKind, n: usize) -> String {
    let noun = match channel {
        ChannelKind::Telegram | ChannelKind::Signal => "chat",
        ChannelKind::Discord | ChannelKind::Slack => "channel",
        ChannelKind::Matrix => "room",
        ChannelKind::Email => "sender",
    };
    format!("{n} allowed {noun}{}", if n == 1 { "" } else { "s" })
}

/// Configuration summary of every channel: `(channel, configured, detail)`. Never contains
/// secrets (only env var names are configured; URLs are shown without credentials).
pub fn channel_config_rows(
    cfg: &HespaConfig,
    signal: Option<&SignalBackend>,
) -> Vec<(ChannelKind, bool, String)> {
    let configured: Vec<ConfiguredChannel> = configured_channels(cfg);
    let allowed = |kind: ChannelKind| {
        configured
            .iter()
            .find(|c| c.channel == kind)
            .map_or(0, ConfiguredChannel::allowed_chats)
    };
    ChannelKind::ALL
        .into_iter()
        .map(|kind| {
            let detail = match kind {
                ChannelKind::Telegram => cfg.telegram.as_ref().map(|_| String::new()),
                ChannelKind::Discord => cfg.discord.as_ref().map(|_| String::new()),
                ChannelKind::Slack => cfg.slack.as_ref().map(|_| "Socket Mode".to_owned()),
                ChannelKind::Matrix => cfg
                    .matrix
                    .as_ref()
                    .map(|m| format!("homeserver {}", redact_url(&m.homeserver_url))),
                ChannelKind::Signal => cfg.signal.as_ref().map(|s| {
                    let backend = signal.cloned().unwrap_or_else(|| SignalBackend::detect(s));
                    format!("{}, {}", s.account, backend.describe())
                }),
                ChannelKind::Email => cfg.email.as_ref().map(|e| {
                    format!(
                        "imap {}:{} ({}), smtp {}:{} ({})",
                        e.imap_host,
                        e.imap_port,
                        e.imap_security.as_str(),
                        e.smtp_host,
                        e.smtp_port,
                        e.smtp_security.as_str()
                    )
                }),
            };
            match detail {
                Some(detail) => {
                    let count = allowed_noun(kind, allowed(kind));
                    let detail = if detail.is_empty() {
                        count
                    } else {
                        format!("{detail}; {count}")
                    };
                    (kind, true, detail)
                }
                None => (kind, false, String::new()),
            }
        })
        .collect()
}

/// Human-readable channel lines (`  Telegram   on   2 allowed chats`).
pub fn channel_config_lines(cfg: &HespaConfig, signal: Option<&SignalBackend>) -> Vec<String> {
    channel_config_rows(cfg, signal)
        .into_iter()
        .map(|(kind, configured, detail)| {
            if configured {
                format!("  {:<10} on   {detail}", kind.label())
            } else {
                format!("  {:<10} off", kind.label())
            }
        })
        .collect()
}

/// JSON channel summary for `hespa doctor --json` / `hespa config --json`. Keeps the legacy
/// `<channel>_configured` booleans and adds per-channel details.
pub fn channels_config_json(
    cfg: &HespaConfig,
    signal: Option<&SignalBackend>,
) -> serde_json::Value {
    let configured = configured_channels(cfg);
    let allowed = |kind: ChannelKind| {
        configured
            .iter()
            .find(|c| c.channel == kind)
            .map(ConfiguredChannel::allowed_chats)
    };
    let signal_backend = cfg
        .signal
        .as_ref()
        .map(|s| signal.cloned().unwrap_or_else(|| SignalBackend::detect(s)));
    json!({
        "telegram_configured": cfg.telegram.is_some(),
        "discord_configured": cfg.discord.is_some(),
        "slack_configured": cfg.slack.is_some(),
        "matrix_configured": cfg.matrix.is_some(),
        "signal_configured": cfg.signal.is_some(),
        "email_configured": cfg.email.is_some(),
        "telegram": cfg.telegram.as_ref().map(|_| json!({
            "allowed_chats": allowed(ChannelKind::Telegram),
        })),
        "discord": cfg.discord.as_ref().map(|_| json!({
            "allowed_chats": allowed(ChannelKind::Discord),
        })),
        "slack": cfg.slack.as_ref().map(|_| json!({
            "allowed_chats": allowed(ChannelKind::Slack),
        })),
        "matrix": cfg.matrix.as_ref().map(|m| json!({
            "homeserver_url": redact_url(&m.homeserver_url),
            "user_id": m.user_id,
            "allowed_chats": allowed(ChannelKind::Matrix),
        })),
        "signal": cfg.signal.as_ref().map(|s| json!({
            "account": s.account,
            "http_url": s.http_url.as_deref().map(redact_url),
            "signal_cli": match &signal_backend {
                Some(SignalBackend::Cli(path)) => Some(path.display().to_string()),
                _ => None,
            },
            "signal_cli_found": matches!(signal_backend, Some(SignalBackend::Cli(_))),
            "ready": !matches!(signal_backend, Some(SignalBackend::Missing(_))),
            "problem": match &signal_backend {
                Some(SignalBackend::Missing(reason)) => Some(reason.clone()),
                _ => None,
            },
            "allowed_chats": allowed(ChannelKind::Signal),
        })),
        "email": cfg.email.as_ref().map(|e| json!({
            "imap_host": e.imap_host,
            "imap_port": e.imap_port,
            "imap_security": e.imap_security.as_str(),
            "smtp_host": e.smtp_host,
            "smtp_port": e.smtp_port,
            "smtp_security": e.smtp_security.as_str(),
            "mailbox": e.mailbox,
            "from_address": e.from_address(),
            "allowed_chats": allowed(ChannelKind::Email),
        })),
    })
}

/// `3m ago`, `2h ago`, `4d ago`; `-` when unknown.
pub fn format_ago(at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> String {
    let Some(at) = at else {
        return "-".to_owned();
    };
    let secs = (now - at).num_seconds().max(0);
    match secs {
        0..=59 => "just now".to_owned(),
        60..=3599 => format!("{}m ago", secs / 60),
        3600..=86_399 => format!("{}h ago", secs / 3600),
        _ => format!("{}d ago", secs / 86_400),
    }
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Renders the `hespa channels` table.
pub fn format_channels_table(channels: &[ChannelStatus], now: DateTime<Utc>) -> String {
    let mut out = format!(
        "{:<9} {:<15} {:<26} {:>5} {:>6} {:>7} {:<12} {}\n",
        "CHANNEL", "STATE", "ACCOUNT", "CHATS", "ROUTES", "PENDING", "LAST IN", "DETAIL"
    );
    for s in channels {
        let line = format!(
            "{:<9} {:<15} {:<26} {:>5} {:>6} {:>7} {:<12} {}",
            s.channel.label(),
            s.state.label(),
            truncate(s.account.as_deref().unwrap_or("-"), 26),
            s.allowed_chats,
            s.routes,
            s.outbound_pending,
            format_ago(s.last_inbound_at, now),
            s.detail.as_deref().unwrap_or(""),
        );
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out.trim_end().to_owned()
}

/// `hespa channels <action>`.
#[derive(Debug, Clone, clap::Subcommand)]
pub enum ChannelsAction {
    /// Send a message (and optionally a file) to a connected chat now. Same targets as a
    /// routine's `--to`: an explicit chat must be in the bridge allowlist; without a chat
    /// id it goes to that channel's Inbox chats (direct messages or `inbox = true` routes).
    Send {
        /// `telegram[:chat_id]`, `discord[:channel_id]`, `slack[:channel_id]`,
        /// `matrix[:room_id]`, `signal[:number]` or `email[:address]`.
        target: String,
        /// Message text (words are joined with spaces).
        #[arg(required = true, num_args = 1..)]
        text: Vec<String>,
        /// File to attach (document, image, data, archive, audio or video).
        #[arg(long, value_name = "PATH")]
        file: Option<PathBuf>,
    },
}

/// Runs `hespa channels send …`.
pub async fn run_channels_action(
    ws_url: &str,
    action: ChannelsAction,
    json_output: bool,
) -> Result<()> {
    let ChannelsAction::Send { target, text, file } = action;
    let file = match file {
        Some(path) => Some(
            std::fs::canonicalize(&path)
                .map_err(|e| anyhow::anyhow!("cannot open {}: {e}", path.display()))?
                .to_string_lossy()
                .into_owned(),
        ),
        None => None,
    };
    let mut ws = connect_and_hello(ws_url).await?;
    send_frame(
        &mut ws,
        &ClientFrame::SendToChannel {
            target,
            text: text.join(" "),
            file,
            bot_id: None,
        },
    )
    .await?;
    let report = loop {
        match recv_frame(&mut ws).await? {
            ServerFrame::ChannelSent { report } => break report,
            ServerFrame::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
    };
    if json_output {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else if report.error.is_none() {
        println!("{}", report.summary());
    }
    if report.error.is_some() {
        bail!("{}", report.summary());
    }
    Ok(())
}

/// Runs `hespa channels`: live channel bridge status from the running daemon.
pub async fn run_channels_command(ws_url: &str, json_output: bool) -> Result<()> {
    let mut ws = connect_and_hello(ws_url).await?;
    send_frame(&mut ws, &ClientFrame::ListChannels).await?;
    let channels = loop {
        match recv_frame(&mut ws).await? {
            ServerFrame::ChannelStatuses { channels } => break channels,
            ServerFrame::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
    };
    if json_output {
        println!("{}", serde_json::to_string_pretty(&channels)?);
        return Ok(());
    }
    println!("{}", format_channels_table(&channels, Utc::now()));
    if channels
        .iter()
        .all(|c| c.state == hespa_proto::ChannelState::NotConfigured)
    {
        println!(
            "\nNo channel bridge is configured. Add a [telegram], [discord], [slack], [matrix], \
             [signal] or [email] section to config.toml and restart the daemon."
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use hespa_proto::ChannelState;

    fn signal_cfg() -> SignalConfig {
        SignalConfig {
            account: "+15550000".to_owned(),
            cli_path: None,
            http_url: None,
            allowed_chat_ids: vec!["+15550001".to_owned(), "group.abc=".to_owned()],
            allowed_user_ids: Vec::new(),
            default_bot: "coder".to_owned(),
            push_postfach: true,
        }
    }

    fn write_exe(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, "#!/bin/sh\nexit 0\n").expect("write");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        }
        path
    }

    #[test]
    fn signal_backend_prefers_http_url_then_path_and_reports_missing() {
        let empty = tempfile::tempdir().expect("tempdir");
        let path_var = empty.path().as_os_str().to_owned();
        let mut cfg = signal_cfg();

        let missing = SignalBackend::detect_with_path(&cfg, Some(&path_var));
        assert_eq!(
            missing,
            SignalBackend::Missing(
                "signal-cli not found on PATH; install it or set [signal] http_url".to_owned()
            )
        );

        let bin = tempfile::tempdir().expect("tempdir");
        let exe = write_exe(bin.path(), SIGNAL_CLI);
        let joined = std::env::join_paths([empty.path(), bin.path()]).expect("join");
        assert_eq!(
            SignalBackend::detect_with_path(&cfg, Some(&joined)),
            SignalBackend::Cli(exe.clone())
        );

        // A non-executable file on PATH does not count.
        #[cfg(unix)]
        {
            std::fs::write(empty.path().join("other-cli"), "x").expect("write");
            cfg.cli_path = Some("other-cli".to_owned());
            assert!(matches!(
                SignalBackend::detect_with_path(&cfg, Some(&joined)),
                SignalBackend::Missing(reason) if reason.contains("cli_path")
            ));
        }

        cfg.cli_path = Some(exe.display().to_string());
        assert_eq!(
            SignalBackend::detect_with_path(&cfg, None),
            SignalBackend::Cli(exe)
        );

        cfg.http_url = Some("http://user:pw@127.0.0.1:8080".to_owned());
        let http = SignalBackend::detect_with_path(&cfg, Some(&path_var));
        assert_eq!(
            http,
            SignalBackend::Http("http://user:pw@127.0.0.1:8080".to_owned())
        );
        assert_eq!(
            http.describe(),
            "signal-cli daemon at http://127.0.0.1:8080"
        );
    }

    #[test]
    fn redact_url_strips_credentials_only() {
        assert_eq!(
            redact_url("https://bot:secret@matrix.example.org/base"),
            "https://matrix.example.org/base"
        );
        assert_eq!(
            redact_url("https://matrix.example.org"),
            "https://matrix.example.org"
        );
        assert_eq!(redact_url("u:p@host:1/x"), "host:1/x");
    }

    fn full_config() -> HespaConfig {
        let mut cfg: HespaConfig = toml::from_str(
            r#"
            [telegram]
            bot_token_env = "TG"
            allowed_chat_ids = [1, 2]
            default_bot = "coder"

            [matrix]
            homeserver_url = "https://matrix.example.org"
            access_token_env = "HESPA_MATRIX_TOKEN"
            allowed_room_ids = ["!abc:example.org"]
            default_bot = "coder"

            [email]
            imap_host = "imap.example.org"
            smtp_host = "smtp.example.org"
            smtp_port = 587
            smtp_security = "starttls"
            username = "hespa@example.org"
            password_env = "HESPA_EMAIL_PASSWORD"
            allowed_senders = ["@example.org", "alice@example.net", "bob@example.net"]
            default_bot = "coder"

            [[routes]]
            channel = "matrix"
            chat = "!abc:example.org"
            bot = "coder"
            "#,
        )
        .unwrap_or_else(|e| panic!("{e}"));
        cfg.signal = Some(signal_cfg());
        cfg
    }

    #[test]
    fn configured_channels_count_allowlists_and_routes() {
        let cfg = full_config();
        let channels = configured_channels(&cfg);
        let kinds: Vec<_> = channels.iter().map(|c| c.channel).collect();
        assert_eq!(
            kinds,
            vec![
                ChannelKind::Telegram,
                ChannelKind::Matrix,
                ChannelKind::Signal,
                ChannelKind::Email
            ]
        );
        let get = |k| {
            channels
                .iter()
                .find(|c| c.channel == k)
                .cloned()
                .unwrap_or_else(|| panic!("{k:?}"))
        };
        assert_eq!(get(ChannelKind::Telegram).allowed_chats(), 2);
        assert_eq!(get(ChannelKind::Matrix).routes, 1);
        assert_eq!(get(ChannelKind::Signal).allowed_chats(), 2);
        assert_eq!(get(ChannelKind::Email).allowed_chats(), 3);
        assert!(configured_channels(&HespaConfig::default()).is_empty());
    }

    #[test]
    fn config_lines_and_json_list_all_six_channels_without_secrets() {
        let cfg = full_config();
        let missing = SignalBackend::Missing(
            "signal-cli not found on PATH; install it or set [signal] http_url".to_owned(),
        );
        let lines = channel_config_lines(&cfg, Some(&missing));
        assert_eq!(lines.len(), 6);
        assert!(lines[0].contains("Telegram") && lines[0].contains("2 allowed chats"));
        assert!(lines[1].contains("Discord") && lines[1].ends_with("off"));
        assert!(lines[3].contains("homeserver https://matrix.example.org"));
        assert!(lines[3].contains("1 allowed room"));
        assert!(lines[4].contains("+15550000") && lines[4].contains("signal-cli not found"));
        assert!(lines[5].contains("imap imap.example.org:993 (tls)"));
        assert!(lines[5].contains("smtp smtp.example.org:587 (starttls)"));
        assert!(lines[5].contains("3 allowed senders"));

        let json = channels_config_json(&cfg, Some(&missing));
        assert_eq!(json["telegram_configured"], true);
        assert_eq!(json["slack_configured"], false);
        assert_eq!(
            json["matrix"]["homeserver_url"],
            "https://matrix.example.org"
        );
        assert_eq!(json["signal"]["signal_cli_found"], false);
        assert_eq!(json["signal"]["ready"], false);
        assert_eq!(json["email"]["smtp_security"], "starttls");
        assert!(json["slack"].is_null());
        let text = json.to_string();
        assert!(!text.contains("HESPA_EMAIL_PASSWORD") && !text.contains("password"));
    }

    #[test]
    fn channels_table_shows_every_column() {
        let now = Utc::now();
        let mut matrix = ChannelStatus::new(ChannelKind::Matrix, ChannelState::Degraded);
        matrix.account = Some("@hespa:example.org".to_owned());
        matrix.detail = Some("sync failed, retrying".to_owned());
        matrix.allowed_chats = 2;
        matrix.routes = 1;
        matrix.outbound_pending = 3;
        matrix.last_inbound_at = Some(now - chrono::Duration::minutes(5));
        let mut signal = ChannelStatus::new(ChannelKind::Signal, ChannelState::Failed);
        signal.detail =
            Some("signal-cli not found on PATH; install it or set [signal] http_url".to_owned());
        let email = ChannelStatus::new(ChannelKind::Email, ChannelState::NotConfigured);
        let table = format_channels_table(&[matrix, signal, email], now);
        let lines: Vec<&str> = table.lines().collect();
        assert_eq!(lines.len(), 4);
        assert!(lines[0].starts_with("CHANNEL") && lines[0].contains("LAST IN"));
        assert!(lines[1].contains("Matrix") && lines[1].contains("degraded"));
        assert!(lines[1].contains("@hespa:example.org") && lines[1].contains("5m ago"));
        assert!(lines[1].ends_with("sync failed, retrying"));
        assert!(lines[2].contains("failed") && lines[2].contains("signal-cli not found on PATH"));
        assert!(lines[3].contains("not configured"));
    }

    #[test]
    fn format_ago_buckets() {
        let now = Utc::now();
        assert_eq!(format_ago(None, now), "-");
        assert_eq!(format_ago(Some(now), now), "just now");
        assert_eq!(
            format_ago(Some(now - chrono::Duration::hours(3)), now),
            "3h ago"
        );
        assert_eq!(
            format_ago(Some(now - chrono::Duration::days(2)), now),
            "2d ago"
        );
    }
}
