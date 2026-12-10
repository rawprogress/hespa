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
#[cfg(test)]
mod docs_reference;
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
mod tests {
    use uuid::Uuid;

    use super::*;

    #[test]
    fn parses_update_flags() -> Result<()> {
        let cli = Cli::try_parse_from(["hespa", "update", "--check"])?;
        assert!(matches!(
            cli.command,
            Some(Commands::Update {
                check: true,
                rollback: false,
                yes: false
            })
        ));
        let cli = Cli::try_parse_from(["hespa", "--json", "update", "--rollback", "-y"])?;
        assert!(cli.json);
        assert!(matches!(
            cli.command,
            Some(Commands::Update {
                check: false,
                rollback: true,
                yes: true
            })
        ));
        assert!(Cli::try_parse_from(["hespa", "update", "--check", "--rollback"]).is_err());
        assert!(is_readonly_command(&Cli::try_parse_from([
            "hespa", "update"
        ])?));
        Ok(())
    }

    #[test]
    fn parses_send_steer_flag() -> Result<()> {
        let cli = Cli::try_parse_from(["hespa", "send", "coder", "also this", "--steer"])?;
        assert!(matches!(
            cli.command,
            Some(Commands::Send { steer: true, .. })
        ));
        let cli = Cli::try_parse_from(["hespa", "send", "coder", "hi"])?;
        assert!(matches!(
            cli.command,
            Some(Commands::Send { steer: false, .. })
        ));
        Ok(())
    }

    #[test]
    fn parses_needs_and_ps_subcommands() -> Result<()> {
        let cli = Cli::try_parse_from(["hespa", "needs", "--json"])?;
        assert!(cli.json);
        assert!(matches!(
            cli.command,
            Some(Commands::Needs {
                local: false,
                action: None
            })
        ));
        let cli = Cli::try_parse_from(["hespa", "needs", "--local"])?;
        assert!(matches!(
            cli.command,
            Some(Commands::Needs { local: true, .. })
        ));
        let cli = Cli::try_parse_from([
            "hespa",
            "needs",
            "deny",
            "perm:1a2b",
            "--reason",
            "no",
            "--host",
            "laptop",
            "--local",
        ])?;
        assert!(matches!(
            cli.command,
            Some(Commands::Needs {
                local: true,
                action: Some(NeedsAction::Deny { ref target, ref reason })
            }) if target.id == "perm:1a2b"
                && target.host.as_deref() == Some("laptop")
                && reason.as_deref() == Some("no")
        ));
        let cli = Cli::try_parse_from(["hespa", "needs", "reply", "kanban:9f8e", "ship", "it"])?;
        assert!(matches!(
            cli.command,
            Some(Commands::Needs {
                action: Some(NeedsAction::Reply { ref target, ref message }),
                ..
            }) if target.id == "kanban:9f8e" && message.join(" ") == "ship it"
        ));
        let cli = Cli::try_parse_from(["hespa", "needs", "answer", "perm:1a", "2", "3=yes"])?;
        assert!(matches!(
            cli.command,
            Some(Commands::Needs {
                action: Some(NeedsAction::Answer { ref answers, .. }),
                ..
            }) if answers == &["2".to_owned(), "3=yes".to_owned()]
        ));
        let cli = Cli::try_parse_from(["hespa", "needs", "approve", "plan1", "--auto-accept"])?;
        assert!(matches!(
            cli.command,
            Some(Commands::Needs {
                action: Some(NeedsAction::Approve {
                    auto_accept: true,
                    ..
                }),
                ..
            })
        ));
        assert!(Cli::try_parse_from(["hespa", "needs", "reply", "kanban:9f8e"]).is_err());

        let cli = Cli::try_parse_from(["hespa", "ps", "--json"])?;
        assert!(cli.json);
        assert!(matches!(cli.command, Some(Commands::Ps { action: None })));
        let cli = Cli::try_parse_from(["hespa", "ps", "stop", "aaaa1111"])?;
        assert!(matches!(
            cli.command,
            Some(Commands::Ps {
                action: Some(PsAction::Stop { ref session })
            }) if session == "aaaa1111"
        ));
        Ok(())
    }

    #[test]
    fn parses_daemon_start_with_bind_and_pin() -> Result<()> {
        let cli = Cli::try_parse_from([
            "hespa",
            "--data-dir",
            "/tmp/hespa-test",
            "daemon",
            "--bind",
            "127.0.0.1:17440",
            "--pin-claude",
            "2.1.336",
            "start",
        ])?;
        assert_eq!(cli.data_dir, Some(PathBuf::from("/tmp/hespa-test")));
        match cli.command {
            Some(Commands::Daemon {
                bind,
                pin_claude,
                action,
                replay,
                demo,
            }) => {
                assert_eq!(bind, Some("127.0.0.1:17440".parse()?));
                assert_eq!(pin_claude.as_deref(), Some("2.1.336"));
                assert!(matches!(action, Some(DaemonAction::Start)));
                assert!(replay.is_none() && !demo);
            }
            other => anyhow::bail!("expected Daemon command, got {other:?}"),
        }
        Ok(())
    }

    #[test]
    fn parses_daemon_replay_and_demo_flags() -> Result<()> {
        let cli = Cli::try_parse_from([
            "hespa",
            "daemon",
            "run",
            "--replay",
            "builtin:e2e",
            "--bind",
            "127.0.0.1:17690",
        ])?;
        assert!(matches!(
            cli.command,
            Some(Commands::Daemon { ref replay, demo: false, bind: Some(_), action: Some(DaemonAction::Run), .. })
                if replay.as_deref() == Some("builtin:e2e")
        ));
        let demo = Cli::try_parse_from(["hespa", "daemon", "--demo"])?;
        assert!(matches!(
            demo.command,
            Some(Commands::Daemon {
                demo: true,
                action: None,
                ..
            })
        ));
        Ok(())
    }

    #[test]
    fn parses_bot_create_with_effort_and_engine() -> Result<()> {
        let cli = Cli::try_parse_from([
            "hespa",
            "bot",
            "create",
            "coder",
            "--engine",
            "claude",
            "--effort",
            "high",
            "--permissions",
            "accept-edits",
        ])?;
        match cli.command {
            Some(Commands::Bot {
                action: BotAction::Create { name, effort, .. },
                ..
            }) => {
                assert_eq!(name, "coder");
                assert_eq!(effort, "high");
            }
            other => anyhow::bail!("expected Bot Create, got {other:?}"),
        }
        Ok(())
    }

    #[test]
    fn parses_memory_and_room_and_audit_subcommands() -> Result<()> {
        let mem = Cli::try_parse_from(["hespa", "memory", "recall", "deployment", "--limit", "5"])?;
        assert!(matches!(
            mem.command,
            Some(Commands::Memory {
                action: MemoryAction::Recall { limit: 5, .. },
                ..
            })
        ));

        let forget = Cli::try_parse_from([
            "hespa",
            "memory",
            "forget",
            "00000000-0000-0000-0000-000000000001",
            "--hard",
            "--yes",
        ])?;
        assert!(matches!(
            forget.command,
            Some(Commands::Memory {
                action: MemoryAction::Forget {
                    hard: true,
                    yes: true,
                    ..
                },
                ..
            })
        ));
        let export = Cli::try_parse_from([
            "hespa", "memory", "export", "--format", "md", "--all", "-o", "mem.md",
        ])?;
        assert!(matches!(
            export.command,
            Some(Commands::Memory {
                action: MemoryAction::Export {
                    format: commands::CliMemoryExportFormat::Markdown,
                    all: true,
                    output: Some(_),
                    ..
                },
                ..
            })
        ));
        for sub in ["review", "compact"] {
            assert!(Cli::try_parse_from(["hespa", "memory", sub]).is_ok());
        }
        let job = Cli::try_parse_from([
            "hespa",
            "job",
            "create",
            "--bot",
            "bot",
            "--name",
            "weekly-memory-review",
            "--kind",
            "cron",
            "--spec",
            "0 9 * * 1",
            "--action",
            "memory-review",
        ]);
        assert!(job.is_ok(), "{job:?}");

        let room = Cli::try_parse_from(["hespa", "room", "create", "ops", "--bots", "a,b"])?;
        assert!(matches!(
            room.command,
            Some(Commands::Room {
                action: RoomAction::Create { .. },
                ..
            })
        ));

        let audit = Cli::try_parse_from([
            "hespa",
            "audit",
            "--kind",
            "memory_remember",
            "--limit",
            "10",
        ])?;
        assert!(matches!(
            audit.command,
            Some(Commands::Audit { limit: 10, .. })
        ));
        Ok(())
    }

    #[test]
    fn parses_kanban_subcommands() -> Result<()> {
        let id = Uuid::new_v4();
        let parent = Uuid::new_v4();
        let id_str = id.to_string();
        let parent_str = parent.to_string();

        let list = Cli::try_parse_from(["hespa", "kanban", "list", "--board", "release"])?;
        assert!(matches!(
            list.command,
            Some(Commands::Kanban {
                action: KanbanAction::List { board: Some(_) },
                ..
            })
        ));

        let show = Cli::try_parse_from(["hespa", "kanban", "show", &id_str])?;
        assert!(matches!(
            show.command,
            Some(Commands::Kanban {
                action: KanbanAction::Show { task_id },
                ..
            }) if task_id == id
        ));

        let create = Cli::try_parse_from([
            "hespa",
            "kanban",
            "create",
            "Ship v0.4",
            "--body",
            "Run full suite",
            "--bot",
            "coder",
            "--worktree",
            "--parent",
            &parent_str,
            "--goal",
            "--gate",
            "cargo test",
            "--board",
            "release",
        ])?;
        match create.command {
            Some(Commands::Kanban {
                action:
                    KanbanAction::Create {
                        title,
                        worktree,
                        parents,
                        goal,
                        gate,
                        board,
                        ..
                    },
                ..
            }) => {
                assert_eq!(title, "Ship v0.4");
                assert!(worktree);
                assert_eq!(parents, vec![parent]);
                assert!(goal);
                assert_eq!(gate.as_deref(), Some("cargo test"));
                assert_eq!(board.as_deref(), Some("release"));
            }
            other => anyhow::bail!("expected Kanban Create, got {other:?}"),
        }

        let mv = Cli::try_parse_from([
            "hespa",
            "kanban",
            "move",
            &id_str,
            "review",
            "--comment",
            "Ready for QA",
        ])?;
        assert!(matches!(
            mv.command,
            Some(Commands::Kanban {
                action: KanbanAction::Move {
                    status: crate::commands_v04::CliKanbanStatus::Review,
                    comment: Some(_),
                    ..
                },
                ..
            })
        ));

        let comment = Cli::try_parse_from(["hespa", "kanban", "comment", &id_str, "Looks good"])?;
        assert!(matches!(
            comment.command,
            Some(Commands::Kanban {
                action: KanbanAction::Comment { .. },
                ..
            })
        ));

        let reply = Cli::try_parse_from(["hespa", "kanban", "reply", &id_str, "Use option A"])?;
        assert!(matches!(
            reply.command,
            Some(Commands::Kanban {
                action: KanbanAction::Reply {
                    task_id,
                    ref message,
                    no_resume: false,
                },
                ..
            }) if task_id == id && message == "Use option A"
        ));

        let reply_no_resume = Cli::try_parse_from([
            "hespa",
            "kanban",
            "reply",
            &id_str,
            "Hold for now",
            "--no-resume",
        ])?;
        assert!(matches!(
            reply_no_resume.command,
            Some(Commands::Kanban {
                action: KanbanAction::Reply {
                    task_id,
                    ref message,
                    no_resume: true,
                },
                ..
            }) if task_id == id && message == "Hold for now"
        ));

        let dispatch = Cli::try_parse_from(["hespa", "kanban", "dispatch", "--board", "default"])?;
        assert!(matches!(
            dispatch.command,
            Some(Commands::Kanban {
                action: KanbanAction::Dispatch { board: Some(_) },
                ..
            })
        ));

        let del = Cli::try_parse_from(["hespa", "kanban", "delete", &id_str])?;
        assert!(matches!(
            del.command,
            Some(Commands::Kanban {
                action: KanbanAction::Delete { task_id },
                ..
            }) if task_id == id
        ));
        Ok(())
    }

    #[test]
    fn parses_hook_subcommands() -> Result<()> {
        let list = Cli::try_parse_from(["hespa", "hook", "list"])?;
        assert!(matches!(
            list.command,
            Some(Commands::Hook {
                action: HookActionCmd::List,
                ..
            })
        ));

        let shell = Cli::try_parse_from([
            "hespa",
            "hook",
            "add-shell",
            "guard",
            "--events",
            "tool_pre,turn_end",
            "--cmd",
            "./scripts/guard.sh",
            "--timeout",
            "10",
            "--fail-open",
        ])?;
        assert!(matches!(
            shell.command,
            Some(Commands::Hook {
                action: HookActionCmd::AddShell {
                    timeout: 10,
                    fail_open: true,
                    ..
                },
                ..
            })
        ));

        let webhook = Cli::try_parse_from([
            "hespa",
            "hook",
            "add-webhook",
            "slack-notify",
            "--events",
            "goal_achieved,kanban_done",
            "--webhook-url",
            "https://example.test/hook",
            "--secret-env",
            "HESPA_HOOK_SECRET",
            "--timeout",
            "20",
        ])?;
        assert!(matches!(
            webhook.command,
            Some(Commands::Hook {
                action: HookActionCmd::AddWebhook {
                    ref url,
                    secret_env: Some(_),
                    timeout: 20,
                    ..
                },
                ..
            }) if url == "https://example.test/hook"
        ));
        // The webhook URL must not leak into the global daemon `--url` option.
        assert!(webhook.url.is_none());

        let toggle =
            Cli::try_parse_from(["hespa", "hook", "toggle", "hook-1", "--enabled", "false"])?;
        assert!(matches!(
            toggle.command,
            Some(Commands::Hook {
                action: HookActionCmd::Toggle { enabled: false, .. },
                ..
            })
        ));

        let test = Cli::try_parse_from(["hespa", "hook", "test", "hook-1"])?;
        assert!(matches!(
            test.command,
            Some(Commands::Hook {
                action: HookActionCmd::Test { .. },
                ..
            })
        ));

        let del = Cli::try_parse_from(["hespa", "hook", "delete", "hook-1"])?;
        assert!(matches!(
            del.command,
            Some(Commands::Hook {
                action: HookActionCmd::Delete { .. },
                ..
            })
        ));
        Ok(())
    }

    #[test]
    fn parses_goal_and_loop_subcommands() -> Result<()> {
        let sid = Uuid::new_v4();
        let sid_str = sid.to_string();

        let gset = Cli::try_parse_from([
            "hespa",
            "goal",
            "set",
            &sid_str,
            "Make all tests pass",
            "--verify",
            "cargo test --workspace",
            "--gate",
            "cargo clippy --workspace",
            "--gate",
            "cargo test",
            "--max-turns",
            "12",
        ])?;
        match gset.command {
            Some(Commands::Goal {
                action:
                    GoalActionCmd::Set {
                        session,
                        gates,
                        max_turns,
                        verify,
                        ..
                    },
                ..
            }) => {
                assert_eq!(session, sid.to_string());
                assert_eq!(gates.len(), 2);
                assert_eq!(max_turns, 12);
                assert_eq!(verify.as_deref(), Some("cargo test --workspace"));
            }
            other => anyhow::bail!("expected Goal Set, got {other:?}"),
        }

        for sub in ["status", "pause", "resume", "clear"] {
            let parsed = Cli::try_parse_from(["hespa", "goal", sub, &sid_str])?;
            assert!(matches!(parsed.command, Some(Commands::Goal { .. })));
        }

        let gadd =
            Cli::try_parse_from(["hespa", "goal", "gate-add", &sid_str, "cargo fmt --check"])?;
        assert!(matches!(
            gadd.command,
            Some(Commands::Goal {
                action: GoalActionCmd::GateAdd { .. },
                ..
            })
        ));

        let lset = Cli::try_parse_from([
            "hespa",
            "loop",
            "set",
            &sid_str,
            "Check CI status",
            "--every",
            "120",
            "--times",
            "10",
        ])?;
        assert!(matches!(
            lset.command,
            Some(Commands::Loop {
                action: LoopActionCmd::Set {
                    every: Some(120),
                    times: Some(10),
                    forever: false,
                    ..
                },
                ..
            })
        ));

        let lforever = Cli::try_parse_from([
            "hespa",
            "loop",
            "set",
            &sid_str,
            "Monitor logs",
            "--forever",
        ])?;
        assert!(matches!(
            lforever.command,
            Some(Commands::Loop {
                action: LoopActionCmd::Set {
                    every: None,
                    forever: true,
                    ..
                },
                ..
            })
        ));

        for sub in ["status", "pause", "resume", "stop"] {
            let parsed = Cli::try_parse_from(["hespa", "loop", sub, &sid_str])?;
            assert!(matches!(parsed.command, Some(Commands::Loop { .. })));
        }
        Ok(())
    }

    #[test]
    fn parses_export_btw_and_handoff_subcommands() -> Result<()> {
        let sid = Uuid::new_v4();
        let sid_str = sid.to_string();

        let exp = Cli::try_parse_from([
            "hespa",
            "export",
            &sid_str,
            "--format",
            "html",
            "--out",
            "/tmp/out.html",
            "--no-redact",
        ])?;
        assert!(matches!(
            exp.command,
            Some(Commands::Export {
                ref session,
                format: CliExportFormat::Html,
                out: Some(_),
                no_redact: true,
                ..
            }) if *session == sid_str
        ));

        let btw = Cli::try_parse_from(["hespa", "btw", &sid_str, "Which file defines Store?"])?;
        assert!(matches!(
            btw.command,
            Some(Commands::Btw { ref session, .. }) if *session == sid_str
        ));

        let handoff = Cli::try_parse_from([
            "hespa",
            "handoff",
            &sid_str,
            "telegram",
            "--chat-id",
            "123456",
        ])?;
        assert!(matches!(
            handoff.command,
            Some(Commands::Handoff {
                ref session,
                target: CliHandoffTarget::Telegram,
                chat_id: Some(_),
                ..
            }) if *session == sid_str
        ));

        let send = Cli::try_parse_from([
            "hespa",
            "send",
            "coder",
            "Analyze these",
            "--image",
            "shot.png",
            "--attach",
            "report.pdf",
        ])?;
        assert!(matches!(
            send.command,
            Some(Commands::Send { images, .. }) if images.len() == 2
        ));
        Ok(())
    }

    #[test]
    fn parses_epic_plan_subcommands() -> Result<()> {
        let plans = Cli::try_parse_from(["hespa", "epic", "plans"])?;
        assert!(matches!(
            plans.command,
            Some(Commands::Epic {
                action: Some(EpicAction::Plans),
                ..
            })
        ));
        let approve = Cli::try_parse_from(["hespa", "epic", "approve", "auth"])?;
        assert!(matches!(
            approve.command,
            Some(Commands::Epic { action: Some(EpicAction::Approve { ref board }), .. }) if board == "auth"
        ));
        let reject =
            Cli::try_parse_from(["hespa", "epic", "reject", "auth", "--feedback", "split it"])?;
        assert!(matches!(
            reject.command,
            Some(Commands::Epic {
                action: Some(EpicAction::Reject { ref board, feedback: Some(ref f) }),
                ..
            }) if board == "auth" && f == "split it"
        ));
        let auto = Cli::try_parse_from([
            "hespa",
            "epic",
            "--bot",
            "architect",
            "--auto-approve",
            "Overnight epic",
        ])?;
        assert!(matches!(
            auto.command,
            Some(Commands::Epic {
                action: None,
                plan: EpicPlanArgs {
                    auto_approve: true,
                    ..
                },
            })
        ));
        let settings = Cli::try_parse_from([
            "hespa",
            "epic",
            "settings",
            "auth",
            "--auto-approve-plan",
            "on",
            "--max-conflict-rounds",
            "3",
        ])?;
        match settings.command {
            Some(Commands::Epic {
                action: Some(EpicAction::Settings { patch, .. }),
                ..
            }) => {
                let mut s = hespa_proto::KanbanBoardSettings::default();
                patch.apply(&mut s);
                assert_eq!(s.auto_approve_plan, Some(true));
                assert_eq!(s.max_conflict_rounds, Some(3));
            }
            other => anyhow::bail!("expected epic settings, got {other:?}"),
        }
        Ok(())
    }

    #[test]
    fn parses_epic_ship_flags_and_subcommands() -> Result<()> {
        use crate::commands_v04::{CliShipMode, SettingPatch};
        use hespa_proto::KanbanShipMode;

        let plan = Cli::try_parse_from([
            "hespa",
            "epic",
            "--bot",
            "architect",
            "Add OAuth2 login flow",
            "--ship",
            "pr",
            "--auto-merge",
            "false",
        ])?;
        assert!(matches!(
            plan.command,
            Some(Commands::Epic {
                action: None,
                plan: EpicPlanArgs {
                    bot: Some(ref bot),
                    spec: Some(ref spec),
                    ship: Some(CliShipMode::Pr),
                    auto_merge: Some(false),
                    ..
                },
            }) if bot == "architect" && spec == "Add OAuth2 login flow"
        ));

        // The planner form still needs both `--bot` and a spec.
        assert!(Cli::try_parse_from(["hespa", "epic", "Add OAuth2 login flow"]).is_err());
        assert!(Cli::try_parse_from(["hespa", "epic", "--bot", "architect"]).is_err());
        assert!(
            Cli::try_parse_from(["hespa", "epic", "--bot", "a", "spec", "--ship", "x"]).is_err()
        );

        let report_all = Cli::try_parse_from(["hespa", "epic", "report", "--json"])?;
        assert!(report_all.json);
        assert!(matches!(
            report_all.command,
            Some(Commands::Epic {
                action: Some(EpicAction::Report { board: None }),
                ..
            })
        ));

        let report = Cli::try_parse_from(["hespa", "epic", "report", "auth"])?;
        assert!(matches!(
            report.command,
            Some(Commands::Epic {
                action: Some(EpicAction::Report { board: Some(ref b) }),
                ..
            }) if b == "auth"
        ));

        let show = Cli::try_parse_from(["hespa", "epic", "settings", "auth"])?;
        match show.command {
            Some(Commands::Epic {
                action: Some(EpicAction::Settings { board, patch }),
                ..
            }) => {
                assert_eq!(board, "auth");
                assert!(patch.is_empty());
            }
            other => anyhow::bail!("expected epic settings, got {other:?}"),
        }

        let set = Cli::try_parse_from([
            "hespa",
            "epic",
            "settings",
            "auth",
            "--ship",
            "pr",
            "--auto-merge",
            "inherit",
            "--draft",
            "on",
            "--labels",
            "autopilot,nightly",
            "--max-review-rounds",
            "3",
            "--max-ci-fix-rounds",
            "inherit",
        ])?;
        match set.command {
            Some(Commands::Epic {
                action: Some(EpicAction::Settings { board, patch }),
                ..
            }) => {
                assert_eq!(board, "auth");
                assert_eq!(patch.ship, Some(SettingPatch::Set(KanbanShipMode::Pr)));
                assert_eq!(patch.auto_merge, Some(SettingPatch::Inherit));
                assert_eq!(patch.draft, Some(SettingPatch::Set(true)));
                assert_eq!(
                    patch.labels,
                    Some(SettingPatch::Set(vec![
                        "autopilot".to_owned(),
                        "nightly".to_owned()
                    ]))
                );
                assert_eq!(patch.max_review_rounds, Some(SettingPatch::Set(3)));
                assert_eq!(patch.max_ci_fix_rounds, Some(SettingPatch::Inherit));
            }
            other => anyhow::bail!("expected epic settings, got {other:?}"),
        }
        assert!(
            Cli::try_parse_from(["hespa", "epic", "settings", "auth", "--draft", "maybe"]).is_err()
        );
        Ok(())
    }

    #[test]
    fn parses_kanban_ship_pipeline_subcommands() -> Result<()> {
        let id = Uuid::new_v4();
        let id_str = id.to_string();

        let approve =
            Cli::try_parse_from(["hespa", "kanban", "approve", &id_str, "--summary", "LGTM"])?;
        assert!(matches!(
            approve.command,
            Some(Commands::Kanban {
                action: KanbanAction::Approve { task_id, summary: Some(ref s) },
            }) if task_id == id && s == "LGTM"
        ));

        let changes = Cli::try_parse_from([
            "hespa",
            "kanban",
            "changes",
            &id_str,
            "--finding",
            "Missing test",
            "--finding",
            "Unchecked error",
        ])?;
        assert!(matches!(
            changes.command,
            Some(Commands::Kanban {
                action: KanbanAction::Changes { task_id, ref findings, summary: None },
            }) if task_id == id && findings.len() == 2
        ));
        // `changes` needs at least one finding.
        assert!(Cli::try_parse_from(["hespa", "kanban", "changes", &id_str]).is_err());

        for (sub, check) in [("ship", 0_u8), ("recheck", 1), ("merge", 2)] {
            let parsed = Cli::try_parse_from(["hespa", "kanban", sub, &id_str])?;
            let ok = match (parsed.command, check) {
                (
                    Some(Commands::Kanban {
                        action: KanbanAction::Ship { task_id },
                    }),
                    0,
                )
                | (
                    Some(Commands::Kanban {
                        action: KanbanAction::Recheck { task_id },
                    }),
                    1,
                )
                | (
                    Some(Commands::Kanban {
                        action: KanbanAction::Merge { task_id },
                    }),
                    2,
                ) => task_id == id,
                _ => false,
            };
            assert!(ok, "failed to parse `hespa kanban {sub}`");
        }

        let mv = Cli::try_parse_from(["hespa", "kanban", "move", &id_str, "awaiting-ci"])?;
        assert!(matches!(
            mv.command,
            Some(Commands::Kanban {
                action: KanbanAction::Move {
                    status: crate::commands_v04::CliKanbanStatus::AwaitingCi,
                    ..
                },
            })
        ));
        Ok(())
    }

    #[test]
    fn parses_epic_and_kanban_reviewer_flags() -> Result<()> {
        let epic = Cli::try_parse_from([
            "hespa",
            "epic",
            "--bot",
            "architect",
            "--coder",
            "claude-dev",
            "--reviewer",
            "codex-rev",
            "--board",
            "v1",
            "Add OAuth2 login flow",
        ])?;
        assert!(matches!(
            epic.command,
            Some(Commands::Epic {
                action: None,
                plan: EpicPlanArgs {
                    bot: Some(ref bot),
                    coder: Some(ref coder),
                    reviewer: Some(ref reviewer),
                    board: Some(ref board),
                    spec: Some(ref spec),
                    ship: None,
                    auto_merge: None,
                    auto_approve: false,
                },
            }) if bot == "architect"
                && coder == "claude-dev"
                && reviewer == "codex-rev"
                && board == "v1"
                && spec == "Add OAuth2 login flow"
        ));

        let create = Cli::try_parse_from([
            "hespa",
            "kanban",
            "create",
            "Implement PKCE",
            "--bot",
            "claude-dev",
            "--reviewer",
            "codex-rev",
            "--worktree",
            "--goal",
        ])?;
        assert!(matches!(
            create.command,
            Some(Commands::Kanban {
                action: KanbanAction::Create {
                    reviewer: Some(ref r),
                    worktree: true,
                    goal: true,
                    ..
                },
                ..
            }) if r == "codex-rev"
        ));
        Ok(())
    }

    #[test]
    fn parses_playbook_subcommands() -> Result<()> {
        let init = Cli::try_parse_from(["hespa", "playbook", "init", "rust"])?;
        assert!(matches!(
            init.command,
            Some(Commands::Playbook {
                action: PlaybookAction::Init { ref name },
                ..
            }) if name == "rust"
        ));

        let search = Cli::try_parse_from([
            "hespa",
            "playbook",
            "search",
            "rust",
            "async locks",
            "--context",
            "--limit",
            "5",
        ])?;
        assert!(matches!(
            search.command,
            Some(Commands::Playbook {
                action: PlaybookAction::Search {
                    context: true,
                    limit: 5,
                    ..
                },
                ..
            })
        ));

        let ingest = Cli::try_parse_from([
            "hespa",
            "playbook",
            "ingest",
            "rust",
            "https://example.com/article",
            "--bot",
            "coder",
            "--lang",
            "en",
            "--text-only",
        ])?;
        assert!(matches!(
            ingest.command,
            Some(Commands::Playbook {
                action: PlaybookAction::Ingest {
                    text_only: true,
                    bot: Some(_),
                    ..
                },
                ..
            })
        ));

        let q = Cli::try_parse_from([
            "hespa",
            "playbook",
            "queue",
            "add",
            "rust",
            "https://example.com/1",
            "./notes.pdf",
        ])?;
        assert!(matches!(
            q.command,
            Some(Commands::Playbook {
                action: PlaybookAction::Queue { .. },
                ..
            })
        ));

        let synth = Cli::try_parse_from([
            "hespa",
            "playbook",
            "synthesize",
            "rust",
            "--topic",
            "async",
        ])?;
        assert!(matches!(
            synth.command,
            Some(Commands::Playbook {
                action: PlaybookAction::Synthesize { topic: Some(_), .. },
                ..
            })
        ));

        let consult = Cli::try_parse_from([
            "hespa",
            "playbook",
            "consult",
            "rust",
            "How do I avoid mutex deadlocks?",
        ])?;
        assert!(matches!(
            consult.command,
            Some(Commands::Playbook {
                action: PlaybookAction::Consult { .. },
                ..
            })
        ));
        Ok(())
    }

    #[test]
    fn parses_job_toggle_false_session_bot_update_inbox_and_global_flags() -> Result<()> {
        let jid = Uuid::new_v4();
        let jid_str = jid.to_string();

        // Job toggle with explicit `--enabled false` (was previously broken without ArgAction::Set).
        let toggle =
            Cli::try_parse_from(["hespa", "job", "toggle", &jid_str, "--enabled", "false"])?;
        assert!(matches!(
            toggle.command,
            Some(Commands::Job {
                action: JobAction::Toggle { id, enabled: false }
            }) if id == jid
        ));

        // Session subcommands.
        let slist = Cli::try_parse_from(["hespa", "--json", "session", "list", "coder"])?;
        assert!(slist.json);
        assert!(matches!(
            slist.command,
            Some(Commands::Session {
                action: SessionAction::List { ref bot }
            }) if bot == "coder"
        ));

        let screate = Cli::try_parse_from([
            "hespa",
            "session",
            "create",
            "coder",
            "Fix auth",
            "--worktree",
        ])?;
        assert!(matches!(
            screate.command,
            Some(Commands::Session {
                action: SessionAction::Create {
                    ref bot,
                    ref title,
                    worktree: true
                }
            }) if bot == "coder" && title == "Fix auth"
        ));

        let sid = Uuid::new_v4();
        let sid_str = sid.to_string();
        let sfork = Cli::try_parse_from(["hespa", "session", "fork", &sid_str, "Branch B"])?;
        assert!(matches!(
            sfork.command,
            Some(Commands::Session {
                action: SessionAction::Fork { ref session, .. }
            }) if *session == sid_str
        ));

        let sint = Cli::try_parse_from(["hespa", "session", "interrupt", &sid_str])?;
        assert!(matches!(
            sint.command,
            Some(Commands::Session {
                action: SessionAction::Interrupt { ref session }
            }) if *session == sid_str
        ));

        // Bot update & bot create --base-url.
        let bupdate = Cli::try_parse_from([
            "hespa",
            "bot",
            "update",
            "coder",
            "--model",
            "sonnet",
            "--effort",
            "high",
            "--permissions",
            "manual",
            "--persona",
            "Rust reviewer",
        ])?;
        assert!(matches!(
            bupdate.command,
            Some(Commands::Bot {
                action: BotAction::Update {
                    ref name,
                    model: Some(ref m),
                    effort: Some(ref e),
                    permissions: Some(_),
                    persona: Some(ref p),
                    ..
                }
            }) if name == "coder" && m == "sonnet" && e == "high" && p == "Rust reviewer"
        ));

        let bcreate = Cli::try_parse_from([
            "hespa",
            "bot",
            "create",
            "local-llm",
            "--api-key-env",
            "OPENAI_API_KEY",
            "--base-url",
            "http://127.0.0.1:11434/v1",
        ])?;
        assert!(matches!(
            bcreate.command,
            Some(Commands::Bot {
                action: BotAction::Create {
                    base_url: Some(ref u),
                    api_key_env: Some(ref k),
                    ..
                }
            }) if u == "http://127.0.0.1:11434/v1" && k == "OPENAI_API_KEY"
        ));

        // Inbox subcommands & bare `--unread`.
        let inbox_bare = Cli::try_parse_from(["hespa", "inbox", "--unread", "--json"])?;
        assert!(inbox_bare.json);
        assert!(matches!(
            inbox_bare.command,
            Some(Commands::Inbox {
                unread: true,
                action: None
            })
        ));
        let inbox_approve = Cli::try_parse_from(["hespa", "inbox", "approve", &sid_str])?;
        assert!(matches!(
            inbox_approve.command,
            Some(Commands::Inbox {
                action: Some(InboxAction::Approve { id }),
                ..
            }) if id == sid
        ));

        // Global `--url` works before AND after subcommand.
        let url_before = Cli::try_parse_from([
            "hespa",
            "--url",
            "ws://10.0.0.2:7420/ws",
            "bot",
            "list",
            "--json",
        ])?;
        assert_eq!(url_before.url.as_deref(), Some("ws://10.0.0.2:7420/ws"));
        assert!(url_before.json);

        let url_after =
            Cli::try_parse_from(["hespa", "bot", "--url", "ws://10.0.0.2:7420/ws", "list"])?;
        assert_eq!(url_after.url.as_deref(), Some("ws://10.0.0.2:7420/ws"));

        // Bare `hespa --demo --no-intro` and `hespa send --session <id> --auto-approve`.
        let bare_demo = Cli::try_parse_from(["hespa", "--demo", "--no-intro"])?;
        assert!(bare_demo.command.is_none());
        assert!(bare_demo.demo);
        assert!(bare_demo.no_intro);
        assert!(is_readonly_command(&bare_demo));

        let send_opts = Cli::try_parse_from([
            "hespa",
            "send",
            "coder",
            "Run tests",
            "--session",
            &sid_str,
            "--auto-approve",
        ])?;
        assert!(matches!(
            send_opts.command,
            Some(Commands::Send {
                session: Some(s),
                auto_approve: true,
                ..
            }) if s == sid_str
        ));
        Ok(())
    }

    #[test]
    fn parses_v04_interop_and_parity_subcommands() -> Result<()> {
        let id = Uuid::new_v4();
        let id_str = id.to_string();

        let acp = Cli::try_parse_from(["hespa", "acp", "--bot", "coder"])?;
        assert!(matches!(
            acp.command,
            Some(Commands::Acp { bot: Some(ref b) }) if b == "coder"
        ));

        let onboard = Cli::try_parse_from(["hespa", "onboard"])?;
        assert!(matches!(
            onboard.command,
            Some(Commands::Onboard {
                yes: false,
                skip_install: false,
                no_launch: false,
                ref recipes,
            }) if recipes.is_empty()
        ));

        let with_recipes = Cli::try_parse_from([
            "hespa",
            "onboard",
            "--yes",
            "--recipe",
            "morning-briefing",
            "--recipe",
            "ci-triage",
        ])?;
        assert!(matches!(
            with_recipes.command,
            Some(Commands::Onboard { ref recipes, .. })
                if recipes == &["morning-briefing".to_owned(), "ci-triage".to_owned()]
        ));

        let catalog = Cli::try_parse_from(["hespa", "library", "catalog"])?;
        assert!(matches!(
            catalog.command,
            Some(Commands::Library {
                action: LibraryAction::Catalog
            })
        ));
        let add_recipe = Cli::try_parse_from(["hespa", "library", "add", "github"])?;
        assert!(matches!(
            add_recipe.command,
            Some(Commands::Library {
                action: LibraryAction::Add { recipe: Some(ref r), kind: None, .. }
            }) if r == "github"
        ));
        let add_custom = Cli::try_parse_from([
            "hespa", "library", "add", "--kind", "mcp", "--name", "x", "--file", "x.json",
        ])?;
        assert!(matches!(
            add_custom.command,
            Some(Commands::Library {
                action: LibraryAction::Add {
                    recipe: None,
                    kind: Some(_),
                    ..
                }
            })
        ));
        assert!(Cli::try_parse_from(["hespa", "library", "add", "github", "--name", "x"]).is_err());
        assert!(Cli::try_parse_from(["hespa", "library", "add", "--kind", "mcp"]).is_err());

        let recipes = Cli::try_parse_from(["hespa", "job", "recipes"])?;
        assert!(matches!(
            recipes.command,
            Some(Commands::Job {
                action: JobAction::Recipes
            })
        ));
        let from_recipe =
            Cli::try_parse_from(["hespa", "job", "from-recipe", "ci-triage", "--bot", "main"])?;
        assert!(matches!(
            from_recipe.command,
            Some(Commands::Job {
                action: JobAction::FromRecipe { ref recipe, ref bot }
            }) if recipe == "ci-triage" && bot == "main"
        ));

        let setup_alias =
            Cli::try_parse_from(["hespa", "setup", "--yes", "--skip-install", "--no-launch"])?;
        assert!(matches!(
            setup_alias.command,
            Some(Commands::Onboard {
                yes: true,
                skip_install: true,
                no_launch: true,
                ..
            })
        ));

        let bare_no_onboard = Cli::try_parse_from(["hespa", "--no-onboard"])?;
        assert!(bare_no_onboard.no_onboard);

        let channels = Cli::try_parse_from(["hespa", "channels", "--json"])?;
        assert!(channels.json);
        assert!(matches!(channels.command, Some(Commands::Channels)));
        assert!(!is_readonly_command(&channels));

        let pair_list = Cli::try_parse_from(["hespa", "pairing", "list"])?;
        assert!(matches!(
            pair_list.command,
            Some(Commands::Pairing {
                action: ops::PairingAction::List
            })
        ));

        let pair_approve =
            Cli::try_parse_from(["hespa", "pairing", "approve", "slack", "ABCD1234"])?;
        assert!(matches!(
            pair_approve.command,
            Some(Commands::Pairing {
                action: ops::PairingAction::Approve {
                    ref first,
                    second: Some(ref code),
                }
            }) if first == "slack" && code == "ABCD1234"
        ));

        let bak = Cli::try_parse_from(["hespa", "backup", "/tmp/hespa.tar.gz"])?;
        assert!(is_readonly_command(&bak));
        assert!(matches!(bak.command, Some(Commands::Backup { .. })));

        let rest = Cli::try_parse_from(["hespa", "restore", "/tmp/hespa.tar.gz"])?;
        assert!(matches!(
            rest.command,
            Some(Commands::Restore {
                stop_daemon: false,
                ..
            })
        ));
        let rest_stop =
            Cli::try_parse_from(["hespa", "restore", "/tmp/hespa.tar.gz", "--stop-daemon"])?;
        assert!(matches!(
            rest_stop.command,
            Some(Commands::Restore {
                stop_daemon: true,
                ..
            })
        ));

        let sandbox = Cli::try_parse_from([
            "hespa",
            "bot",
            "sandbox",
            "coder",
            "docker",
            "--image",
            "hespa-sandbox:latest",
            "--network-none",
        ])?;
        assert!(matches!(
            sandbox.command,
            Some(Commands::Bot {
                action: BotAction::Sandbox {
                    ref bot,
                    mode: commands::CliSandboxMode::Docker,
                    image: Some(ref img),
                    network_none: true,
                }
            }) if bot == "coder" && img == "hespa-sandbox:latest"
        ));

        let host_auth = Cli::try_parse_from([
            "hespa",
            "host",
            "auth",
            "mac-studio",
            "--token-env",
            "REMOTE_HESPA_TOKEN",
        ])?;
        assert!(matches!(
            host_auth.command,
            Some(Commands::Host {
                action: HostAction::Auth {
                    ref host,
                    token_env: Some(ref var),
                    clear: false,
                }
            }) if host == "mac-studio" && var == "REMOTE_HESPA_TOKEN"
        ));

        let lib_install = Cli::try_parse_from([
            "hespa",
            "library",
            "install",
            "https://example.com/SKILL.md",
            "--sha",
            "deadbeef",
        ])?;
        assert!(matches!(
            lib_install.command,
            Some(Commands::Library {
                action: LibraryAction::Install {
                    ref url,
                    sha: Some(ref sha),
                }
            }) if url == "https://example.com/SKILL.md" && sha == "deadbeef"
        ));
        // The skill URL must not leak into the global daemon `--url` option.
        assert!(lib_install.url.is_none());

        let lib_curate = Cli::try_parse_from([
            "hespa",
            "library",
            "curate",
            &id_str,
            "--pin",
            "--unarchive",
        ])?;
        assert!(matches!(
            lib_curate.command,
            Some(Commands::Library {
                action: LibraryAction::Curate {
                    id: parsed_id,
                    pin: true,
                    unpin: false,
                    archive: false,
                    unarchive: true,
                }
            }) if parsed_id == id
        ));

        let kb_contract =
            Cli::try_parse_from(["hespa", "kanban", "contract", &id_str, "hespa-dev/hespa"])?;
        assert!(matches!(
            kb_contract.command,
            Some(Commands::Kanban {
                action: KanbanAction::Contract {
                    task_id,
                    ref contract,
                }
            }) if task_id == id && contract == "hespa-dev/hespa"
        ));

        let job_scratch = Cli::try_parse_from([
            "hespa",
            "job",
            "scratch",
            &id_str,
            "--set",
            "last checked commit abc123",
        ])?;
        assert!(matches!(
            job_scratch.command,
            Some(Commands::Job {
                action: JobAction::Scratch {
                    job_id,
                    set: Some(ref text),
                }
            }) if job_id == id && text == "last checked commit abc123"
        ));

        Ok(())
    }

    #[test]
    fn parses_acp_bot_options() -> Result<()> {
        let cli = Cli::try_parse_from([
            "hespa",
            "bot",
            "create",
            "coder",
            "--acp-command",
            "opencode acp --log-level warn",
            "--acp-env",
            "OPENCODE_LOG=1",
        ])?;
        let Some(Commands::Bot {
            action: BotAction::Create { engine, acp, .. },
        }) = cli.command
        else {
            panic!("expected bot create");
        };
        assert!(matches!(engine, commands::CliEngineKind::Claude));
        let cfg = acp.to_config()?.expect("acp config");
        assert_eq!(cfg.command, "opencode");
        assert_eq!(cfg.args, ["acp", "--log-level", "warn"]);
        assert_eq!(cfg.env.get("OPENCODE_LOG").map(String::as_str), Some("1"));

        let cli = Cli::try_parse_from([
            "hespa",
            "bot",
            "update",
            "coder",
            "--engine",
            "acp",
            "--acp-preset",
            "gemini",
        ])?;
        let Some(Commands::Bot {
            action: BotAction::Update { engine, acp, .. },
        }) = cli.command
        else {
            panic!("expected bot update");
        };
        assert!(matches!(engine, Some(commands::CliEngineKind::Acp)));
        assert_eq!(
            acp.to_config()?.and_then(|c| c.preset),
            Some("gemini".to_owned())
        );

        // A preset and a command line are mutually exclusive; env needs an agent.
        assert!(
            Cli::try_parse_from([
                "hespa",
                "bot",
                "create",
                "x",
                "--acp-preset",
                "agy",
                "--acp-command",
                "agy acp",
            ])
            .is_err()
        );
        let cli = Cli::try_parse_from(["hespa", "bot", "create", "x", "--acp-env", "A=1"])?;
        let Some(Commands::Bot {
            action: BotAction::Create { acp, .. },
        }) = cli.command
        else {
            panic!("expected bot create");
        };
        assert!(acp.to_config().is_err());
        Ok(())
    }

    #[test]
    fn parses_antigravity_engine_agy_bin_and_memory_remember_forms() -> Result<()> {
        let cli_agy = Cli::try_parse_from([
            "hespa",
            "--agy-bin",
            "/usr/local/bin/agy",
            "bot",
            "create",
            "scout",
            "--engine",
            "agy",
        ])?;
        assert_eq!(cli_agy.agy_bin.as_deref(), Some("/usr/local/bin/agy"));
        assert!(matches!(
            cli_agy.command,
            Some(Commands::Bot {
                action: BotAction::Create {
                    ref name,
                    engine: commands::CliEngineKind::Antigravity,
                    ..
                }
            }) if name == "scout"
        ));

        let cli_full = Cli::try_parse_from([
            "hespa",
            "bot",
            "create",
            "planner",
            "--engine",
            "antigravity",
        ])?;
        assert!(matches!(
            cli_full.command,
            Some(Commands::Bot {
                action: BotAction::Create {
                    engine: commands::CliEngineKind::Antigravity,
                    ..
                }
            })
        ));

        let mem_note = Cli::try_parse_from(["hespa", "memory", "remember", "Always run clippy"])?;
        assert!(matches!(
            mem_note.command,
            Some(Commands::Memory {
                action: MemoryAction::Remember {
                    ref subject,
                    predicate: None,
                    object: None,
                    inferred: false,
                }
            }) if subject == "Always run clippy"
        ));

        let mem_triple = Cli::try_parse_from([
            "hespa",
            "memory",
            "remember",
            "deploy",
            "region",
            "eu-central-1",
        ])?;
        assert!(matches!(
            mem_triple.command,
            Some(Commands::Memory {
                action: MemoryAction::Remember {
                    ref subject,
                    predicate: Some(ref pred),
                    object: Some(ref obj),
                    inferred: false,
                }
            }) if subject == "deploy" && pred == "region" && obj == "eu-central-1"
        ));

        Ok(())
    }

    #[test]
    fn parses_evolve_subcommands() -> Result<()> {
        let id = Uuid::new_v4();
        let id_str = id.to_string();

        let status = Cli::try_parse_from(["hespa", "--json", "evolve", "status"])?;
        assert!(status.json);
        assert!(matches!(
            status.command,
            Some(Commands::Evolve {
                action: EvolveAction::Status
            })
        ));

        let mine = Cli::try_parse_from(["hespa", "evolve", "mine", "--bot", "architect"])?;
        assert!(matches!(
            mine.command,
            Some(Commands::Evolve {
                action: EvolveAction::Mine { bot: Some(ref b) }
            }) if b == "architect"
        ));

        let mine_all = Cli::try_parse_from(["hespa", "evolve", "mine"])?;
        assert!(matches!(
            mine_all.command,
            Some(Commands::Evolve {
                action: EvolveAction::Mine { bot: None }
            })
        ));

        let run = Cli::try_parse_from(["hespa", "evolve", "run", "--bot", "architect"])?;
        assert!(matches!(
            run.command,
            Some(Commands::Evolve {
                action: EvolveAction::Run { ref bot }
            }) if bot == "architect"
        ));

        let approve = Cli::try_parse_from(["hespa", "evolve", "approve", &id_str])?;
        assert!(matches!(
            approve.command,
            Some(Commands::Evolve {
                action: EvolveAction::Approve { candidate_id }
            }) if candidate_id == id
        ));

        let reject = Cli::try_parse_from(["hespa", "evolve", "reject", &id_str])?;
        assert!(matches!(
            reject.command,
            Some(Commands::Evolve {
                action: EvolveAction::Reject { candidate_id }
            }) if candidate_id == id
        ));

        let rollback = Cli::try_parse_from(["hespa", "evolve", "rollback", &id_str])?;
        assert!(matches!(
            rollback.command,
            Some(Commands::Evolve {
                action: EvolveAction::Rollback { candidate_id }
            }) if candidate_id == id
        ));

        let camp_list = Cli::try_parse_from(["hespa", "evolve", "campaign", "list"])?;
        assert!(matches!(
            camp_list.command,
            Some(Commands::Evolve {
                action: EvolveAction::Campaign {
                    action: commands_evo::EvolveCampaignAction::List
                }
            })
        ));

        let camp_create = Cli::try_parse_from([
            "hespa",
            "evolve",
            "campaign",
            "create",
            "--name",
            "fts5-perf",
            "--bot",
            "architect",
            "--objective",
            "Minimize SQLite FTS5 p99 latency",
            "--eval",
            "cargo test --workspace",
            "--repo",
            "/tmp/repo",
            "--protect",
            "tests/",
            "--protect",
            "benches/",
            "--max-generations",
            "12",
        ])?;
        assert!(matches!(
            camp_create.command,
            Some(Commands::Evolve {
                action: EvolveAction::Campaign {
                    action: commands_evo::EvolveCampaignAction::Create {
                        ref name,
                        ref bot,
                        ref objective,
                        ref eval_cmd,
                        repo_path: Some(ref repo),
                        ref protected_paths,
                        max_generations: 12,
                    }
                }
            }) if name == "fts5-perf"
                && bot == "architect"
                && objective == "Minimize SQLite FTS5 p99 latency"
                && eval_cmd == "cargo test --workspace"
                && repo == "/tmp/repo"
                && protected_paths == &vec!["tests/".to_owned(), "benches/".to_owned()]
        ));

        let camp_step = Cli::try_parse_from(["hespa", "evolve", "campaign", "step", &id_str])?;
        assert!(matches!(
            camp_step.command,
            Some(Commands::Evolve {
                action: EvolveAction::Campaign {
                    action: commands_evo::EvolveCampaignAction::Step { campaign_id }
                }
            }) if campaign_id == id
        ));

        let camp_delete = Cli::try_parse_from(["hespa", "evolve", "campaign", "delete", &id_str])?;
        assert!(matches!(
            camp_delete.command,
            Some(Commands::Evolve {
                action: EvolveAction::Campaign {
                    action: commands_evo::EvolveCampaignAction::Delete { campaign_id }
                }
            }) if campaign_id == id
        ));

        let var_discard = Cli::try_parse_from(["hespa", "evolve", "variant", "discard", &id_str])?;
        assert!(matches!(
            var_discard.command,
            Some(Commands::Evolve {
                action: EvolveAction::Variant {
                    action: commands_evo::EvolveVariantAction::Discard { variant_id }
                }
            }) if variant_id == id
        ));

        Ok(())
    }

    #[test]
    fn parses_reminders_delivery_targets_and_time_zones() -> Result<()> {
        let remind = Cli::try_parse_from([
            "hespa",
            "job",
            "remind",
            "tomorrow 09:00",
            "Call the bank",
            "--to",
            "telegram:123",
            "--to",
            "inbox,ntfy",
            "--timezone",
            "Europe/Berlin",
        ])?;
        match remind.command {
            Some(Commands::Job {
                action:
                    JobAction::Remind {
                        when,
                        text,
                        deliver_to,
                        bot,
                        timezone,
                        name,
                    },
            }) => {
                assert_eq!(when, "tomorrow 09:00");
                assert_eq!(text, "Call the bank");
                assert_eq!(bot, None);
                assert_eq!(name, None);
                assert_eq!(timezone.as_deref(), Some("Europe/Berlin"));
                let targets = commands::parse_deliver_to(&deliver_to)?;
                assert_eq!(
                    hespa_proto::DeliveryTarget::join(&targets),
                    "telegram:123, inbox, ntfy"
                );
            }
            other => panic!("unexpected parse: {other:?}"),
        }
        assert!(commands::parse_deliver_to(&["pager:1".to_owned()]).is_err());
        assert_eq!(
            commands::reminder_job_name("  Call   the bank  "),
            "remind: Call the bank"
        );

        let digest = Cli::try_parse_from([
            "hespa",
            "job",
            "create",
            "--bot",
            "coder",
            "--name",
            "briefing",
            "--kind",
            "cron",
            "--spec",
            "0 8 * * 1-5",
            "--action",
            "digest",
            "--summarize",
            "--delivery",
            "inbox-on-output",
            "--to",
            "slack:D123",
            "--timezone",
            "America/New_York",
        ])?;
        assert!(matches!(
            digest.command,
            Some(Commands::Job {
                action: JobAction::Create {
                    action: commands::CliJobAction::Digest,
                    summarize: true,
                    ref timezone,
                    ref deliver_to,
                    ..
                }
            }) if timezone.as_deref() == Some("America/New_York") && deliver_to == &["slack:D123".to_owned()]
        ));
        let quiet = Cli::try_parse_from([
            "hespa",
            "job",
            "update",
            &Uuid::new_v4().to_string(),
            "--delivery",
            "digest",
            "--clear-to",
            "--clear-timezone",
        ])?;
        assert!(matches!(
            quiet.command,
            Some(Commands::Job {
                action: JobAction::Update {
                    delivery: Some(commands::CliJobDelivery::Digest),
                    clear_to: true,
                    clear_timezone: true,
                    ..
                }
            })
        ));
        Ok(())
    }

    #[test]
    fn parses_routine_job_subcommands_and_system_actions() -> Result<()> {
        let jid = Uuid::new_v4();
        let jid_str = jid.to_string();
        let cid = Uuid::new_v4();
        let cid_str = cid.to_string();

        // System action: Layer-A skill evolution with no --prompt required (defaults to empty string).
        let evolve_a = Cli::try_parse_from([
            "hespa",
            "job",
            "create",
            "--bot",
            "coder",
            "--name",
            "nightly-evo",
            "--kind",
            "cron",
            "--spec",
            "0 3 * * *",
            "--action",
            "evolve-a",
            "--delivery",
            "inbox-on-output",
        ])?;
        assert!(matches!(
            evolve_a.command,
            Some(Commands::Job {
                action: JobAction::Create {
                    ref bot,
                    ref name,
                    kind: commands::CliJobKind::Cron,
                    ref spec,
                    ref prompt,
                    action: commands::CliJobAction::EvolveA,
                    delivery: commands::CliJobDelivery::InboxOnOutput,
                    utc: false,
                    ..
                }
            }) if bot == "coder"
                && name == "nightly-evo"
                && spec == "0 3 * * *"
                && prompt.is_empty()
        ));

        // System action: Auto Backup with --backup-dir, --keep-last, --utc, --delivery silent.
        let backup = Cli::try_parse_from([
            "hespa",
            "routine",
            "create",
            "--bot",
            "coder",
            "--name",
            "daily-backup",
            "--kind",
            "cron",
            "--spec",
            "0 2 * * *",
            "--action",
            "backup",
            "--backup-dir",
            "/tmp/hespa-backups",
            "--keep-last",
            "14",
            "--delivery",
            "silent",
            "--utc",
        ])?;
        assert!(matches!(
            backup.command,
            Some(Commands::Job {
                action: JobAction::Create {
                    ref name,
                    action: commands::CliJobAction::Backup,
                    backup_dir: Some(ref dir),
                    keep_last: Some(14),
                    delivery: commands::CliJobDelivery::Silent,
                    utc: true,
                    ref prompt,
                    ..
                }
            }) if name == "daily-backup"
                && dir == std::path::Path::new("/tmp/hespa-backups")
                && prompt.is_empty()
        ));

        // System action: Layer-B code archive + Playbook queue.
        let evolve_b = Cli::try_parse_from([
            "hespa",
            "job",
            "create",
            "--bot",
            "coder",
            "--name",
            "weekly-archive",
            "--kind",
            "cron",
            "--spec",
            "0 4 * * 0",
            "--action",
            "evolve-b",
            "--campaign",
            &cid_str,
            "--delivery",
            "channel-push",
        ])?;
        assert!(matches!(
            evolve_b.command,
            Some(Commands::Job {
                action: JobAction::Create {
                    action: commands::CliJobAction::EvolveB,
                    campaign: Some(parsed_cid),
                    delivery: commands::CliJobDelivery::ChannelPush,
                    ..
                }
            }) if parsed_cid == cid
        ));

        let pb_queue = Cli::try_parse_from([
            "hespa",
            "job",
            "create",
            "--bot",
            "coder",
            "--name",
            "drain-rust-playbook",
            "--kind",
            "every",
            "--spec",
            "3600",
            "--action",
            "playbook-queue",
            "--playbook",
            "rust-systems",
        ])?;
        assert!(matches!(
            pb_queue.command,
            Some(Commands::Job {
                action: JobAction::Create {
                    action: commands::CliJobAction::PlaybookQueue,
                    playbook: Some(ref pb),
                    ..
                }
            }) if pb == "rust-systems"
        ));

        let epic_report = Cli::try_parse_from([
            "hespa",
            "job",
            "create",
            "--bot",
            "coder",
            "--name",
            "morning-digest",
            "--kind",
            "cron",
            "--spec",
            "0 7 * * *",
            "--action",
            "epic-report",
            "--board",
            "auth",
        ])?;
        assert!(matches!(
            epic_report.command,
            Some(Commands::Job {
                action: JobAction::Create {
                    action: commands::CliJobAction::EpicReport,
                    board: Some(ref b),
                    ..
                }
            }) if b == "auth"
        ));

        // `hespa job update` with partial fields, clear flags, enable/disable, and timezone toggle.
        let update = Cli::try_parse_from([
            "hespa",
            "job",
            "update",
            &jid_str,
            "--name",
            "ci-watcher-v2",
            "--spec",
            "900",
            "--prompt",
            "Check CI status",
            "--clear-active-hours",
            "--pre-check",
            "git status --porcelain",
            "--delivery",
            "inbox-always",
            "--disable",
            "--utc",
        ])?;
        assert!(matches!(
            update.command,
            Some(Commands::Job {
                action: JobAction::Update {
                    job_id,
                    name: Some(ref n),
                    spec: Some(ref s),
                    prompt: Some(ref p),
                    active_hours: None,
                    clear_active_hours: true,
                    pre_check: Some(ref pc),
                    clear_pre_check: false,
                    delivery: Some(commands::CliJobDelivery::InboxAlways),
                    enable: false,
                    disable: true,
                    utc: true,
                    local_tz: false,
                    ..
                }
            }) if job_id == jid
                && n == "ci-watcher-v2"
                && s == "900"
                && p == "Check CI status"
                && pc == "git status --porcelain"
        ));

        let update_local = Cli::try_parse_from([
            "hespa",
            "job",
            "update",
            &jid_str,
            "--active-hours",
            "08:00-20:00",
            "--clear-pre-check",
            "--enable",
            "--local-tz",
        ])?;
        assert!(matches!(
            update_local.command,
            Some(Commands::Job {
                action: JobAction::Update {
                    job_id,
                    active_hours: Some(ref ah),
                    clear_active_hours: false,
                    pre_check: None,
                    clear_pre_check: true,
                    enable: true,
                    disable: false,
                    utc: false,
                    local_tz: true,
                    ..
                }
            }) if job_id == jid && ah == "08:00-20:00"
        ));

        // `hespa job run <job_id>` (with --json).
        let run_now = Cli::try_parse_from(["hespa", "--json", "job", "run", &jid_str])?;
        assert!(run_now.json);
        assert!(matches!(
            run_now.command,
            Some(Commands::Job {
                action: JobAction::Run { job_id }
            }) if job_id == jid
        ));

        // `hespa job runs [job_id] [--limit 20]`.
        let runs_all = Cli::try_parse_from(["hespa", "job", "runs", "--limit", "50"])?;
        assert!(matches!(
            runs_all.command,
            Some(Commands::Job {
                action: JobAction::Runs {
                    job_id: None,
                    limit: 50,
                }
            })
        ));

        let runs_one = Cli::try_parse_from(["hespa", "job", "runs", &jid_str, "--json"])?;
        assert!(runs_one.json);
        assert!(matches!(
            runs_one.command,
            Some(Commands::Job {
                action: JobAction::Runs {
                    job_id: Some(parsed),
                    limit: 20,
                }
            }) if parsed == jid
        ));

        Ok(())
    }

    #[test]
    fn parses_session_lifecycle_subcommands() -> Result<()> {
        let sid = Uuid::new_v4();
        let sid_str = sid.to_string();

        let ren = Cli::try_parse_from(["hespa", "session", "rename", &sid_str, "Release prep"])?;
        assert!(matches!(
            ren.command,
            Some(Commands::Session {
                action: SessionAction::Rename {
                    ref session,
                    ref title,
                }
            }) if *session == sid_str && title == "Release prep"
        ));

        let pin = Cli::try_parse_from(["hespa", "session", "pin", &sid_str])?;
        assert!(matches!(
            pin.command,
            Some(Commands::Session {
                action: SessionAction::Pin {
                    ref session,
                    unpin: false,
                }
            }) if *session == sid_str
        ));

        let unpin = Cli::try_parse_from(["hespa", "session", "pin", &sid_str, "--unpin"])?;
        assert!(matches!(
            unpin.command,
            Some(Commands::Session {
                action: SessionAction::Pin {
                    ref session,
                    unpin: true,
                }
            }) if *session == sid_str
        ));

        let arch = Cli::try_parse_from(["hespa", "session", "archive", &sid_str])?;
        assert!(matches!(
            arch.command,
            Some(Commands::Session {
                action: SessionAction::Archive {
                    ref session,
                    unarchive: false,
                }
            }) if *session == sid_str
        ));

        let unarch = Cli::try_parse_from(["hespa", "session", "archive", &sid_str, "--unarchive"])?;
        assert!(matches!(
            unarch.command,
            Some(Commands::Session {
                action: SessionAction::Archive {
                    ref session,
                    unarchive: true,
                }
            }) if *session == sid_str
        ));

        let del = Cli::try_parse_from(["hespa", "session", "delete", &sid_str])?;
        assert!(matches!(
            del.command,
            Some(Commands::Session {
                action: SessionAction::Delete { ref session }
            }) if *session == sid_str
        ));

        Ok(())
    }

    #[test]
    fn session_arguments_accept_references_not_only_uuids() -> Result<()> {
        let fork = Cli::try_parse_from(["hespa", "session", "fork", "coder/Refactor", "B"])?;
        assert!(matches!(
            fork.command,
            Some(Commands::Session {
                action: SessionAction::Fork { ref session, .. }
            }) if session == "coder/Refactor"
        ));
        let answer = Cli::try_parse_from(["hespa", "answer", "1a2b", "2"])?;
        assert!(matches!(
            answer.command,
            Some(Commands::Answer { ref session, .. }) if session == "1a2b"
        ));
        let send = Cli::try_parse_from([
            "hespa",
            "send",
            "coder",
            "more",
            "--session",
            "Release prep",
            "--steer",
        ])?;
        assert!(matches!(
            send.command,
            Some(Commands::Send {
                session: Some(ref s),
                steer: true,
                ..
            }) if s == "Release prep"
        ));
        let goal = Cli::try_parse_from(["hespa", "goal", "status", "coder"])?;
        assert!(matches!(
            goal.command,
            Some(Commands::Goal {
                action: GoalActionCmd::Status { ref session }
            }) if session == "coder"
        ));
        let help = Cli::try_parse_from(["hespa", "export", "--help"])
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(help.contains(SESSION_REF_HELP), "{help}");
        Ok(())
    }

    #[test]
    fn parses_worktree_session_commands() -> Result<()> {
        let diff = Cli::try_parse_from(["hespa", "--json", "diff", "coder/Refactor", "--stat"])?;
        assert!(diff.json);
        assert!(matches!(
            diff.command,
            Some(Commands::Diff { ref session, stat: true }) if session == "coder/Refactor"
        ));

        let merge = Cli::try_parse_from(["hespa", "merge", "1a2b", "--rebase", "--yes"])?;
        assert!(matches!(
            merge.command,
            Some(Commands::Merge { ref session, rebase: true, yes: true }) if session == "1a2b"
        ));
        let merge = Cli::try_parse_from(["hespa", "merge", "Refactor"])?;
        assert!(matches!(
            merge.command,
            Some(Commands::Merge {
                rebase: false,
                yes: false,
                ..
            })
        ));

        let discard = Cli::try_parse_from(["hespa", "discard", "Refactor", "-y"])?;
        assert!(matches!(
            discard.command,
            Some(Commands::Discard { yes: true, .. })
        ));

        let pr = Cli::try_parse_from([
            "hespa", "pr", "Refactor", "--title", "Fix auth", "--body", "Details",
        ])?;
        assert!(matches!(
            pr.command,
            Some(Commands::Pr {
                title: Some(ref t),
                body: Some(ref b),
                ..
            }) if t == "Fix auth" && b == "Details"
        ));
        assert!(matches!(
            Cli::try_parse_from(["hespa", "pr", "Refactor"])?.command,
            Some(Commands::Pr {
                title: None,
                body: None,
                ..
            })
        ));
        Ok(())
    }

    #[test]
    fn parses_rewind_follow_and_copy() -> Result<()> {
        let list = Cli::try_parse_from(["hespa", "rewind", "coder", "--list"])?;
        assert!(matches!(
            list.command,
            Some(Commands::Rewind {
                list: true,
                to: None,
                yes: false,
                ..
            })
        ));
        let to = Cli::try_parse_from(["hespa", "rewind", "coder", "--to", "2", "--yes"])?;
        assert!(matches!(
            to.command,
            Some(Commands::Rewind {
                to: Some(ref t),
                yes: true,
                ..
            }) if t == "2"
        ));
        assert!(Cli::try_parse_from(["hespa", "rewind", "coder", "--list", "--to", "1"]).is_err());

        let follow = Cli::try_parse_from(["hespa", "follow", "coder"])?;
        assert!(matches!(
            follow.command,
            Some(Commands::Follow { history, .. })
                if history == commands_session::DEFAULT_FOLLOW_HISTORY
        ));
        let follow = Cli::try_parse_from(["hespa", "follow", "coder", "--history", "0"])?;
        assert!(matches!(
            follow.command,
            Some(Commands::Follow { history: 0, .. })
        ));

        let copy = Cli::try_parse_from(["hespa", "copy", "coder", "--print"])?;
        assert!(matches!(
            copy.command,
            Some(Commands::Copy { ref session, print: true }) if session == "coder"
        ));
        assert!(Cli::try_parse_from(["hespa", "copy"]).is_err());
        Ok(())
    }
}
