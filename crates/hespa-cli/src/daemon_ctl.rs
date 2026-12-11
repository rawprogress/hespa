//! Daemon lifecycle control (`run`, `start`, `stop`, `status`), default TUI launch,
//! official Claude login helper, and `hespa doctor` diagnostics.

use std::fs::{self, OpenOptions};
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use hespa_daemon::db::Store;
use hespa_daemon::hub::bridges::run_owned;
use hespa_daemon::manager::SessionManager;
use hespa_daemon::server;
use hespa_daemon::update::{self, StartupAction, UpdateCommand, UpdaterOptions};
use hespa_engine::EngineFactory;
use hespa_engine::pin::verify_claude_compatibility;
use hespa_engine::router::MultiEngineFactory;
use hespa_engine::scenario::ScenarioEngineFactory;
use hespa_proto::{ChannelKind, EngineKind, HespaConfig};
use hespa_tui::TuiConfig;
use hespa_tui::theme::Theme;
use serde_json::json;
use tokio::net::TcpStream;
use tracing::{error, info, warn};

use crate::config::{host_name, make_theme_saver, pid_file_path, resolve_secret_value};
use crate::ops::detect_binary;
use crate::service;

/// Normalizes wildcard bind addresses (`0.0.0.0` / `[::]`) to loopback
/// (`127.0.0.1` / `[::1]`) for internal client and bridge connections.
#[must_use]
pub fn normalize_local_bind_addr(bind: SocketAddr) -> SocketAddr {
    match bind.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => {
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), bind.port())
        }
        IpAddr::V6(ip) if ip.is_unspecified() => {
            SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), bind.port())
        }
        _ => bind,
    }
}

/// Builds a loopback-safe WebSocket URL (`ws://<host>:<port>/ws`) from a daemon bind address.
#[must_use]
pub fn local_ws_url(bind: SocketAddr) -> String {
    let connect = normalize_local_bind_addr(bind);
    format!("ws://{connect}/ws")
}

/// Runs the official `claude auth login` flow without reading or storing credentials.
pub fn run_login(claude_bin: &str) -> Result<()> {
    println!("Starting official Claude Code login (`{claude_bin} auth login`)...");
    let status = match Command::new(claude_bin)
        .args(["auth", "login"])
        .env("DISABLE_AUTOUPDATER", "1")
        .status()
    {
        Ok(st) => st,
        Err(err) if err.kind() == ErrorKind::NotFound => {
            bail!(
                "`{claude_bin}` was not found on PATH.\n\
                 Install Claude Code first (`npm install -g @anthropic-ai/claude-code`) \
                 or pass `--claude-bin /path/to/claude`."
            );
        }
        Err(err) => {
            return Err(err).with_context(|| format!("failed to run `{claude_bin} auth login`"));
        }
    };
    if !status.success() {
        bail!("claude auth login exited with status {status}");
    }
    Ok(())
}

/// Waits for either `SIGINT` (`Ctrl+C`) or Unix `SIGTERM`.
async fn shutdown_signal() {
    #[cfg(unix)]
    {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut sigterm) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {
                        info!("received SIGINT; shutting down Hespa daemon gracefully");
                    }
                    _ = sigterm.recv() => {
                        info!("received SIGTERM; shutting down Hespa daemon gracefully");
                    }
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// Replaces the current process image with `exe`, keeping argv, environment, and
/// pid (works for detached daemons and launchd/systemd services alike).
/// Only returns on failure.
#[cfg(unix)]
pub fn exec_binary(exe: &Path) -> std::io::Error {
    use std::os::unix::process::CommandExt;
    Command::new(exe).args(std::env::args_os().skip(1)).exec()
}

/// Non-Unix fallback: spawn the new binary and exit this process.
#[cfg(not(unix))]
pub fn exec_binary(exe: &Path) -> std::io::Error {
    match Command::new(exe).args(std::env::args_os().skip(1)).spawn() {
        Ok(_) => std::process::exit(0),
        Err(err) => err,
    }
}

/// Resolves once the updater requests a restart into a freshly installed binary.
async fn wait_for_restart(rx: &mut tokio::sync::watch::Receiver<Option<PathBuf>>) -> PathBuf {
    loop {
        if let Some(exe) = rx.borrow_and_update().clone() {
            return exe;
        }
        if rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// Engines the daemon runs: the real CLIs or a scripted replay scenario.
enum EngineSetup<'a> {
    Real {
        claude_bin: &'a str,
        pin_claude: Option<String>,
    },
    Replay {
        factory: ScenarioEngineFactory,
        demo: bool,
    },
}

impl EngineSetup<'_> {
    /// Host name the daemon reports: the machine's own, or the fixed demo name for replay
    /// and demo daemons so their pages and screenshots never reveal the real one.
    fn host_name(&self) -> String {
        match self {
            Self::Real { .. } => host_name(),
            Self::Replay { .. } => hespa_proto::DEMO_HOST_NAME.to_owned(),
        }
    }
}

/// Config for replay / demo daemons: no self-updates, no channel bridges, no
/// notifications, no remote mesh.
pub fn replay_config(cfg: &HespaConfig) -> HespaConfig {
    let mut cfg = cfg.clone();
    cfg.update.auto = false;
    cfg.update.check = false;
    cfg.telegram = None;
    cfg.discord = None;
    cfg.slack = None;
    cfg.notifications = hespa_proto::NotificationConfig::default();
    cfg.remote = hespa_proto::RemoteConfig::default();
    cfg
}

/// Runs a daemon whose engines all replay `factory`'s scenario (`hespa daemon run
/// --replay` / `--demo`). With `demo`, sample data is seeded once the listener is up.
pub async fn run_replay_daemon(
    bind: SocketAddr,
    data_dir: &Path,
    config_path: &Path,
    cfg: &HespaConfig,
    factory: ScenarioEngineFactory,
    demo: bool,
) -> Result<()> {
    run_daemon_with(
        bind,
        data_dir,
        config_path,
        cfg,
        EngineSetup::Replay { factory, demo },
    )
    .await
}

/// Runs the single-owner Hespa daemon in the foreground until `SIGINT` or `SIGTERM`
/// (or until the self-updater installs a new binary, which is then exec'd in place).
pub async fn run_daemon(
    bind: SocketAddr,
    data_dir: &Path,
    config_path: &Path,
    cfg: &HespaConfig,
    claude_bin: &str,
    pin_claude: Option<String>,
) -> Result<()> {
    run_daemon_with(
        bind,
        data_dir,
        config_path,
        cfg,
        EngineSetup::Real {
            claude_bin,
            pin_claude,
        },
    )
    .await
}

async fn run_daemon_with(
    bind: SocketAddr,
    data_dir: &Path,
    config_path: &Path,
    cfg: &HespaConfig,
    engines_setup: EngineSetup<'_>,
) -> Result<()> {
    let update_opts =
        UpdaterOptions::detect(data_dir, Some(config_path.to_path_buf()), &cfg.update);
    if !update_opts.exe.as_os_str().is_empty()
        && let StartupAction::ExecRolledBack { exe } =
            update::startup_guard(data_dir, &update_opts.exe, update::CURRENT_VERSION)
    {
        let err = exec_binary(&exe);
        error!(error = %err, exe = %exe.display(), "failed to exec rolled-back binary");
    }

    // Unknown keys and a too-new `config_version` are warnings here (logged with
    // `file:line` and a suggestion, shown in the clients); `hespa config validate` fails.
    hespa_daemon::config_validate::check_and_record_config(config_path);

    // Engine CLIs, sandbox runtimes and host shell commands inherit only allowlisted
    // daemon environment variables plus `[engine] env_passthrough`.
    hespa_engine::env::set_env_passthrough(cfg.engine.env_passthrough.clone());

    let mut seed_demo = false;
    let daemon_host_name = engines_setup.host_name();
    let replay = matches!(engines_setup, EngineSetup::Replay { .. });
    let (multi_factory, engines): (Arc<dyn EngineFactory>, _) = match engines_setup {
        EngineSetup::Real {
            claude_bin,
            pin_claude,
        } => {
            let multi = MultiEngineFactory::from_binaries(
                claude_bin,
                pin_claude,
                &cfg.codex_bin,
                &cfg.gemini_bin,
            )
            .with_codex_transport(cfg.engine.codex.transport)
            .with_agy_bin(cfg.agy_bin.clone())
            .with_native_acp(cfg.engine.native_acp);
            let engines = multi.detect_all_engines().await;
            (Arc::new(multi), engines)
        }
        EngineSetup::Replay { factory, demo } => {
            seed_demo = demo;
            let engines = factory.availability();
            info!("replay mode: every engine serves a scripted scenario (no engine CLIs run)");
            (Arc::new(factory), engines)
        }
    };
    let claude_version = engines
        .iter()
        .find(|e| e.engine == EngineKind::ClaudeCode)
        .and_then(|e| e.version.clone());

    // The data directory holds the auth token, SQLite stores (webhook secrets, chat
    // history) and per-session MCP tokens: keep it owner-only.
    if let Err(err) = hespa_engine::secure_file::create_private_dir_all(data_dir) {
        warn!(error = %err, dir = %data_dir.display(), "failed restricting data directory to owner");
    }
    let store = Arc::new(Store::open(data_dir).context("failed to open Hespa SQLite store")?);

    let pid_path = pid_file_path(data_dir);
    let _ = fs::write(&pid_path, std::process::id().to_string());

    // Queued inbox items wait until config is applied and the listener (and thus the
    // loopback MCP endpoint) is bound: `serve_with_web` completes startup.
    let manager = SessionManager::new_awaiting_startup(
        store,
        multi_factory,
        claude_version,
        daemon_host_name,
    );
    manager.set_config_path(config_path.to_path_buf());
    // Demo / replay daemons never probe Tailscale or the LAN for the pairing URL.
    manager.remote().set_demo(replay);
    manager.set_engines(engines).await;
    manager.set_notifications(cfg.notifications.clone()).await;
    manager.set_remote_config(cfg.remote.clone());
    manager
        .set_channel_configs(cfg.telegram.clone(), cfg.discord.clone(), cfg.slack.clone())
        .await;
    manager
        .set_default_sandbox_image(cfg.sandbox_image.clone())
        .await;
    manager.set_playbooks_config(cfg.playbooks.clone()).await;
    manager.set_autopilot_config(cfg.autopilot.clone());
    manager.set_auto_confirm(cfg.auto_confirm_memory, cfg.auto_confirm_evolution);
    manager.set_allow_cross_bot_history(cfg.allow_cross_bot_history);
    manager.set_antigravity_isolated_default(cfg.engine.antigravity.isolated_profile);
    manager.set_source_tool_trust(hespa_daemon::manager::ToolTrustOptIns {
        email: cfg.email.as_ref().is_some_and(|e| e.trust_tools),
        webhooks: cfg.webhooks.trust_tools,
        watch: cfg.watch.trust_tools,
        github: cfg.github.trust_tools,
    });
    manager.set_jobs_config(&cfg.jobs);
    let embeddings_key = match cfg.memory.embeddings.api_key_env.as_deref() {
        Some(env) if cfg.memory.embeddings.enabled && !env.trim().is_empty() => {
            match resolve_secret_value(env, cfg.secret_cmd.as_deref()) {
                Ok(key) => key,
                Err(err) => {
                    warn!(error = %err, "failed resolving the memory embeddings API key");
                    None
                }
            }
        }
        _ => None,
    };
    manager.set_memory_config(cfg.memory.clone(), embeddings_key);
    manager.set_retention_config(cfg.retention.clone());
    manager.set_log_config(cfg.log.clone());
    manager.set_hub_config(&cfg.hub);
    manager.set_fetch_via_proxy(cfg.network.fetch_via_proxy);
    manager.set_knowledge_vault(cfg.knowledge.vault_path.as_deref());
    manager.set_knowledge_vault_untrusted_access(cfg.knowledge.vault_untrusted_access);

    // Shared voice transcriber for channels, composer audio attachments and Playbook ingest.
    let voice = crate::voice_cmd::build_transcriber(cfg, data_dir);
    tracing::info!(status = %voice.status().summary(), "voice transcription");
    hespa_voice::install(voice);
    let speaker = crate::voice_cmd::build_speaker(cfg, data_dir);
    tracing::info!(status = %speaker.status().summary(), "spoken replies");
    hespa_voice::install_speaker(speaker);

    // Self-updater: checks GitHub Releases on a jittered schedule (opt-out via
    // `[update]` or HESPA_DISABLE_UPDATE_CHECK / HESPA_DISABLE_AUTOUPDATE).
    let update_source = Arc::new(update_opts.github_source());
    let update_handle = manager.start_updater(update_opts, update_source);
    let mut restart_rx = update_handle.restart.clone();
    {
        let commands = update_handle.commands.clone();
        let connect_addr = normalize_local_bind_addr(bind);
        tokio::spawn(async move {
            for _ in 0..240 {
                if TcpStream::connect(connect_addr).await.is_ok() {
                    let _ = commands.send(UpdateCommand::MarkHealthy).await;
                    return;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        });
    }

    // Optional channel bridges (Telegram, Discord, Slack, Matrix, Signal, Email) running
    // against the local WebSocket API. Every bridge task reports its end (and the error that
    // stopped it) to the channel status view (`hespa channels`, TUI/Web "Channels").
    // Telegram, Discord and Slack claim their bot token first: while a registered peer
    // already runs the same token, this host stands by (`hespa_daemon::hub::bridges`).
    let mut channel_tasks = Vec::new();
    let bridge_ws = local_ws_url(bind);
    let media_dir = data_dir.join("media");
    let debounce_ms = cfg.collect_debounce_ms;
    let secret_cmd = cfg.secret_cmd.clone();
    manager.configure_channels(&crate::channels_cmd::configured_channels(cfg));
    let bridge_options = |channel: ChannelKind| hespa_channels::BridgeOptions {
        ws_url: bridge_ws.clone(),
        data_dir: data_dir.to_path_buf(),
        routes: hespa_proto::routes_for(&cfg.routes, channel),
        collect_debounce_ms: debounce_ms,
        voice: None,
    };

    if let Some(tg_cfg) = cfg.telegram.clone() {
        let local_ws = bridge_ws.clone();
        let tg_media_dir = media_dir.clone();
        let sec_cmd = secret_cmd.clone();
        let routes = hespa_proto::routes_for(&cfg.routes, ChannelKind::Telegram);
        let mgr = Arc::clone(&manager);
        channel_tasks.push(spawn_channel_bridge(
            &manager,
            ChannelKind::Telegram,
            async move {
                let token = resolve_secret_value(&tg_cfg.bot_token_env, sec_cmd.as_deref())
                    .map_err(|err| format!("failed resolving the bot token: {err:#}"))?;
                // Each bridge claims its bot token: while a registered peer already runs
                // the same token, this host stands by (`hespa_daemon::hub::bridges`).
                let claim = token.clone().or_else(|| env_secret(&tg_cfg.bot_token_env));
                run_owned(mgr, ChannelKind::Telegram, claim, |stop| {
                    let (ws, cfg, media, token, routes) = (
                        local_ws.clone(),
                        tg_cfg.clone(),
                        tg_media_dir.clone(),
                        token.clone(),
                        routes.clone(),
                    );
                    async move {
                        let bridge = match token {
                            Some(token) => {
                                hespa_channels::TelegramBridge::with_token(ws, cfg, media, token)?
                            }
                            None => hespa_channels::TelegramBridge::new(ws, cfg, media)?,
                        };
                        bridge
                            .with_debounce(debounce_ms)
                            .with_routes(routes)
                            .run_until(stop)
                            .await
                    }
                })
                .await
                .map_err(|e| e.to_string())
            },
        ));
    }
    if let Some(dc_cfg) = cfg.discord.clone() {
        let local_ws = bridge_ws.clone();
        let dc_media_dir = media_dir;
        let sec_cmd = secret_cmd.clone();
        let routes = hespa_proto::routes_for(&cfg.routes, ChannelKind::Discord);
        let mgr = Arc::clone(&manager);
        channel_tasks.push(spawn_channel_bridge(
            &manager,
            ChannelKind::Discord,
            async move {
                let token = resolve_secret_value(&dc_cfg.bot_token_env, sec_cmd.as_deref())
                    .map_err(|err| format!("failed resolving the bot token: {err:#}"))?;
                let claim = token.clone().or_else(|| env_secret(&dc_cfg.bot_token_env));
                run_owned(mgr, ChannelKind::Discord, claim, |stop| {
                    let (ws, cfg, media, token, routes) = (
                        local_ws.clone(),
                        dc_cfg.clone(),
                        dc_media_dir.clone(),
                        token.clone(),
                        routes.clone(),
                    );
                    async move {
                        let bridge = match token {
                            Some(token) => {
                                hespa_channels::DiscordBridge::with_token(ws, cfg, media, token)?
                            }
                            None => hespa_channels::DiscordBridge::with_media_dir(ws, cfg, media)?,
                        };
                        bridge
                            .with_debounce(debounce_ms)
                            .with_routes(routes)
                            .run_until(stop)
                            .await
                    }
                })
                .await
                .map_err(|e| e.to_string())
            },
        ));
    }
    if let Some(slack_cfg) = cfg.slack.clone() {
        let local_ws = bridge_ws.clone();
        let slack_data_dir = data_dir.to_path_buf();
        let sec_cmd = secret_cmd.clone();
        let routes = hespa_proto::routes_for(&cfg.routes, ChannelKind::Slack);
        let mgr = Arc::clone(&manager);
        channel_tasks.push(spawn_channel_bridge(
            &manager,
            ChannelKind::Slack,
            async move {
                let bot_tok = resolve_secret_value(&slack_cfg.bot_token_env, sec_cmd.as_deref());
                let app_tok = resolve_secret_value(&slack_cfg.app_token_env, sec_cmd.as_deref());
                let tokens = match (bot_tok, app_tok) {
                    (Ok(Some(bt)), Ok(Some(at))) => Some((bt, at)),
                    (Ok(_), Ok(_)) => None,
                    (Err(err), _) | (_, Err(err)) => {
                        return Err(format!("failed resolving the Slack tokens: {err:#}"));
                    }
                };
                let claim = tokens
                    .as_ref()
                    .map(|(bt, _)| bt.clone())
                    .or_else(|| env_secret(&slack_cfg.bot_token_env));
                run_owned(mgr, ChannelKind::Slack, claim, |stop| {
                    let (ws, cfg, dir, tokens, routes) = (
                        local_ws.clone(),
                        slack_cfg.clone(),
                        slack_data_dir.clone(),
                        tokens.clone(),
                        routes.clone(),
                    );
                    async move {
                        let bridge = match tokens {
                            Some((bt, at)) => {
                                hespa_channels::SlackBridge::with_tokens(ws, cfg, dir, bt, at)?
                            }
                            None => hespa_channels::SlackBridge::new(ws, cfg, dir)?,
                        };
                        bridge
                            .with_debounce(debounce_ms)
                            .with_routes(routes)
                            .run_until(stop)
                            .await
                    }
                })
                .await
                .map_err(|e| e.to_string())
            },
        ));
    }
    if let Some(mx_cfg) = cfg.matrix.clone() {
        let options = bridge_options(ChannelKind::Matrix);
        let sec_cmd = secret_cmd.clone();
        channel_tasks.push(spawn_channel_bridge(
            &manager,
            ChannelKind::Matrix,
            async move {
                let secrets = resolve_matrix_secrets(&mx_cfg, sec_cmd.as_deref())?;
                hespa_channels::run_matrix_bridge(options, mx_cfg, secrets)
                    .await
                    .map_err(|e| e.to_string())
            },
        ));
    }
    if let Some(sig_cfg) = cfg.signal.clone() {
        match crate::channels_cmd::SignalBackend::detect(&sig_cfg) {
            crate::channels_cmd::SignalBackend::Missing(reason) => {
                warn!(reason = %reason, "Signal channel bridge not started");
                manager.channel_bridge_stopped(ChannelKind::Signal, Some(reason));
            }
            backend => {
                info!(backend = %backend.describe(), "Signal channel bridge backend");
                let options = bridge_options(ChannelKind::Signal);
                channel_tasks.push(spawn_channel_bridge(
                    &manager,
                    ChannelKind::Signal,
                    async move {
                        hespa_channels::run_signal_bridge(options, sig_cfg)
                            .await
                            .map_err(|e| e.to_string())
                    },
                ));
            }
        }
    }
    if let Some(mail_cfg) = cfg.email.clone() {
        let options = bridge_options(ChannelKind::Email);
        let sec_cmd = secret_cmd;
        channel_tasks.push(spawn_channel_bridge(
            &manager,
            ChannelKind::Email,
            async move {
                let password = resolve_email_password(&mail_cfg, sec_cmd.as_deref())?;
                hespa_channels::run_email_bridge(options, mail_cfg, password)
                    .await
                    .map_err(|e| e.to_string())
            },
        ));
    }

    if seed_demo {
        let demo_mgr = Arc::clone(&manager);
        let demo_root = data_dir.to_path_buf();
        let connect_addr = normalize_local_bind_addr(bind);
        tokio::spawn(async move {
            for _ in 0..240 {
                if TcpStream::connect(connect_addr).await.is_ok() {
                    match hespa_daemon::demo::seed_demo(&demo_mgr, &demo_root).await {
                        Ok(()) => info!(
                            "Hespa demo ready: http://{connect_addr}/ (data in {})",
                            demo_root.display()
                        ),
                        Err(err) => error!(error = %err, "seeding demo data failed"),
                    }
                    return;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        });
    }

    let shutdown_mgr = Arc::clone(&manager);
    let web_router =
        hespa_web::web_router_with_session_check(server::web_session_validator(&manager));
    let serve_fut = server::serve_with_web(bind, manager, web_router);

    tokio::select! {
        res = serve_fut => {
            for t in channel_tasks {
                t.abort();
            }
            shutdown_mgr.shutdown_all().await;
            let _ = fs::remove_file(&pid_path);
            res.context("daemon server failed")?;
        }
        () = shutdown_signal() => {
            for t in channel_tasks {
                t.abort();
            }
            shutdown_mgr.shutdown_all().await;
            let _ = fs::remove_file(&pid_path);
        }
        exe = wait_for_restart(&mut restart_rx) => {
            info!(exe = %exe.display(), "restarting into updated Hespa binary");
            for t in channel_tasks {
                t.abort();
            }
            shutdown_mgr.shutdown_all().await;
            // The pid is kept across exec; the new process rewrites daemon.pid.
            let err = exec_binary(&exe);
            error!(error = %err, "failed to exec updated binary; restoring previous binary");
            if let Err(rollback_err) = update::state::swap_with_prev(&exe) {
                error!(error = %rollback_err, "rollback after failed exec also failed");
            }
            let _ = fs::remove_file(&pid_path);
            bail!("failed to restart into updated binary: {err}");
        }
    }
    Ok(())
}

/// Delay before channel bridges connect, so the daemon listener is up.
const BRIDGE_START_DELAY: Duration = Duration::from_millis(500);

/// Spawns one channel bridge task; when it ends (error or not) the daemon's channel status
/// view marks the channel failed with the reason.
fn spawn_channel_bridge<F>(
    manager: &Arc<SessionManager>,
    channel: ChannelKind,
    bridge: F,
) -> tokio::task::JoinHandle<()>
where
    F: std::future::Future<Output = std::result::Result<(), String>> + Send + 'static,
{
    let manager = Arc::clone(manager);
    tokio::spawn(async move {
        tokio::time::sleep(BRIDGE_START_DELAY).await;
        info!(
            channel = channel.as_str(),
            "starting {} channel bridge",
            channel.label()
        );
        let result = bridge.await;
        match &result {
            Ok(()) => warn!(
                channel = channel.as_str(),
                "{} bridge stopped",
                channel.label()
            ),
            Err(err) => error!(
                channel = channel.as_str(),
                error = %err,
                "{} bridge stopped with error",
                channel.label()
            ),
        }
        manager.channel_bridge_stopped(channel, result.err());
    })
}

/// Resolves the Matrix access token / password (env var or `secret:` ref). At least one is
/// required.
fn resolve_matrix_secrets(
    cfg: &hespa_proto::MatrixConfig,
    secret_cmd: Option<&str>,
) -> std::result::Result<hespa_channels::MatrixSecrets, String> {
    let resolve = |env: Option<&str>, what: &str| match env {
        Some(env) => resolve_secret_value(env, secret_cmd)
            .map_err(|err| format!("failed resolving the Matrix {what}: {err:#}")),
        None => Ok(None),
    };
    let access_token = resolve(cfg.access_token_env.as_deref(), "access token")?;
    let password = resolve(cfg.password_env.as_deref(), "password")?;
    if access_token.is_none() && password.is_none() {
        let names: Vec<&str> = [cfg.access_token_env.as_deref(), cfg.password_env.as_deref()]
            .into_iter()
            .flatten()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .collect();
        return Err(if names.is_empty() {
            "Matrix needs an access token or a password: set [matrix] access_token_env (or password_env)"
                .to_owned()
        } else {
            format!(
                "Matrix needs an access token or a password: {} is empty or unset",
                names.join(" / ")
            )
        });
    }
    if access_token.is_none() && cfg.user_id.is_none() {
        return Err("Matrix password login needs [matrix] user_id".to_owned());
    }
    Ok(hespa_channels::MatrixSecrets {
        access_token,
        password,
    })
}

/// Resolves the IMAP/SMTP password of the Email bridge (env var or `secret:` ref).
fn resolve_email_password(
    cfg: &hespa_proto::EmailConfig,
    secret_cmd: Option<&str>,
) -> std::result::Result<String, String> {
    match resolve_secret_value(&cfg.password_env, secret_cmd) {
        Ok(Some(password)) => Ok(password),
        Ok(None) => Err(format!(
            "Email needs a password: {} is empty or unset",
            cfg.password_env.trim()
        )),
        Err(err) => Err(format!("failed resolving the Email password: {err:#}")),
    }
}

/// Spawns `hespa daemon run` in the background and waits until `bind` accepts TCP connections.
pub async fn start_background_daemon(
    bind: SocketAddr,
    data_dir: &Path,
    cfg: &HespaConfig,
    claude_bin: &str,
    pin_claude: Option<&str>,
) -> Result<u32> {
    start_background_daemon_with_exe(None, bind, data_dir, cfg, claude_bin, pin_claude).await
}

/// Like [`start_background_daemon`], optionally running a specific `hespa` binary
/// instead of the current executable.
pub async fn start_background_daemon_with_exe(
    exe: Option<&Path>,
    bind: SocketAddr,
    data_dir: &Path,
    cfg: &HespaConfig,
    claude_bin: &str,
    pin_claude: Option<&str>,
) -> Result<u32> {
    let connect_addr = normalize_local_bind_addr(bind);
    if TcpStream::connect(connect_addr).await.is_ok() {
        let existing_pid = fs::read_to_string(pid_file_path(data_dir))
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .unwrap_or(0);
        return Ok(existing_pid);
    }

    fs::create_dir_all(data_dir)?;
    let log_path = data_dir.join("daemon.log");
    let log_out = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .with_context(|| format!("failed opening daemon log {}", log_path.display()))?;
    let log_err = log_out.try_clone()?;

    let exe = match exe {
        Some(path) => path.to_path_buf(),
        None => std::env::current_exe().context("failed locating current hespa binary")?,
    };
    let mut cmd = Command::new(exe);
    cmd.arg("--data-dir")
        .arg(data_dir)
        .arg("--claude-bin")
        .arg(claude_bin)
        .arg("--codex-bin")
        .arg(&cfg.codex_bin)
        .arg("--gemini-bin")
        .arg(&cfg.gemini_bin)
        .arg("--agy-bin")
        .arg(&cfg.agy_bin)
        .arg("daemon")
        .arg("--bind")
        .arg(bind.to_string());
    if let Some(pin) = pin_claude {
        cmd.arg("--pin-claude").arg(pin);
    }
    cmd.arg("run")
        .stdin(Stdio::null())
        .stdout(Stdio::from(log_out))
        .stderr(Stdio::from(log_err));

    let child = cmd
        .spawn()
        .context("failed spawning background Hespa daemon")?;
    let pid = child.id();

    for _ in 0..50 {
        if TcpStream::connect(connect_addr).await.is_ok() {
            return Ok(pid);
        }
        tokio::time::sleep(Duration::from_millis(75)).await;
    }

    bail!(
        "background daemon (pid={pid}) did not become reachable on {bind} — check {}",
        log_path.display()
    );
}

/// Sends `SIGTERM` to the background daemon recorded in `daemon.pid`.
pub async fn stop_background_daemon(data_dir: &Path) -> Result<()> {
    let pid_path = pid_file_path(data_dir);
    let Ok(raw) = fs::read_to_string(&pid_path) else {
        println!("No Hespa daemon PID file found at {}.", pid_path.display());
        return Ok(());
    };
    let pid = raw.trim();
    if pid.is_empty() {
        let _ = fs::remove_file(&pid_path);
        return Ok(());
    }

    #[cfg(unix)]
    {
        let status = Command::new("kill")
            .args(["-TERM", pid])
            .status()
            .context("failed invoking kill")?;
        if status.success() {
            println!("Stopped Hespa daemon (pid={pid}).");
        } else {
            println!("Daemon process {pid} was not running (cleaned stale PID file).");
        }
    }
    #[cfg(not(unix))]
    {
        println!("Please stop process {pid} manually on this platform.");
    }
    let _ = fs::remove_file(&pid_path);
    Ok(())
}

/// Prints whether the local daemon is reachable on `bind`.
pub async fn status_background_daemon(bind: SocketAddr, data_dir: &Path) -> Result<()> {
    let pid = fs::read_to_string(pid_file_path(data_dir))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    let connect_addr = normalize_local_bind_addr(bind);
    if TcpStream::connect(connect_addr).await.is_ok() {
        println!(
            "Hespa daemon: RUNNING at ws://{connect_addr}/ws (Web UI: http://{connect_addr}/, MCP: http://{connect_addr}/mcp){}",
            pid.map_or(String::new(), |p| format!(" [pid={p}]"))
        );
    } else {
        println!("Hespa daemon: STOPPED (configured bind {bind})");
    }
    Ok(())
}

/// Unified TUI launcher for both bare `hespa` and `hespa tui`.
///
/// Auto-starts the local daemon when `!demo` and connecting to the local
/// default URL (i.e. `explicit_url` is `None` or matches the local daemon URL).
#[allow(clippy::too_many_arguments)]
pub async fn run_tui_launcher(
    explicit_url: Option<String>,
    data_dir: &Path,
    bots_dir: &Path,
    config_path: &Path,
    cfg: &HespaConfig,
    claude_bin: &str,
    theme_name: &str,
    demo: bool,
    no_intro_flag: bool,
) -> Result<()> {
    let bind: SocketAddr = cfg
        .daemon_bind
        .parse()
        .context("invalid daemon_bind in config.toml")?;
    let default_ws = local_ws_url(bind);
    let is_local_default = explicit_url.as_deref().is_none_or(|u| u == default_ws);
    let ws_url = explicit_url.unwrap_or(default_ws);

    if !demo && is_local_default {
        let connect_addr = normalize_local_bind_addr(bind);
        if TcpStream::connect(connect_addr).await.is_err() {
            let _ = start_background_daemon(
                bind,
                data_dir,
                cfg,
                claude_bin,
                cfg.pin_claude_version.as_deref(),
            )
            .await?;
        }
    }

    let no_intro_env = std::env::var("HESPA_NO_INTRO")
        .is_ok_and(|v| !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("false"));
    let reduced_motion = std::env::var("REDUCED_MOTION")
        .is_ok_and(|v| !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("false"));
    let animations_enabled = cfg.tui.animations && !reduced_motion;
    let show_intro = cfg.tui.intro && !no_intro_flag && !no_intro_env && animations_enabled;

    let on_theme_change = if demo {
        None
    } else {
        Some(make_theme_saver(config_path.to_path_buf()))
    };

    hespa_tui::run_tui(TuiConfig {
        ws_url,
        theme: Theme::resolve(theme_name),
        demo_mode: demo,
        default_bots_dir: bots_dir.to_path_buf(),
        on_theme_change,
        show_intro,
        animations_enabled,
        inline_images: cfg.tui.inline_images,
        image_protocol: cfg.tui.image_protocol,
    })
    .await
    .context("TUI exited with error")
}

/// How to install OpenCode, the agent behind OpenAI-compatible endpoint bots.
const OPENCODE_INSTALL_HINT: &str = "install OpenCode (https://opencode.ai, e.g. `brew install opencode` or `npm i -g opencode-ai`)";

fn engine_install_hint(engine: EngineKind) -> &'static str {
    match engine {
        EngineKind::ClaudeCode => "npm install -g @anthropic-ai/claude-code",
        EngineKind::Codex => "npm install -g @openai/codex",
        EngineKind::Gemini => "npm install -g @google/gemini-cli",
        EngineKind::Antigravity => "install Google Antigravity CLI (`agy` on PATH)",
        EngineKind::Acp => "install an ACP agent on PATH (gemini, agy, opencode, goose)",
    }
}

fn format_doctor_update(status: &hespa_proto::UpdateStatus) -> String {
    use hespa_proto::{InstallMethod, UpdatePhase};
    let method = match status.install_method {
        InstallMethod::Standalone => "standalone",
        InstallMethod::Cargo => "cargo",
        InstallMethod::Homebrew => "homebrew",
        InstallMethod::Dev => "source build",
        InstallMethod::ReadOnly => "read-only dir",
    };
    let state = match status.phase {
        UpdatePhase::Disabled => "checks off".to_owned(),
        UpdatePhase::Idle => "not checked yet".to_owned(),
        UpdatePhase::UpToDate => "up to date".to_owned(),
        UpdatePhase::Error => format!("error: {}", status.error.as_deref().unwrap_or("unknown")),
        _ => match &status.latest_version {
            Some(v) => format!("v{v} available (`hespa update`)"),
            None => "update available".to_owned(),
        },
    };
    let checked = status.last_checked_at.map_or_else(
        || "never".to_owned(),
        |t| t.format("%Y-%m-%d %H:%M UTC").to_string(),
    );
    format!(
        "{state} | auto={} | install={method} | last check={checked}",
        if status.auto_update { "on" } else { "off" }
    )
}

fn format_doctor_engine_detail(e: &hespa_proto::EngineAvailability) -> String {
    let ver = e.version.as_deref().unwrap_or("-");
    if e.available && !e.models.is_empty() {
        let noun = if e.models.len() == 1 {
            "model"
        } else {
            "models"
        };
        format!("{ver} ({} {noun})", e.models.len())
    } else {
        ver.to_owned()
    }
}

fn format_doctor_acp_preset(p: &hespa_proto::AcpPresetInfo) -> String {
    let detail = if p.available {
        let cmd = std::iter::once(p.command.as_str())
            .chain(p.args.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join(" ");
        match p.version.as_deref() {
            Some(v) => format!("{v} (`{cmd}`)"),
            None => format!("`{cmd}`"),
        }
    } else {
        format!("`{}` not on PATH", p.command)
    };
    let state = if p.available { "ready" } else { "missing" };
    format!("    acp:{:<11} {state:<8} {detail}", p.name)
}

/// Runs environment, engine CLI, Tailscale, daemon, and OS service diagnostics (`hespa doctor`).
pub async fn run_doctor(
    data_dir: &Path,
    config_path: &Path,
    cfg: &HespaConfig,
    claude_bin: &str,
    json_output: bool,
) -> Result<()> {
    let multi = MultiEngineFactory::from_binaries(
        claude_bin,
        cfg.pin_claude_version.clone(),
        &cfg.codex_bin,
        &cfg.gemini_bin,
    )
    .with_agy_bin(cfg.agy_bin.clone())
    .with_native_acp(cfg.engine.native_acp);
    let engines = multi.detect_all_engines().await;
    let visible_engines: Vec<_> = engines
        .iter()
        .filter(|e| e.available || e.engine != EngineKind::Gemini)
        .collect();
    let available_engines = engines.iter().filter(|e| e.available).count();

    let claude_report = verify_claude_compatibility(claude_bin, cfg.pin_claude_version.as_deref())
        .await
        .ok();

    let pb_root = hespa_daemon::playbooks::resolve_playbooks_root(data_dir, &cfg.playbooks);
    let pb_caps = hespa_daemon::playbooks::detect_capabilities(&pb_root, &cfg.playbooks);
    let pb_count = hespa_daemon::playbooks::list_playbooks(&pb_root)
        .map(|v| v.len())
        .unwrap_or(0);

    let ts_ok = Command::new("tailscale")
        .arg("version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    let docker_ok = detect_binary("docker");
    let signal_backend = cfg
        .signal
        .as_ref()
        .map(crate::channels_cmd::SignalBackend::detect);
    let podman_ok = detect_binary("podman");

    let bind: SocketAddr = cfg
        .daemon_bind
        .parse()
        .context("invalid daemon_bind in config.toml")?;
    let connect_addr = normalize_local_bind_addr(bind);
    let daemon_running = TcpStream::connect(connect_addr).await.is_ok();
    let opencode = engines
        .iter()
        .flat_map(|e| e.acp_presets.iter())
        .find(|p| p.name == hespa_proto::OPENCODE_PRESET)
        .cloned();
    let endpoint_checks = if daemon_running {
        match tokio::time::timeout(
            Duration::from_secs(30),
            crate::commands::check_endpoint_bots(&local_ws_url(bind)),
        )
        .await
        {
            Ok(Ok(checks)) => checks,
            Ok(Err(err)) => {
                tracing::debug!(error = %err, "endpoint bot check failed");
                Vec::new()
            }
            Err(_) => Vec::new(),
        }
    } else {
        Vec::new()
    };
    // Local state only: `doctor` never contacts the network for updates.
    let update_status = update::offline_status(UpdaterOptions::detect(
        data_dir,
        Some(config_path.to_path_buf()),
        &cfg.update,
    ));

    let config_issues = match hespa_daemon::config_validate::check_config_file(config_path) {
        Ok(checked) => checked.issues,
        Err(issue) => vec![issue],
    };
    let trust_warnings = hespa_daemon::config_validate::trust_warnings(cfg);
    let deprecation_warnings = hespa_daemon::config_validate::deprecation_warnings(cfg);

    if json_output {
        let engines_json: Vec<serde_json::Value> = visible_engines
            .iter()
            .map(|e| {
                json!({
                    "engine": e.engine.as_str(),
                    "name": e.engine.display_name(),
                    "available": e.available,
                    "version": e.version,
                    "logged_in": e.logged_in,
                    "models": e.models,
                    "install_hint": (!e.available).then(|| engine_install_hint(e.engine)),
                    "transport": (e.engine == EngineKind::Codex)
                        .then(|| cfg.engine.codex.transport.as_str()),
                    "acp_presets": e.acp_presets,
                })
            })
            .collect();
        let voice_status = crate::voice_cmd::build_transcriber(cfg, data_dir).status();
        let report = json!({
            "version": env!("CARGO_PKG_VERSION"),
            "config_path": config_path.display().to_string(),
            "config_issues": config_issues,
            "trust_warnings": trust_warnings,
            "deprecation_warnings": deprecation_warnings,
            "data_dir": data_dir.display().to_string(),
            "web_ui": format!("http://{connect_addr}/"),
            "engines": engines_json,
            "available_engines": available_engines,
            "claude": claude_report.as_ref().map(|r| json!({
                "version": r.detected_version,
                "version_ok": r.version_ok,
                "stream_json_supported": r.stream_json_supported,
                "logged_in": r.logged_in,
                "auth_method": r.auth_method,
                "warnings": r.warnings,
            })),
            "playbooks": {
                "dir": pb_caps.playbooks_dir,
                "count": pb_count,
                "llm_configured": pb_caps.llm_configured,
                "llm_model": pb_caps.llm_model,
                "llm_vision": pb_caps.llm_vision,
                "yt_dlp": pb_caps.yt_dlp,
                "ffmpeg": pb_caps.ffmpeg,
                "whisper_cli": pb_caps.whisper_cli,
                "pdftotext": pb_caps.pdftotext,
                "pdftoppm": pb_caps.pdftoppm,
                "unzip": pb_caps.unzip,
            },
            "voice": {
                "available": voice_status.available(),
                "summary": voice_status.summary(),
                "status": voice_status,
                "speak": crate::voice_cmd::build_speaker(cfg, data_dir).status(),
            },
            "openai_endpoints": {
                "opencode_installed": opencode.as_ref().is_some_and(|p| p.available),
                "opencode_version": opencode.as_ref().and_then(|p| p.version.clone()),
                "install_hint": (!opencode.as_ref().is_some_and(|p| p.available))
                    .then_some(OPENCODE_INSTALL_HINT),
                "bots": endpoint_checks,
            },
            "tailscale_installed": ts_ok,
            "sandbox": {
                "docker_installed": docker_ok,
                "podman_installed": podman_ok,
                "default_image": cfg.sandbox_image,
            },
            "channels": crate::channels_cmd::channels_config_json(cfg, signal_backend.as_ref()),
            "daemon_running": daemon_running,
            "daemon_bind": cfg.daemon_bind,
            "update": update_status,
            "retention": cfg.retention,
            "log": cfg.log,
        });
        println!("{}", serde_json::to_string_pretty(&report)?);
        if available_engines == 0 {
            bail!(
                "no supported agent engine CLI found on PATH (install Claude Code, Codex CLI, or Antigravity CLI)"
            );
        }
        return Ok(());
    }

    println!("Hespa v{}", env!("CARGO_PKG_VERSION"));
    println!("Config file    : {}", config_path.display());
    if config_issues.is_empty() {
        println!("Config check   : ok");
    } else {
        println!(
            "Config check   : {} problem{} (run `hespa config validate`)",
            config_issues.len(),
            if config_issues.len() == 1 { "" } else { "s" }
        );
        for issue in &config_issues {
            println!("  {}", issue.display_line());
        }
    }
    for warning in trust_warnings.iter().chain(&deprecation_warnings) {
        println!("  warning: {warning}");
    }
    println!("Data directory : {}", data_dir.display());
    println!("Web PWA        : http://{connect_addr}/");
    println!(
        "Maintenance    : {} (`hespa maintenance` shows the last run and database size)",
        if cfg.retention.enabled {
            "daily retention run"
        } else {
            "off ([retention] enabled = false)"
        }
    );

    println!("\nEngines:");
    for e in &visible_engines {
        let state = if e.available { "ready" } else { "missing" };
        if e.available {
            println!(
                "  {:<16} {:<8} {}",
                e.engine.display_name(),
                state,
                format_doctor_engine_detail(e)
            );
        } else {
            println!(
                "  {:<16} {:<8} install: {}",
                e.engine.display_name(),
                state,
                engine_install_hint(e.engine)
            );
        }
        for p in &e.acp_presets {
            println!("{}", format_doctor_acp_preset(p));
        }
    }

    match opencode.as_ref().filter(|p| p.available) {
        Some(p) => println!(
            "\nOpenAI-compatible endpoints: OpenCode ready{}",
            p.version
                .as_deref()
                .map(|v| format!(" ({v})"))
                .unwrap_or_default()
        ),
        None => println!(
            "\nOpenAI-compatible endpoints: OpenCode missing (needed for endpoint bots): {OPENCODE_INSTALL_HINT}"
        ),
    }
    for check in &endpoint_checks {
        println!("{}", crate::commands::format_endpoint_check(check));
    }

    if visible_engines
        .iter()
        .any(|e| e.engine == EngineKind::Codex && e.available)
    {
        println!(
            "\nCodex transport: {} (`[engine.codex] transport`; `app-server` falls back to `exec` when unavailable)",
            cfg.engine.codex.transport.as_str()
        );
    }

    if let Some(report) = claude_report {
        let auth = if report.logged_in {
            report.auth_method.as_deref().unwrap_or("logged-in")
        } else {
            "not logged in (run `hespa login`)"
        };
        println!(
            "\nClaude detail  : {} (pin_ok={}, stream_json={}, auth={auth})",
            report.detected_version, report.version_ok, report.stream_json_supported
        );
        for w in report.warnings {
            println!("  warning: {w}");
        }
    }

    println!("\nPlaybooks:");
    println!(
        "  Directory    : {} ({pb_count} playbooks)",
        pb_caps.playbooks_dir
    );
    if pb_caps.llm_configured {
        println!(
            "  LLM Backend  : OpenAI-compatible (model={}, vision={})",
            pb_caps.llm_model.as_deref().unwrap_or("-"),
            pb_caps.llm_vision
        );
    } else {
        println!(
            "  LLM Backend  : Hespa bot fallback (default_bot={})",
            cfg.playbooks
                .default_bot
                .as_deref()
                .unwrap_or("first available")
        );
    }
    let tool_status = |ok: bool| if ok { "ready" } else { "optional (missing)" };
    println!(
        "  Media Tools  : yt-dlp={} | ffmpeg={} | voice={} | pdftotext={} | pdftoppm={} | unzip={}",
        tool_status(pb_caps.yt_dlp),
        tool_status(pb_caps.ffmpeg),
        tool_status(pb_caps.whisper_cli),
        tool_status(pb_caps.pdftotext),
        tool_status(pb_caps.pdftoppm),
        tool_status(pb_caps.unzip),
    );

    println!();
    for line in
        crate::voice_cmd::doctor_lines(&crate::voice_cmd::build_transcriber(cfg, data_dir).status())
    {
        println!("{line}");
    }
    for line in crate::voice_cmd::speak_doctor_lines(
        &crate::voice_cmd::build_speaker(cfg, data_dir).status(),
    ) {
        println!("{line}");
    }

    println!(
        "\nSandbox CLIs   : docker={} | podman={} | image={}",
        if docker_ok { "installed" } else { "not found" },
        if podman_ok { "installed" } else { "not found" },
        cfg.sandbox_image
            .as_deref()
            .unwrap_or("hespa-sandbox:latest")
    );
    println!(
        "Channels       : {}",
        if daemon_running {
            "live status: `hespa channels`"
        } else {
            "configuration (daemon stopped)"
        }
    );
    for line in crate::channels_cmd::channel_config_lines(cfg, signal_backend.as_ref()) {
        println!("{line}");
    }
    println!(
        "Tailscale CLI  : {}",
        if ts_ok { "installed" } else { "not found" }
    );

    if daemon_running {
        println!(
            "Daemon         : RUNNING at ws://{connect_addr}/ws (Web UI: http://{connect_addr}/)"
        );
    } else {
        println!("Daemon         : STOPPED on {bind} (start with `hespa daemon start`)");
    }
    service::service_status()?;
    println!("Updates        : {}", format_doctor_update(&update_status));

    if available_engines == 0 {
        bail!(
            "no supported agent engine CLI found on PATH — install at least one of:\n  \
             • Claude Code    : {}\n  \
             • Codex CLI      : {}\n  \
             • Antigravity CLI: {}",
            engine_install_hint(EngineKind::ClaudeCode),
            engine_install_hint(EngineKind::Codex),
            engine_install_hint(EngineKind::Antigravity),
        );
    }
    Ok(())
}

/// The value of the environment variable `name`, when set and non-empty (bridges read
/// their token from it when no `secret_cmd` reference is configured).
fn env_secret(name: &str) -> Option<String> {
    std::env::var(name.trim())
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_and_demo_daemons_report_the_fixed_demo_host_name() -> Result<()> {
        for demo in [false, true] {
            let setup = EngineSetup::Replay {
                factory: ScenarioEngineFactory::load("builtin:e2e")?,
                demo,
            };
            assert_eq!(setup.host_name(), hespa_proto::DEMO_HOST_NAME);
        }
        let real = EngineSetup::Real {
            claude_bin: "claude",
            pin_claude: None,
        };
        assert_eq!(real.host_name(), host_name());
        Ok(())
    }

    #[test]
    fn normalize_local_bind_rewrites_wildcards_to_loopback() -> Result<()> {
        let v4: SocketAddr = "0.0.0.0:7420".parse()?;
        assert_eq!(normalize_local_bind_addr(v4), "127.0.0.1:7420".parse()?);
        assert_eq!(local_ws_url(v4), "ws://127.0.0.1:7420/ws");

        let v6: SocketAddr = "[::]:7420".parse()?;
        assert_eq!(normalize_local_bind_addr(v6), "[::1]:7420".parse()?);
        assert_eq!(local_ws_url(v6), "ws://[::1]:7420/ws");

        let explicit: SocketAddr = "100.64.0.5:7420".parse()?;
        assert_eq!(normalize_local_bind_addr(explicit), explicit);
        assert_eq!(local_ws_url(explicit), "ws://100.64.0.5:7420/ws");
        Ok(())
    }

    fn matrix_cfg(token: Option<&str>, password: Option<&str>) -> hespa_proto::MatrixConfig {
        hespa_proto::MatrixConfig {
            homeserver_url: "https://matrix.example.org".to_owned(),
            user_id: None,
            access_token_env: token.map(str::to_owned),
            password_env: password.map(str::to_owned),
            device_name: "Hespa".to_owned(),
            allowed_room_ids: Vec::new(),
            allowed_user_ids: Vec::new(),
            default_bot: "coder".to_owned(),
            push_postfach: true,
            auto_join: true,
        }
    }

    #[test]
    fn matrix_secrets_need_a_token_or_password() {
        let unset = "HESPA_TEST_MATRIX_TOKEN_THAT_IS_NEVER_SET";
        let err = resolve_matrix_secrets(&matrix_cfg(None, None), None)
            .err()
            .unwrap_or_default();
        assert!(err.contains("set [matrix] access_token_env"), "{err}");
        let err = resolve_matrix_secrets(&matrix_cfg(Some(unset), None), None)
            .err()
            .unwrap_or_default();
        assert!(
            err.contains(unset) && err.contains("empty or unset"),
            "{err}"
        );

        // `secret:` refs go through `secret_cmd` (argv, `{ref}` appended).
        let secrets =
            resolve_matrix_secrets(&matrix_cfg(Some("secret:tok-123"), None), Some("echo"))
                .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(secrets.access_token.as_deref(), Some("tok-123"));
        assert_eq!(secrets.password, None);

        // Password login also needs the MXID.
        let err = resolve_matrix_secrets(&matrix_cfg(None, Some("secret:pw")), Some("echo"))
            .err()
            .unwrap_or_default();
        assert!(err.contains("user_id"), "{err}");
        let mut with_user = matrix_cfg(None, Some("secret:pw"));
        with_user.user_id = Some("@hespa:example.org".to_owned());
        let secrets =
            resolve_matrix_secrets(&with_user, Some("echo")).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(secrets.password.as_deref(), Some("pw"));
    }

    #[test]
    fn email_password_is_required() {
        let mut cfg: hespa_proto::EmailConfig = toml::from_str(
            r#"
            imap_host = "imap.example.org"
            smtp_host = "smtp.example.org"
            username = "hespa@example.org"
            password_env = "HESPA_TEST_EMAIL_PASSWORD_THAT_IS_NEVER_SET"
            default_bot = "coder"
            "#,
        )
        .unwrap_or_else(|e| panic!("{e}"));
        let err = resolve_email_password(&cfg, None).err().unwrap_or_default();
        assert!(
            err.contains("Email needs a password")
                && err.contains("HESPA_TEST_EMAIL_PASSWORD_THAT_IS_NEVER_SET"),
            "{err}"
        );
        cfg.password_env = "secret:app-pass".to_owned();
        assert_eq!(
            resolve_email_password(&cfg, Some("echo")).ok().as_deref(),
            Some("app-pass")
        );
        let err = resolve_email_password(&cfg, None).err().unwrap_or_default();
        assert!(err.contains("secret_cmd"), "{err}");
    }

    #[test]
    fn doctor_update_line_summarizes_status() {
        use hespa_proto::{InstallMethod, UpdatePhase, UpdateStatus};
        let mut status = UpdateStatus {
            current_version: "0.4.0".to_owned(),
            latest_version: Some("0.5.0".to_owned()),
            phase: UpdatePhase::Available,
            install_method: InstallMethod::Cargo,
            auto_update: true,
            ..UpdateStatus::default()
        };
        let line = format_doctor_update(&status);
        assert!(line.starts_with("v0.5.0 available"));
        assert!(line.contains("install=cargo"));
        assert!(line.contains("last check=never"));
        status.phase = UpdatePhase::Disabled;
        status.auto_update = false;
        assert!(format_doctor_update(&status).starts_with("checks off | auto=off"));
    }

    #[test]
    fn doctor_engine_detail_includes_discovered_model_count() {
        let agy = hespa_proto::EngineAvailability {
            acp_presets: Vec::new(),
            engine: EngineKind::Antigravity,
            available: true,
            version: Some("1.5.25".to_owned()),
            logged_in: true,
            models: vec![
                hespa_proto::EngineModelInfo {
                    id: "gemini-4-neon-high".to_owned(),
                    display_name: "Gemini 4 Neon (High)".to_owned(),
                },
                hespa_proto::EngineModelInfo {
                    id: "gemini-3-flash".to_owned(),
                    display_name: "Gemini 3 Flash".to_owned(),
                },
            ],
        };
        assert_eq!(format_doctor_engine_detail(&agy), "1.5.25 (2 models)");

        let single = hespa_proto::EngineAvailability {
            acp_presets: Vec::new(),
            engine: EngineKind::Gemini,
            available: true,
            version: Some("0.9.1".to_owned()),
            logged_in: true,
            models: vec![hespa_proto::EngineModelInfo {
                id: "gemini-2.5-pro".to_owned(),
                display_name: "Gemini 2.5 Pro".to_owned(),
            }],
        };
        assert_eq!(format_doctor_engine_detail(&single), "0.9.1 (1 model)");

        let none = hespa_proto::EngineAvailability {
            acp_presets: Vec::new(),
            engine: EngineKind::Codex,
            available: true,
            version: Some("0.41.0".to_owned()),
            logged_in: true,
            models: Vec::new(),
        };
        assert_eq!(format_doctor_engine_detail(&none), "0.41.0");
    }
}
