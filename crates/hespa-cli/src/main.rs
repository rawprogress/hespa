//! Hespa v0.4 — single binary containing the multi-engine daemon (Claude Code,
//! Codex CLI, Gemini CLI, Antigravity CLI), bi-temporal ACT-R cognitive memory, Ralph-loop goals
//! & recurring session loops, multi-agent Kanban board, event-hooks & outbound
//! webhooks, War-Rooms, live audit trail, embedded Tailscale Web PWA, Telegram
//! & Discord bridges, Ratatui TUI, OS service installer, and CLI commands.

mod acp;
mod backup;
mod catalog_cmd;
mod channels_cmd;
mod client;
mod cockpit_cli;
mod commands;
mod commands_evo;
mod commands_session;
mod commands_v04;
mod config;
mod config_check;
mod daemon_ctl;
mod hub_cmd;
mod identity_cmd;
mod import;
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

#[derive(Debug, Parser)]
#[command(
    name = "hespa",
    version,
    about = "Open-source Rust agent harness around untouched Claude Code, Codex, Gemini, and Antigravity CLIs"
)]
struct Cli {
    /// Override Hespa data directory (defaults to OS data dir).
    #[arg(long, global = true, env = "HESPA_DATA_DIR")]
    data_dir: Option<PathBuf>,

    /// Path to the official `claude` binary.
    #[arg(long, global = true, env = "HESPA_CLAUDE_BIN")]
    claude_bin: Option<String>,

    /// Path to the official `codex` binary.
    #[arg(long, global = true, env = "HESPA_CODEX_BIN")]
    codex_bin: Option<String>,

    /// Path to the official `gemini` binary.
    #[arg(long, global = true, env = "HESPA_GEMINI_BIN")]
    gemini_bin: Option<String>,

    /// Path to the optional Antigravity `agy` binary.
    #[arg(long, global = true, env = "HESPA_AGY_BIN")]
    agy_bin: Option<String>,

    /// Theme for the TUI (`neutral`, `light`, or path to a TOML file).
    #[arg(long, global = true, env = "HESPA_THEME")]
    theme: Option<String>,

    /// Override daemon WebSocket URL (e.g. `ws://127.0.0.1:7420/ws`).
    #[arg(long, global = true, env = "HESPA_URL")]
    url: Option<String>,

    /// Emit machine-readable JSON output where supported.
    #[arg(long, global = true)]
    json: bool,

    /// Run TUI offline with sample bots, worktrees, tool diffs, and Inbox items (bare `hespa`).
    #[arg(long)]
    demo: bool,

    /// Skip the animated HESPA startup intro sequence (bare `hespa`).
    #[arg(long, env = "HESPA_NO_INTRO")]
    no_intro: bool,

    /// Skip the automatic first-run setup wizard when no config exists yet (bare `hespa`).
    #[arg(long, env = "HESPA_NO_ONBOARD")]
    no_onboard: bool,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Manage or run the single-owner Hespa daemon (SQLite + Multi-Engine + WebSocket + MCP + Web PWA).
    Daemon {
        #[arg(long, global = true, env = "HESPA_BIND")]
        bind: Option<SocketAddr>,

        /// Optional pinned Claude Code version prefix (e.g. "2.1.336").
        #[arg(long, env = "HESPA_PIN_CLAUDE")]
        pin_claude: Option<String>,

        /// Serve every engine from a scripted replay scenario instead of the real CLIs
        /// (`builtin:demo`, `builtin:e2e` or a scenario JSON file). Needs an explicit
        /// `--data-dir` / `HESPA_DATA_DIR` so replay sessions never mix with real data.
        #[arg(
            long,
            global = true,
            env = "HESPA_REPLAY",
            value_name = "builtin:NAME|PATH"
        )]
        replay: Option<String>,

        /// Demo mode: replay daemon (`builtin:demo` unless `--replay` is given) with sample
        /// bots, conversations, Kanban cards and Needs-You items, in a throwaway data
        /// directory, on 127.0.0.1:7430 unless `--bind` is set. Ignores config.toml.
        #[arg(long, global = true)]
        demo: bool,

        #[command(subcommand)]
        action: Option<DaemonAction>,
    },

    /// Install or remove Hespa as a 24/7 OS background service (`launchd` on macOS, `systemd` on Linux).
    Service {
        #[arg(long, env = "HESPA_BIND")]
        bind: Option<SocketAddr>,

        #[command(subcommand)]
        action: ServiceAction,
    },

    /// Launch the Ratatui TUI client (auto-starts local daemon unless `--demo` or remote `--url`).
    Tui {
        /// Run offline with sample bots, worktrees, tool diffs, and Inbox items.
        #[arg(long)]
        demo: bool,

        /// Skip the animated HESPA startup intro sequence.
        #[arg(long, env = "HESPA_NO_INTRO")]
        no_intro: bool,
    },

    /// Manage bots through the running daemon.
    Bot {
        #[command(subcommand)]
        action: BotAction,
    },

    /// Discover and manage bot sessions (list, create threads, fork, interrupt).
    Session {
        #[command(subcommand)]
        action: SessionAction,
    },

    /// Send a message (and optional files/images) to a bot's Main session (or `--session`) and stream stdout.
    Send {
        /// Bot name or UUID.
        bot: String,

        /// Message text to send.
        message: String,

        /// Optional image or file paths to attach (repeatable).
        #[arg(long = "image", short = 'i', visible_alias = "attach")]
        images: Vec<PathBuf>,

        /// Target a session of this bot instead of its Main session: session UUID,
        /// unique id prefix or title.
        #[arg(long)]
        session: Option<String>,

        /// Automatically approve interactive tool permission requests during this turn.
        #[arg(long)]
        auto_approve: bool,

        /// Steer the message into the session's running turn when its engine supports
        /// it (Claude Code, Codex app-server); otherwise it is queued for the next turn.
        /// Prints which of the two happened.
        #[arg(long)]
        steer: bool,
    },

    /// Answer a pending permission prompt, question or plan review of a session.
    ///
    /// Questions: pass answers in question order (`2`, `1,3`, a label or free text) or
    /// as `N=answer`. Permissions and plans: pass `--decision`. Without either, asks
    /// interactively on a terminal.
    Answer {
        /// Session with the pending prompt: session UUID, unique id prefix, title or bot name.
        session: String,

        /// Answers to the pending question(s).
        answers: Vec<String>,

        /// Request id when several prompts are pending.
        #[arg(long)]
        request: Option<String>,

        /// Decision for a permission prompt or plan review.
        #[arg(long, value_enum)]
        decision: Option<prompts_cli::CliDecision>,

        /// Reason for `deny`, or feedback for `keep-planning`.
        #[arg(long)]
        reason: Option<String>,
    },

    /// Show the file-by-file Git worktree diff of a thread against its base branch.
    Diff {
        #[arg(help = SESSION_REF_HELP)]
        session: String,

        /// Only print the per-file summary (status, path, +/-), no patches.
        #[arg(long)]
        stat: bool,
    },

    /// Merge a worktree thread into its base branch (asks for confirmation).
    Merge {
        #[arg(help = SESSION_REF_HELP)]
        session: String,

        /// Rebase the worktree branch onto the base branch before merging.
        #[arg(long)]
        rebase: bool,

        /// Do not ask for confirmation (required when stdin is not a terminal).
        #[arg(long, short = 'y')]
        yes: bool,
    },

    /// Discard a worktree thread's worktree and branch without merging (asks for confirmation).
    Discard {
        #[arg(help = SESSION_REF_HELP)]
        session: String,

        /// Do not ask for confirmation (required when stdin is not a terminal).
        #[arg(long, short = 'y')]
        yes: bool,
    },

    /// Open a GitHub pull request for a worktree thread and print its URL (needs `gh`
    /// on the daemon host).
    Pr {
        #[arg(help = SESSION_REF_HELP)]
        session: String,

        /// Pull request title (defaults to the thread title).
        #[arg(long)]
        title: Option<String>,

        /// Pull request body.
        #[arg(long)]
        body: Option<String>,
    },

    /// List a session's turn checkpoints or rewind its files to one (asks for confirmation).
    ///
    /// Without `--to` the checkpoints are listed, newest first, numbered from 1.
    Rewind {
        #[arg(help = SESSION_REF_HELP)]
        session: String,

        /// List checkpoints (the default without `--to`).
        #[arg(long, conflicts_with = "to")]
        list: bool,

        /// Checkpoint to restore: 1-based index from `--list` (1 = newest), checkpoint
        /// UUID or unique id prefix.
        #[arg(long)]
        to: Option<String>,

        /// Do not ask for confirmation (required when stdin is not a terminal).
        #[arg(long, short = 'y')]
        yes: bool,
    },

    /// Tail a session live (replies, tool calls, prompts, turn summaries) until Ctrl+C.
    Follow {
        #[arg(help = SESSION_REF_HELP)]
        session: String,

        /// Number of recent history events to print first (0 = live events only).
        #[arg(long, default_value_t = commands_session::DEFAULT_FOLLOW_HISTORY)]
        history: u32,
    },

    /// Copy a session's last assistant reply to the clipboard (pbcopy, wl-copy, xclip or
    /// xsel; prints it when none is available).
    Copy {
        #[arg(help = SESSION_REF_HELP)]
        session: String,

        /// Print the reply to stdout instead of copying it.
        #[arg(long)]
        print: bool,
    },

    /// Full-text search across persisted session history (SQLite FTS5).
    Search {
        query: String,

        #[arg(long, default_value_t = 20)]
        limit: u32,
    },

    /// Manage proactive routines, schedules, zero-token pre-checks, heartbeats, webhooks, and file watchers.
    #[command(visible_alias = "routine")]
    Job {
        #[command(subcommand)]
        action: JobAction,
    },

    /// "What needs me?": everything waiting for you across bots and mesh hosts
    /// (permission prompts, questions, plans, failed gates, blocked cards, paused goals,
    /// failed jobs, proposals, Inbox), answerable in place (`hespa needs allow <id>`).
    Needs {
        /// Only this daemon (skip registered mesh hosts).
        #[arg(long, global = true)]
        local: bool,

        #[command(subcommand)]
        action: Option<NeedsAction>,
    },

    /// Mission Control: running turns, goals, loops, job runs, Kanban cards and
    /// background tasks (`hespa ps stop <session>` interrupts a turn).
    Ps {
        #[command(subcommand)]
        action: Option<PsAction>,
    },

    /// View and manage Inbox digests and pending `shared/USER.md` proposals.
    Inbox {
        #[arg(long)]
        unread: bool,

        #[command(subcommand)]
        action: Option<InboxAction>,
    },

    /// Manage shared Markdown knowledge notes (`shared/KNOWLEDGE/`).
    Knowledge {
        #[command(subcommand)]
        action: KnowledgeAction,
    },

    /// Inspect and query bi-temporal ACT-R cognitive memory.
    Memory {
        #[command(subcommand)]
        action: MemoryAction,
    },

    /// Manage multi-bot War-Rooms (experimental).
    Room {
        #[command(subcommand)]
        action: RoomAction,
    },

    /// Manage multi-agent Kanban boards and autonomous task dispatch.
    Kanban {
        #[command(subcommand)]
        action: KanbanAction,
    },

    /// Manage multi-media domain AI Playbooks (experimental): ingest, chapter FTS5 search, synthesize, consult.
    Playbook {
        #[command(subcommand)]
        action: PlaybookAction,
    },

    /// Recursive Self-Improvement (experimental): Layer A ACE/GEPA skills & friction, Layer B DGM/HGM code archive.
    Evolve {
        #[command(subcommand)]
        action: EvolveAction,
    },

    /// Break a high-level feature spec into a parallel Kanban DAG via an Architect bot,
    /// or print an epic report / manage per-board ship settings.
    #[command(args_conflicts_with_subcommands = true, subcommand_negates_reqs = true)]
    Epic {
        #[command(subcommand)]
        action: Option<EpicAction>,

        #[command(flatten)]
        plan: EpicPlanArgs,
    },

    /// Manage Shell event hooks and signed outbound webhooks.
    Hook {
        #[command(subcommand)]
        action: HookActionCmd,
    },

    /// Manage session Ralph-loop goals and shell quality gates.
    Goal {
        #[command(subcommand)]
        action: GoalActionCmd,
    },

    /// Manage recurring session prompt loops (`/loop`).
    Loop {
        #[command(subcommand)]
        action: LoopActionCmd,
    },

    /// Export a session transcript (`md`, `json`, or `html`) with automatic secret redaction.
    Export {
        #[arg(help = SESSION_REF_HELP)]
        session: String,

        #[arg(long, value_enum, default_value_t = CliExportFormat::Md)]
        format: CliExportFormat,

        /// Write export to a file instead of stdout.
        #[arg(long)]
        out: Option<PathBuf>,

        /// Disable automatic secret redaction.
        #[arg(long)]
        no_redact: bool,
    },

    /// Ask an ephemeral read-only side question against a session without interrupting it.
    Btw {
        #[arg(help = SESSION_REF_HELP)]
        session: String,
        question: String,
    },

    /// Hand off a session summary directly to Telegram, Discord or Slack.
    Handoff {
        #[arg(help = SESSION_REF_HELP)]
        session: String,

        #[arg(value_enum)]
        target: CliHandoffTarget,

        /// Optional explicit target chat/channel ID override.
        #[arg(long)]
        chat_id: Option<String>,
    },

    /// View the live audit trail (tool calls, permissions, webhooks, pre-checks, memory writes).
    Audit {
        #[arg(long)]
        kind: Option<String>,

        #[arg(long, default_value_t = 40)]
        limit: u32,
    },

    /// View live quota utilization, cache-hit ratio, and per-bot cost stats.
    Quota,

    /// Manage the central Skill and MCP server library.
    Library {
        #[command(subcommand)]
        action: LibraryAction,
    },

    /// Manage remote Hespa daemon hosts over Tailscale.
    Host {
        #[command(subcommand)]
        action: HostAction,
    },

    /// Run the official `claude auth login` flow (Hespa never reads or stores credentials).
    Login,

    /// Run a stdio JSON-RPC 2.0 Agent Client Protocol (ACP) server for Zed, JetBrains, and Neovim.
    Acp {
        /// Optional default bot name or UUID to attach to new ACP sessions.
        #[arg(long)]
        bot: Option<String>,
    },

    /// Switch from OpenClaw or Hermes: import bots/personas, memory, skills, MCP servers,
    /// cron jobs and channel configs. Dry run by default; `--apply` executes; re-runs are
    /// idempotent.
    Import(import::ImportArgs),

    /// Interactive first-run onboarding wizard (engine detection, install, auth, config, starter bots, OS service).
    #[command(visible_alias = "setup")]
    Onboard {
        /// Accept recommended defaults non-interactively without prompting.
        #[arg(long, short = 'y')]
        yes: bool,
        /// Skip offering to install missing engine CLIs or optional power tools.
        #[arg(long)]
        skip_install: bool,
        /// Do not offer to launch the TUI after completing onboarding.
        #[arg(long)]
        no_launch: bool,
        /// Create a ready-made routine on the first bot (repeatable): morning-briefing,
        /// ci-triage, dependency-audit, pr-review, home-server-checks. See `hespa job recipes`.
        #[arg(long = "recipe", value_name = "ID")]
        recipes: Vec<String>,
    },

    /// Live status of the channel bridges (Telegram, Discord, Slack, Matrix, Signal, Email)
    /// from the running daemon: state, account, allowlist, routes, outbound queue.
    Channels,

    /// Manage pending channel DM pairing codes (Telegram, Discord, Slack, Matrix, Signal, Email).
    Pairing {
        #[command(subcommand)]
        action: ops::PairingAction,
    },

    /// Link one person's chat identities across Telegram, Discord and Slack: linked
    /// identities share the routed session and replies go to the chat used last.
    Identity {
        #[command(subcommand)]
        action: identity_cmd::IdentityAction,
    },

    /// Pair a phone or another browser with the Web PWA: prints a QR code with a
    /// one-time code (best reachable URL: `[remote] public_url`, Tailscale, LAN).
    Pair {
        /// Code lifetime in seconds (30–900, default 300).
        #[arg(long)]
        ttl: Option<u64>,

        /// Return right away instead of waiting for the device to sign in.
        #[arg(long)]
        no_wait: bool,
    },

    /// Hub: send `@bot@host` messages to bots on peers (replies come back here), see
    /// peers, their unread Inbox items and channel bridge claims, manage peer tokens.
    Hub {
        #[command(subcommand)]
        action: Option<hub_cmd::HubAction>,
    },

    /// Manage signed-in Web PWA devices (list, sign out).
    Auth {
        #[command(subcommand)]
        action: remote_cmd::AuthAction,
    },

    /// Notification helpers (send a test notification).
    Notify {
        #[command(subcommand)]
        action: remote_cmd::NotifyAction,
    },

    /// Snapshot `hespa.db`, `memory.db`, `config.toml`, `shared/`, `playbooks/`, and `tool-images/` to a directory or `.tar.gz`.
    ///
    /// Databases are captured with SQLite `VACUUM INTO`: by the running daemon when there
    /// is one, otherwise directly while holding the data-directory lock.
    Backup {
        /// Destination directory or `.tar.gz` archive path.
        dest: PathBuf,
    },

    /// Restore a Hespa backup snapshot (creates an automatic pre-restore undo point first).
    ///
    /// Refuses to run while the daemon is running unless `--stop-daemon` is given.
    Restore {
        /// Source backup directory or `.tar.gz` archive path.
        src: PathBuf,

        /// Stop the running daemon (SIGTERM via its PID file) before restoring and start it
        /// again afterwards (same binary and bind address when they can be determined).
        #[arg(long)]
        stop_daemon: bool,
    },

    /// Show Hespa config, data directory, Web UI URL, and shared paths; `validate` checks
    /// the config strictly, `schema` prints its JSON Schema.
    Config {
        #[command(subcommand)]
        action: Option<config_check::ConfigAction>,
    },

    /// Check all engine CLIs (Claude Code, Codex, Gemini, Antigravity), auth status, Tailscale, and daemon health.
    Doctor,

    /// Transcribe an audio file (voice note, mp3, m4a, wav, …) with the `[voice]` backends.
    ///
    /// Runs locally: whisper.cpp (`whisper-cli` + `ffmpeg`), an OpenAI-compatible
    /// `/v1/audio/transcriptions` endpoint, or a custom command. `hespa doctor` shows which
    /// backend is ready.
    Transcribe {
        /// Audio file to transcribe.
        file: PathBuf,
    },

    /// Speak text with the `[voice.speak]` text-to-speech backends (what `/voice on` chats
    /// hear) and write the audio file (OGG/Opus when `ffmpeg` is available).
    Speak {
        /// Text or Markdown to speak (long text follows `[voice.speak] long_reply`).
        text: String,
        /// Output file (default `./hespa-speech.<ext>`).
        #[arg(long, short = 'o')]
        output: Option<PathBuf>,
    },

    /// Check for, install, or roll back a Hespa release (signed GitHub Releases).
    ///
    /// With a running daemon the update is applied once no turn is running and the
    /// daemon restarts itself; otherwise the binary is replaced in place.
    Update {
        /// Only check and print the latest release; never install.
        #[arg(long, conflicts_with = "rollback")]
        check: bool,

        /// Restore the previous binary (`hespa.prev`) and restart the daemon.
        #[arg(long)]
        rollback: bool,

        /// Do not ask for confirmation.
        #[arg(long, short = 'y')]
        yes: bool,
    },
}

#[derive(Debug, Subcommand)]
enum DaemonAction {
    Run,
    Start,
    Stop,
    Status,
}

#[derive(Debug, Subcommand)]
enum ServiceAction {
    Install,
    Uninstall,
    Status,
}

fn is_readonly_command(cli: &Cli) -> bool {
    match &cli.command {
        Some(
            Commands::Doctor
            | Commands::Config { .. }
            | Commands::Backup { .. }
            | Commands::Update { .. }
            | Commands::Transcribe { .. }
            | Commands::Speak { .. },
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

    let is_tui = matches!(cli.command, None | Some(Commands::Tui { .. }));
    if !is_tui {
        tracing_subscriber::fmt()
            .with_env_filter(
                EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
            )
            .with_writer(std::io::stderr)
            .init();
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
    let mut cfg = if readonly {
        config::load_config_readonly(&config_path)?
    } else {
        config::load_or_create_config(&config_path)?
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
            session, to, yes, ..
        }) => commands_session::run_rewind(&ws_url, &session, to, yes, json_output).await,
        Some(Commands::Follow { session, history }) => {
            commands_session::run_follow(&ws_url, &session, history, json_output).await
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
        Some(Commands::Quota) => commands::run_quota_command(&ws_url, json_output).await,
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
        Some(Commands::Channels) => channels_cmd::run_channels_command(&ws_url, json_output).await,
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
