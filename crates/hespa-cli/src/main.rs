//! Hespa v0.4 — single binary containing the multi-engine daemon (Claude Code,
//! Codex CLI, Gemini CLI, Antigravity CLI), bi-temporal ACT-R cognitive memory, Ralph-loop goals
//! & recurring session loops, multi-agent Kanban board, event-hooks & outbound
//! webhooks, War-Rooms, live audit trail, embedded Tailscale Web PWA, Telegram
//! & Discord bridges, Ratatui TUI, OS service installer, and CLI commands.

mod acp;
mod backup;
mod catalog_cmd;
mod channels_cmd;
mod cli_args;
mod client;
mod cockpit_cli;
mod commands;
mod commands_evo;
mod commands_session;
mod commands_v04;
mod config;
mod config_check;
mod daemon_ctl;
mod dist_cmd;
#[cfg(test)]
mod docs_reference;
mod hub_cmd;
mod identity_cmd;
mod import;
mod onboard_bot;
mod ops;
mod prompts_cli;
mod remote_cmd;
mod resolve;
mod service;
#[cfg(test)]
mod session_cmd_tests;
mod update_cmd;
mod voice_cmd;

use std::io::IsTerminal;
use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use tracing_subscriber::EnvFilter;

use crate::cockpit_cli::{NeedsAction, PsAction};
use crate::commands::{
    BotAction, HostAction, InboxAction, JobAction, KnowledgeAction, LibraryAction, MemoryAction,
    RoomAction, SessionAction,
};
use crate::commands_evo::EvolveAction;
use crate::commands_v04::{
    CliExportFormat, CliHandoffTarget, EpicAction, EpicPlanArgs, GoalActionCmd, HookActionCmd,
    KanbanAction, LoopActionCmd, PlaybookAction,
};
use crate::resolve::SESSION_REF_HELP;

use cli_args::*;

fn is_readonly_command(cli: &Cli) -> bool {
    match &cli.command {
        Some(
            Commands::Doctor
            | Commands::Config { .. }
            | Commands::Backup { .. }
            | Commands::Update { .. }
            | Commands::Transcribe { .. }
            | Commands::Speak { .. }
            | Commands::Completions { .. }
            | Commands::Man { .. },
        ) => true,
        Some(Commands::Tui { demo, .. }) => *demo,
        // Replay / demo daemons never create or modify the user's config.toml.
        Some(Commands::Daemon { demo: true, .. }) => true,
        Some(Commands::Daemon {
            replay: Some(_), ..
        }) => true,
        None => cli.demo,
        _ => false,
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    // Generated from the clap definitions alone: no config, data dir or daemon.
    match &cli.command {
        Some(Commands::Completions { shell }) => return dist_cmd::run_completions(*shell),
        Some(Commands::Man { out_dir }) => return dist_cmd::run_man(out_dir.as_deref(), cli.json),
        _ => {}
    }

    let is_tui = matches!(cli.command, None | Some(Commands::Tui { .. }));
    if !is_tui {
        let logger = tracing_subscriber::fmt()
            .with_env_filter(
                EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
            )
            .with_writer(std::io::stderr);
        // `[log] format = "json"` / `HESPA_LOG_FORMAT=json` applies to the daemon log.
        let json_log = matches!(cli.command, Some(Commands::Daemon { .. }))
            && config::daemon_log_format() == hespa_proto::LogFormat::Json;
        if json_log {
            logger.json().init();
        } else {
            logger.init();
        }
    }

    let readonly = is_readonly_command(&cli);
    let config_path = config::resolve_config_path()?;
    // `config validate` / `config schema` must work on a config that does not load.
    if let Some(Commands::Config {
        action: Some(action),
    }) = &cli.command
    {
        let code = config_check::run_config_action(action, &config_path, cli.json)?;
        std::process::exit(code);
    }
    let config_existed_before = config_path.exists();
    let loaded = if readonly {
        config::load_config_readonly(&config_path)
    } else {
        config::load_or_create_config(&config_path)
    };
    let mut cfg = match loaded {
        Ok(cfg) => cfg,
        // `doctor` and `restore` are how one recovers from a broken config: they run on
        // the defaults instead of refusing.
        Err(_)
            if matches!(
                cli.command,
                Some(Commands::Doctor | Commands::Restore { .. })
            ) =>
        {
            eprintln!(
                "warning: {} does not load; continuing with the default settings (`hespa config validate` shows the problems)",
                config_path.display()
            );
            hespa_proto::HespaConfig::default()
        }
        Err(err) => {
            return Err(err.context(format!(
                "Hespa cannot start with this config. Run `hespa config validate` to see the problems, fix {} (backups: config.toml.bak.1..5, config.toml.last-good), or run `hespa doctor`",
                config_path.display()
            )));
        }
    };
    let explicit_data_dir = cli.data_dir.is_some();
    let data_dir = config::resolve_data_dir(cli.data_dir)?;
    client::set_cli_data_dir(data_dir.clone());
    let bots_dir = config::resolve_bots_dir(&cfg)?;

    let claude_bin = cli.claude_bin.unwrap_or_else(|| cfg.claude_bin.clone());
    cfg.claude_bin.clone_from(&claude_bin);
    if let Some(codex_bin) = cli.codex_bin {
        cfg.codex_bin = codex_bin;
    }
    if let Some(gemini_bin) = cli.gemini_bin {
        cfg.gemini_bin = gemini_bin;
    }
    if let Some(agy_bin) = cli.agy_bin {
        cfg.agy_bin = agy_bin;
    }
    let theme_name = cli.theme.clone().unwrap_or_else(|| cfg.theme.clone());
    let json_output = cli.json;
    let default_ws_url = cfg
        .daemon_bind
        .parse::<SocketAddr>()
        .map(daemon_ctl::local_ws_url)
        .unwrap_or_else(|_| format!("ws://{}/ws", cfg.daemon_bind));
    let ws_url = cli.url.clone().unwrap_or_else(|| default_ws_url.clone());

    match cli.command {
        None => {
            let interactive_tty = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
            if ops::should_auto_onboard(
                config_existed_before,
                cli.demo,
                cli.no_onboard,
                cli.url.is_some(),
                interactive_tty,
            ) {
                println!(
                    "Welcome to Hespa! First run detected — starting guided setup (pass `--no-onboard` to skip)."
                );
                let outcome = ops::run_onboard_wizard(
                    &config_path,
                    &data_dir,
                    &bots_dir,
                    &ws_url,
                    &claude_bin,
                    &cfg.agy_bin,
                    ops::OnboardOptions {
                        yes: false,
                        skip_install: false,
                        no_launch: true,
                        recipes: Vec::new(),
                        permissions: None,
                    },
                )
                .await?;
                if let Ok(reloaded) = config::load_config_readonly(&config_path) {
                    cfg = reloaded;
                }
                let active_theme = cli.theme.unwrap_or(outcome.theme);
                return daemon_ctl::run_tui_launcher(
                    cli.url,
                    &data_dir,
                    &bots_dir,
                    &config_path,
                    &cfg,
                    &claude_bin,
                    &active_theme,
                    cli.demo,
                    cli.no_intro,
                )
                .await;
            }
            daemon_ctl::run_tui_launcher(
                cli.url,
                &data_dir,
                &bots_dir,
                &config_path,
                &cfg,
                &claude_bin,
                &theme_name,
                cli.demo,
                cli.no_intro,
            )
            .await
        }
        Some(Commands::Daemon {
            bind,
            replay,
            demo,
            action,
            ..
        }) if demo || replay.is_some() => {
            if !matches!(action, None | Some(DaemonAction::Run)) {
                bail!("`--replay` / `--demo` only work with `hespa daemon run` (foreground)");
            }
            let (data_dir, cfg) = if demo {
                let dir = if explicit_data_dir {
                    data_dir
                } else {
                    let dir = std::env::temp_dir().join("hespa-demo");
                    // Fresh demo on every start.
                    let _ = std::fs::remove_dir_all(&dir);
                    dir
                };
                // The demo's sample notes are its knowledge vault.
                let mut cfg = daemon_ctl::replay_config(&hespa_proto::HespaConfig::default());
                cfg.knowledge.vault_path = Some(
                    dir.join(hespa_daemon::demo::DEMO_VAULT_DIR)
                        .to_string_lossy()
                        .into_owned(),
                );
                (dir, cfg)
            } else {
                if !explicit_data_dir {
                    bail!(
                        "`--replay` needs an explicit `--data-dir` (or HESPA_DATA_DIR) so scripted sessions never land in your real data directory"
                    );
                }
                // Only an explicit HESPA_CONFIG is used; otherwise defaults (the user's own
                // config.toml is never read or written by a replay daemon).
                let explicit_config =
                    std::env::var_os("HESPA_CONFIG").is_some_and(|v| !v.is_empty());
                let base = if explicit_config {
                    cfg
                } else {
                    hespa_proto::HespaConfig::default()
                };
                (data_dir, daemon_ctl::replay_config(&base))
            };
            let config_path =
                if demo || std::env::var_os("HESPA_CONFIG").is_none_or(|v| v.is_empty()) {
                    data_dir.join("config.toml")
                } else {
                    config_path
                };
            let bind_addr = match bind {
                Some(b) => b,
                None if demo => SocketAddr::from(([127, 0, 0, 1], 7430)),
                None => cfg
                    .daemon_bind
                    .parse()
                    .context("invalid daemon_bind in config.toml")?,
            };
            let spec = replay.unwrap_or_else(|| "builtin:demo".to_owned());
            let factory = hespa_engine::scenario::ScenarioEngineFactory::load(&spec)
                .with_context(|| format!("loading replay scenario `{spec}`"))?;
            daemon_ctl::run_replay_daemon(bind_addr, &data_dir, &config_path, &cfg, factory, demo)
                .await
        }
        Some(Commands::Daemon {
            bind,
            pin_claude,
            action,
            ..
        }) => {
            let bind_addr = match bind {
                Some(b) => b,
                None => cfg
                    .daemon_bind
                    .parse()
                    .context("invalid daemon_bind in config.toml")?,
            };
            let pin = pin_claude.or_else(|| cfg.pin_claude_version.clone());
            match action.unwrap_or(DaemonAction::Run) {
                DaemonAction::Run => {
                    daemon_ctl::run_daemon(
                        bind_addr,
                        &data_dir,
                        &config_path,
                        &cfg,
                        &claude_bin,
                        pin,
                    )
                    .await
                }
                DaemonAction::Start => {
                    let pid = daemon_ctl::start_background_daemon(
                        bind_addr,
                        &data_dir,
                        &cfg,
                        &claude_bin,
                        pin.as_deref(),
                    )
                    .await?;
                    let connect = daemon_ctl::normalize_local_bind_addr(bind_addr);
                    println!(
                        "Hespa daemon running at ws://{connect}/ws (Web UI: http://{connect}/, pid={pid})"
                    );
                    Ok(())
                }
                DaemonAction::Stop => daemon_ctl::stop_background_daemon(&data_dir).await,
                DaemonAction::Status => {
                    daemon_ctl::status_background_daemon(bind_addr, &data_dir).await
                }
            }
        }
        Some(Commands::Service { bind, action }) => {
            let bind_str = bind.map_or_else(|| cfg.daemon_bind.clone(), |b| b.to_string());
            match action {
                ServiceAction::Install => {
                    let path = service::install_service(&bind_str, &data_dir)?;
                    println!("Installed background service: {}", path.display());
                    Ok(())
                }
                ServiceAction::Uninstall => service::uninstall_service(),
                ServiceAction::Status => service::service_status(),
            }
        }
        Some(Commands::Tui { demo, no_intro }) => {
            daemon_ctl::run_tui_launcher(
                cli.url,
                &data_dir,
                &bots_dir,
                &config_path,
                &cfg,
                &claude_bin,
                &theme_name,
                demo || cli.demo,
                no_intro || cli.no_intro,
            )
            .await
        }
        Some(Commands::Bot { action }) => {
            commands::run_bot_command(&ws_url, &bots_dir, action, json_output).await
        }
        Some(Commands::Session { action }) => {
            commands::run_session_command(&ws_url, action, json_output).await
        }
        Some(Commands::Send {
            bot,
            message,
            images,
            session,
            auto_approve,
            steer,
        }) => {
            let mode = if steer {
                hespa_proto::InboxMode::Steer
            } else {
                hespa_proto::InboxMode::Queue
            };
            commands::run_send(
                &ws_url,
                &bot,
                &message,
                &images,
                session.as_deref(),
                auto_approve,
                mode,
            )
            .await
        }
        Some(Commands::Answer {
            session,
            answers,
            request,
            decision,
            reason,
        }) => prompts_cli::run_answer(&ws_url, &session, request, &answers, decision, reason).await,
        Some(Commands::Diff { session, stat }) => {
            commands_session::run_diff(&ws_url, &session, stat, json_output).await
        }
        Some(Commands::Merge {
            session,
            rebase,
            yes,
        }) => {
            let action = if rebase {
                hespa_proto::WorktreeActionKind::RebaseMerge
            } else {
                hespa_proto::WorktreeActionKind::Merge
            };
            commands_session::run_worktree_change(&ws_url, &session, action, yes, json_output).await
        }
        Some(Commands::Discard { session, yes }) => {
            commands_session::run_worktree_change(
                &ws_url,
                &session,
                hespa_proto::WorktreeActionKind::Discard,
                yes,
                json_output,
            )
            .await
        }
        Some(Commands::Pr {
            session,
            title,
            body,
        }) => commands_session::run_pr(&ws_url, &session, title, body, json_output).await,
        Some(Commands::Rewind {
            session,
            yes,
            undo: Some(backup_ref),
            ..
        }) => {
            commands_session::run_rewind_undo(&ws_url, &session, Some(backup_ref), yes, json_output)
                .await
        }
        Some(Commands::Rewind {
            session,
            to,
            message,
            yes,
            ..
        }) => {
            let target = match (to, message) {
                (_, Some(seq)) => Some(commands_session::RewindTarget::Message(seq)),
                (Some(selector), None) => {
                    Some(commands_session::RewindTarget::Checkpoint(selector))
                }
                (None, None) => None,
            };
            commands_session::run_rewind(&ws_url, &session, target, yes, json_output).await
        }
        Some(Commands::Follow { session, history }) => {
            commands_session::run_follow(&ws_url, &session, history, json_output).await
        }
        Some(Commands::History {
            session,
            limit,
            before,
            after,
            around,
        }) => {
            let page = match (after, around) {
                (Some(seq), _) => commands_session::HistoryPage::After(seq),
                (None, Some(seq)) => commands_session::HistoryPage::Around(seq),
                (None, None) => commands_session::HistoryPage::Before(before),
            };
            commands_session::run_history(&ws_url, &session, limit, page, json_output).await
        }
        Some(Commands::Copy { session, print }) => {
            commands_session::run_copy(&ws_url, &session, print, json_output).await
        }
        Some(Commands::Search { query, limit }) => {
            // `public_url` belongs to the local daemon; a `--url` daemon links to itself.
            let public_url = cli
                .url
                .is_none()
                .then(|| cfg.remote.public_url.clone())
                .flatten();
            let web_base = commands::web_base_url(public_url.as_deref(), &ws_url);
            commands::run_search(&ws_url, &web_base, &query, limit, json_output).await
        }
        Some(Commands::Job { action }) => {
            commands::run_job_command(&ws_url, action, json_output).await
        }
        Some(Commands::Inbox { unread, action }) => {
            let resolved = action.unwrap_or(InboxAction::List { unread });
            commands::run_inbox_command(&ws_url, resolved, json_output).await
        }
        Some(Commands::Needs { local, action }) => {
            cockpit_cli::run_needs_command(
                &ws_url,
                action.unwrap_or(NeedsAction::List),
                local,
                json_output,
            )
            .await
        }
        Some(Commands::Ps { action }) => {
            cockpit_cli::run_ps_command(&ws_url, action.unwrap_or(PsAction::List), json_output)
                .await
        }
        Some(Commands::Knowledge { action }) => {
            commands::run_knowledge_command(&ws_url, action).await
        }
        Some(Commands::Memory { action }) => {
            commands::run_memory_command(&ws_url, action, json_output).await
        }
        Some(Commands::Room { action }) => commands::run_room_command(&ws_url, action).await,
        Some(Commands::Kanban { action }) => {
            commands_v04::run_kanban_command(&ws_url, action, json_output).await
        }
        Some(Commands::Playbook { action }) => {
            commands_v04::run_playbook_command(&ws_url, action, json_output).await
        }
        Some(Commands::Evolve { action }) => {
            commands_evo::run_evolve_command(&ws_url, action, json_output).await
        }
        Some(Commands::Epic {
            action: Some(action),
            ..
        }) => commands_v04::run_epic_action(&ws_url, action, json_output).await,
        Some(Commands::Epic { action: None, plan }) => {
            commands_v04::run_epic_command(&ws_url, plan).await
        }
        Some(Commands::Hook { action }) => commands_v04::run_hook_command(&ws_url, action).await,
        Some(Commands::Goal { action }) => commands_v04::run_goal_command(&ws_url, action).await,
        Some(Commands::Loop { action }) => commands_v04::run_loop_command(&ws_url, action).await,
        Some(Commands::Export {
            session,
            format,
            out,
            no_redact,
        }) => commands_v04::run_export_command(&ws_url, &session, format, out, no_redact).await,
        Some(Commands::Btw { session, question }) => {
            commands_v04::run_btw_command(&ws_url, &session, question).await
        }
        Some(Commands::Handoff {
            session,
            target,
            chat_id,
        }) => commands_v04::run_handoff_command(&ws_url, &session, target, chat_id).await,
        Some(Commands::Audit { kind, limit }) => {
            commands::run_audit_command(&ws_url, kind, limit, json_output).await
        }
        Some(Commands::Maintenance { action }) => {
            let (run, dry_run, vacuum) = match action {
                None | Some(cli_args::MaintenanceAction::Status) => (false, false, false),
                Some(cli_args::MaintenanceAction::Run { dry_run, vacuum }) => {
                    (true, dry_run, vacuum)
                }
            };
            commands::run_maintenance_command(&ws_url, run, dry_run, vacuum, json_output).await
        }
        Some(Commands::Models { action }) => {
            commands::run_models_command(&ws_url, action, json_output).await
        }
        Some(Commands::Quota { refresh }) => {
            commands::run_quota_command(&ws_url, refresh, json_output).await
        }
        Some(Commands::Import(args)) => {
            import::run(
                &ws_url,
                &config_path,
                &bots_dir,
                &data_dir,
                args,
                json_output,
            )
            .await
        }
        Some(Commands::Library { action }) => {
            commands::run_library_command(&ws_url, action, json_output).await
        }
        Some(Commands::Host { action }) => commands::run_host_command(&ws_url, action).await,
        Some(Commands::Login) => daemon_ctl::run_login(&claude_bin),
        Some(Commands::Acp { bot }) => acp::run_acp_server(&ws_url, bot).await,
        Some(Commands::Onboard {
            yes,
            skip_install,
            no_launch,
            recipes,
            permissions,
        }) => {
            let outcome = ops::run_onboard_wizard(
                &config_path,
                &data_dir,
                &bots_dir,
                &ws_url,
                &claude_bin,
                &cfg.agy_bin,
                ops::OnboardOptions {
                    yes,
                    skip_install,
                    no_launch,
                    recipes,
                    permissions: permissions.map(Into::into),
                },
            )
            .await?;
            if outcome.launch_tui {
                if let Ok(reloaded) = config::load_config_readonly(&config_path) {
                    cfg = reloaded;
                }
                let active_theme = cli.theme.unwrap_or(outcome.theme);
                daemon_ctl::run_tui_launcher(
                    cli.url,
                    &data_dir,
                    &bots_dir,
                    &config_path,
                    &cfg,
                    &claude_bin,
                    &active_theme,
                    false,
                    cli.no_intro,
                )
                .await?;
            }
            Ok(())
        }
        Some(Commands::Channels { action: None }) => {
            channels_cmd::run_channels_command(&ws_url, json_output).await
        }
        Some(Commands::Channels {
            action: Some(action),
        }) => channels_cmd::run_channels_action(&ws_url, action, json_output).await,
        Some(Commands::Pairing { action }) => {
            ops::run_pairing_command(&ws_url, &config_path, action, json_output).await
        }
        Some(Commands::Identity { action }) => {
            identity_cmd::run(&ws_url, action, json_output).await
        }
        Some(Commands::Pair { ttl, no_wait }) => {
            remote_cmd::run_pair(&ws_url, ttl, no_wait, json_output).await
        }
        Some(Commands::Auth { action }) => remote_cmd::run_auth(&ws_url, action, json_output).await,
        Some(Commands::Hub { action }) => hub_cmd::run_hub(&ws_url, action, json_output).await,
        Some(Commands::Notify { action }) => {
            remote_cmd::run_notify(&ws_url, action, json_output).await
        }
        Some(Commands::Backup { dest }) => {
            backup::run_backup(&ws_url, &data_dir, &config_path, &dest, json_output).await
        }
        Some(Commands::Restore { src, stop_daemon }) => {
            let restart = backup::DaemonRestart {
                default_bind: cfg.daemon_bind.parse().ok(),
                cfg: &cfg,
                claude_bin: &claude_bin,
            };
            backup::run_restore(
                &data_dir,
                &config_path,
                &src,
                stop_daemon,
                Some(restart),
                json_output,
            )
            .await
            .map(|_| ())
        }
        Some(Commands::Config { .. }) => {
            config::print_config(&config_path, &data_dir, &bots_dir, &cfg, json_output)
        }
        Some(Commands::Transcribe { file }) => {
            voice_cmd::run_transcribe(&cfg, &data_dir, &file, json_output).await
        }
        Some(Commands::Speak { text, output }) => {
            voice_cmd::run_speak(&cfg, &data_dir, &text, output.as_deref(), json_output).await
        }
        Some(Commands::Doctor) => {
            daemon_ctl::run_doctor(&data_dir, &config_path, &cfg, &claude_bin, json_output).await
        }
        // Handled before the config is loaded (see the top of `main`).
        Some(Commands::Completions { .. } | Commands::Man { .. }) => Ok(()),
        Some(Commands::Update {
            check,
            rollback,
            yes,
        }) => {
            update_cmd::run_update_command(
                &ws_url,
                &data_dir,
                &config_path,
                &cfg,
                update_cmd::UpdateArgs {
                    check_only: check,
                    rollback,
                    yes,
                    json: json_output,
                },
            )
            .await
        }
    }
}

#[cfg(test)]
#[path = "main_tests.rs"]
mod tests;
