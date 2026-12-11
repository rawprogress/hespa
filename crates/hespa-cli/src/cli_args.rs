use super::*;

#[derive(Debug, Parser)]
#[command(
    name = "hespa",
    version,
    about = "Open-source Rust agent harness around untouched Claude Code, Codex, Gemini, and Antigravity CLIs"
)]
pub(super) struct Cli {
    /// Override Hespa data directory (defaults to OS data dir).
    #[arg(long, global = true, env = "HESPA_DATA_DIR")]
    pub(super) data_dir: Option<PathBuf>,

    /// Path to the official `claude` binary.
    #[arg(long, global = true, env = "HESPA_CLAUDE_BIN")]
    pub(super) claude_bin: Option<String>,

    /// Path to the official `codex` binary.
    #[arg(long, global = true, env = "HESPA_CODEX_BIN")]
    pub(super) codex_bin: Option<String>,

    /// Path to the official `gemini` binary.
    #[arg(long, global = true, env = "HESPA_GEMINI_BIN")]
    pub(super) gemini_bin: Option<String>,

    /// Path to the optional Antigravity `agy` binary.
    #[arg(long, global = true, env = "HESPA_AGY_BIN")]
    pub(super) agy_bin: Option<String>,

    /// Theme for the TUI (`neutral`, `light`, or path to a TOML file).
    #[arg(long, global = true, env = "HESPA_THEME")]
    pub(super) theme: Option<String>,

    /// Override daemon WebSocket URL (e.g. `ws://127.0.0.1:7420/ws`).
    #[arg(long, global = true, env = "HESPA_URL")]
    pub(super) url: Option<String>,

    /// Emit machine-readable JSON output where supported.
    #[arg(long, global = true)]
    pub(super) json: bool,

    /// Run TUI offline with sample bots, worktrees, tool diffs, and Inbox items (bare `hespa`).
    #[arg(long)]
    pub(super) demo: bool,

    /// Skip the animated HESPA startup intro sequence (bare `hespa`).
    #[arg(long, env = "HESPA_NO_INTRO")]
    pub(super) no_intro: bool,

    /// Skip the automatic first-run setup wizard when no config exists yet (bare `hespa`).
    #[arg(long, env = "HESPA_NO_ONBOARD")]
    pub(super) no_onboard: bool,

    #[command(subcommand)]
    pub(super) command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
pub(super) enum Commands {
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
        /// UUID or unique id prefix. The files that change are shown before you confirm.
        #[arg(long)]
        to: Option<String>,

        /// Rewind to a message instead (its `#seq`, as shown by `hespa history`): restores
        /// the files to the checkpoint taken right after it (for your own message: just
        /// before its turn ran). The conversation itself is kept.
        #[arg(long, value_name = "SEQ", conflicts_with_all = ["to", "list"], value_parser = crate::commands_session::parse_message_seq)]
        message: Option<i64>,
        /// Undo the last restore: bring back the files from before it (optionally a
        /// specific `refs/hespa/rewind-backups/...` snapshot).
        #[arg(
            long,
            value_name = "REF",
            num_args = 0..=1,
            default_missing_value = "",
            conflicts_with_all = ["to", "list", "message"]
        )]
        undo: Option<String>,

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

    /// Print a page of a session's history, oldest first.
    ///
    /// Shows the newest `--limit` events before `--before`, the oldest after `--after`, or
    /// about `--limit` events around `--around`, plus the `--before` / `--after` values
    /// that load the neighbouring pages.
    History {
        #[arg(help = SESSION_REF_HELP)]
        session: String,

        /// Events per page.
        #[arg(long, default_value_t = commands_session::DEFAULT_HISTORY_LIMIT)]
        limit: u32,

        /// Only events older than this seq (default: the newest events).
        #[arg(long, conflicts_with_all = ["after", "around"])]
        before: Option<i64>,

        /// Only events newer than this seq.
        #[arg(long, conflicts_with = "around")]
        after: Option<i64>,

        /// Events around this seq (e.g. a search hit), half before and half from it on.
        #[arg(long)]
        around: Option<i64>,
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

    /// Data retention and database maintenance: show the last run or run it now.
    ///
    /// The daemon runs maintenance once a day (`[retention]` in config.toml). Pinned and
    /// open threads are never pruned; files in bot workspaces are never deleted.
    Maintenance {
        #[command(subcommand)]
        action: Option<MaintenanceAction>,
    },

    /// View the usage limits of every engine (windows, reset times), cache-hit ratio and
    /// per-bot cost stats.
    Quota {
        /// Fetch fresh limits first from engines that offer an official read call
        /// (Codex CLI, Antigravity CLI). Other engines report during turns.
        #[arg(long)]
        refresh: bool,
    },

    /// List the models of an OpenAI-compatible endpoint (for `--engine openai-compatible` bots).
    Models {
        #[command(subcommand)]
        action: commands::ModelsAction,
    },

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
        /// Permission mode of the starter bot: what it may do without asking you
        /// (`bypass` runs everything, the default; `accept-edits`, `manual`, `plan`, …).
        /// Asked interactively when omitted.
        #[arg(long, value_enum)]
        permissions: Option<crate::commands::CliPermissionMode>,
    },

    /// Live status of the channel bridges (Telegram, Discord, Slack, Matrix, Signal, Email)
    /// from the running daemon: state, account, allowlist, routes, outbound queue.
    /// `hespa channels send` sends a message to a connected chat now.
    Channels {
        #[command(subcommand)]
        action: Option<channels_cmd::ChannelsAction>,
    },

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

    /// Print a shell completion script to stdout.
    ///
    /// Examples: `hespa completions zsh > ~/.zfunc/_hespa`,
    /// `hespa completions fish > ~/.config/fish/completions/hespa.fish`,
    /// `source <(hespa completions bash)`.
    Completions {
        /// Shell to generate the script for.
        #[arg(value_enum)]
        shell: clap_complete::Shell,
    },

    /// Generate man pages: `hespa(1)` to stdout, or every page into `--out-dir`.
    ///
    /// `hespa man | man -l -` shows the top-level page; `--out-dir` writes `hespa.1` and
    /// one `hespa-<command>.1` page per subcommand (put the directory's parent on `MANPATH`).
    Man {
        /// Write `hespa.1` and all subcommand pages into this directory (created when missing).
        #[arg(long, value_name = "DIR")]
        out_dir: Option<PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
pub(super) enum MaintenanceAction {
    /// Show the retention settings, the last run and the database size (default).
    Status,
    /// Run maintenance now.
    Run {
        /// Only count what would be deleted.
        #[arg(long)]
        dry_run: bool,
        /// Also rewrite the whole database file (`VACUUM`) and switch it to incremental
        /// auto-vacuum. Other database access waits while it runs.
        #[arg(long, conflicts_with = "dry_run")]
        vacuum: bool,
    },
}

#[derive(Debug, Subcommand)]
pub(super) enum DaemonAction {
    Run,
    Start,
    Stop,
    Status,
}

#[derive(Debug, Subcommand)]
pub(super) enum ServiceAction {
    Install,
    Uninstall,
    Status,
}
