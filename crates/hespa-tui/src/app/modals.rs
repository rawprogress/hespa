//! Focus targets, navigation tabs, hit-test targets, and modal state enums.

use hespa_proto::{EngineKind, HookEvent, KanbanStatus};
use ratatui::layout::Rect;
use uuid::Uuid;

/// Which pane currently owns keyboard navigation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Sidebar,
    Chat,
    Composer,
    /// The prompt bar above the composer (permission / question / plan). Single-letter
    /// shortcuts (`y` / `a` / `n` / `o`) only act while it has focus, so typing in the
    /// composer can never answer a prompt by accident.
    Prompt,
}

/// Top-bar clickable Quick-Nav destinations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopNavTab {
    Chat,
    NeedsYou,
    Mission,
    Kanban,
    Playbooks,
    Memory,
    Rooms,
    Jobs,
    Inbox,
    Audit,
    Hooks,
    Hosts,
    Evolution,
}

impl TopNavTab {
    pub const ALL: &[Self] = &[
        Self::Chat,
        Self::NeedsYou,
        Self::Mission,
        Self::Kanban,
        Self::Playbooks,
        Self::Memory,
        Self::Rooms,
        Self::Jobs,
        Self::Inbox,
        Self::Audit,
        Self::Hooks,
        Self::Hosts,
        Self::Evolution,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Chat => "Chat",
            Self::NeedsYou => "Needs you",
            Self::Mission => "Running",
            Self::Kanban => "Kanban",
            Self::Playbooks => "Playbooks",
            Self::Memory => "Memory",
            Self::Rooms => "Rooms",
            Self::Jobs => "Jobs",
            Self::Inbox => "Inbox",
            Self::Audit => "Audit",
            Self::Hooks => "Hooks",
            Self::Hosts => "Hosts",
            Self::Evolution => "Evolution",
        }
    }
}

/// Recorded screen bounds for a clickable workspace navigation item
/// (rendered in the Sidebar Workspace Dock, or in the header when narrow).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NavPillHit {
    pub rect: Rect,
    pub tab: TopNavTab,
}

impl NavPillHit {
    /// Returns `true` if terminal cell `(col, row)` falls inside this navigation hit target.
    pub const fn contains(&self, col: u16, row: u16) -> bool {
        self.rect.width > 0
            && self.rect.height > 0
            && col >= self.rect.x
            && col < self.rect.x.saturating_add(self.rect.width)
            && row >= self.rect.y
            && row < self.rect.y.saturating_add(self.rect.height)
    }
}

/// Quick actions rendered in a clean empty-chat workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmptyChatAction {
    NewBot,
    Onboarding,
    NewThread,
    WorktreeThread,
    SwitchModel,
    OpenKanban,
    SetGoal,
    OpenMemory,
    OpenRooms,
    OpenJobs,
}

/// Interactive row target inside the Chat viewport for exact click hit-testing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatRowTarget {
    ToolCard(String),
    /// "+N more lines" row under a truncated tool card: opens the full-output pager.
    ToolOutput(String),
    ThoughtBlock(i64),
    /// "+N more lines" row under a truncated thought: opens it in the pager.
    ThoughtOutput(i64),
    EmptyAction(EmptyChatAction),
    Deliverable(String),
    CodeBlock(usize),
    /// Row `row` of the rows reserved for an image thumbnail, drawn `indent` cells into the
    /// text column. A click opens the image viewer.
    ImageThumb {
        key: String,
        row: u16,
        indent: u16,
    },
    /// Caption (or, without thumbnails, the only line) of an image: opens the viewer.
    Image(String),
}

/// Dismissible side-question overlay rendered for `/btw` without interrupting the active stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BtwOverlay {
    pub question: String,
    pub answer: String,
    pub error: Option<String>,
}

/// Active text-entry mode inside `KanbanModalMode::Detail`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KanbanDetailInputMode {
    None,
    Comment,
    ReplyAndResume,
    /// Review verdict `changes`: each non-empty line becomes one finding.
    RequestChanges,
}

/// Sub-view inside the Multi-Agent Kanban modal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KanbanModalMode {
    Browse,
    Detail {
        task_id: Uuid,
        comment_input: String,
        input_mode: KanbanDetailInputMode,
        scroll: u16,
    },
    Create {
        title: String,
        body: String,
        /// `0` = unassigned, `1..=bots.len()` = bot at index `assignee_idx - 1`.
        assignee_idx: usize,
        /// `0` = no cross-engine reviewer, `1..=bots.len()` = reviewer bot at `reviewer_idx - 1`.
        reviewer_idx: usize,
        worktree: bool,
        goal_mode: bool,
        quality_gate_cmd: String,
        field: usize,
    },
    PlanEpic {
        spec: String,
        coder_idx: usize,
        reviewer_idx: usize,
        /// Index into `KANBAN_SHIP_CHOICES` (`0` = inherit).
        ship_idx: usize,
        /// Index into `KANBAN_TRI_BOOL_CHOICES` (`0` = inherit).
        auto_merge_idx: usize,
        /// Index into `KANBAN_TRI_BOOL_CHOICES` (`0` = inherit): start without plan approval.
        auto_approve_idx: usize,
        field: usize,
    },
    /// Per-board ship pipeline overrides (blank / `inherit` falls back to `.hespa.toml`).
    BoardSettings {
        board: String,
        /// Index into `KANBAN_SHIP_CHOICES`.
        ship_idx: usize,
        /// Index into `KANBAN_TRI_BOOL_CHOICES`.
        auto_merge_idx: usize,
        /// Index into `KANBAN_TRI_BOOL_CHOICES`.
        draft_idx: usize,
        /// Comma-separated PR labels (blank = inherit).
        labels: String,
        /// Blank = inherit, `0` = never escalate.
        max_review_rounds: String,
        /// Blank = inherit, `0` = never escalate.
        max_ci_fix_rounds: String,
        /// Index into `KANBAN_TRI_BOOL_CHOICES`: start epic plans without approval.
        auto_approve_plan_idx: usize,
        /// Blank = inherit (2), `0` = never resolve conflicts automatically.
        max_conflict_rounds: String,
        /// Index into `KANBAN_INTEGRITY_CHOICES`.
        integrity_idx: usize,
        field: usize,
    },
    /// Epic plans (`/epic plans`): approve or reject the architect's DAGs.
    Plans {
        selected: usize,
    },
    /// Reject an epic plan: feedback makes the architect re-plan, blank discards the plan.
    RejectPlan {
        board: String,
        feedback: String,
        /// Return to the plans list (instead of the board) afterwards.
        back_to_plans: bool,
    },
    /// Read-only, scrollable epic report digest (`AppState::kanban_epic_report`).
    EpicReport {
        board: Option<String>,
        scroll: u16,
    },
    Edit {
        task_id: Uuid,
        title: String,
        body: String,
        /// `0` = unassigned, `1..=bots.len()` = bot at index `assignee_idx - 1`.
        assignee_idx: usize,
        /// `0` = none, `1..=bots.len()` = reviewer bot at `reviewer_idx - 1`.
        reviewer_idx: usize,
        status_idx: usize,
        field: usize,
    },
    Contract {
        task_id: Uuid,
        input: String,
    },
}

/// Active tab inside the native Multi-Media AI Playbooks modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybookModalTab {
    Handbook,
    Guides,
    Observations,
    Search,
    Ingest,
}

impl PlaybookModalTab {
    pub const ALL: &[Self] = &[
        Self::Handbook,
        Self::Guides,
        Self::Observations,
        Self::Search,
        Self::Ingest,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Handbook => "1 Handbook",
            Self::Guides => "2 Guides",
            Self::Observations => "3 Observations",
            Self::Search => "4 Search/Consult",
            Self::Ingest => "5 Ingest/Queue",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Handbook => Self::Guides,
            Self::Guides => Self::Observations,
            Self::Observations => Self::Search,
            Self::Search => Self::Ingest,
            Self::Ingest => Self::Handbook,
        }
    }

    pub const fn prev(self) -> Self {
        match self {
            Self::Handbook => Self::Ingest,
            Self::Guides => Self::Handbook,
            Self::Observations => Self::Guides,
            Self::Search => Self::Observations,
            Self::Ingest => Self::Search,
        }
    }
}

/// Sub-view / input overlay inside `Modal::Playbooks`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlaybookModalMode {
    Browse,
    Reader {
        rel_path: String,
        scroll: u16,
    },
    NewPlaybook {
        name: String,
    },
    SearchInput {
        query: String,
        consult_mode: bool,
    },
    IngestInput {
        target: String,
        text_only: bool,
        queue_only: bool,
    },
    ContributeInput {
        title: String,
        tags: String,
        stack: String,
        body: String,
        field: usize,
    },
}

/// Active tab inside the Hespa Evolution (Scientific RSI) modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvolutionTab {
    Skills,
    Archive,
    Friction,
}

impl EvolutionTab {
    pub const ALL: &[Self] = &[Self::Skills, Self::Archive, Self::Friction];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Skills => "1 Skills & Context",
            Self::Archive => "2 Code Archive",
            Self::Friction => "3 Friction Traces",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Skills => Self::Archive,
            Self::Archive => Self::Friction,
            Self::Friction => Self::Skills,
        }
    }

    pub const fn prev(self) -> Self {
        match self {
            Self::Skills => Self::Friction,
            Self::Archive => Self::Skills,
            Self::Friction => Self::Archive,
        }
    }
}

/// Sub-view inside the Event-Hooks & Outbound Webhooks modal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HooksModalMode {
    Browse,
    Create {
        name: String,
        is_webhook: bool,
        command_or_url: String,
        secret_env: String,
        events: Vec<HookEvent>,
        event_cursor: usize,
        field: usize,
        /// Shell `tool_pre` hooks only: let the tool call continue when the hook itself
        /// fails (default: deny).
        fail_open: bool,
    },
}

/// Flattened navigable entry in the Bot & Thread sidebar tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidebarEntry {
    BotHeader {
        bot_id: Uuid,
        bot_idx: usize,
    },
    SessionRow {
        bot_id: Uuid,
        session_id: Uuid,
        in_kanban_group: bool,
    },
    KanbanGroup {
        bot_id: Uuid,
        count: usize,
        unread: u32,
        running: usize,
        expanded: bool,
    },
    ArchiveGroup {
        bot_id: Uuid,
        count: usize,
        expanded: bool,
    },
}

/// Navigable entry inside the Inbox (Pairing Requests, Postfach & Proposals) overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InboxEntry {
    Pairing(String),
    Proposal(Uuid),
    Digest(Uuid),
}

/// Sub-view inside the Scheduled Jobs modal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobsModalMode {
    Browse,
    Scratchpad {
        job_id: Uuid,
        job_name: String,
        content: String,
        loading: bool,
    },
}

/// Sub-view inside the Remote Tailscale Hosts modal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostsModalMode {
    Browse,
    AddHost {
        name: String,
        ws_url: String,
        tailscale_name: String,
        auth_token_env: String,
        field: usize,
    },
    SetAuth {
        host_id: Uuid,
        host_name: String,
        auth_token_env: String,
    },
    SendMessage {
        host_name: String,
        bot_name: String,
        text: String,
        field: usize,
    },
}

/// Flattened navigable row inside `Modal::Hosts` Browse view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostBrowseRow {
    Peer(usize),
    RemoteBot { peer_idx: usize, bot_idx: usize },
}

/// Sub-view inside the Cognitive Memory modal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoryModalMode {
    Browse,
    Filter,
    History {
        subject: String,
        scroll: u16,
    },
    /// `a`: a new fact. `scope` is the bot it belongs to (`None` = shared across all
    /// bots, the default); field 3 cycles it with ←/→ or Space.
    Remember {
        subject: String,
        predicate: String,
        object: String,
        field: usize,
        scope: Option<uuid::Uuid>,
    },
    /// Contradicting, low-confidence and stale facts (`R`).
    Review {
        selected: usize,
    },
    /// Confirmation before a permanent delete (`D`): `y` deletes, anything else cancels.
    ConfirmForget {
        fact_id: uuid::Uuid,
        label: String,
        from_review: bool,
    },
}

/// Sub-view inside the Shared Knowledge modal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KnowledgeModalMode {
    Browse,
    Filter,
    /// `n` (new, `original: None`) or `e` (edit `original`).
    Edit {
        name: String,
        content: String,
        field: usize,
        original: Option<String>,
    },
}

/// Sub-view inside the War-Rooms modal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoomsModalMode {
    Chat,
    Create {
        name: String,
        selected_bots: Vec<Uuid>,
        bot_cursor: usize,
        focus_bots: bool,
    },
}

/// Sub-view inside the Skill & MCP Library modal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LibraryModalMode {
    Browse,
    Create {
        kind_idx: usize,
        name: String,
        description: String,
        content: String,
        field: usize,
    },
    Install {
        source_url: String,
        pinned_sha: String,
        field: usize,
    },
    /// Curated catalog of well-known MCP servers / skills with availability status.
    Catalog {
        selected: usize,
    },
}

/// Inline 1-line reject-with-reason draft triggered by pressing `n` on a pending permission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionRejectDraft {
    pub session_id: Uuid,
    pub request_id: String,
    pub reason: String,
}

/// Modal dialogs rendered on top of the main workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Modal {
    None,
    /// Clean 2-step guided onboarding shown when 0 bots exist.
    Onboarding {
        /// 0 = Step 1 (Engines), 1 = Step 2 (First Bot)
        step: u8,
        name: String,
        workspace: String,
        workspace_custom: bool,
        engine_idx: usize,
        perm_idx: usize,
        field: usize,
    },
    CreateBot {
        name: String,
        workspace: String,
        workspace_custom: bool,
        engine_idx: usize,
        persona: String,
        model_idx: usize,
        perm_idx: usize,
        /// ACP agent for the `ACP agent` engine: a preset name (cycled with ←/→) or a
        /// custom command line such as `opencode acp`.
        acp_agent: String,
        field: usize,
    },
    EditBot {
        bot_id: Uuid,
        bot_name: String,
        original_engine: EngineKind,
        engine_idx: usize,
        persona: String,
        model_idx: usize,
        model_touched: bool,
        original_model: Option<String>,
        effort_idx: usize,
        perm_idx: usize,
        sandbox_idx: usize,
        sandbox_network_none: bool,
        sandbox_image: Option<String>,
        /// ACP agent preset name or command line (see `CreateBot::acp_agent`).
        acp_agent: String,
        /// Index into `PROFILE_CHOICES` (Antigravity engine only).
        profile_idx: usize,
        field: usize,
    },
    ModelPicker {
        selected: usize,
        custom: String,
    },
    /// Create or edit an OpenAI-compatible endpoint bot (runs on OpenCode).
    EndpointBot(Box<super::EndpointBotForm>),
    /// Searchable runtime model switch for an endpoint bot (`/model`).
    EndpointModels {
        bot_id: Uuid,
        picker: super::EndpointPicker,
    },
    EffortPicker {
        selected: usize,
    },
    ModePicker {
        selected: usize,
    },
    CreateThread {
        title: String,
        worktree: bool,
    },
    ForkSession {
        title: String,
    },
    /// Actions for one chat message (`m` in the chat pane, `/msg`).
    MessageActions {
        seq: i64,
        selected: usize,
    },
    RenameSession {
        session_id: Uuid,
        title: String,
    },
    ConfirmDeleteSession {
        session_id: Uuid,
        title: String,
    },
    Search {
        query: String,
        selected: usize,
    },
    ConfirmDeleteBot {
        bot_id: Uuid,
        bot_name: String,
    },
    CommandPalette {
        query: String,
        selected: usize,
    },
    /// Compact Bot & Thread switcher modal (`Ctrl+T` / `/bots` / narrow `<88` header pill).
    BotSwitcher {
        query: String,
        selected: usize,
    },
    Postfach {
        selected: usize,
    },
    /// Cross-bot (and cross-host) queue of everything waiting for a human.
    NeedsYou {
        selected: usize,
        /// `Some` while typing a deny / reject reason or a Kanban reply.
        input: Option<super::cockpit::NeedsYouInput>,
    },
    /// Configuration problems (`config.toml`, `.hespa.toml`, stored settings).
    ConfigIssues {
        selected: usize,
    },
    /// Data retention and database maintenance (`/maintenance`).
    Maintenance {
        /// `V` was pressed once: the next `V` runs a full `VACUUM`.
        confirm_vacuum: bool,
    },
    /// Mission Control: everything running right now, with stop / interrupt.
    Mission {
        selected: usize,
        /// Row awaiting a second `x` to confirm stopping a goal or loop.
        confirm_stop: Option<super::cockpit::MissionRow>,
    },
    Jobs {
        selected: usize,
        mode: JobsModalMode,
    },
    CreateJob {
        /// When `Some`, submitting sends `ClientFrame::UpdateJob` instead of `CreateJob`.
        editing_job_id: Option<Uuid>,
        name: String,
        kind_idx: usize,
        spec: String,
        pre_check_cmd: String,
        prompt: String,
        action_idx: usize,
        /// Action-specific argument (campaign UUID for `Evo-B`, dest dir for `Backup`, playbook name for `Playbook`).
        action_arg: String,
        /// Retention count for `Backup` actions (`keep_last`).
        backup_keep_last: Option<u32>,
        delivery_idx: usize,
        use_local_tz: bool,
        active_hours: String,
        /// Delivery targets (`inbox, telegram:123`); blank = Inbox.
        deliver_to: String,
        /// IANA time zone; blank = host / UTC per `use_local_tz`.
        timezone: String,
        field: usize,
    },
    Memory {
        query: String,
        selected: usize,
        include_invalidated: bool,
        mode: MemoryModalMode,
    },
    Rooms {
        selected: usize,
        input: String,
        mode: RoomsModalMode,
    },
    Audit {
        selected: usize,
    },
    Checkpoints {
        selected: usize,
    },
    /// Confirmation of a checkpoint restore, showing the files it changes
    /// ([`super::AppState::rewind_preview`]).
    RewindConfirm {
        session_id: Uuid,
        checkpoint_id: Uuid,
        label: String,
        /// Row selected in `Checkpoints` (restored on Esc); `None` when opened from a
        /// message ("Rewind files to here"), where Esc closes the confirmation.
        back_selected: Option<usize>,
        scroll: u16,
    },
    DiffView {
        session_id: Uuid,
        task_id: Option<Uuid>,
        title: String,
        diff: String,
        scroll: u16,
        selected_file: usize,
        typing_comment: bool,
        comment_input: String,
    },
    Library {
        selected: usize,
        mode: LibraryModalMode,
    },
    Hosts {
        selected: usize,
        mode: HostsModalMode,
    },
    Knowledge {
        query: String,
        selected: usize,
        scroll: u16,
        mode: KnowledgeModalMode,
    },
    Kanban {
        status_filter: Option<KanbanStatus>,
        selected: usize,
        mode: KanbanModalMode,
    },
    Hooks {
        selected: usize,
        mode: HooksModalMode,
    },
    Playbooks {
        tab: PlaybookModalTab,
        selected_row: usize,
        scroll: u16,
        mode: PlaybookModalMode,
    },
    Evolution {
        tab: EvolutionTab,
        selected: usize,
        creating: bool,
        name: String,
        objective: String,
        eval_cmd: String,
        protected_paths: String,
        focus: usize,
    },
    Quota,
    /// `/tasks`: running and recently finished subagents / background tasks of the selected session.
    Tasks {
        selected: usize,
    },
    Help,
    /// Self-update overview: versions, phase, actions, and scrollable release notes.
    Updates {
        selected: usize,
        scroll: u16,
    },
    /// Signed-in Web PWA devices, QR pairing for a new device, and phone notification
    /// status (`/devices`, `/pair`).
    Devices {
        selected: usize,
    },
    /// Channel bridge status: Telegram, Discord, Slack, Matrix, Signal, Email (`/channels`).
    Channels {
        selected: usize,
    },
    /// Cross-channel identity links: who is the same person on Telegram, Discord and
    /// Slack (`/identity`).
    Identities {
        selected: usize,
    },
    /// Hub: `@bot@host` requests, peers, bridge claims and peer tokens (`/hub`).
    Hub {
        selected: usize,
        mode: super::HubModalMode,
    },
    /// One-time "Hespa updated vX → vY" notice; dismissing sends `AckUpdateNotes`.
    WhatsNew {
        scroll: u16,
    },
    /// Engine `AskUserQuestion` prompt: pick options / type answers, then submit.
    Question(super::prompts::QuestionDraft),
    /// Engine `ExitPlanMode` plan review: approve (auto-accept / manual) or keep planning.
    PlanReview(super::prompts::PlanDraft),
    /// Full output of one tool call or thought block: scroll, `/` search, copy.
    OutputPager(Box<super::pager::OutputPager>),
    /// Full-screen image viewer over the thread's images (←/→, `o`, `s`, Esc).
    ImageViewer(Box<crate::images::ImageViewerState>),
    /// Onboarding recipe gallery: pick ready-made routines for a bot (`/recipes`, and
    /// right after the first bot is created).
    RecipeGallery {
        /// Target bot by name (`None` = the active bot).
        bot_name: Option<String>,
        selected: usize,
        picked: Vec<bool>,
    },
}

impl Modal {
    /// Returns `true` when this screen is a Full-Canvas Workspace View rendered inside
    /// the main pane next to the persistent Sidebar (1:1 with the Web PWA).
    /// Returns `false` for `Modal::None` and centered floating dialogs rendered over a scrim.
    pub const fn is_full_canvas(&self) -> bool {
        matches!(
            self,
            Self::Kanban { .. }
                | Self::Playbooks { .. }
                | Self::Evolution { .. }
                | Self::DiffView { .. }
                | Self::Memory { .. }
                | Self::Rooms { .. }
                | Self::Jobs { .. }
                | Self::Hooks { .. }
                | Self::Postfach { .. }
                | Self::NeedsYou { .. }
                | Self::Mission { .. }
                | Self::ConfigIssues { .. }
                | Self::Maintenance { .. }
                | Self::Audit { .. }
                | Self::Hosts { .. }
                | Self::Library { .. }
                | Self::Knowledge { .. }
                | Self::Quota
        )
    }

    /// Returns `true` when this modal (or full-canvas view) is currently in an active
    /// text-entry form or typing sub-mode where global shortcuts should not steal focus.
    pub fn is_text_input_submode(&self) -> bool {
        match self {
            Self::Kanban { mode, .. } => matches!(
                mode,
                KanbanModalMode::Create { .. }
                    | KanbanModalMode::PlanEpic { .. }
                    | KanbanModalMode::Edit { .. }
                    | KanbanModalMode::Contract { .. }
                    | KanbanModalMode::RejectPlan { .. }
                    | KanbanModalMode::BoardSettings { .. }
                    | KanbanModalMode::Detail {
                        input_mode: KanbanDetailInputMode::Comment
                            | KanbanDetailInputMode::ReplyAndResume
                            | KanbanDetailInputMode::RequestChanges,
                        ..
                    }
            ),
            Self::DiffView { typing_comment, .. } => *typing_comment,
            Self::Playbooks { mode, .. } => matches!(
                mode,
                PlaybookModalMode::NewPlaybook { .. }
                    | PlaybookModalMode::SearchInput { .. }
                    | PlaybookModalMode::IngestInput { .. }
                    | PlaybookModalMode::ContributeInput { .. }
            ),
            Self::Memory { mode, .. } => {
                matches!(
                    mode,
                    MemoryModalMode::Filter | MemoryModalMode::Remember { .. }
                )
            }
            Self::Rooms { input, mode, .. } => {
                matches!(mode, RoomsModalMode::Create { .. }) || !input.is_empty()
            }
            Self::Knowledge { mode, .. } => {
                matches!(
                    mode,
                    KnowledgeModalMode::Filter | KnowledgeModalMode::Edit { .. }
                )
            }
            Self::Hooks { mode, .. } => matches!(mode, HooksModalMode::Create { .. }),
            Self::Evolution { creating, .. } => *creating,
            Self::Question(draft) => draft.editing,
            Self::PlanReview(draft) => draft.feedback.is_some(),
            Self::OutputPager(pager) => pager.search_input.is_some(),
            Self::Jobs { mode, .. } => matches!(mode, JobsModalMode::Scratchpad { .. }),
            Self::NeedsYou { input, .. } => input.is_some(),
            Self::Library { mode, .. } => matches!(
                mode,
                LibraryModalMode::Create { .. } | LibraryModalMode::Install { .. }
            ),
            Self::Hosts { mode, .. } => matches!(
                mode,
                HostsModalMode::AddHost { .. }
                    | HostsModalMode::SetAuth { .. }
                    | HostsModalMode::SendMessage { .. }
            ),
            _ => false,
        }
    }

    /// Clean breadcrumb title shown in the calm top header for full-canvas workspace views.
    pub const fn workspace_title(&self) -> Option<&'static str> {
        match self {
            Self::Kanban { .. } => Some("Kanban Board"),
            Self::Playbooks { .. } => Some("AI Playbooks"),
            Self::Evolution { .. } => Some("Evolution"),
            Self::DiffView { .. } => Some("Diff Review"),
            Self::Memory { .. } => Some("Cognitive Memory"),
            Self::Rooms { .. } => Some("War-Rooms"),
            Self::Jobs { .. } => Some("Routines & Jobs"),
            Self::Hooks { .. } => Some("Event Hooks"),
            Self::Postfach { .. } => Some("Inbox"),
            Self::NeedsYou { .. } => Some("Needs You"),
            Self::Mission { .. } => Some("Mission Control"),
            Self::ConfigIssues { .. } => Some("Config problems"),
            Self::Maintenance { .. } => Some("Maintenance"),
            Self::Audit { .. } => Some("Audit Trail"),
            Self::Hosts { .. } => Some("Remote Hosts"),
            Self::Library { .. } => Some("Skill & MCP Library"),
            Self::Knowledge { .. } => Some("Shared Knowledge"),
            Self::Quota => Some("Quota & Utilization"),
            _ => None,
        }
    }
}
