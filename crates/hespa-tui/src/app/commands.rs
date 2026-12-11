//! Command catalog, parsers, fuzzy command palette, and slash-command metadata.

use hespa_proto::{
    EngineKind, JobAction, JobDelivery, JobKind, LibraryItemKind, PermissionMode, ReasoningEffort,
    SandboxMode,
};

/// Selectable container sandbox modes cycled in Edit Bot modal.
pub const SANDBOX_MODE_CHOICES: &[SandboxMode] =
    &[SandboxMode::Off, SandboxMode::Docker, SandboxMode::Podman];

/// Antigravity profile settings cycled in the Edit Bot modal (`Bot::isolated_profile`):
/// follow `[engine.antigravity] isolated_profile`, isolated, shared.
pub const PROFILE_CHOICES: &[Option<bool>] = &[None, Some(true), Some(false)];

/// Edit Bot label of a [`PROFILE_CHOICES`] entry.
pub fn profile_choice_label(choice: Option<bool>) -> &'static str {
    match choice {
        None => "default (config)",
        Some(true) => "isolated (Hespa profile)",
        Some(false) => "shared (your agy profile)",
    }
}

/// Selectable CLI engines cycled in Onboarding, Create Bot, and Edit Bot modals.
pub const ENGINE_CHOICES: &[EngineKind] = &[
    EngineKind::ClaudeCode,
    EngineKind::Codex,
    EngineKind::Gemini,
    EngineKind::Antigravity,
    EngineKind::Acp,
];

/// Compact engine tag shown next to each bot in the sidebar.
pub const fn engine_short_tag(engine: EngineKind) -> &'static str {
    match engine {
        EngineKind::ClaudeCode => "claude",
        EngineKind::Codex => "codex",
        EngineKind::Gemini => "gemini",
        EngineKind::Antigravity => "agy",
        EngineKind::Acp => "acp",
    }
}

/// Crisp 2-word hint for each reasoning effort level.
pub const fn effort_hint(effort: ReasoningEffort) -> &'static str {
    match effort {
        ReasoningEffort::Default => "CLI default",
        ReasoningEffort::Low => "Fast, minimal",
        ReasoningEffort::Medium => "Balanced",
        ReasoningEffort::High => "Deep reasoning",
        ReasoningEffort::XHigh => "Extra deep",
        ReasoningEffort::Max => "Maximum budget",
    }
}

/// Selectable permission modes in `/mode` picker and `Shift+Tab` cycle.
pub const MODE_PICKER_CHOICES: &[PermissionMode] = &[
    PermissionMode::BypassPermissions,
    PermissionMode::AcceptEdits,
    PermissionMode::Plan,
    PermissionMode::Auto,
    PermissionMode::Manual,
];

/// Compact mode label shown in the live composer status strip.
pub const fn permission_short_label(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::BypassPermissions => "bypass",
        PermissionMode::AcceptEdits => "acceptEdits",
        PermissionMode::Plan => "plan",
        PermissionMode::Manual => "manual",
        PermissionMode::DontAsk => "dontAsk",
        PermissionMode::Auto => "auto",
    }
}

/// Crisp hint for each permission mode in `/mode` picker.
pub const fn permission_hint(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::BypassPermissions => "Auto-approve all tools",
        PermissionMode::AcceptEdits => "Auto-approve file edits",
        PermissionMode::Plan => "Read-only planning",
        PermissionMode::Manual => "Ask before every tool",
        PermissionMode::DontAsk => "Auto-deny prompts",
        PermissionMode::Auto => "Classifier approves safe actions (Claude Code)",
    }
}

/// Next permission mode in the `Shift+Tab` quick cycle.
pub const fn next_permission_mode(current: PermissionMode) -> PermissionMode {
    match current {
        PermissionMode::BypassPermissions => PermissionMode::AcceptEdits,
        PermissionMode::AcceptEdits => PermissionMode::Plan,
        // `auto` is picked explicitly (`/mode auto`); the quick cycle skips it.
        PermissionMode::Plan | PermissionMode::Auto => PermissionMode::Manual,
        PermissionMode::Manual | PermissionMode::DontAsk => PermissionMode::BypassPermissions,
    }
}

/// Parses a `/model <arg>` value into `Option<String>` (`None` = CLI default).
pub fn parse_model_arg(arg: &str) -> Option<String> {
    let trimmed = arg.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("default")
        || trimmed.eq_ignore_ascii_case("cli")
        || trimmed.eq_ignore_ascii_case("none")
        || trimmed.eq_ignore_ascii_case("reset")
    {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

/// Parses a `/effort <arg>` value into `Option<ReasoningEffort>`.
pub fn parse_effort_arg(arg: &str) -> Option<ReasoningEffort> {
    match arg.trim().to_ascii_lowercase().as_str() {
        "default" | "cli" | "none" | "reset" => Some(ReasoningEffort::Default),
        "low" => Some(ReasoningEffort::Low),
        "medium" | "med" => Some(ReasoningEffort::Medium),
        "high" => Some(ReasoningEffort::High),
        "xhigh" | "extra" => Some(ReasoningEffort::XHigh),
        "max" => Some(ReasoningEffort::Max),
        _ => None,
    }
}

/// Parses a `/mode <arg>` value into `Option<PermissionMode>`.
pub fn parse_permission_mode_arg(arg: &str) -> Option<PermissionMode> {
    match arg.trim().to_ascii_lowercase().as_str() {
        "bypass" | "bypasspermissions" | "bypass_permissions" => {
            Some(PermissionMode::BypassPermissions)
        }
        "acceptedits" | "accept_edits" | "edits" => Some(PermissionMode::AcceptEdits),
        "plan" => Some(PermissionMode::Plan),
        "manual" | "ask" => Some(PermissionMode::Manual),
        "dontask" | "dont_ask" => Some(PermissionMode::DontAsk),
        "auto" => Some(PermissionMode::Auto),
        _ => None,
    }
}

/// Selectable permission modes cycled in Create/Edit Bot modals.
pub const PERMISSION_CHOICES: &[PermissionMode] = &[
    PermissionMode::BypassPermissions,
    PermissionMode::Manual,
    PermissionMode::AcceptEdits,
    PermissionMode::Plan,
    PermissionMode::DontAsk,
    PermissionMode::Auto,
];

/// Focused permission choices used in Step 2 of Guided Onboarding.
pub const ONBOARDING_PERMISSION_CHOICES: &[PermissionMode] = &[
    PermissionMode::BypassPermissions,
    PermissionMode::Manual,
    PermissionMode::AcceptEdits,
];

/// Engine choice in the onboarding first-bot step: a CLI engine or an OpenAI-compatible
/// endpoint (which continues in the endpoint form for base URL, key and model).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnboardingEngine {
    Cli(EngineKind),
    Endpoint,
}

impl OnboardingEngine {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Cli(engine) => engine.display_name(),
            Self::Endpoint => "OpenAI-compatible endpoint",
        }
    }
}

/// Selectable job kinds cycled in the Create/Edit Routine wizard.
pub const JOB_KIND_CHOICES: &[JobKind] = &[
    JobKind::Cron,
    JobKind::Heartbeat,
    JobKind::Every,
    JobKind::FileWatch,
    JobKind::Webhook,
    JobKind::At,
    JobKind::FeedWatch,
    JobKind::CalendarWatch,
];

/// Selectable routine action kinds cycled in the Create/Edit Routine modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobActionChoice {
    BotPrompt,
    EvolveLayerA,
    EvolveLayerB,
    Backup,
    PlaybookQueue,
    EpicReport,
    Reminder,
    Digest,
    DigestSummary,
    MemoryReview,
}

impl JobActionChoice {
    pub const fn label(self) -> &'static str {
        match self {
            Self::BotPrompt => "Bot Prompt",
            Self::EvolveLayerA => "Evo-A · Skills",
            Self::EvolveLayerB => "Evo-B · Code Archive",
            Self::Backup => "Auto Backup",
            Self::PlaybookQueue => "Playbook Queue",
            Self::EpicReport => "Epic Report",
            Self::Reminder => "Reminder (fixed text)",
            Self::Digest => "Inbox Digest",
            Self::DigestSummary => "Inbox Digest · LLM summary",
            Self::MemoryReview => "Memory Review",
        }
    }

    /// Whether the prompt field (rather than the action argument) is edited.
    pub const fn uses_prompt(self) -> bool {
        matches!(
            self,
            Self::BotPrompt
                | Self::EvolveLayerA
                | Self::Reminder
                | Self::Digest
                | Self::DigestSummary
        )
    }

    pub const fn from_action(action: &JobAction) -> usize {
        match action {
            JobAction::BotPrompt => 0,
            JobAction::EvolveLayerA => 1,
            JobAction::EvolveLayerB { .. } => 2,
            JobAction::Backup { .. } => 3,
            JobAction::PlaybookQueue { .. } => 4,
            JobAction::EpicReport { .. } => 5,
            JobAction::Reminder => 6,
            JobAction::Digest { summarize: false } => 7,
            JobAction::Digest { summarize: true } => 8,
            JobAction::MemoryReview => 9,
        }
    }
}

/// Selectable routine action kinds in cycle order.
pub const JOB_ACTION_CHOICES: &[JobActionChoice] = &[
    JobActionChoice::BotPrompt,
    JobActionChoice::EvolveLayerA,
    JobActionChoice::EvolveLayerB,
    JobActionChoice::Backup,
    JobActionChoice::PlaybookQueue,
    JobActionChoice::EpicReport,
    JobActionChoice::Reminder,
    JobActionChoice::Digest,
    JobActionChoice::DigestSummary,
    JobActionChoice::MemoryReview,
];

/// `true` when the kind at `kind_idx` is a feed / calendar watch.
pub fn is_watch_kind_idx(kind_idx: usize) -> bool {
    JOB_KIND_CHOICES
        .get(kind_idx)
        .is_some_and(|k| matches!(k, JobKind::FeedWatch | JobKind::CalendarWatch))
}

fn action_idx_of(choice: JobActionChoice) -> usize {
    JOB_ACTION_CHOICES
        .iter()
        .position(|c| *c == choice)
        .unwrap_or(0)
}

/// Watch kinds accept only Bot Prompt and Reminder: toggles between the two.
pub fn next_watch_action_idx(action_idx: usize) -> usize {
    if JOB_ACTION_CHOICES.get(action_idx) == Some(&JobActionChoice::BotPrompt) {
        action_idx_of(JobActionChoice::Reminder)
    } else {
        action_idx_of(JobActionChoice::BotPrompt)
    }
}

/// Resets the action to Bot Prompt when the chosen kind cannot use it.
pub fn fit_action_to_kind(kind_idx: usize, action_idx: usize) -> usize {
    let fits = matches!(
        JOB_ACTION_CHOICES.get(action_idx),
        Some(JobActionChoice::BotPrompt | JobActionChoice::Reminder)
    );
    if is_watch_kind_idx(kind_idx) && !fits {
        action_idx_of(JobActionChoice::BotPrompt)
    } else {
        action_idx
    }
}

/// Selectable routine delivery policies in cycle order.
pub const JOB_DELIVERY_CHOICES: &[JobDelivery] = &[
    JobDelivery::InboxOnOutput,
    JobDelivery::InboxAlways,
    JobDelivery::ChannelPush,
    JobDelivery::Silent,
    JobDelivery::Digest,
];

/// Canonical names of the 5 built-in 1-click Routine presets.
pub const ROUTINE_PRESET_NAMES: &[&str] = &[
    "nightly-skill-evolution",
    "weekly-code-archive",
    "daily-auto-backup",
    "repo-ci-watcher",
    "morning-brief",
];

/// Selectable library item kinds cycled in the Create Library Item form.
pub const LIBRARY_KIND_CHOICES: &[LibraryItemKind] =
    &[LibraryItemKind::Skill, LibraryItemKind::Mcp];

/// Category section inside the structured `Ctrl+K` / `/menu` Main Menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuCategory {
    Workspace,
    Automation,
    Network,
    System,
}

impl MenuCategory {
    pub const fn title(self) -> &'static str {
        match self {
            Self::Workspace => "Workspace",
            Self::Automation => "Automation",
            Self::Network => "Network",
            Self::System => "System",
        }
    }
}

/// Action triggered from the structured Main Menu (`Ctrl+K` or `/menu`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandAction {
    OpenNeedsYou,
    OpenMission,
    SwitchBot,
    SwitchModel,
    SwitchEffort,
    SwitchMode,
    ToggleSendMode,
    NewBot,
    NewEndpointBot,
    EditBot,
    NewThread,
    WorktreeThread,
    WorktreeDiff,
    OpenCheckpoints,
    UndoRewind,
    OpenTasks,
    OpenToolOutput,
    MessageActions,
    EditLastMessage,
    ForkSession,
    SearchHistory,
    OpenMemory,
    OpenRooms,
    ViewJobs,
    NewReminder,
    OpenPostfach,
    OpenLibrary,
    OpenCatalog,
    OpenRecipes,
    OpenKnowledge,
    OpenAudit,
    OpenKanban,
    OpenPlaybooks,
    OpenEvolution,
    PlanEpic,
    EpicReport,
    EpicPlans,
    BoardSettings,
    OpenHooks,
    OpenConfigIssues,
    OpenMaintenance,
    OpenQuota,
    OpenHosts,
    OpenOnboarding,
    CopyLastReply,
    SendToChannel,
    ToggleTools,
    ToggleMouse,
    ToggleSidebar,
    ToggleTheme,
    ReplayIntro,
    OpenUpdates,
    PairDevice,
    OpenDevices,
    OpenChannels,
    OpenIdentities,
    OpenHub,
    ShowShortcuts,
    Quit,
}

/// Static descriptor for a Main Menu entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaletteCommand {
    pub category: MenuCategory,
    pub action: CommandAction,
    pub label: &'static str,
    pub shortcut: &'static str,
    pub keywords: &'static str,
}

/// Full categorized list of Main Menu actions.
/// Ordered to match the 2-column visual layout (Left: Workspace + Network, Right: Automation + System)
/// so pressing `↓` moves linearly down the left column then down the right column without zig-zagging.
pub const PALETTE_COMMANDS: &[PaletteCommand] = &[
    // Workspace (Left Column)
    PaletteCommand {
        category: MenuCategory::Workspace,
        action: CommandAction::OpenNeedsYou,
        label: "Needs You",
        shortcut: "Ctrl+R · /needs",
        keywords: "waiting attention permission question plan review blocked failed approve queue",
    },
    PaletteCommand {
        category: MenuCategory::Workspace,
        action: CommandAction::OpenMission,
        label: "Mission Control",
        shortcut: "Ctrl+X · /ps",
        keywords: "running active turns goals loops jobs tasks stop interrupt overview",
    },
    PaletteCommand {
        category: MenuCategory::Workspace,
        action: CommandAction::SwitchBot,
        label: "Switch Bot / Thread",
        shortcut: "Ctrl+T · /bots",
        keywords: "bot agent thread switch narrow sidebar",
    },
    PaletteCommand {
        category: MenuCategory::Workspace,
        action: CommandAction::SwitchModel,
        label: "Switch Model",
        shortcut: "Ctrl+L · /model",
        keywords: "model claude codex gemini agy antigravity default",
    },
    PaletteCommand {
        category: MenuCategory::Workspace,
        action: CommandAction::SwitchEffort,
        label: "Reasoning Effort",
        shortcut: "Ctrl+G · /effort",
        keywords: "effort reasoning thinking low medium high xhigh max",
    },
    PaletteCommand {
        category: MenuCategory::Workspace,
        action: CommandAction::SwitchMode,
        label: "Permission Mode",
        shortcut: "Shift+Tab · /mode",
        keywords: "mode permissions bypass acceptedits plan manual",
    },
    PaletteCommand {
        category: MenuCategory::Workspace,
        action: CommandAction::ToggleSendMode,
        label: "Toggle Queue / Steer",
        shortcut: "/steer · /queue",
        keywords: "queue steer send mode inbox mid-turn interrupt",
    },
    PaletteCommand {
        category: MenuCategory::Workspace,
        action: CommandAction::NewBot,
        label: "New Bot",
        shortcut: "Ctrl+N · /new",
        keywords: "create bot agent workspace engine",
    },
    PaletteCommand {
        category: MenuCategory::Workspace,
        action: CommandAction::EditBot,
        label: "Edit Bot",
        shortcut: "/edit",
        keywords: "settings engine persona model permissions",
    },
    PaletteCommand {
        category: MenuCategory::Workspace,
        action: CommandAction::NewThread,
        label: "New Thread",
        shortcut: "Ctrl+B · /thread",
        keywords: "branch topic session conversation",
    },
    PaletteCommand {
        category: MenuCategory::Workspace,
        action: CommandAction::WorktreeThread,
        label: "Parallel Worktree Thread",
        shortcut: "/worktree",
        keywords: "git worktree isolated parallel branch",
    },
    PaletteCommand {
        category: MenuCategory::Workspace,
        action: CommandAction::WorktreeDiff,
        label: "Worktree Diff",
        shortcut: "/diff",
        keywords: "git worktree diff merge discard changes",
    },
    PaletteCommand {
        category: MenuCategory::Workspace,
        action: CommandAction::OpenCheckpoints,
        label: "Rewind Checkpoint",
        shortcut: "/rewind",
        keywords: "git checkpoint restore rollback undo",
    },
    PaletteCommand {
        category: MenuCategory::Workspace,
        action: CommandAction::UndoRewind,
        label: "Undo Restore",
        shortcut: "/rewind undo",
        keywords: "git checkpoint rewind restore undo revert",
    },
    PaletteCommand {
        category: MenuCategory::Workspace,
        action: CommandAction::OpenTasks,
        label: "Background Tasks",
        shortcut: "/tasks",
        keywords: "subagents agents background tasks monitor shell running progress",
    },
    PaletteCommand {
        category: MenuCategory::Workspace,
        action: CommandAction::OpenToolOutput,
        label: "Full Tool Output",
        shortcut: "/output",
        keywords: "tool output result log pager diff full truncated more lines search copy",
    },
    PaletteCommand {
        category: MenuCategory::Workspace,
        action: CommandAction::MessageActions,
        label: "Message Actions…",
        shortcut: "m · /msg",
        keywords: "message copy fork from here rewind to here edit resend branch",
    },
    PaletteCommand {
        category: MenuCategory::Workspace,
        action: CommandAction::EditLastMessage,
        label: "Edit & Resend Last Message",
        shortcut: "/resend",
        keywords: "edit resend retry last message prompt correct",
    },
    PaletteCommand {
        category: MenuCategory::Workspace,
        action: CommandAction::ForkSession,
        label: "Fork Session",
        shortcut: "/fork",
        keywords: "duplicate clone branch session history",
    },
    PaletteCommand {
        category: MenuCategory::Workspace,
        action: CommandAction::SearchHistory,
        label: "Search History",
        shortcut: "Ctrl+F · /search",
        keywords: "find fts5 transcript messages",
    },
    // Network (Left Column)
    PaletteCommand {
        category: MenuCategory::Network,
        action: CommandAction::NewEndpointBot,
        label: "New Endpoint Bot (OpenAI-compatible)",
        shortcut: "/endpoint",
        keywords: "create bot openai compatible endpoint api key base url venice openrouter ollama lm studio vllm llama.cpp opencode models",
    },
    PaletteCommand {
        category: MenuCategory::System,
        action: CommandAction::OpenOnboarding,
        label: "Run Onboarding Again",
        shortcut: "/onboard",
        keywords: "onboarding setup wizard first run engines first bot",
    },
    PaletteCommand {
        category: MenuCategory::Network,
        action: CommandAction::OpenHosts,
        label: "Remote Tailscale Hosts",
        shortcut: "/hosts",
        keywords: "tailscale mesh peers federation remote bots stream",
    },
    PaletteCommand {
        category: MenuCategory::Network,
        action: CommandAction::PairDevice,
        label: "Pair a phone",
        shortcut: "/pair",
        keywords: "pair phone mobile qr code device login pwa tailscale",
    },
    PaletteCommand {
        category: MenuCategory::Network,
        action: CommandAction::OpenDevices,
        label: "Devices & notifications",
        shortcut: "/devices",
        keywords: "devices sessions sign out revoke web push ntfy notifications quiet hours phone",
    },
    PaletteCommand {
        category: MenuCategory::Network,
        action: CommandAction::OpenChannels,
        label: "Channels",
        shortcut: "/channels",
        keywords: "channels bridges status telegram discord slack matrix signal email mail chat",
    },
    PaletteCommand {
        category: MenuCategory::Network,
        action: CommandAction::OpenIdentities,
        label: "Linked chat identities",
        shortcut: "/identity",
        keywords: "identity link telegram discord slack same person continuity handoff",
    },
    PaletteCommand {
        category: MenuCategory::Network,
        action: CommandAction::OpenHub,
        label: "Hub (@bot@host)",
        shortcut: "/hub",
        keywords: "hub peers hosts mesh bot@host remote inbox peer tokens bridges telegram 409",
    },
    // Automation (Right Column)
    PaletteCommand {
        category: MenuCategory::Automation,
        action: CommandAction::OpenKanban,
        label: "Kanban Board",
        shortcut: "/kanban",
        keywords: "kanban tasks board dispatch worktree multi-agent",
    },
    PaletteCommand {
        category: MenuCategory::Automation,
        action: CommandAction::OpenHooks,
        label: "Event Hooks",
        shortcut: "/hooks",
        keywords: "hooks webhook shell automation tool_pre turn_end",
    },
    PaletteCommand {
        category: MenuCategory::Automation,
        action: CommandAction::OpenMemory,
        label: "Memory",
        shortcut: "/memory",
        keywords: "long-term memory remembered facts history recall confirm invalidate review export forget delete",
    },
    PaletteCommand {
        category: MenuCategory::Automation,
        action: CommandAction::OpenRooms,
        label: "War-Rooms (experimental)",
        shortcut: "/room",
        keywords: "multi-bot room group mention chat",
    },
    PaletteCommand {
        category: MenuCategory::Automation,
        action: CommandAction::ViewJobs,
        label: "Jobs & Heartbeats",
        shortcut: "/jobs",
        keywords: "cron heartbeat schedule webhook filewatch precheck",
    },
    PaletteCommand {
        category: MenuCategory::Automation,
        action: CommandAction::NewReminder,
        label: "Remind Me…",
        shortcut: "/remind",
        keywords: "reminder remind at later tomorrow alarm notify",
    },
    PaletteCommand {
        category: MenuCategory::Automation,
        action: CommandAction::OpenPostfach,
        label: "Inbox & Proposals",
        shortcut: "Ctrl+P · /inbox",
        keywords: "postfach digest proactive user.md approve",
    },
    PaletteCommand {
        category: MenuCategory::Automation,
        action: CommandAction::OpenLibrary,
        label: "Library",
        shortcut: "/library",
        keywords: "skills mcp playwright github templates assign",
    },
    PaletteCommand {
        category: MenuCategory::Automation,
        action: CommandAction::OpenCatalog,
        label: "MCP & Skill Catalog",
        shortcut: "/catalog",
        keywords: "catalog mcp github playwright calendar caldav mail imap obsidian home assistant",
    },
    PaletteCommand {
        category: MenuCategory::Automation,
        action: CommandAction::OpenRecipes,
        label: "Routine Recipes",
        shortcut: "/recipes",
        keywords: "recipes gallery briefing ci triage dependency audit pr review webhook server checks",
    },
    PaletteCommand {
        category: MenuCategory::Automation,
        action: CommandAction::OpenKnowledge,
        label: "Knowledge Base",
        shortcut: "/knowledge",
        keywords: "shared notes docs markdown fts5",
    },
    PaletteCommand {
        category: MenuCategory::Automation,
        action: CommandAction::OpenPlaybooks,
        label: "AI Playbooks (experimental)",
        shortcut: "/playbooks",
        keywords: "playbooks handbook guides observations media pdf video fts5 consult ingest",
    },
    PaletteCommand {
        category: MenuCategory::Automation,
        action: CommandAction::OpenEvolution,
        label: "Evolution (experimental)",
        shortcut: "/evolve",
        keywords: "evolve evolution rsi skills pareto archive dgm hgm friction self-improvement",
    },
    PaletteCommand {
        category: MenuCategory::Automation,
        action: CommandAction::PlanEpic,
        label: "Plan Epic DAG",
        shortcut: "/epic",
        keywords: "epic architect kanban dag decompose parallel worktree tasks",
    },
    PaletteCommand {
        category: MenuCategory::Automation,
        action: CommandAction::EpicReport,
        label: "Epic Report",
        shortcut: "/epic report",
        keywords: "epic report digest morning summary pr ci merge blockers kanban",
    },
    PaletteCommand {
        category: MenuCategory::Automation,
        action: CommandAction::EpicPlans,
        label: "Epic Plans",
        shortcut: "/epic plans",
        keywords: "epic plan plans approve reject approval pending architect dag planned",
    },
    PaletteCommand {
        category: MenuCategory::Automation,
        action: CommandAction::BoardSettings,
        label: "Board Ship Settings",
        shortcut: "/epic settings",
        keywords: "ship pr pull request auto-merge draft labels review rounds ci board settings",
    },
    PaletteCommand {
        category: MenuCategory::Automation,
        action: CommandAction::OpenAudit,
        label: "Audit Log",
        shortcut: "/audit",
        keywords: "audit trail live events tools permissions",
    },
    PaletteCommand {
        category: MenuCategory::Automation,
        action: CommandAction::OpenQuota,
        label: "Quota & Spend",
        shortcut: "/quota",
        keywords: "cost tokens cache utilization rate limit",
    },
    // System (Right Column)
    PaletteCommand {
        category: MenuCategory::System,
        action: CommandAction::OpenConfigIssues,
        label: "Config Problems",
        shortcut: "/config-issues",
        keywords: "config toml validate unknown key typo settings doctor warning schema",
    },
    PaletteCommand {
        category: MenuCategory::System,
        action: CommandAction::OpenMaintenance,
        label: "Maintenance & Retention",
        shortcut: "/maintenance",
        keywords: "retention prune cleanup vacuum database size disk history audit settings doctor",
    },
    PaletteCommand {
        category: MenuCategory::System,
        action: CommandAction::CopyLastReply,
        label: "Copy Last Reply",
        shortcut: "Ctrl+Y · /copy",
        keywords: "clipboard yank assistant text",
    },
    PaletteCommand {
        category: MenuCategory::System,
        action: CommandAction::SendToChannel,
        label: "Send to Channel…",
        shortcut: "/send",
        keywords: "telegram discord slack matrix signal email chat forward share reply",
    },
    PaletteCommand {
        category: MenuCategory::System,
        action: CommandAction::ToggleTools,
        label: "Toggle Tool Details",
        shortcut: "Ctrl+O",
        keywords: "expand collapse diff output",
    },
    PaletteCommand {
        category: MenuCategory::System,
        action: CommandAction::ToggleMouse,
        label: "Toggle Mouse",
        shortcut: "/mouse · Ctrl+M",
        keywords: "mouse capture drag select copy terminal native selection wheel scroll",
    },
    PaletteCommand {
        category: MenuCategory::System,
        action: CommandAction::ToggleSidebar,
        label: "Toggle Sidebar",
        shortcut: "Ctrl+\\",
        keywords: "hide show bots panel responsive",
    },
    PaletteCommand {
        category: MenuCategory::System,
        action: CommandAction::ToggleTheme,
        label: "Switch Theme",
        shortcut: "/theme",
        keywords: "theme neutral dark light color palette appearance",
    },
    PaletteCommand {
        category: MenuCategory::System,
        action: CommandAction::ReplayIntro,
        label: "Replay Intro Animation",
        shortcut: "/intro",
        keywords: "intro splash animation boot logo hespa motion",
    },
    PaletteCommand {
        category: MenuCategory::System,
        action: CommandAction::OpenUpdates,
        label: "Updates",
        shortcut: "/update",
        keywords: "update upgrade version release notes changelog whats new automatic self-update",
    },
    PaletteCommand {
        category: MenuCategory::System,
        action: CommandAction::ShowShortcuts,
        label: "Keybindings",
        shortcut: "F1 · /help",
        keywords: "shortcuts help commands",
    },
    PaletteCommand {
        category: MenuCategory::System,
        action: CommandAction::Quit,
        label: "Quit",
        shortcut: "Ctrl+Q",
        keywords: "exit close",
    },
];

/// Fuzzy-filters Main Menu commands by subsequence match and relevance score.
pub fn fuzzy_filter_commands(query: &str) -> Vec<&'static PaletteCommand> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return PALETTE_COMMANDS.iter().collect();
    }
    let needle = trimmed.to_ascii_lowercase();
    let mut scored: Vec<(i32, usize, &'static PaletteCommand)> = Vec::new();

    for (idx, cmd) in PALETTE_COMMANDS.iter().enumerate() {
        let label_lower = cmd.label.to_ascii_lowercase();
        let cat_lower = cmd.category.title().to_ascii_lowercase();
        let hay = format!(
            "{label_lower} {cat_lower} {} {}",
            cmd.keywords.to_ascii_lowercase(),
            cmd.shortcut.to_ascii_lowercase()
        );
        if let Some(score) = fuzzy_score(&label_lower, &needle) {
            scored.push((score + 50, idx, cmd));
        } else if let Some(score) = fuzzy_score(&hay, &needle) {
            scored.push((score, idx, cmd));
        }
    }

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, _, cmd)| cmd).collect()
}

fn fuzzy_score(haystack: &str, needle: &str) -> Option<i32> {
    if haystack == needle {
        return Some(200);
    }
    if haystack.starts_with(needle) {
        return Some(150);
    }
    if let Some(pos) = haystack.find(needle) {
        let boundary_bonus = if pos == 0 || !haystack.as_bytes()[pos - 1].is_ascii_alphanumeric() {
            30
        } else {
            0
        };
        return Some(100 + boundary_bonus - (pos as i32).min(40));
    }

    let h_chars: Vec<char> = haystack.chars().collect();
    let mut h_idx = 0usize;
    let mut score = 0i32;
    let mut prev_match: Option<usize> = None;

    for n_ch in needle.chars() {
        if n_ch.is_whitespace() {
            continue;
        }
        let mut found = None;
        while h_idx < h_chars.len() {
            if h_chars[h_idx] == n_ch {
                found = Some(h_idx);
                h_idx += 1;
                break;
            }
            h_idx += 1;
        }
        let pos = found?;
        score += 10;
        if let Some(prev) = prev_match
            && pos == prev + 1
        {
            score += 12;
        }
        if pos == 0 || !h_chars[pos - 1].is_ascii_alphanumeric() {
            score += 8;
        }
        prev_match = Some(pos);
    }

    Some(score)
}

/// Static descriptor for a live Slash-Command Autocomplete Popup entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlashCommandDef {
    pub name: &'static str,
    pub tooltip: &'static str,
    pub takes_arg: bool,
}

/// Ordered catalog of built-in TUI slash commands shown in the floating `/` popup.
pub const SLASH_COMMANDS: &[SlashCommandDef] = &[
    SlashCommandDef {
        name: "/model",
        tooltip: "Switch model",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/effort",
        tooltip: "Reasoning effort",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/mode",
        tooltip: "Permission mode",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/steer",
        tooltip: "Steer mode or /steer <msg>",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/queue",
        tooltip: "Queue mode or /queue <msg>",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/goal",
        tooltip: "Autonomous goal & gates",
        takes_arg: true,
    },
    SlashCommandDef {
        name: "/loop",
        tooltip: "Recurring session loop",
        takes_arg: true,
    },
    SlashCommandDef {
        name: "/btw",
        tooltip: "Side question (no interrupt)",
        takes_arg: true,
    },
    SlashCommandDef {
        name: "/bg",
        tooltip: "Run prompt in background",
        takes_arg: true,
    },
    SlashCommandDef {
        name: "/kanban",
        tooltip: "Multi-agent Kanban board",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/hooks",
        tooltip: "Shell & webhook hooks",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/config-issues",
        tooltip: "Config problems (unknown keys, newer version)",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/maintenance",
        tooltip: "Data retention & database maintenance",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/handoff",
        tooltip: "Send recap to Telegram/Discord/Slack",
        takes_arg: true,
    },
    SlashCommandDef {
        name: "/send",
        tooltip: "Send text (default: last reply) to a chat channel",
        takes_arg: true,
    },
    SlashCommandDef {
        name: "/save",
        tooltip: "Export transcript (redacted)",
        takes_arg: true,
    },
    SlashCommandDef {
        name: "/needs",
        tooltip: "Everything waiting for you",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/remind",
        tooltip: "Reminder: /remind <when> | <text>",
        takes_arg: true,
    },
    SlashCommandDef {
        name: "/ps",
        tooltip: "Mission Control: everything running",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/bots",
        tooltip: "Switch bot or thread",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/new",
        tooltip: "Create bot",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/endpoint",
        tooltip: "Create OpenAI-compatible endpoint bot",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/thread",
        tooltip: "New thread",
        takes_arg: true,
    },
    SlashCommandDef {
        name: "/worktree",
        tooltip: "Parallel git thread",
        takes_arg: true,
    },
    SlashCommandDef {
        name: "/fork",
        tooltip: "Fork session ([#seq] [title]: from a message)",
        takes_arg: true,
    },
    SlashCommandDef {
        name: "/msg",
        tooltip: "Message actions ([#seq]: copy · fork · rewind · edit)",
        takes_arg: true,
    },
    SlashCommandDef {
        name: "/resend",
        tooltip: "Edit & resend the last message",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/pin",
        tooltip: "Pin/unpin thread",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/archive",
        tooltip: "Archive/restore thread",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/rename",
        tooltip: "Rename active thread",
        takes_arg: true,
    },
    SlashCommandDef {
        name: "/delete",
        tooltip: "Delete active thread",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/memory",
        tooltip: "Remembered facts (review · export md|json · <query>)",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/remember",
        tooltip: "Save fact (<note> or s | p | o)",
        takes_arg: true,
    },
    SlashCommandDef {
        name: "/room",
        tooltip: "Multi-bot war-room (experimental)",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/audit",
        tooltip: "Live audit trail",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/rewind",
        tooltip: "Restore git checkpoint ([#seq]: to a message, undo: revert the last restore)",
        takes_arg: true,
    },
    SlashCommandDef {
        name: "/library",
        tooltip: "Skills & MCPs",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/catalog",
        tooltip: "Curated MCP & skill catalog",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/recipes",
        tooltip: "Ready-made routines for this bot",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/diff",
        tooltip: "Worktree full diff",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/merge",
        tooltip: "Merge worktree branch",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/discard",
        tooltip: "Discard worktree",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/inbox",
        tooltip: "Inbox digests, proposals & pairing",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/pairing",
        tooltip: "Channel DM pairing codes",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/pair",
        tooltip: "Pair a phone with the Web PWA (QR code)",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/devices",
        tooltip: "Signed-in devices & phone notifications",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/channels",
        tooltip: "Channel bridges: Telegram, Discord, Slack, Matrix, Signal, Email",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/identity",
        tooltip: "Link chat identities (link tg:1 slack:U2 | unlink tg:1)",
        takes_arg: true,
    },
    SlashCommandDef {
        name: "/hub",
        tooltip: "Hub: @bot@host requests, peers, bridges, peer tokens [bot@host message]",
        takes_arg: true,
    },
    SlashCommandDef {
        name: "/sandbox",
        tooltip: "Container sandbox (off|docker|podman)",
        takes_arg: true,
    },
    SlashCommandDef {
        name: "/jobs",
        tooltip: "Routines, schedules & run history",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/routines",
        tooltip: "Routines, schedules & run history",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/knowledge",
        tooltip: "Shared notes",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/hosts",
        tooltip: "Remote Tailscale hosts",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/onboard",
        tooltip: "Run the setup & onboarding wizard again",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/quota",
        tooltip: "Cost & quota stats",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/tasks",
        tooltip: "Subagents & background tasks",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/output",
        tooltip: "Full output of the selected / latest tool",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/image",
        tooltip: "Open latest tool image",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/edit",
        tooltip: "Bot settings",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/persona",
        tooltip: "Edit the persona · /persona overwrite rewrites hand-edited persona files",
        takes_arg: true,
    },
    SlashCommandDef {
        name: "/search",
        tooltip: "Search history",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/attach",
        tooltip: "Attach file, image or audio path (audio is transcribed)",
        takes_arg: true,
    },
    SlashCommandDef {
        name: "/paste",
        tooltip: "Paste file, image, or text",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/clear-attachments",
        tooltip: "Clear queued attachments",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/copy",
        tooltip: "Copy last reply",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/copy code",
        tooltip: "Copy last code block",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/theme",
        tooltip: "Switch theme (neutral | light)",
        takes_arg: true,
    },
    SlashCommandDef {
        name: "/mouse",
        tooltip: "Mouse capture: on | off | toggle (off = terminal's own selection)",
        takes_arg: true,
    },
    SlashCommandDef {
        name: "/intro",
        tooltip: "Replay the animated HESPA startup sequence",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/playbooks",
        tooltip: "Open multi-media AI Playbooks (experimental)",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/evolve",
        tooltip: "Self-improvement: skills & code archive (experimental)",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/playbook",
        tooltip: "Playbook CLI (init|search|ingest|synthesize|consult|queue) (experimental)",
        takes_arg: true,
    },
    SlashCommandDef {
        name: "/epic",
        tooltip: "Plan epic DAG · /epic plans|approve|reject|report|settings [board]",
        takes_arg: true,
    },
    SlashCommandDef {
        name: "/plans",
        tooltip: "Epic plans waiting for approval",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/update",
        tooltip: "Updates & release notes (check | now)",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/menu",
        tooltip: "Main menu",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/clear",
        tooltip: "Reset session context",
        takes_arg: false,
    },
    SlashCommandDef {
        name: "/help",
        tooltip: "Keybindings",
        takes_arg: false,
    },
];

/// Item rendered inside the floating `/` Slash-Command Autocomplete Popup
/// (combines Hespa harness commands and native Claude Code commands/skills).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlashPopupItem {
    pub name: String,
    pub tooltip: String,
    pub takes_arg: bool,
    pub from_engine: bool,
}

/// Core native Claude Code slash commands available immediately before the
/// first `SessionInit` arrives (replaced dynamically by Claude Code's live
/// `slash_commands` + skills list once a session initializes).
pub(crate) const DEFAULT_CLAUDE_COMMANDS: &[(&str, &str, bool)] = &[
    ("compact", "Compact conversation context", false),
    ("context", "Inspect context window usage", false),
    ("fast", "Toggle fast output mode", false),
    ("verify", "Verify changes and tests", false),
    ("code-review", "Review code changes", false),
    ("simplify", "Simplify recent code changes", false),
    ("debug", "Debug current issue", true),
    ("loop", "Run recurring prompt in session", true),
    ("schedule", "Schedule session prompt", true),
    ("init", "Initialize project CLAUDE.md", false),
    ("doctor", "Check Claude Code health", false),
    ("mcp", "Inspect connected MCP servers", false),
    ("agents", "Manage Claude subagents", false),
    ("cost", "Show session token cost", false),
    ("autocompact", "Configure auto-compaction", true),
    ("output-style", "Change Claude output style", true),
    ("deep-research", "Deep multi-source research", true),
];

/// Dynamically filters built-in Hespa slash commands as the user types `/`, `/th`, `/wo`, etc.
/// Returns an empty list for unrecognized commands (e.g. `/compact`) so engine-native
/// slash commands pass straight through without popup interference.
pub fn filter_slash_commands(input: &str) -> Vec<&'static SlashCommandDef> {
    if !input.starts_with('/') || input.contains('\n') {
        return Vec::new();
    }
    let needle = input.to_ascii_lowercase();
    if needle.contains(' ') && !SLASH_COMMANDS.iter().any(|c| c.name.starts_with(&needle)) {
        return Vec::new();
    }
    if needle == "/" {
        return SLASH_COMMANDS.iter().collect();
    }
    let bare = needle.trim_start_matches('/');
    let mut scored: Vec<(i32, usize, &'static SlashCommandDef)> = Vec::new();
    for (idx, cmd) in SLASH_COMMANDS.iter().enumerate() {
        let name_bare = cmd.name.trim_start_matches('/');
        if cmd.name == needle {
            scored.push((300, idx, cmd));
        } else if name_bare.starts_with(bare) {
            scored.push((200, idx, cmd));
        } else if !needle.contains(' ') && name_bare.contains(bare) {
            scored.push((120, idx, cmd));
        }
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, _, cmd)| cmd).collect()
}

/// Built-in TUI slash command parsed from the composer.
/// Any unrecognized `/cmd` (such as `/compact` or `/verify`) returns `None` and
/// is sent straight through to the active CLI engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlashCommand {
    Model(String),
    Effort(String),
    Mode(String),
    Steer(String),
    Queue(String),
    Goal(String),
    Loop(String),
    Btw(String),
    Background(String),
    Handoff(String),
    /// `/send <target> [text]`: send text (default: the last reply) to a chat channel.
    Send(String),
    Save(String),
    Kanban,
    Playbooks(String),
    Evolution,
    Epic(String),
    /// `/epic report [board]`: epic digest (`None` = current board filter).
    EpicReport(Option<String>),
    /// `/epic settings [board]`: per-board ship settings (`None` = active board).
    BoardSettings(Option<String>),
    /// `/epic plans` (`/plans`): epic plans waiting for approval.
    EpicPlans,
    /// `/epic approve [board]`: approve a board's pending plan (`None` = current plan).
    EpicApprove(Option<String>),
    /// `/epic reject [board] [feedback]`: reject a plan (raw rest, board resolved later).
    EpicReject(Option<String>),
    Hooks,
    ConfigIssues,
    Maintenance,
    Bots,
    NewBot,
    NewEndpointBot,
    NewThread(String),
    WorktreeThread(String),
    ForkSession(String),
    /// `/msg [#seq]`: actions for a message (default: the newest).
    MessageActions(Option<i64>),
    /// `/resend`: put the last user message back into the composer.
    EditLastMessage,
    PinSession,
    ArchiveSession,
    RenameSession(String),
    DeleteSession,
    Memory(String),
    Remember(String),
    Room,
    Audit,
    /// `/rewind [#seq]`: the checkpoint list, or "Rewind to here" for a message.
    Rewind(Option<i64>),
    /// `/rewind undo`: undo the last checkpoint restore.
    RewindUndo,
    Library,
    Catalog,
    Recipes,
    Diff,
    Merge,
    Discard,
    Inbox,
    NeedsYou,
    Mission,
    Pairing,
    Sandbox(String),
    Jobs,
    Remind(String),
    Knowledge(String),
    Hosts,
    Onboard,
    Quota,
    Tasks,
    OpenImage,
    ToolOutput,
    EditBot,
    /// `/persona`: opens Edit Bot; `/persona overwrite` forces the persona into
    /// hand-edited persona files.
    Persona(String),
    Search(String),
    Attach(String),
    Paste,
    ClearAttachments,
    Copy,
    CopyCode,
    Theme(String),
    Mouse(String),
    Intro,
    Update(String),
    Hub(String),
    PairDevice,
    Devices,
    Channels,
    Identity(String),
    Menu,
    Clear,
    Help,
}

/// Parses a built-in Hespa TUI slash command from composer text.
pub fn parse_slash_command(input: &str) -> Option<SlashCommand> {
    let trimmed = input.trim();
    if !trimmed.starts_with('/') {
        return None;
    }
    let mut parts = trimmed.splitn(2, char::is_whitespace);
    let cmd = parts.next()?.to_ascii_lowercase();
    let arg = parts.next().map_or("", str::trim).to_owned();

    match cmd.as_str() {
        "/model" => Some(SlashCommand::Model(arg)),
        "/effort" => Some(SlashCommand::Effort(arg)),
        "/mode" => Some(SlashCommand::Mode(arg)),
        "/steer" => Some(SlashCommand::Steer(arg)),
        "/queue" => Some(SlashCommand::Queue(arg)),
        "/goal" => Some(SlashCommand::Goal(arg)),
        "/loop" => Some(SlashCommand::Loop(arg)),
        "/btw" => Some(SlashCommand::Btw(arg)),
        "/bg" => Some(SlashCommand::Background(arg)),
        "/handoff" => Some(SlashCommand::Handoff(arg)),
        "/send" => Some(SlashCommand::Send(arg)),
        "/save" => Some(SlashCommand::Save(arg)),
        "/kanban" => Some(SlashCommand::Kanban),
        "/playbooks" | "/playbook" => Some(SlashCommand::Playbooks(arg)),
        "/evolve" | "/evolution" => Some(SlashCommand::Evolution),
        "/epic" => Some(parse_epic_arg(arg)),
        "/plans" => Some(SlashCommand::EpicPlans),
        "/hooks" | "/hook" => Some(SlashCommand::Hooks),
        "/config-issues" | "/config-check" => Some(SlashCommand::ConfigIssues),
        "/maintenance" | "/retention" => Some(SlashCommand::Maintenance),
        "/bots" | "/bot" => Some(SlashCommand::Bots),
        "/new" if arg.eq_ignore_ascii_case("endpoint") => Some(SlashCommand::NewEndpointBot),
        "/new" => Some(SlashCommand::NewBot),
        "/endpoint" => Some(SlashCommand::NewEndpointBot),
        "/thread" => Some(SlashCommand::NewThread(arg)),
        "/worktree" => Some(SlashCommand::WorktreeThread(arg)),
        "/fork" => Some(SlashCommand::ForkSession(arg)),
        "/msg" | "/message" => Some(SlashCommand::MessageActions(parse_message_ref(&arg))),
        "/resend" => Some(SlashCommand::EditLastMessage),
        "/pin" => Some(SlashCommand::PinSession),
        "/archive" => Some(SlashCommand::ArchiveSession),
        "/rename" => Some(SlashCommand::RenameSession(arg)),
        "/delete" => Some(SlashCommand::DeleteSession),
        "/memory" => Some(SlashCommand::Memory(arg)),
        "/remember" => Some(SlashCommand::Remember(arg)),
        "/room" | "/rooms" => Some(SlashCommand::Room),
        "/audit" => Some(SlashCommand::Audit),
        "/rewind" if arg.eq_ignore_ascii_case("undo") => Some(SlashCommand::RewindUndo),
        "/rewind" => Some(SlashCommand::Rewind(parse_message_ref(&arg))),
        "/library" => Some(SlashCommand::Library),
        "/catalog" => Some(SlashCommand::Catalog),
        "/recipes" | "/gallery" => Some(SlashCommand::Recipes),
        "/diff" => Some(SlashCommand::Diff),
        "/merge" => Some(SlashCommand::Merge),
        "/discard" => Some(SlashCommand::Discard),
        "/inbox" => Some(SlashCommand::Inbox),
        "/needs" | "/needs-you" => Some(SlashCommand::NeedsYou),
        "/ps" | "/running" | "/mission" => Some(SlashCommand::Mission),
        "/pairing" => Some(SlashCommand::Pairing),
        "/pair" => Some(SlashCommand::PairDevice),
        "/devices" | "/phone" => Some(SlashCommand::Devices),
        "/channels" | "/channel" => Some(SlashCommand::Channels),
        "/identity" | "/identities" => Some(SlashCommand::Identity(arg)),
        "/hub" => Some(SlashCommand::Hub(arg)),
        "/sandbox" => Some(SlashCommand::Sandbox(arg)),
        "/jobs" | "/routines" | "/routine" => Some(SlashCommand::Jobs),
        "/remind" | "/reminder" => Some(SlashCommand::Remind(arg)),
        "/knowledge" => Some(SlashCommand::Knowledge(arg)),
        "/hosts" => Some(SlashCommand::Hosts),
        "/onboard" | "/setup" => Some(SlashCommand::Onboard),
        "/quota" => Some(SlashCommand::Quota),
        "/tasks" => Some(SlashCommand::Tasks),
        "/image" => Some(SlashCommand::OpenImage),
        "/output" => Some(SlashCommand::ToolOutput),
        "/edit" => Some(SlashCommand::EditBot),
        "/persona" => Some(SlashCommand::Persona(arg)),
        "/search" => Some(SlashCommand::Search(arg)),
        "/attach" => Some(SlashCommand::Attach(arg)),
        "/paste" => Some(SlashCommand::Paste),
        "/clear-attachments" => Some(SlashCommand::ClearAttachments),
        "/copy" => {
            if arg.eq_ignore_ascii_case("code") {
                Some(SlashCommand::CopyCode)
            } else {
                Some(SlashCommand::Copy)
            }
        }
        "/theme" => Some(SlashCommand::Theme(arg)),
        "/mouse" => Some(SlashCommand::Mouse(arg)),
        "/intro" => Some(SlashCommand::Intro),
        "/update" | "/updates" | "/upgrade" => Some(SlashCommand::Update(arg)),
        "/menu" => Some(SlashCommand::Menu),
        "/clear" => Some(SlashCommand::Clear),
        "/help" => Some(SlashCommand::Help),
        _ => None,
    }
}

/// Splits `/epic` into `report [board]`, `settings [board]`, `plans`, `approve [board]`,
/// `reject [board] [feedback]`, or a plain epic spec.
fn parse_epic_arg(arg: String) -> SlashCommand {
    let mut parts = arg.splitn(2, char::is_whitespace);
    let first = parts.next().unwrap_or_default().to_ascii_lowercase();
    let rest = parts
        .next()
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .map(str::to_owned);
    match first.as_str() {
        "report" | "digest" => SlashCommand::EpicReport(rest),
        "settings" | "config" => SlashCommand::BoardSettings(rest),
        "plans" => SlashCommand::EpicPlans,
        "approve" => SlashCommand::EpicApprove(rest),
        "reject" => SlashCommand::EpicReject(rest),
        _ => SlashCommand::Epic(arg),
    }
}

/// Parses a `/remember` argument into `(subject, predicate, object)`.
///
/// Supports:
/// - Structured triple: `<subject> | <predicate> | <object>`
/// - Natural free-text note (no `|`): `("user", "note", <free text>)`
pub fn parse_remember_arg(arg: &str) -> Option<(String, String, String)> {
    let trimmed = arg.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.contains('|') {
        let mut parts = trimmed.splitn(3, '|').map(str::trim);
        let subject = parts.next()?;
        let predicate = parts.next()?;
        let object = parts.next()?;
        if subject.is_empty() || predicate.is_empty() || object.is_empty() {
            return None;
        }
        return Some((subject.to_owned(), predicate.to_owned(), object.to_owned()));
    }
    Some(("user".to_owned(), "note".to_owned(), trimmed.to_owned()))
}

/// Parses a message reference (`#42` or `42`) at the start of a slash-command argument.
pub fn parse_message_ref(arg: &str) -> Option<i64> {
    arg.split_whitespace()
        .next()
        .map(|t| t.trim_start_matches('#'))
        .and_then(|t| t.parse::<i64>().ok())
        .filter(|seq| *seq > 0)
}

/// Splits `/fork` arguments into an optional `#seq` and the title.
pub fn parse_fork_arg(arg: &str) -> (Option<i64>, String) {
    let trimmed = arg.trim();
    match trimmed.split_once(char::is_whitespace) {
        Some((first, rest)) if first.starts_with('#') => match parse_message_ref(first) {
            Some(seq) => (Some(seq), rest.trim().to_owned()),
            None => (None, trimmed.to_owned()),
        },
        None if trimmed.starts_with('#') => match parse_message_ref(trimmed) {
            Some(seq) => (Some(seq), String::new()),
            None => (None, trimmed.to_owned()),
        },
        _ => (None, trimmed.to_owned()),
    }
}
