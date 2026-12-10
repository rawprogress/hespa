//! TUI application state machine (decoupled from terminal I/O so it can be
//! unit-tested deterministically with `ratatui::backend::TestBackend`).

pub mod catalog;
pub mod channels;
pub mod chat_jump;
pub mod clipboard;
pub mod cockpit;
pub mod commands;
pub mod composer;
pub mod config_issues;
mod demo;
pub mod devices;
mod events;
pub mod hub;
pub mod identity;
pub mod kanban_ship;
pub mod memory_view;
pub(crate) use events::steer_outcome_toast;
pub mod modals;
pub mod pager;
pub mod prompts;
pub mod tasks;
#[cfg(test)]
mod tests;
pub mod update;
pub mod v5_parsers;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use hespa_proto::{
    AcpAgentConfig, AcpPresetInfo, Attachment, AuditEntry, AuthMode, Bot, BotSandboxConfig,
    ChannelPairingCode, Checkpoint, ConfigIssue, ContextRefSuggestion, CreateBotSpec,
    CreateJobSpec, CreateLibraryItemSpec, DEFAULT_KANBAN_BOARD, EngineAvailability, EngineKind,
    EpicReport, EventPayload, EvolutionCampaign, EvolutionCandidate, EvolutionCandidateStatus,
    EvolutionSummary, EvolutionVariant, EvolutionVariantStatus, FrictionEpisode, HookConfig,
    HostNode, InboxMode, Job, JobAction, JobDelivery, JobKind, JobRun, JobTarget,
    KanbanBoardSettings, KanbanComment, KanbanPlan, KanbanPlanStatus, KanbanStatus, KanbanTask,
    KnowledgeDoc, KnowledgeHit, LibraryItem, LibraryItemKind, LibraryItemMeta, MemoryFact,
    MemoryStats, PendingPermission, PermissionMode, PlaybookCapabilities, PlaybookGuideSummary,
    PlaybookIngestProgress, PlaybookObservationSummary, PlaybookSearchHit, PlaybookSummary,
    PostfachItem, ProposalStatus, QuotaPolicy, QuotaStats, RateLimitStatus, ReasoningEffort,
    RecalledFact, RemoteHostState, Room, RoomMessage, SandboxMode, SearchHit, Session,
    SessionEvent, SessionGoal, SessionLoop, SlashCommandInfo, UpdateBotSpec, UpdateJobSpec,
    UpdateStatus, UserCoreProposal, WorktreeDiffFile, acp_config_from_command_line,
};
use ratatui::layout::Rect;
use ratatui::text::Line;
use uuid::Uuid;

use crate::fx::MotionState;
use crate::markdown::extract_last_code_block;
use crate::theme::Theme;

pub use chat_jump::{CHAT_HIGHLIGHT, ChatHighlight, ChatJump, JumpTarget};
pub use clipboard::{
    ClipboardPayload, attachment_from_disk_path, expand_single_path, parse_pasted_file_paths,
    read_system_clipboard,
};
pub use cockpit::{
    MISSION_REFRESH_INTERVAL, MissionRow, NeedsYouInput, NeedsYouReturn, mission_rows,
    needs_you_action_for_key, needs_you_action_key,
};
pub use commands::{
    CommandAction, ENGINE_CHOICES, JOB_ACTION_CHOICES, JOB_DELIVERY_CHOICES, JOB_KIND_CHOICES,
    JobActionChoice, LIBRARY_KIND_CHOICES, MODE_PICKER_CHOICES, MenuCategory,
    ONBOARDING_PERMISSION_CHOICES, PALETTE_COMMANDS, PERMISSION_CHOICES, PaletteCommand,
    ROUTINE_PRESET_NAMES, SANDBOX_MODE_CHOICES, SLASH_COMMANDS, SlashCommand, SlashCommandDef,
    SlashPopupItem, effort_hint, engine_short_tag, filter_slash_commands, fit_action_to_kind,
    fuzzy_filter_commands, is_watch_kind_idx, next_permission_mode, next_watch_action_idx,
    parse_effort_arg, parse_model_arg, parse_permission_mode_arg, parse_remember_arg,
    parse_slash_command, permission_hint, permission_short_label,
};
pub use composer::{
    COMPOSER_MAX_VISIBLE_LINES, ComposerLayout, ComposerVisualLine, char_index_for_visual_col,
    layout_composer,
};
pub use devices::{
    DEVICES_POLL_INTERVAL, DevicesAction, relative_ago, remaining_mmss, session_origin_label,
};
pub use hub::{HubModalMode, HubRow, bridge_label, request_glyph};
pub use modals::{
    BtwOverlay, ChatRowTarget, EmptyChatAction, EvolutionTab, Focus, HooksModalMode, HostBrowseRow,
    HostsModalMode, InboxEntry, JobsModalMode, KanbanDetailInputMode, KanbanModalMode,
    KnowledgeModalMode, LibraryModalMode, MemoryModalMode, Modal, NavPillHit,
    PermissionRejectDraft, PlaybookModalMode, PlaybookModalTab, RoomsModalMode, SidebarEntry,
    TopNavTab,
};
pub use pager::{OutputPager, PagerLine, PagerLineKind};
pub use prompts::{
    PLAN_ACTIONS, PLAN_REJECT_DEFAULT_REASON, PlanAction, PlanDraft, PromptBarAction,
    PromptModalHit, QuestionDraft, always_allow_label, decision_banner, plan_behavior,
    plan_summary, prompt_bar_actions, prompt_kind,
};
pub use tasks::{
    FinishedTask, RunningTask, SessionTasks, TASK_TYPE_AGENT, TASK_TYPE_BASH, TaskOutcome,
    TaskOverview, format_task_duration, is_agent_tool, running_indicator_text, task_outcome,
    task_type_label,
};
pub use update::{
    TUI_VERSION, UpdateAction, UpdateBadge, VersionMismatch, compare_versions, display_version,
    install_method_label, manual_update_hint, next_minor_version, phase_is_updating,
    update_phase_label,
};
pub use v5_parsers::{
    ParsedGoalCommand, ParsedHandoffCommand, ParsedLoopCommand, ParsedSaveCommand,
    builtin_context_refs, extract_at_ref_token, format_compact_duration, format_file_size,
    parse_duration_token, parse_goal_command, parse_handoff_command, parse_loop_command,
    parse_save_command,
};

use commands::DEFAULT_CLAUDE_COMMANDS;

/// Cache key for rendered and wrapped historical chat transcript entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatCacheKey {
    pub session_id: Option<Uuid>,
    pub event_count: usize,
    pub last_event_seq: i64,
    pub wrap_width: usize,
    pub theme_name: String,
    pub expand_tools: bool,
    pub expand_thinking: bool,
    pub expanded_tools_len: usize,
    pub expanded_thoughts_len: usize,
    pub toggle_rev: u64,
    pub tasks_rev: u64,
    pub is_running: bool,
    pub pending_tool_spinner: Option<usize>,
    pub assistant_name: String,
    pub engine_tag: &'static str,
    pub bots_empty: bool,
    pub copied_code_block: Option<usize>,
}

/// Cached wrapped historical chat entries + extracted fenced code blocks for O(1) 60 FPS streaming.
#[derive(Debug, Default)]
pub struct ChatRenderCache {
    pub key: Option<ChatCacheKey>,
    pub wrapped_history: Vec<(Line<'static>, Option<ChatRowTarget>)>,
    pub history_code_blocks: Vec<String>,
    /// Event seq → first wrapped row in `wrapped_history` (ascending by seq).
    pub seq_rows: Vec<(i64, usize)>,
    pub live_code_blocks: Vec<String>,
    pub hits: u64,
    pub misses: u64,
}

/// Flattened navigable entry in `Modal::Evolution` Code Archive tab (Campaigns + Variants).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvolutionArchiveRow {
    Campaign(Uuid),
    Variant { campaign_id: Uuid, variant_id: Uuid },
}

/// Flattened navigable entry in the compact Bot & Thread switcher (`Ctrl+T` / `/bots`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotSwitcherItem {
    pub bot_idx: usize,
    pub bot_id: Uuid,
    pub session_id: Option<Uuid>,
    pub label: String,
    pub meta: String,
    pub is_active: bool,
}

/// Minimum line count before a pasted snippet is collapsed into `[Pasted text #N +L lines]`.
pub const PASTE_COLLAPSE_MIN_LINES: usize = 4;
/// Minimum character count before a single-line paste is collapsed into `[Pasted text #N · C chars]`.
pub const PASTE_COLLAPSE_MIN_CHARS: usize = 300;

/// Stored payload for a collapsed `[Pasted text #N ...]` chip inside the TUI composer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PastedTextBlock {
    pub id: usize,
    pub token: String,
    pub text: String,
}

/// Full client-side state rendered by `ui::draw`.
#[derive(Debug)]
pub struct AppState {
    pub connected: bool,
    pub demo_mode: bool,
    /// Terminal color depth, detected once at startup (logo halo needs truecolor).
    pub color_caps: crate::fx::ColorCaps,
    pub host_name: String,
    pub daemon_version: String,
    pub claude_version: Option<String>,
    pub engines: Vec<EngineAvailability>,
    pub default_bots_dir: PathBuf,
    pub theme: Theme,
    pub focus: Focus,
    pub modal: Modal,

    pub bots: Vec<Bot>,
    pub sessions_by_bot: HashMap<Uuid, Vec<Session>>,
    pub selected_bot_idx: usize,
    pub selected_session_id: Option<Uuid>,
    pub sidebar_cursor: usize,
    pub sidebar_visible: bool,
    pub expanded_kanban_groups: HashSet<Uuid>,
    pub expanded_archive_groups: HashSet<Uuid>,

    pub events_by_session: HashMap<Uuid, Vec<SessionEvent>>,
    pub stream_buffer: HashMap<Uuid, String>,
    pub thinking_buffer: HashMap<Uuid, String>,
    pub pending_permissions: HashMap<Uuid, Vec<PendingPermission>>,
    /// Live subagent / background task state per session (ephemeral engine snapshots + progress).
    pub tasks_by_session: HashMap<Uuid, SessionTasks>,
    /// Monotonic revision bumped whenever live task state changes (chat cache invalidation).
    pub tasks_rev: u64,
    pub last_rate_limit: Option<RateLimitStatus>,
    pub active_model: Option<String>,
    pub engine_slash_commands: Vec<SlashCommandInfo>,
    pub search_hits: Vec<SearchHit>,

    pub postfach: Vec<PostfachItem>,
    /// Latest Needs-You queue (local pushes merged with remote items of the last full list).
    pub needs_you: hespa_proto::NeedsYouSnapshot,
    pub needs_you_loaded: bool,
    /// Latest Mission Control snapshot (polled while the view is open).
    pub mission: hespa_proto::MissionSnapshot,
    pub mission_loaded: bool,
    pub mission_refreshed_at: Option<std::time::Instant>,
    pub proposals: Vec<UserCoreProposal>,
    pub jobs: Vec<Job>,
    pub job_runs: Vec<JobRun>,
    pub hosts: Vec<HostNode>,
    pub remote_hosts: Vec<RemoteHostState>,
    pub remote_sessions: HashMap<(String, Uuid), Vec<Session>>,
    /// Currently streamed remote bot session: `(host_name, bot_name, session_id)`.
    pub active_remote: Option<(String, String, Uuid)>,
    /// Pending remote connection awaiting `ServerFrame::RemoteSessions`: `(host_name, bot_id, bot_name)`.
    pub pending_remote_connect: Option<(String, Uuid, String)>,
    pub knowledge_docs: Vec<KnowledgeDoc>,
    /// Vault notes whose full text was requested (`ReadKnowledge`) since the last list.
    pub knowledge_reads_requested: HashSet<String>,
    pub knowledge_hits: Vec<KnowledgeHit>,
    pub memory_facts: Vec<MemoryFact>,
    pub memory_recalled: Vec<RecalledFact>,
    pub memory_stats: MemoryStats,
    /// Per-subject bi-temporal history loaded on demand for the Memory History drawer.
    pub memory_history: Option<(String, Vec<MemoryFact>)>,
    /// Last memory review (contradicting, low-confidence and stale facts).
    pub memory_review: Option<hespa_proto::MemoryReviewReport>,
    pub rooms: Vec<Room>,
    pub room_messages: HashMap<Uuid, Vec<RoomMessage>>,
    /// Vertical scroll offset from bottom in `Modal::Rooms` message pane (`0` = latest).
    pub room_scroll: u16,
    pub audit_entries: Vec<AuditEntry>,
    pub checkpoints_by_session: HashMap<Uuid, Vec<Checkpoint>>,
    pub library_items: Vec<LibraryItem>,
    /// Curated catalog evaluated by the daemon (`Catalog` frame); empty until loaded.
    pub catalog_entries: Vec<hespa_proto::CatalogEntry>,
    /// Onboarding recipe gallery evaluated by the daemon; empty until loaded.
    pub gallery_entries: Vec<hespa_proto::GalleryEntry>,
    pub bot_library: HashMap<Uuid, Vec<Uuid>>,
    pub quota_stats: Option<QuotaStats>,
    pub pending_attachments: Vec<Attachment>,
    pub inbox_mode: InboxMode,
    /// Steer-mode deliveries sent while a turn ran, waiting for the daemon to say whether
    /// they joined that turn or were queued (`UserMessage::steered`).
    pub pending_steers: HashSet<Uuid>,
    pub permission_reject: Option<PermissionRejectDraft>,
    /// Question answers kept when the question modal is dismissed with Esc (reopen resumes).
    pub stashed_question: Option<QuestionDraft>,
    pub mouse_capture_enabled: bool,
    /// Recently copied fenced code block `(session_id, block_idx, tick)` for inline `[copied ✓]` feedback.
    pub copied_code_block: Option<(Uuid, usize, u64)>,

    // Protocol v5 (Hespa v0.4): Goals, Loops, Kanban, Hooks, `/btw`, `/save`, `@`-ContextRef
    pub goals_by_session: HashMap<Uuid, SessionGoal>,
    pub loops_by_session: HashMap<Uuid, SessionLoop>,
    pub kanban_board: String,
    pub kanban_board_filter: Option<String>,
    pub kanban_tasks: Vec<KanbanTask>,
    pub kanban_comments: HashMap<Uuid, Vec<KanbanComment>>,
    pub kanban_open_count: usize,
    /// Last known per-board ship settings (reply to `GetKanbanBoardSettings` / demo fixtures).
    pub kanban_board_settings: HashMap<String, KanbanBoardSettings>,
    /// Last epic report digest (reply to `GetEpicReport`).
    pub kanban_epic_report: Option<EpicReport>,
    /// Epic plans (approval gate) from `kanban_plans` replies and broadcasts.
    pub kanban_plans: Vec<KanbanPlan>,
    pub hooks: Vec<HookConfig>,
    pub hooks_count: usize,
    /// Configuration problems the daemon reported (`HelloAck` / `ConfigIssues`).
    pub config_issues: Vec<ConfigIssue>,
    pub last_hook_test: Option<(String, bool, String)>,
    pub btw_overlay: Option<BtwOverlay>,
    pub pending_export_filename: Option<String>,
    pub context_ref_suggestions: Vec<ContextRefSuggestion>,
    pub context_ref_selected: usize,
    pub context_ref_dismissed: bool,
    pub last_context_ref_prefix: String,

    // Native Multi-Media AI Playbooks + File-by-File Diff Review
    pub playbooks: Vec<PlaybookSummary>,
    pub playbook_capabilities: Option<PlaybookCapabilities>,
    pub active_playbook: Option<String>,
    pub playbook_handbook_md: String,
    pub playbook_guides: Vec<PlaybookGuideSummary>,
    pub playbook_observations: Vec<PlaybookObservationSummary>,
    pub playbook_queue_lines: Vec<String>,
    pub playbook_doc: Option<(String, String, String)>,
    pub playbook_search_hits: Vec<PlaybookSearchHit>,
    pub playbook_progress: Option<PlaybookIngestProgress>,
    pub playbook_consult: Option<(String, String, String, Vec<PlaybookSearchHit>)>,
    pub diff_files: Vec<WorktreeDiffFile>,
    pub diff_branch: String,
    pub diff_base_branch: String,
    pub diff_pr_url: Option<String>,

    // Hespa v0.4 Competitive Upgrades: Sandbox, Host Auth, Pairing, Portable Skills, Job Scratch, CI Contracts
    pub bot_sandboxes: HashMap<Uuid, BotSandboxConfig>,
    pub host_auth_envs: HashMap<Uuid, String>,
    pub pending_host_auth: Option<(String, String)>,
    pub pairing_codes: Vec<ChannelPairingCode>,
    /// Cross-channel identity links (`/identity`).
    pub identity_groups: Vec<hespa_proto::IdentityGroup>,
    pub library_meta: HashMap<Uuid, LibraryItemMeta>,
    pub job_scratches: HashMap<Uuid, String>,
    pub kanban_contracts: HashMap<Uuid, String>,

    // Hespa Evolution: Scientific Recursive Self-Improvement (Layer A: ACE/GEPA + Layer B: DGM/HGM)
    pub evolution_episodes: Vec<FrictionEpisode>,
    pub evolution_candidates: Vec<EvolutionCandidate>,
    pub evolution_campaigns: Vec<EvolutionCampaign>,
    pub evolution_variants: Vec<EvolutionVariant>,
    pub evolution_summary: EvolutionSummary,

    // Auto-Confirm Settings (default `true` for trusted sessions)
    pub auto_confirm_memory: bool,
    pub auto_confirm_evolution: bool,

    // Self-update: daemon `UpdateStatus`, one-time "What's new" notice, version-mismatch notice
    pub update_status: Option<UpdateStatus>,
    /// `just_updated` notes received but not yet shown (waiting for a free screen).
    pub whats_new_pending: bool,
    /// `to_version` whose "What's new" notice was already shown in this TUI process.
    pub whats_new_seen: Option<String>,
    /// `VersionMismatch::key()` of the mismatch notice the user dismissed.
    pub dismissed_version_notice: Option<String>,

    // Remote access: signed-in Web PWA devices, QR pairing, phone notification status
    pub web_sessions: Vec<hespa_proto::WebSessionInfo>,
    pub remote_notify: Option<hespa_proto::RemoteNotifyStatus>,
    /// Priority of the Devices dialog's test notification (`u` cycles it).
    pub test_notify_priority: hespa_proto::NotifyPriority,
    /// Pairing code shown in `Modal::Devices` until a new device signs in or it expires.
    pub pairing: Option<hespa_proto::PairingInfo>,
    /// Device ids known when `pairing` was created (a new id means "paired").
    pub pairing_known_sessions: HashSet<String>,
    /// Sign-out target armed by a first `d` (device id) or `A` (`"all"`) press in
    /// `Modal::Devices`; pressing the same key again for the same target confirms.
    pub devices_revoke_armed: Option<String>,
    /// Last device-list refresh while the Devices dialog shows a pairing code.
    pub devices_last_poll: Option<std::time::Instant>,
    /// Hub overview (`/hub`): `@bot@host` requests, peers, bridge claims, peer tokens.
    pub hub: Option<hespa_proto::HubOverview>,
    /// Peer token id armed by a first `d` press in `Modal::Hub`.
    pub hub_revoke_armed: Option<String>,

    // Channel bridges (Telegram, Discord, Slack, Matrix, Signal, Email): live status view
    pub channel_statuses: Vec<hespa_proto::ChannelStatus>,
    /// The daemon answered `list_channels` at least once (empty list ≠ still loading).
    pub channel_statuses_loaded: bool,

    pub composer: String,
    pub composer_cursor: usize,
    pub composer_scroll: usize,
    pub composer_pasted_blocks: Vec<PastedTextBlock>,
    pub composer_next_paste_id: usize,
    pub composer_history: Vec<String>,
    pub composer_history_idx: Option<usize>,
    pub composer_history_draft: String,
    pub slash_selected: usize,
    pub slash_popup_dismissed: bool,
    pub scroll_offset: u16,
    pub expand_tools: bool,
    pub expand_thinking: bool,
    /// Per-card tool expansion overrides keyed by `tool_use_id`.
    pub expanded_tools: HashSet<String>,
    /// Per-block thought expansion overrides keyed by event `seq`.
    pub expanded_thoughts: HashSet<i64>,
    /// Monotonic revision bumped whenever tool/thought expansion toggles change.
    pub chat_toggle_rev: u64,
    pub tick: u64,
    pub motion: MotionState,
    pub status_banner: Option<String>,
    /// Set by a Ctrl+C that had nothing to clear or interrupt: a second Ctrl+C before this
    /// instant exits (Claude Code convention). The footer shows the hint while it is armed.
    pub exit_armed_until: Option<std::time::Instant>,
    /// Highlighted button on the prompt bar while it has keyboard focus.
    pub prompt_bar_selected: usize,
    /// Request id of the prompt that received `Focus::Prompt`: focus never carries over
    /// to a different (newly arrived) prompt.
    pub focused_prompt_id: Option<String>,
    /// Time of the last key or paste that went to the composer (auto-focus guard for new
    /// prompts; keys answering a focused prompt do not count).
    pub last_key_at: Option<std::time::Instant>,
    /// Request id of the last prompt considered for auto-focus (each prompt only once).
    pub auto_focus_checked_id: Option<String>,
    /// Tool card last clicked or toggled: the target of `o` / Enter in the chat pane and of
    /// `/output` (opens the full-output pager).
    pub selected_tool_id: Option<String>,
    pub initial_bots_loaded: bool,

    /// Layout metrics updated during rendering for accurate mouse hit-testing and scroll clamping.
    pub last_terminal_size: Cell<(u16, u16)>,
    pub last_header_area: Cell<Rect>,
    pub last_header_palette_rect: Cell<Rect>,
    /// Clickable active-bot switcher pill in the narrow `<88` header.
    pub last_header_bot_pill_rect: Cell<Rect>,
    /// Clickable update badge (`↑ v0.5.0`, `updating…`) in the header.
    pub last_header_update_rect: Cell<Rect>,
    /// One-line TUI ↔ daemon version-mismatch notice strip and its `×` dismiss button.
    pub last_version_notice_rect: Cell<Rect>,
    pub last_version_notice_dismiss_rect: Cell<Rect>,
    /// Clickable action rows inside `Modal::Updates`.
    pub last_update_action_hits: RefCell<Vec<(Rect, UpdateAction)>>,
    /// Maximum release-notes scroll offset in `Modal::Updates` / `Modal::WhatsNew`.
    pub last_update_notes_max_scroll: Cell<u16>,
    /// Clickable action rows inside `Modal::Devices`.
    pub last_devices_action_hits: RefCell<Vec<(Rect, DevicesAction)>>,
    /// Clickable device rows inside `Modal::Devices` (row rect, device index).
    pub last_devices_row_hits: RefCell<Vec<(Rect, usize)>>,
    pub last_nav_pills: RefCell<Vec<NavPillHit>>,
    pub last_sidebar_area: Cell<Rect>,
    pub last_sidebar_agents_area: Cell<Rect>,
    pub last_sidebar_scroll: Cell<usize>,
    pub last_sidebar_new_bot_rect: Cell<Rect>,
    pub last_sidebar_new_wt_rect: Cell<Rect>,
    pub last_chat_area: Cell<Rect>,
    pub last_chat_jump_pill_rect: Cell<Rect>,
    pub last_chat_hit_rows: RefCell<Vec<Option<ChatRowTarget>>>,
    /// Clickable prompt bar actions (`[y] Allow once`, `[a] Always: …`, `[n] Reject`,
    /// `[o] Answer` / `[o] Review plan`).
    pub last_permission_action_hits: RefCell<Vec<(Rect, PromptBarAction)>>,
    /// Visible body rows of the full-output pager in the last frame (PgUp / PgDn step).
    pub last_pager_height: Cell<u16>,
    /// Prompt bar area of the last frame (click focuses the bar).
    pub last_prompt_bar_area: Cell<Rect>,
    /// Clickable rows / tabs / buttons inside the question modal and plan review card.
    pub last_prompt_modal_hits: RefCell<Vec<(Rect, PromptModalHit)>>,
    /// Maximum plan scroll offset in `Modal::PlanReview`.
    pub last_plan_max_scroll: Cell<u16>,
    /// Bounds of the currently rendered floating dialog (or `/btw` overlay) for outside-scrim click dismiss.
    pub last_floating_modal_rect: Cell<Rect>,
    pub last_kanban_filter_hits: RefCell<Vec<(Rect, Option<KanbanStatus>)>>,
    pub last_kanban_card_hits: RefCell<Vec<(Rect, Uuid)>>,
    pub last_diff_file_hits: RefCell<Vec<(Rect, usize)>>,
    pub last_playbook_rail_hits: RefCell<Vec<(Rect, String)>>,
    pub last_playbook_tab_hits: RefCell<Vec<(Rect, PlaybookModalTab)>>,
    pub last_evolution_tab_hits: RefCell<Vec<(Rect, EvolutionTab)>>,
    pub last_evolution_row_hits: RefCell<Vec<(Rect, usize)>>,
    pub last_rooms_rail_area: Cell<Rect>,
    pub last_rooms_rail_hits: RefCell<Vec<(Rect, usize)>>,
    pub last_knowledge_preview_area: Cell<Rect>,
    pub last_status_strip_area: Cell<Rect>,
    /// Exact `(x_start, x_end)` ranges inside `last_status_strip_area` for `[model, effort, mode, inbox_mode]`.
    pub last_status_pill_bounds: Cell<[(u16, u16); 4]>,
    /// `(x_start, x_end)` inside `last_status_strip_area` of the live background-task pill.
    pub last_status_tasks_bounds: Cell<(u16, u16)>,
    pub last_attachment_strip_area: Cell<Rect>,
    /// Clickable `(x_start, x_end, attachment_index)` ranges for `[×]` buttons on attachment chips.
    pub last_attachment_remove_bounds: RefCell<Vec<(u16, u16, usize)>>,
    pub last_composer_inner_width: Cell<u16>,
    pub last_max_scroll: Cell<u16>,
    pub chat_cache: RefCell<ChatRenderCache>,
    /// Search hit to scroll to once its session's events are rendered.
    pub pending_chat_jump: Cell<Option<ChatJump>>,
    /// Message highlighted after a jump.
    pub chat_highlight: Cell<Option<ChatHighlight>>,
    /// Scroll offset resolved by the renderer for a jump (applied by the main loop).
    pub chat_jump_scroll: Cell<Option<u16>>,
    /// Status notice resolved by the renderer for a jump (applied by the main loop).
    pub chat_jump_notice: RefCell<Option<String>>,
}

impl AppState {
    pub fn new(theme: Theme, demo_mode: bool, default_bots_dir: PathBuf) -> Self {
        let mut state = Self {
            connected: demo_mode,
            demo_mode,
            color_caps: crate::fx::ColorCaps::detect(),
            host_name: "local".to_owned(),
            daemon_version: env!("CARGO_PKG_VERSION").to_owned(),
            claude_version: None,
            engines: Vec::new(),
            default_bots_dir,
            theme,
            focus: Focus::Composer,
            modal: Modal::None,
            bots: Vec::new(),
            sessions_by_bot: HashMap::new(),
            selected_bot_idx: 0,
            selected_session_id: None,
            sidebar_cursor: 0,
            sidebar_visible: true,
            expanded_kanban_groups: HashSet::new(),
            expanded_archive_groups: HashSet::new(),
            events_by_session: HashMap::new(),
            stream_buffer: HashMap::new(),
            thinking_buffer: HashMap::new(),
            pending_permissions: HashMap::new(),
            tasks_by_session: HashMap::new(),
            tasks_rev: 0,
            last_rate_limit: None,
            active_model: None,
            engine_slash_commands: Vec::new(),
            search_hits: Vec::new(),
            postfach: Vec::new(),
            needs_you: hespa_proto::NeedsYouSnapshot::default(),
            needs_you_loaded: false,
            mission: hespa_proto::MissionSnapshot::default(),
            mission_loaded: false,
            mission_refreshed_at: None,
            proposals: Vec::new(),
            jobs: Vec::new(),
            job_runs: Vec::new(),
            hosts: Vec::new(),
            remote_hosts: Vec::new(),
            remote_sessions: HashMap::new(),
            active_remote: None,
            pending_remote_connect: None,
            knowledge_docs: Vec::new(),
            knowledge_reads_requested: HashSet::new(),
            knowledge_hits: Vec::new(),
            memory_facts: Vec::new(),
            memory_recalled: Vec::new(),
            memory_stats: MemoryStats::default(),
            memory_history: None,
            memory_review: None,
            rooms: Vec::new(),
            room_messages: HashMap::new(),
            room_scroll: 0,
            audit_entries: Vec::new(),
            checkpoints_by_session: HashMap::new(),
            library_items: Vec::new(),
            catalog_entries: Vec::new(),
            gallery_entries: Vec::new(),
            bot_library: HashMap::new(),
            quota_stats: None,
            pending_attachments: Vec::new(),
            inbox_mode: InboxMode::Queue,
            pending_steers: HashSet::new(),
            permission_reject: None,
            stashed_question: None,
            mouse_capture_enabled: true,
            copied_code_block: None,
            goals_by_session: HashMap::new(),
            loops_by_session: HashMap::new(),
            kanban_board: DEFAULT_KANBAN_BOARD.to_owned(),
            kanban_board_filter: None,
            kanban_tasks: Vec::new(),
            kanban_comments: HashMap::new(),
            kanban_open_count: 0,
            kanban_board_settings: HashMap::new(),
            kanban_epic_report: None,
            kanban_plans: Vec::new(),
            hooks: Vec::new(),
            hooks_count: 0,
            config_issues: Vec::new(),
            last_hook_test: None,
            btw_overlay: None,
            pending_export_filename: None,
            context_ref_suggestions: Vec::new(),
            context_ref_selected: 0,
            context_ref_dismissed: false,
            last_context_ref_prefix: String::new(),
            playbooks: Vec::new(),
            playbook_capabilities: None,
            active_playbook: None,
            playbook_handbook_md: String::new(),
            playbook_guides: Vec::new(),
            playbook_observations: Vec::new(),
            playbook_queue_lines: Vec::new(),
            playbook_doc: None,
            playbook_search_hits: Vec::new(),
            playbook_progress: None,
            playbook_consult: None,
            diff_files: Vec::new(),
            diff_branch: String::new(),
            diff_base_branch: String::new(),
            diff_pr_url: None,
            bot_sandboxes: HashMap::new(),
            host_auth_envs: HashMap::new(),
            pending_host_auth: None,
            pairing_codes: Vec::new(),
            identity_groups: Vec::new(),
            library_meta: HashMap::new(),
            job_scratches: HashMap::new(),
            kanban_contracts: HashMap::new(),
            evolution_episodes: Vec::new(),
            evolution_candidates: Vec::new(),
            evolution_campaigns: Vec::new(),
            evolution_variants: Vec::new(),
            evolution_summary: EvolutionSummary::default(),
            auto_confirm_memory: true,
            auto_confirm_evolution: true,
            update_status: None,
            whats_new_pending: false,
            whats_new_seen: None,
            dismissed_version_notice: None,
            web_sessions: Vec::new(),
            remote_notify: None,
            test_notify_priority: hespa_proto::NotifyPriority::Default,
            pairing: None,
            pairing_known_sessions: HashSet::new(),
            devices_revoke_armed: None,
            devices_last_poll: None,
            channel_statuses: Vec::new(),
            channel_statuses_loaded: false,
            hub: None,
            hub_revoke_armed: None,
            composer: String::new(),
            composer_cursor: 0,
            composer_scroll: 0,
            composer_pasted_blocks: Vec::new(),
            composer_next_paste_id: 1,
            composer_history: Vec::new(),
            composer_history_idx: None,
            composer_history_draft: String::new(),
            slash_selected: 0,
            slash_popup_dismissed: false,
            scroll_offset: 0,
            expand_tools: false,
            expand_thinking: false,
            expanded_tools: HashSet::new(),
            expanded_thoughts: HashSet::new(),
            chat_toggle_rev: 0,
            tick: 0,
            motion: MotionState::default(),
            status_banner: None,
            exit_armed_until: None,
            prompt_bar_selected: 0,
            focused_prompt_id: None,
            last_key_at: None,
            auto_focus_checked_id: None,
            selected_tool_id: None,
            initial_bots_loaded: demo_mode,
            last_terminal_size: Cell::new((0, 0)),
            last_header_area: Cell::new(Rect::default()),
            last_header_palette_rect: Cell::new(Rect::default()),
            last_header_bot_pill_rect: Cell::new(Rect::default()),
            last_header_update_rect: Cell::new(Rect::default()),
            last_version_notice_rect: Cell::new(Rect::default()),
            last_version_notice_dismiss_rect: Cell::new(Rect::default()),
            last_update_action_hits: RefCell::new(Vec::new()),
            last_update_notes_max_scroll: Cell::new(0),
            last_devices_action_hits: RefCell::new(Vec::new()),
            last_devices_row_hits: RefCell::new(Vec::new()),
            last_nav_pills: RefCell::new(Vec::new()),
            last_sidebar_area: Cell::new(Rect::default()),
            last_sidebar_agents_area: Cell::new(Rect::default()),
            last_sidebar_scroll: Cell::new(0),
            last_sidebar_new_bot_rect: Cell::new(Rect::default()),
            last_sidebar_new_wt_rect: Cell::new(Rect::default()),
            last_chat_area: Cell::new(Rect::default()),
            last_chat_jump_pill_rect: Cell::new(Rect::default()),
            last_chat_hit_rows: RefCell::new(Vec::new()),
            last_permission_action_hits: RefCell::new(Vec::new()),
            last_prompt_bar_area: Cell::new(Rect::default()),
            last_pager_height: Cell::new(0),
            last_prompt_modal_hits: RefCell::new(Vec::new()),
            last_plan_max_scroll: Cell::new(0),
            last_floating_modal_rect: Cell::new(Rect::default()),
            last_kanban_filter_hits: RefCell::new(Vec::new()),
            last_kanban_card_hits: RefCell::new(Vec::new()),
            last_diff_file_hits: RefCell::new(Vec::new()),
            last_playbook_rail_hits: RefCell::new(Vec::new()),
            last_playbook_tab_hits: RefCell::new(Vec::new()),
            last_evolution_tab_hits: RefCell::new(Vec::new()),
            last_evolution_row_hits: RefCell::new(Vec::new()),
            last_rooms_rail_area: Cell::new(Rect::default()),
            last_rooms_rail_hits: RefCell::new(Vec::new()),
            last_knowledge_preview_area: Cell::new(Rect::default()),
            last_status_strip_area: Cell::new(Rect::default()),
            last_status_pill_bounds: Cell::new([(0, 0); 4]),
            last_status_tasks_bounds: Cell::new((0, 0)),
            last_attachment_strip_area: Cell::new(Rect::default()),
            last_attachment_remove_bounds: RefCell::new(Vec::new()),
            last_composer_inner_width: Cell::new(80),
            last_max_scroll: Cell::new(0),
            chat_cache: RefCell::new(ChatRenderCache::default()),
            pending_chat_jump: Cell::new(None),
            chat_highlight: Cell::new(None),
            chat_jump_scroll: Cell::new(None),
            chat_jump_notice: RefCell::new(None),
        };
        if demo_mode {
            state.populate_demo();
        }
        state
    }

    pub fn active_bot(&self) -> Option<&Bot> {
        self.bots.get(self.selected_bot_idx)
    }

    /// Active session ID displayed in the main Chat pane (remote stream takes precedence).
    pub fn active_session_id(&self) -> Option<Uuid> {
        self.active_remote
            .as_ref()
            .map(|(_, _, sid)| *sid)
            .or(self.selected_session_id)
    }

    pub fn active_session(&self) -> Option<&Session> {
        let sid = self.active_session_id()?;
        self.find_session(sid)
    }

    /// Looks up any known local or remote session by id.
    pub fn find_session(&self, session_id: Uuid) -> Option<&Session> {
        self.sessions_by_bot
            .values()
            .flat_map(|list| list.iter())
            .chain(self.remote_sessions.values().flat_map(|list| list.iter()))
            .find(|s| s.id == session_id)
    }

    pub fn active_pending_permission(&self) -> Option<&PendingPermission> {
        let sid = self.active_session_id()?;
        self.pending_permissions.get(&sid).and_then(|v| v.first())
    }

    /// `true` while the active session's turn is running (streaming, tools, or waiting
    /// for a permission answer): Ctrl+C then interrupts instead of arming exit.
    pub fn active_turn_running(&self) -> bool {
        let Some(sid) = self.active_session_id() else {
            return false;
        };
        self.active_session().is_some_and(|s| {
            matches!(
                s.status,
                hespa_proto::SessionStatus::Running | hespa_proto::SessionStatus::WaitingPermission
            )
        }) || self.stream_buffer.get(&sid).is_some_and(|s| !s.is_empty())
            || self
                .thinking_buffer
                .get(&sid)
                .is_some_and(|s| !s.is_empty())
    }

    /// Window after a Ctrl+C in which a second Ctrl+C exits.
    pub const EXIT_CONFIRM_WINDOW: std::time::Duration = std::time::Duration::from_millis(1500);

    /// Arms "press Ctrl+C again to exit" until `now + EXIT_CONFIRM_WINDOW`.
    pub fn arm_exit(&mut self, now: std::time::Instant) {
        self.exit_armed_until = Some(now + Self::EXIT_CONFIRM_WINDOW);
    }

    /// `true` while a second Ctrl+C would exit.
    pub fn exit_armed(&self, now: std::time::Instant) -> bool {
        self.exit_armed_until.is_some_and(|until| now < until)
    }

    /// Keyboard focus as rendered: `Focus::Prompt` falls back to the composer once the
    /// prompt it was given to is gone (answered here or elsewhere, session switched, or
    /// replaced by a newer prompt), so a fresh prompt never inherits focus.
    pub fn effective_focus(&self) -> Focus {
        if self.focus == Focus::Prompt
            && self.active_pending_permission().map(|p| &p.request_id)
                != self.focused_prompt_id.as_ref()
        {
            Focus::Composer
        } else {
            self.focus
        }
    }

    /// Typing pause required before a newly arrived prompt grabs keyboard focus.
    pub const PROMPT_AUTOFOCUS_QUIET: std::time::Duration = std::time::Duration::from_secs(2);

    /// Gives a newly arrived prompt keyboard focus, once per prompt, but only when it is
    /// safe: no dialog is open, the composer (and attachment strip) is empty and nothing
    /// was typed or pasted into the composer in the last [`Self::PROMPT_AUTOFOCUS_QUIET`]. Otherwise the bar stays
    /// unfocused with its "Tab to focus" hint, so text being typed ("yes, but…") can
    /// never answer it. Called by the event loop before every frame.
    pub fn auto_focus_new_prompt(&mut self, now: std::time::Instant) -> bool {
        let Some(id) = self
            .active_pending_permission()
            .map(|p| p.request_id.clone())
        else {
            return false;
        };
        if self.auto_focus_checked_id.as_deref() == Some(id.as_str()) {
            return false;
        }
        self.auto_focus_checked_id = Some(id);
        let quiet = self
            .last_key_at
            .is_none_or(|t| now.saturating_duration_since(t) >= Self::PROMPT_AUTOFOCUS_QUIET);
        if quiet
            && self.modal == Modal::None
            && self.composer.is_empty()
            && self.pending_attachments.is_empty()
            && self.permission_reject.is_none()
            && self.effective_focus() != Focus::Prompt
        {
            return self.focus_prompt();
        }
        false
    }

    /// Moves keyboard focus onto the active prompt bar (no-op without a pending prompt).
    pub fn focus_prompt(&mut self) -> bool {
        let Some(id) = self
            .active_pending_permission()
            .map(|p| p.request_id.clone())
        else {
            return false;
        };
        self.focused_prompt_id = Some(id);
        self.prompt_bar_selected = 0;
        self.focus = Focus::Prompt;
        true
    }

    /// Normalizes a stale `Focus::Prompt` (see [`Self::effective_focus`]).
    pub fn normalize_focus(&mut self) {
        self.focus = self.effective_focus();
    }

    /// Starts (or replays) the 4-phase `HESPA` startup animation.
    pub fn start_intro(&mut self) {
        self.motion.start_intro();
    }

    /// Immediately skips the startup intro animation if active.
    pub fn skip_intro(&mut self) -> bool {
        self.motion.skip_intro()
    }

    /// Triggers a crisp diagonal reveal sweep on the main workspace canvas.
    pub fn trigger_view_sweep(&mut self) {
        self.motion.trigger_view_sweep();
    }

    /// Triggers a smooth backdrop scrim fade-in behind a floating dialog.
    pub fn trigger_modal_scrim(&mut self) {
        self.motion.trigger_modal_scrim();
    }

    /// Advances active motion timers deterministically by `dt_ms`.
    pub fn advance_motion(&mut self, dt_ms: u64) {
        let (w, h) = self.last_terminal_size.get();
        if (w > 0 || h > 0) && (w < 24 || h < 10) {
            self.motion.skip_intro();
        }
        self.motion.advance(dt_ms);
        self.maybe_open_whats_new();
    }

    /// Returns `true` when 60 FPS rendering should be used (active intro, transitions,
    /// streaming/thinking output, or running ingest/Kanban tasks).
    pub fn needs_high_fps(&self) -> bool {
        let active_running = self
            .active_session()
            .is_some_and(|s| s.status == hespa_proto::SessionStatus::Running)
            || self.active_session_id().is_some_and(|sid| {
                self.stream_buffer.get(&sid).is_some_and(|s| !s.is_empty())
                    || self
                        .thinking_buffer
                        .get(&sid)
                        .is_some_and(|s| !s.is_empty())
            })
            || self
                .playbook_progress
                .as_ref()
                .is_some_and(|p| p.stage != "done" && p.stage != "error")
            || (matches!(self.modal, Modal::Kanban { .. })
                && self
                    .kanban_tasks
                    .iter()
                    .any(|t| t.status == KanbanStatus::Running));
        let jump_live = self.pending_chat_jump.get().is_some()
            || self
                .chat_highlight
                .get()
                .is_some_and(|h| h.active_at(std::time::Instant::now()));
        self.motion.needs_high_fps(active_running) || jump_live
    }

    /// Returns `(hits, misses)` for the chat transcript Markdown/wrap cache.
    pub fn chat_cache_stats(&self) -> (u64, u64) {
        let cache = self.chat_cache.borrow();
        (cache.hits, cache.misses)
    }

    /// Looks up a rendered fenced code block by index (history blocks followed by live stream blocks).
    pub fn chat_code_block(&self, idx: usize) -> Option<String> {
        let cache = self.chat_cache.borrow();
        if idx < cache.history_code_blocks.len() {
            return cache.history_code_blocks.get(idx).cloned();
        }
        let live_idx = idx.saturating_sub(cache.history_code_blocks.len());
        cache.live_code_blocks.get(live_idx).cloned()
    }

    /// Returns the recently copied code block index for the active session (valid ~2s / 60 ticks).
    pub fn active_copied_code_block(&self) -> Option<usize> {
        let active_sid = self.active_session_id()?;
        let (sid, idx, copied_tick) = self.copied_code_block?;
        if sid == active_sid && self.tick.saturating_sub(copied_tick) <= 60 {
            Some(idx)
        } else {
            None
        }
    }

    /// Number of board columns (`Planned` only renders while it holds tasks).
    pub const KANBAN_BOARD_COLS: usize = 6;

    /// Maps a [`KanbanStatus`] onto its board column index (`0..KANBAN_BOARD_COLS`);
    /// column `0` is the `Planned` column of epic plans waiting for approval.
    pub const fn kanban_board_col(status: KanbanStatus) -> usize {
        match status {
            KanbanStatus::Planned => 0,
            KanbanStatus::Todo => 1,
            KanbanStatus::Ready => 2,
            KanbanStatus::Running => 3,
            KanbanStatus::Review | KanbanStatus::AwaitingCi | KanbanStatus::Blocked => 4,
            KanbanStatus::Done | KanbanStatus::Archived => 5,
        }
    }

    /// Replaces the known epic plans; announces plans that just became ready for approval.
    pub fn apply_kanban_plans(&mut self, plans: Vec<KanbanPlan>) {
        let newly_pending = plans.iter().find(|p| {
            p.status == KanbanPlanStatus::Pending
                && !self
                    .kanban_plans
                    .iter()
                    .any(|old| old.board == p.board && old.status == KanbanPlanStatus::Pending)
        });
        if let Some(plan) = newly_pending
            && !self.kanban_plans.is_empty()
        {
            self.status_banner = Some(format!(
                "Epic plan `{}` is ready for approval ({} tasks)",
                plan.board, plan.task_count
            ));
        }
        self.kanban_plans = plans;
        if let Modal::Kanban {
            mode: KanbanModalMode::Plans { selected },
            ..
        } = &mut self.modal
        {
            *selected = (*selected).min(self.kanban_plans.len().saturating_sub(1));
        }
    }

    /// The open epic plan the Kanban banner shows: the filtered board's plan, else (all boards)
    /// the first open plan, pending before drafting and the default board first.
    pub fn banner_kanban_plan(&self) -> Option<&KanbanPlan> {
        if let Some(board) = &self.kanban_board_filter {
            return self
                .kanban_plans
                .iter()
                .find(|p| p.board == *board && p.status.is_open());
        }
        kanban_ship::sorted_plans(&self.kanban_plans)
            .into_iter()
            .filter(|p| p.status.is_open())
            .min_by_key(|p| {
                (
                    p.status != KanbanPlanStatus::Pending,
                    p.board != self.kanban_board,
                )
            })
    }

    /// Open epic plans besides the banner plan (for the `+N more` hint).
    pub fn other_open_kanban_plans(&self) -> usize {
        let open = self
            .kanban_plans
            .iter()
            .filter(|p| p.status.is_open())
            .count();
        open.saturating_sub(usize::from(self.banner_kanban_plan().is_some()))
    }

    /// Opens the compact Bot & Thread switcher modal (`Ctrl+T` / `/bots` / narrow `<88` header pill).
    pub fn open_bot_switcher(&mut self) {
        let items = self.filtered_bot_switcher_items("");
        let selected = items.iter().position(|it| it.is_active).unwrap_or(0);
        self.modal = Modal::BotSwitcher {
            query: String::new(),
            selected,
        };
    }

    /// Returns flattened, optionally filtered bots & threads for `Modal::BotSwitcher`.
    pub fn filtered_bot_switcher_items(&self, query: &str) -> Vec<BotSwitcherItem> {
        let needle = query.trim().to_ascii_lowercase();
        let mut out = Vec::new();
        for (bot_idx, bot) in self.bots.iter().enumerate() {
            let eng = engine_short_tag(bot.engine);
            let sessions = self.sessions_by_bot.get(&bot.id);
            let bot_active = bot_idx == self.selected_bot_idx && self.active_remote.is_none();
            let bot_matches = needle.is_empty()
                || bot.name.to_ascii_lowercase().contains(&needle)
                || eng.contains(&needle);
            if bot_matches {
                let first_sid = sessions.and_then(|s| s.first()).map(|s| s.id);
                out.push(BotSwitcherItem {
                    bot_idx,
                    bot_id: bot.id,
                    session_id: first_sid,
                    label: bot.name.clone(),
                    meta: format!("{eng} · {} threads", sessions.map_or(0, Vec::len)),
                    is_active: bot_active && self.selected_session_id == first_sid,
                });
            }
            if let Some(list) = sessions {
                for sess in list.iter().skip(1) {
                    let hay = format!("{} {}", bot.name, sess.title).to_ascii_lowercase();
                    if needle.is_empty() || hay.contains(&needle) {
                        out.push(BotSwitcherItem {
                            bot_idx,
                            bot_id: bot.id,
                            session_id: Some(sess.id),
                            label: format!("  └ {}", sess.title),
                            meta: if sess.worktree_path.is_some() {
                                format!("{} · ⎇ worktree", bot.name)
                            } else {
                                bot.name.clone()
                            },
                            is_active: bot_active && self.selected_session_id == Some(sess.id),
                        });
                    }
                }
            }
        }
        out
    }

    /// Which top-bar Quick-Nav tab is currently active.
    pub fn active_top_nav_tab(&self) -> Option<TopNavTab> {
        match &self.modal {
            Modal::None => Some(TopNavTab::Chat),
            Modal::Kanban { .. } => Some(TopNavTab::Kanban),
            Modal::Playbooks { .. } => Some(TopNavTab::Playbooks),
            Modal::Memory { .. } => Some(TopNavTab::Memory),
            Modal::Rooms { .. } => Some(TopNavTab::Rooms),
            Modal::Jobs { .. } | Modal::CreateJob { .. } => Some(TopNavTab::Jobs),
            Modal::Postfach { .. } => Some(TopNavTab::Inbox),
            Modal::NeedsYou { .. } => Some(TopNavTab::NeedsYou),
            Modal::Mission { .. } => Some(TopNavTab::Mission),
            Modal::Audit { .. } => Some(TopNavTab::Audit),
            Modal::Hooks { .. } => Some(TopNavTab::Hooks),
            Modal::Hosts { .. } => Some(TopNavTab::Hosts),
            Modal::Evolution { .. } => Some(TopNavTab::Evolution),
            _ => None,
        }
    }

    /// Flattened navigable rows for the `EvolutionTab::Archive` tab (campaigns with nested variants).
    pub fn evolution_archive_rows(&self) -> Vec<EvolutionArchiveRow> {
        let mut rows = Vec::new();
        for camp in &self.evolution_campaigns {
            rows.push(EvolutionArchiveRow::Campaign(camp.id));
            for var in self
                .evolution_variants
                .iter()
                .filter(|v| v.campaign_id == camp.id)
            {
                rows.push(EvolutionArchiveRow::Variant {
                    campaign_id: camp.id,
                    variant_id: var.id,
                });
            }
        }
        rows
    }

    /// Recomputes `evolution_summary` from local `evolution_*` vectors (used in demo mode & incremental updates).
    pub fn recompute_evolution_summary(&mut self) {
        self.evolution_summary = EvolutionSummary {
            open_episodes: self
                .evolution_episodes
                .iter()
                .filter(|e| !e.consumed)
                .count() as u32,
            pending_candidates: self
                .evolution_candidates
                .iter()
                .filter(|c| {
                    matches!(
                        c.status,
                        EvolutionCandidateStatus::Candidate | EvolutionCandidateStatus::Verified
                    )
                })
                .count() as u32,
            active_skills: self
                .evolution_candidates
                .iter()
                .filter(|c| c.status == EvolutionCandidateStatus::Active)
                .count() as u32,
            retired_skills: self
                .evolution_candidates
                .iter()
                .filter(|c| c.status == EvolutionCandidateStatus::Retired)
                .count() as u32,
            campaigns_count: self.evolution_campaigns.len() as u32,
            passed_variants: self
                .evolution_variants
                .iter()
                .filter(|v| {
                    matches!(
                        v.status,
                        EvolutionVariantStatus::Passed | EvolutionVariantStatus::Promoted
                    )
                })
                .count() as u32,
            frontier_variants: self
                .evolution_variants
                .iter()
                .filter(|v| {
                    v.pareto_frontier
                        && matches!(
                            v.status,
                            EvolutionVariantStatus::Passed | EvolutionVariantStatus::Promoted
                        )
                })
                .count() as u32,
        };
    }

    /// Active or paused [`SessionGoal`] attached to the currently viewed session.
    pub fn active_goal(&self) -> Option<&SessionGoal> {
        let sid = self.active_session_id()?;
        self.goals_by_session.get(&sid)
    }

    /// Active or paused [`SessionLoop`] attached to the currently viewed session.
    pub fn active_loop(&self) -> Option<&SessionLoop> {
        let sid = self.active_session_id()?;
        self.loops_by_session.get(&sid)
    }

    /// Open Kanban task count (live task list if loaded, else `HelloAck.kanban_open_count`).
    pub fn effective_kanban_open_count(&self) -> usize {
        if !self.kanban_tasks.is_empty() {
            self.kanban_tasks
                .iter()
                .filter(|t| t.status.is_open())
                .count()
        } else {
            self.kanban_open_count
        }
    }

    /// Distinct sorted board names present in `kanban_tasks`.
    pub fn distinct_kanban_boards(&self) -> Vec<String> {
        let mut boards: Vec<String> = self.kanban_tasks.iter().map(|t| t.board.clone()).collect();
        boards.sort();
        boards.dedup();
        boards
    }

    /// Target board name for creating new Kanban tasks / Epics (active filter or default `kanban_board`).
    pub fn active_kanban_target_board(&self) -> String {
        self.kanban_board_filter
            .clone()
            .unwrap_or_else(|| self.kanban_board.clone())
    }

    /// Cycles `kanban_board_filter`: `None` (all boards) → each sorted distinct board → `None`.
    pub fn cycle_kanban_board_filter(&mut self) {
        let boards = self.distinct_kanban_boards();
        if boards.is_empty() {
            self.kanban_board_filter = None;
            return;
        }
        self.kanban_board_filter = match &self.kanban_board_filter {
            None => Some(boards[0].clone()),
            Some(cur) => match boards.iter().position(|b| b == cur) {
                Some(idx) if idx + 1 < boards.len() => Some(boards[idx + 1].clone()),
                _ => None,
            },
        };
    }

    /// Returns Kanban tasks filtered by active board filter & optional status in canonical workflow order.
    pub fn visible_kanban_tasks(&self, status_filter: Option<KanbanStatus>) -> Vec<&KanbanTask> {
        let mut out: Vec<&KanbanTask> = Vec::new();
        let columns: &[KanbanStatus] = match status_filter {
            Some(s) => match s {
                KanbanStatus::Planned => &[KanbanStatus::Planned],
                KanbanStatus::Todo => &[KanbanStatus::Todo],
                KanbanStatus::Ready => &[KanbanStatus::Ready],
                KanbanStatus::Running => &[KanbanStatus::Running],
                KanbanStatus::Review => &[KanbanStatus::Review],
                KanbanStatus::AwaitingCi => &[KanbanStatus::AwaitingCi],
                KanbanStatus::Blocked => &[KanbanStatus::Blocked],
                KanbanStatus::Done => &[KanbanStatus::Done],
                KanbanStatus::Archived => &[KanbanStatus::Archived],
            },
            None => &[
                KanbanStatus::Running,
                KanbanStatus::Ready,
                KanbanStatus::Todo,
                KanbanStatus::Planned,
                KanbanStatus::Review,
                KanbanStatus::AwaitingCi,
                KanbanStatus::Blocked,
                KanbanStatus::Done,
            ],
        };
        for &col in columns {
            for task in &self.kanban_tasks {
                if task.status == col
                    && self
                        .kanban_board_filter
                        .as_deref()
                        .is_none_or(|b| task.board == b)
                {
                    out.push(task);
                }
            }
        }
        out
    }

    /// Matching items for the inline `@`-ContextRef autocomplete popup in the Composer.
    pub fn context_ref_popup_matches(&self) -> Vec<ContextRefSuggestion> {
        if self.modal != Modal::None
            || self.focus != Focus::Composer
            || self.context_ref_dismissed
            || self.slash_popup_active()
        {
            return Vec::new();
        }
        let Some((_, _, token)) = extract_at_ref_token(&self.composer, self.composer_cursor) else {
            return Vec::new();
        };
        let needle = token.to_ascii_lowercase();
        let mut combined = builtin_context_refs();
        for item in &self.context_ref_suggestions {
            if !combined
                .iter()
                .any(|existing| existing.token.eq_ignore_ascii_case(&item.token))
            {
                combined.push(item.clone());
            }
        }
        if needle == "@" {
            return combined;
        }
        let bare = needle.trim_start_matches('@');
        let mut scored: Vec<(i32, usize, ContextRefSuggestion)> = Vec::new();
        for (idx, item) in combined.into_iter().enumerate() {
            let tok_low = item.token.to_ascii_lowercase();
            let tok_bare = tok_low.trim_start_matches('@');
            if tok_low == needle {
                scored.push((300, idx, item));
            } else if tok_low.starts_with(&needle) || tok_bare.starts_with(bare) {
                scored.push((200, idx, item));
            } else if tok_low.contains(bare) || item.label.to_ascii_lowercase().contains(bare) {
                scored.push((120, idx, item));
            }
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        scored.into_iter().map(|(_, _, item)| item).collect()
    }

    /// Whether the floating `@`-ContextRef autocomplete popup is currently visible.
    pub fn context_ref_popup_active(&self) -> bool {
        !self.context_ref_popup_matches().is_empty()
    }

    /// Whether a specific tool card is currently expanded.
    pub fn is_tool_expanded(&self, tool_use_id: &str) -> bool {
        self.expand_tools ^ self.expanded_tools.contains(tool_use_id)
    }

    /// Toggles expansion for an individual tool card and returns its new expanded state.
    pub fn toggle_tool_card(&mut self, tool_use_id: &str) -> bool {
        if !self.expanded_tools.remove(tool_use_id) {
            self.expanded_tools.insert(tool_use_id.to_owned());
        }
        self.chat_toggle_rev = self.chat_toggle_rev.wrapping_add(1);
        self.is_tool_expanded(tool_use_id)
    }

    /// Whether a specific `Thought (X.Xs)` block is currently expanded.
    pub fn is_thought_expanded(&self, seq: i64) -> bool {
        (self.expand_thinking || self.expand_tools) ^ self.expanded_thoughts.contains(&seq)
    }

    /// Toggles expansion for an individual thought block and returns its new expanded state.
    pub fn toggle_thought_block(&mut self, seq: i64) -> bool {
        if !self.expanded_thoughts.remove(&seq) {
            self.expanded_thoughts.insert(seq);
        }
        self.chat_toggle_rev = self.chat_toggle_rev.wrapping_add(1);
        self.is_thought_expanded(seq)
    }

    /// Toggles global tool expansion (`Ctrl+O`) and clears per-card overrides.
    pub fn toggle_all_tools(&mut self) {
        self.expand_tools = !self.expand_tools;
        self.expanded_tools.clear();
        self.expanded_thoughts.clear();
        self.chat_toggle_rev = self.chat_toggle_rev.wrapping_add(1);
        self.status_banner = Some(if self.expand_tools {
            "Tool details expanded".to_owned()
        } else {
            "Tool details collapsed".to_owned()
        });
    }

    /// Toggles global thinking expansion (`Ctrl+E`) and clears per-block overrides.
    pub fn toggle_all_thinking(&mut self) {
        self.expand_thinking = !self.expand_thinking;
        self.expanded_thoughts.clear();
        self.chat_toggle_rev = self.chat_toggle_rev.wrapping_add(1);
        self.status_banner = Some(if self.expand_thinking {
            "Thinking expanded".to_owned()
        } else {
            "Thinking collapsed".to_owned()
        });
    }

    /// Matching commands for the floating Slash-Command Autocomplete Popup
    /// (both Hespa harness commands and native Claude Code commands/skills).
    pub fn slash_popup_matches(&self) -> Vec<SlashPopupItem> {
        if self.modal != Modal::None || self.focus != Focus::Composer || self.slash_popup_dismissed
        {
            return Vec::new();
        }
        let input = &self.composer;
        if !input.starts_with('/') || input.contains('\n') {
            return Vec::new();
        }
        let needle = input.to_ascii_lowercase();
        if needle.contains(' ') && !SLASH_COMMANDS.iter().any(|c| c.name.starts_with(&needle)) {
            return Vec::new();
        }

        let mut all: Vec<SlashPopupItem> = SLASH_COMMANDS
            .iter()
            .map(|c| SlashPopupItem {
                name: c.name.to_owned(),
                tooltip: c.tooltip.to_owned(),
                takes_arg: c.takes_arg,
                from_engine: false,
            })
            .collect();

        if !self.engine_slash_commands.is_empty() {
            for cmd in &self.engine_slash_commands {
                let slash_name = if cmd.name.starts_with('/') {
                    cmd.name.clone()
                } else {
                    format!("/{}", cmd.name)
                };
                if all
                    .iter()
                    .any(|existing| existing.name.eq_ignore_ascii_case(&slash_name))
                {
                    continue;
                }
                let tooltip = if cmd.description.trim().is_empty() {
                    "Claude Code command".to_owned()
                } else {
                    cmd.description.clone()
                };
                all.push(SlashPopupItem {
                    name: slash_name,
                    tooltip,
                    takes_arg: !cmd.argument_hint.trim().is_empty(),
                    from_engine: true,
                });
            }
        } else {
            for (name, desc, takes_arg) in DEFAULT_CLAUDE_COMMANDS {
                let slash_name = format!("/{name}");
                if all
                    .iter()
                    .any(|existing| existing.name.eq_ignore_ascii_case(&slash_name))
                {
                    continue;
                }
                all.push(SlashPopupItem {
                    name: slash_name,
                    tooltip: (*desc).to_owned(),
                    takes_arg: *takes_arg,
                    from_engine: true,
                });
            }
        }

        if needle == "/" {
            return all;
        }
        let bare = needle.trim_start_matches('/');
        let mut scored: Vec<(i32, usize, SlashPopupItem)> = Vec::new();
        for (idx, item) in all.into_iter().enumerate() {
            let name_low = item.name.to_ascii_lowercase();
            let name_bare = name_low.trim_start_matches('/');
            if name_low == needle {
                scored.push((300, idx, item));
            } else if name_bare.starts_with(bare) {
                scored.push((200, idx, item));
            } else if !needle.contains(' ') && name_bare.contains(bare) {
                scored.push((120, idx, item));
            }
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        scored.into_iter().map(|(_, _, item)| item).collect()
    }

    /// Whether the floating Slash-Command Autocomplete Popup is currently visible.
    pub fn slash_popup_active(&self) -> bool {
        !self.slash_popup_matches().is_empty()
    }

    /// Returns detected engine statuses from `HelloAck.engines`, omitting deprecated
    /// `EngineKind::Gemini` unless installed on PATH (falling back to the 3 active CLI
    /// engines if `HelloAck` has not arrived yet).
    pub fn effective_engines(&self) -> Vec<EngineAvailability> {
        if !self.engines.is_empty() {
            return self
                .engines
                .iter()
                .filter(|e| e.available || e.engine != EngineKind::Gemini)
                .cloned()
                .collect();
        }
        vec![
            EngineAvailability {
                acp_presets: Vec::new(),
                engine: EngineKind::ClaudeCode,
                available: self.claude_version.is_some(),
                version: self.claude_version.clone(),
                logged_in: self.claude_version.is_some(),
                models: Vec::new(),
            },
            EngineAvailability {
                acp_presets: Vec::new(),
                engine: EngineKind::Codex,
                available: false,
                version: None,
                logged_in: false,
                models: Vec::new(),
            },
            EngineAvailability {
                acp_presets: Vec::new(),
                engine: EngineKind::Antigravity,
                available: false,
                version: None,
                logged_in: false,
                models: Vec::new(),
            },
        ]
    }

    /// Returns selectable CLI engines for Onboarding, Create Bot, and Edit Bot modals.
    /// Omits deprecated `EngineKind::Gemini` when it is not available on PATH, unless
    /// `always_include == Some(EngineKind::Gemini)` (e.g. when editing an existing Gemini bot).
    pub fn visible_engine_choices(&self, always_include: Option<EngineKind>) -> Vec<EngineKind> {
        let gemini_ready = self
            .engines
            .iter()
            .any(|e| e.engine == EngineKind::Gemini && e.available);
        ENGINE_CHOICES
            .iter()
            .copied()
            .filter(|&k| {
                k != EngineKind::Gemini
                    || gemini_ready
                    || always_include == Some(EngineKind::Gemini)
            })
            .collect()
    }

    /// Engines offered by onboarding: the guided first-bot flow has no ACP agent picker,
    /// so `ACP agent` bots are created from the New Bot modal instead.
    pub fn onboarding_engine_choices(&self) -> Vec<EngineKind> {
        self.visible_engine_choices(None)
            .into_iter()
            .filter(|k| *k != EngineKind::Acp)
            .collect()
    }

    /// Returns selectable `(label, model_id)` choices for `engine`, always starting with
    /// `("default", None)` followed by models discovered natively from `self.engines`.
    /// Falls back to Claude CLI aliases ONLY for `EngineKind::ClaudeCode` when offline/empty.
    pub fn models_for_engine(&self, engine: EngineKind) -> Vec<(String, Option<String>)> {
        let mut out = vec![("default".to_owned(), None)];
        let discovered = self
            .engines
            .iter()
            .find(|e| e.engine == engine)
            .map(|e| e.models.as_slice())
            .unwrap_or(&[]);
        if !discovered.is_empty() {
            for m in discovered {
                let display = m.display_name.trim();
                let label = if display.is_empty() || display.eq_ignore_ascii_case(&m.id) {
                    m.id.clone()
                } else {
                    display.to_owned()
                };
                out.push((label, Some(m.id.clone())));
            }
        } else if engine == EngineKind::ClaudeCode {
            out.push(("opus".to_owned(), Some("opus".to_owned())));
            out.push(("sonnet".to_owned(), Some("sonnet".to_owned())));
            out.push(("haiku".to_owned(), Some("haiku".to_owned())));
        }
        out
    }

    /// Returns model choices for the Edit Bot modal. If the bot is still on its original
    /// engine and has a custom model ID not in the discovered list, preserves it as an extra
    /// selectable entry so opening Edit Bot never drops custom models.
    pub fn models_for_edit_bot(
        &self,
        selected_engine: EngineKind,
        original_engine: EngineKind,
        original_model: Option<&str>,
    ) -> Vec<(String, Option<String>)> {
        let mut out = self.models_for_engine(selected_engine);
        if selected_engine == original_engine
            && let Some(orig) = original_model.map(str::trim).filter(|s| !s.is_empty())
            && !out.iter().any(|(_, id)| id.as_deref() == Some(orig))
        {
            out.push((orig.to_owned(), Some(orig.to_owned())));
        }
        out
    }

    /// Resolves a `/model <arg>` or custom picker string against `engine`'s discovered models:
    /// - `"default"` / `"cli"` / `"none"` / `"reset"` -> `None`
    /// - Matching discovered model ID or display name -> canonical model ID
    /// - Any other non-empty string -> passed through verbatim as a custom model ID
    pub fn resolve_model_arg(&self, engine: EngineKind, arg: &str) -> Option<String> {
        let parsed = parse_model_arg(arg)?;
        let choices = self.models_for_engine(engine);
        if let Some((_, Some(id))) = choices.iter().find(|(_, id)| {
            id.as_deref()
                .is_some_and(|m| m.eq_ignore_ascii_case(&parsed))
        }) {
            return Some(id.clone());
        }
        if let Some((_, Some(id))) = choices
            .iter()
            .find(|(label, _)| label.eq_ignore_ascii_case(&parsed))
        {
            return Some(id.clone());
        }
        Some(parsed)
    }

    /// Returns live `RemoteHostState` entries merged with any configured `HostNode`s
    /// not yet present in `remote_hosts`.
    pub fn effective_remote_hosts(&self) -> Vec<RemoteHostState> {
        let mut merged = self.remote_hosts.clone();
        for node in &self.hosts {
            if !merged.iter().any(|r| r.host.id == node.id) {
                merged.push(RemoteHostState {
                    host: node.clone(),
                    connected: false,
                    bots: Vec::new(),
                });
            }
        }
        merged
    }

    /// Filters `shared/KNOWLEDGE/` docs by name or content substring.
    pub fn filtered_knowledge_docs(&self, query: &str) -> Vec<&KnowledgeDoc> {
        let needle = query.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return self.knowledge_docs.iter().collect();
        }
        self.knowledge_docs
            .iter()
            .filter(|doc| {
                doc.name.to_ascii_lowercase().contains(&needle)
                    || doc.content.to_ascii_lowercase().contains(&needle)
            })
            .collect()
    }

    /// Queues any local file or image attachment for the next outgoing message.
    /// Handles surrounding quotes, POSIX backslash escapes, `file://` URLs, and `~/` expansion.
    pub fn attach_path(&mut self, raw_path: &str) -> Result<String, &'static str> {
        let Some(path) = expand_single_path(raw_path) else {
            return Err("Usage: /attach <path>");
        };
        let att = attachment_from_disk_path(&path);
        let filename = att.filename().to_owned();
        self.pending_attachments.push(att);
        Ok(filename)
    }

    /// Alias kept for callers/tests that attach a local image or file path.
    pub fn attach_image_path(&mut self, raw_path: &str) -> Result<String, &'static str> {
        self.attach_path(raw_path)
    }

    /// Appends one or more attachments to `pending_attachments` and returns a crisp toast message.
    pub fn queue_attachments(&mut self, attachments: Vec<Attachment>) -> String {
        let count = attachments.len();
        let single_name = attachments.first().map(|a| a.filename().to_owned());
        self.pending_attachments.extend(attachments);
        match (count, single_name) {
            (0, _) => "No files attached".to_owned(),
            (1, Some(name)) => format!("Attached {name}"),
            (n, _) => format!("Attached {n} files"),
        }
    }

    /// Returns the latest `AssistantText` in the currently active session (for `Ctrl+Y` / `/copy`).
    pub fn latest_assistant_text(&self) -> Option<&str> {
        let sid = self.active_session_id()?;
        if let Some(events) = self.events_by_session.get(&sid)
            && let Some(text) = events.iter().rev().find_map(|ev| match &ev.payload {
                EventPayload::AssistantText { text, .. } => Some(text.as_str()),
                _ => None,
            })
        {
            return Some(text);
        }
        self.stream_buffer
            .get(&sid)
            .map(String::as_str)
            .filter(|s| !s.is_empty())
    }

    /// Extracts the last fenced code block from the latest assistant reply (for `/copy code`).
    pub fn latest_assistant_code_block(&self) -> Option<String> {
        let text = self.latest_assistant_text()?;
        extract_last_code_block(text)
    }

    /// Flattened navigable rows for `Modal::Hosts` Browse view.
    pub fn host_browse_rows(&self) -> Vec<HostBrowseRow> {
        let peers = self.effective_remote_hosts();
        let mut rows = Vec::new();
        for (peer_idx, peer) in peers.iter().enumerate() {
            rows.push(HostBrowseRow::Peer(peer_idx));
            for bot_idx in 0..peer.bots.len() {
                rows.push(HostBrowseRow::RemoteBot { peer_idx, bot_idx });
            }
        }
        rows
    }

    /// Returns checkpoints recorded for the active session.
    pub fn active_session_checkpoints(&self) -> &[Checkpoint] {
        self.active_session_id()
            .and_then(|sid| self.checkpoints_by_session.get(&sid))
            .map_or(&[], Vec::as_slice)
    }

    /// Whether a library item is assigned to `bot_id`.
    pub fn is_library_item_assigned(&self, bot_id: Uuid, item_id: Uuid) -> bool {
        self.bot_library
            .get(&bot_id)
            .is_some_and(|ids| ids.contains(&item_id))
    }

    /// Resolves the `JobAction` for the currently active `Modal::CreateJob` state.
    pub fn resolve_modal_job_action(
        &self,
        action_idx: usize,
        action_arg: &str,
        backup_keep_last: Option<u32>,
    ) -> Result<JobAction, &'static str> {
        let choice = JOB_ACTION_CHOICES
            .get(action_idx)
            .copied()
            .unwrap_or(JobActionChoice::BotPrompt);
        let arg_trimmed = action_arg.trim();
        match choice {
            JobActionChoice::BotPrompt => Ok(JobAction::BotPrompt),
            JobActionChoice::EvolveLayerA => Ok(JobAction::EvolveLayerA),
            JobActionChoice::EvolveLayerB => {
                if let Ok(cid) = Uuid::parse_str(arg_trimmed) {
                    Ok(JobAction::EvolveLayerB { campaign_id: cid })
                } else if arg_trimmed.is_empty() {
                    self.evolution_campaigns
                        .first()
                        .map(|c| JobAction::EvolveLayerB { campaign_id: c.id })
                        .ok_or("Campaign UUID required for Evo-B")
                } else {
                    Err("Invalid Campaign UUID for Evo-B")
                }
            }
            JobActionChoice::Backup => Ok(JobAction::Backup {
                dest_dir: (!arg_trimmed.is_empty()).then(|| arg_trimmed.to_owned()),
                keep_last: backup_keep_last.or(Some(7)),
            }),
            JobActionChoice::Reminder => Ok(JobAction::Reminder),
            JobActionChoice::Digest => Ok(JobAction::Digest { summarize: false }),
            JobActionChoice::DigestSummary => Ok(JobAction::Digest { summarize: true }),
            JobActionChoice::MemoryReview => Ok(JobAction::MemoryReview),
            JobActionChoice::PlaybookQueue => {
                if !arg_trimmed.is_empty() {
                    Ok(JobAction::PlaybookQueue {
                        playbook: arg_trimmed.to_owned(),
                    })
                } else if let Some(first) = self.playbooks.first() {
                    Ok(JobAction::PlaybookQueue {
                        playbook: first.slug.clone(),
                    })
                } else {
                    Err("Playbook name required")
                }
            }
            JobActionChoice::EpicReport => Ok(JobAction::EpicReport {
                board: (!arg_trimmed.is_empty()).then(|| arg_trimmed.to_owned()),
            }),
        }
    }

    /// Creates a blank `Modal::CreateJob` modal (optionally pre-filled with a 1-click preset `1..=5`).
    pub fn open_new_job_modal(&self, preset: Option<u8>) -> Modal {
        let mut modal = Modal::CreateJob {
            editing_job_id: None,
            name: String::new(),
            kind_idx: 0,
            spec: String::new(),
            pre_check_cmd: String::new(),
            prompt: String::new(),
            action_idx: 0,
            action_arg: String::new(),
            backup_keep_last: Some(7),
            delivery_idx: 0,
            use_local_tz: true,
            active_hours: String::new(),
            deliver_to: String::new(),
            timezone: String::new(),
            field: 0,
        };
        if let Some(p) = preset {
            self.apply_job_preset_to_modal(&mut modal, p);
        }
        modal
    }

    /// Creates a `Modal::CreateJob` pre-filled to edit an existing Routine in place.
    pub fn open_edit_job_modal(&self, job: &Job) -> Modal {
        let kind_idx = JOB_KIND_CHOICES
            .iter()
            .position(|k| *k == job.kind)
            .unwrap_or(0);
        let action_idx = JobActionChoice::from_action(&job.action);
        let (action_arg, backup_keep_last) = match &job.action {
            JobAction::BotPrompt
            | JobAction::EvolveLayerA
            | JobAction::Reminder
            | JobAction::Digest { .. }
            | JobAction::MemoryReview => (String::new(), Some(7)),
            JobAction::EvolveLayerB { campaign_id } => (campaign_id.to_string(), Some(7)),
            JobAction::Backup {
                dest_dir,
                keep_last,
            } => (dest_dir.clone().unwrap_or_default(), *keep_last),
            JobAction::PlaybookQueue { playbook } => (playbook.clone(), Some(7)),
            JobAction::EpicReport { board } => (board.clone().unwrap_or_default(), Some(7)),
        };
        let delivery_idx = JOB_DELIVERY_CHOICES
            .iter()
            .position(|d| *d == job.delivery)
            .unwrap_or(0);
        Modal::CreateJob {
            editing_job_id: Some(job.id),
            name: job.name.clone(),
            kind_idx,
            spec: job.spec.clone(),
            pre_check_cmd: job.pre_check_cmd.clone().unwrap_or_default(),
            prompt: job.prompt.clone(),
            action_idx,
            action_arg,
            backup_keep_last,
            delivery_idx,
            use_local_tz: job.use_local_tz,
            active_hours: job.active_hours.clone().unwrap_or_default(),
            deliver_to: hespa_proto::DeliveryTarget::join(&job.deliver_to),
            timezone: job.timezone.clone().unwrap_or_default(),
            field: 0,
        }
    }

    /// A `Modal::CreateJob` prefilled for a one-shot reminder (`/remind`).
    pub fn open_remind_modal(&self, text: &str) -> Modal {
        let kind_idx = JOB_KIND_CHOICES
            .iter()
            .position(|k| *k == JobKind::At)
            .unwrap_or(0);
        let action_idx = JOB_ACTION_CHOICES
            .iter()
            .position(|c| *c == JobActionChoice::Reminder)
            .unwrap_or(0);
        Modal::CreateJob {
            editing_job_id: None,
            name: if text.trim().is_empty() {
                String::new()
            } else {
                reminder_job_name(text)
            },
            kind_idx,
            spec: String::new(),
            pre_check_cmd: String::new(),
            prompt: text.trim().to_owned(),
            action_idx,
            action_arg: String::new(),
            backup_keep_last: Some(7),
            delivery_idx: 0,
            use_local_tz: true,
            active_hours: String::new(),
            deliver_to: String::new(),
            timezone: String::new(),
            field: 2,
        }
    }

    /// A one-shot reminder job for the active bot (`/remind <when> | <text>`).
    pub fn build_reminder_spec(&self, when: &str, text: &str) -> Option<CreateJobSpec> {
        let bot_id = self.active_bot()?.id;
        let (when, text) = (when.trim(), text.trim());
        if when.is_empty() || text.is_empty() {
            return None;
        }
        Some(CreateJobSpec {
            bot_id,
            name: reminder_job_name(text),
            kind: JobKind::At,
            spec: when.to_owned(),
            prompt: text.to_owned(),
            target: JobTarget::Thread,
            active_hours: None,
            idle_only: false,
            pre_check_cmd: None,
            quota_policy: QuotaPolicy::Run,
            action: JobAction::Reminder,
            delivery: JobDelivery::InboxOnOutput,
            use_local_tz: true,
            timezone: None,
            deliver_to: Vec::new(),
        })
    }

    /// Applies one of the 5 domain-agnostic 1-click Routine presets (`1..=5`) to a `Modal::CreateJob`.
    pub fn apply_job_preset_to_modal(&self, modal: &mut Modal, preset: u8) -> bool {
        let Modal::CreateJob {
            editing_job_id,
            name,
            kind_idx,
            spec,
            pre_check_cmd,
            prompt,
            action_idx,
            action_arg,
            backup_keep_last,
            delivery_idx,
            use_local_tz,
            active_hours,
            ..
        } = modal
        else {
            return false;
        };
        if editing_job_id.is_some() {
            return false;
        }
        let kind_pos = |k: JobKind| JOB_KIND_CHOICES.iter().position(|c| *c == k).unwrap_or(0);
        let deliv_pos = |d: JobDelivery| {
            JOB_DELIVERY_CHOICES
                .iter()
                .position(|c| *c == d)
                .unwrap_or(0)
        };
        match preset {
            1 => {
                // Nightly Skill Evolution (Layer A)
                *name = "nightly-skill-evolution".to_owned();
                *kind_idx = kind_pos(JobKind::Cron);
                *spec = "0 3 * * *".to_owned();
                *pre_check_cmd = String::new();
                *prompt = String::new();
                *action_idx = 1;
                *action_arg = String::new();
                *backup_keep_last = Some(7);
                *delivery_idx = deliv_pos(JobDelivery::InboxOnOutput);
                *use_local_tz = true;
                *active_hours = String::new();
                true
            }
            2 => {
                // Weekly Code Archive (Layer B)
                *name = "weekly-code-archive".to_owned();
                *kind_idx = kind_pos(JobKind::Cron);
                *spec = "0 4 * * 0".to_owned();
                *pre_check_cmd = String::new();
                *prompt = String::new();
                *action_idx = 2;
                *action_arg = self
                    .evolution_campaigns
                    .first()
                    .map(|c| c.id.to_string())
                    .unwrap_or_default();
                *backup_keep_last = Some(7);
                *delivery_idx = deliv_pos(JobDelivery::InboxOnOutput);
                *use_local_tz = true;
                *active_hours = String::new();
                true
            }
            3 => {
                // Daily Auto-Backup (0 LLM tokens)
                *name = "daily-auto-backup".to_owned();
                *kind_idx = kind_pos(JobKind::Cron);
                *spec = "0 2 * * *".to_owned();
                *pre_check_cmd = String::new();
                *prompt = String::new();
                *action_idx = 3;
                *action_arg = String::new();
                *backup_keep_last = Some(7);
                *delivery_idx = deliv_pos(JobDelivery::InboxOnOutput);
                *use_local_tz = true;
                *active_hours = String::new();
                true
            }
            4 => {
                // Repo CI Watcher
                *name = "repo-ci-watcher".to_owned();
                *kind_idx = kind_pos(JobKind::Every);
                *spec = "1800".to_owned();
                *pre_check_cmd = "git status --porcelain".to_owned();
                *prompt = "Inspect repository status, failing tests, and CI checks; call nothing_to_do if green."
                    .to_owned();
                *action_idx = 0;
                *action_arg = String::new();
                *backup_keep_last = Some(7);
                *delivery_idx = deliv_pos(JobDelivery::InboxOnOutput);
                *use_local_tz = true;
                *active_hours = String::new();
                true
            }
            5 => {
                // Morning Brief
                *name = "morning-brief".to_owned();
                *kind_idx = kind_pos(JobKind::Cron);
                *spec = "0 8 * * 1-5".to_owned();
                *pre_check_cmd = String::new();
                *prompt =
                    "Summarize recent commits, open PRs, and today's top priorities concisely."
                        .to_owned();
                *action_idx = 0;
                *action_arg = String::new();
                *backup_keep_last = Some(7);
                *delivery_idx = deliv_pos(JobDelivery::ChannelPush);
                *use_local_tz = true;
                *active_hours = String::new();
                true
            }
            _ => false,
        }
    }

    /// Builds a `CreateJobSpec` from the `Modal::CreateJob` wizard (when creating a new routine).
    pub fn build_create_job_spec(&self) -> Option<CreateJobSpec> {
        let bot_id = self.active_bot()?.id;
        if let Modal::CreateJob {
            editing_job_id: None,
            name,
            kind_idx,
            spec,
            pre_check_cmd,
            prompt,
            action_idx,
            action_arg,
            backup_keep_last,
            delivery_idx,
            use_local_tz,
            active_hours,
            deliver_to,
            timezone,
            ..
        } = &self.modal
        {
            let name_trimmed = name.trim();
            if name_trimmed.is_empty() {
                return None;
            }
            let action = self
                .resolve_modal_job_action(*action_idx, action_arg, *backup_keep_last)
                .ok()?;
            let prompt_trimmed = prompt.trim();
            if matches!(action, JobAction::BotPrompt | JobAction::Reminder)
                && prompt_trimmed.is_empty()
            {
                return None;
            }
            let deliver_to = hespa_proto::DeliveryTarget::parse_list(deliver_to).ok()?;
            let timezone = Some(timezone.trim().to_owned()).filter(|tz| !tz.is_empty());
            let kind = JOB_KIND_CHOICES
                .get(*kind_idx)
                .copied()
                .unwrap_or(JobKind::Cron);
            let spec_trimmed = spec.trim();
            let effective_spec = if spec_trimmed.is_empty() {
                match kind {
                    JobKind::Cron => "0 9 * * 1-5",
                    JobKind::Heartbeat | JobKind::Every => "1800",
                    JobKind::FileWatch => ".",
                    JobKind::Webhook => "hook",
                    JobKind::At | JobKind::FeedWatch | JobKind::CalendarWatch => "",
                }
                .to_owned()
            } else {
                spec_trimmed.to_owned()
            };
            let pre_check = {
                let p = pre_check_cmd.trim();
                (!p.is_empty()).then(|| p.to_owned())
            };
            let active_hours_opt = {
                let a = active_hours.trim();
                (!a.is_empty()).then(|| a.to_owned())
            };
            let delivery = JOB_DELIVERY_CHOICES
                .get(*delivery_idx)
                .copied()
                .unwrap_or(JobDelivery::InboxOnOutput);
            return Some(CreateJobSpec {
                bot_id,
                name: name_trimmed.to_owned(),
                kind,
                spec: effective_spec,
                prompt: prompt_trimmed.to_owned(),
                target: JobTarget::Thread,
                active_hours: active_hours_opt,
                idle_only: false,
                pre_check_cmd: pre_check,
                quota_policy: QuotaPolicy::SkipWhenHigh,
                action,
                delivery,
                use_local_tz: *use_local_tz,
                timezone,
                deliver_to,
            });
        }
        None
    }

    /// Builds `(job_id, UpdateJobSpec)` from `Modal::CreateJob` when editing an existing routine.
    pub fn build_update_job_spec(&self) -> Option<(Uuid, UpdateJobSpec)> {
        if let Modal::CreateJob {
            editing_job_id: Some(job_id),
            name,
            kind_idx,
            spec,
            pre_check_cmd,
            prompt,
            action_idx,
            action_arg,
            backup_keep_last,
            delivery_idx,
            use_local_tz,
            active_hours,
            deliver_to,
            timezone,
            ..
        } = &self.modal
        {
            let name_trimmed = name.trim();
            if name_trimmed.is_empty() {
                return None;
            }
            let action = self
                .resolve_modal_job_action(*action_idx, action_arg, *backup_keep_last)
                .ok()?;
            let prompt_trimmed = prompt.trim();
            if matches!(action, JobAction::BotPrompt | JobAction::Reminder)
                && prompt_trimmed.is_empty()
            {
                return None;
            }
            let deliver_to = hespa_proto::DeliveryTarget::parse_list(deliver_to).ok()?;
            let timezone = Some(timezone.trim().to_owned()).filter(|tz| !tz.is_empty());
            let kind = JOB_KIND_CHOICES
                .get(*kind_idx)
                .copied()
                .unwrap_or(JobKind::Cron);
            let spec_trimmed = spec.trim();
            let effective_spec = if spec_trimmed.is_empty() {
                match kind {
                    JobKind::Cron => "0 9 * * 1-5",
                    JobKind::Heartbeat | JobKind::Every => "1800",
                    JobKind::FileWatch => ".",
                    JobKind::Webhook => "hook",
                    JobKind::At | JobKind::FeedWatch | JobKind::CalendarWatch => "",
                }
                .to_owned()
            } else {
                spec_trimmed.to_owned()
            };
            let pre_check = {
                let p = pre_check_cmd.trim();
                (!p.is_empty()).then(|| p.to_owned())
            };
            let active_hours_opt = {
                let a = active_hours.trim();
                (!a.is_empty()).then(|| a.to_owned())
            };
            let delivery = JOB_DELIVERY_CHOICES
                .get(*delivery_idx)
                .copied()
                .unwrap_or(JobDelivery::InboxOnOutput);
            return Some((
                *job_id,
                UpdateJobSpec {
                    name: Some(name_trimmed.to_owned()),
                    kind: Some(kind),
                    spec: Some(effective_spec),
                    prompt: Some(prompt_trimmed.to_owned()),
                    target: None,
                    active_hours: Some(active_hours_opt),
                    idle_only: None,
                    pre_check_cmd: Some(pre_check),
                    quota_policy: None,
                    action: Some(action),
                    delivery: Some(delivery),
                    use_local_tz: Some(*use_local_tz),
                    timezone: Some(timezone),
                    deliver_to: Some(deliver_to),
                    enabled: None,
                },
            ));
        }
        None
    }

    /// Durable run history entries for a specific routine, ordered newest-first.
    pub fn runs_for_job(&self, job_id: Uuid) -> Vec<&JobRun> {
        let mut runs: Vec<&JobRun> = self
            .job_runs
            .iter()
            .filter(|r| r.job_id == job_id)
            .collect();
        runs.sort_by_key(|r| std::cmp::Reverse(r.started_at));
        runs
    }

    /// Builds a `CreateLibraryItemSpec` from `Modal::Library` Create sub-view.
    pub fn build_create_library_item_spec(&self) -> Option<CreateLibraryItemSpec> {
        if let Modal::Library {
            mode:
                LibraryModalMode::Create {
                    kind_idx,
                    name,
                    description,
                    content,
                    ..
                },
            ..
        } = &self.modal
        {
            let n = name.trim();
            let c = content.trim();
            if n.is_empty() || c.is_empty() {
                return None;
            }
            let kind = LIBRARY_KIND_CHOICES
                .get(*kind_idx)
                .copied()
                .unwrap_or(LibraryItemKind::Skill);
            return Some(CreateLibraryItemSpec {
                kind,
                name: n.to_owned(),
                description: description.trim().to_owned(),
                content: c.to_owned(),
            });
        }
        None
    }

    /// Total unread Postfach digests + pending `USER.md` proposals + pending DM pairing codes.
    pub fn unread_inbox_count(&self) -> usize {
        let unread_digests = self.postfach.iter().filter(|p| !p.read).count();
        let pending_proposals = self
            .proposals
            .iter()
            .filter(|p| p.status == ProposalStatus::Pending)
            .count();
        unread_digests + pending_proposals + self.pairing_codes.len()
    }

    /// Flattened navigable list for the Inbox overlay:
    /// pending DM pairing codes first, then pending proposals, then unread digests, then read digests.
    pub fn inbox_entries(&self) -> Vec<InboxEntry> {
        let mut entries = Vec::new();
        for code in &self.pairing_codes {
            entries.push(InboxEntry::Pairing(code.code.clone()));
        }
        for p in &self.proposals {
            if p.status == ProposalStatus::Pending {
                entries.push(InboxEntry::Proposal(p.id));
            }
        }
        for item in &self.postfach {
            if !item.read {
                entries.push(InboxEntry::Digest(item.id));
            }
        }
        for item in &self.postfach {
            if item.read {
                entries.push(InboxEntry::Digest(item.id));
            }
        }
        entries
    }

    /// Returns the container sandbox configuration for the currently active bot, if any.
    pub fn active_bot_sandbox(&self) -> Option<&BotSandboxConfig> {
        let bot = self.active_bot()?;
        self.bot_sandboxes.get(&bot.id)
    }

    /// Jobs scoped to the active bot (or all jobs if no bot is selected).
    pub fn active_bot_jobs(&self) -> Vec<&Job> {
        if let Some(bot) = self.active_bot() {
            self.jobs.iter().filter(|j| j.bot_id == bot.id).collect()
        } else {
            self.jobs.iter().collect()
        }
    }

    /// Returns the flattened list of navigable rows in the sidebar.
    pub fn sidebar_entries(&self) -> Vec<SidebarEntry> {
        let mut entries = Vec::new();
        for (idx, bot) in self.bots.iter().enumerate() {
            entries.push(SidebarEntry::BotHeader {
                bot_id: bot.id,
                bot_idx: idx,
            });
            if idx == self.selected_bot_idx
                && let Some(sessions) = self.sessions_by_bot.get(&bot.id)
            {
                let mut regular_active: Vec<&Session> = Vec::new();
                let mut kanban_active: Vec<&Session> = Vec::new();
                let mut archived: Vec<&Session> = Vec::new();

                for sess in sessions {
                    if sess.kind == hespa_proto::SessionKind::Main {
                        regular_active.push(sess);
                    } else if sess.archived {
                        archived.push(sess);
                    } else if is_kanban_session_title(&sess.title) {
                        kanban_active.push(sess);
                    } else {
                        regular_active.push(sess);
                    }
                }

                regular_active.sort_by(|a, b| compare_sessions(a, b));
                kanban_active.sort_by(|a, b| compare_sessions(a, b));
                archived.sort_by(|a, b| compare_sessions(a, b));

                for sess in regular_active {
                    entries.push(SidebarEntry::SessionRow {
                        bot_id: bot.id,
                        session_id: sess.id,
                        in_kanban_group: false,
                    });
                }

                if !kanban_active.is_empty() {
                    let unread: u32 = kanban_active.iter().map(|s| s.unread_count).sum();
                    let running = kanban_active
                        .iter()
                        .filter(|s| {
                            matches!(
                                s.status,
                                hespa_proto::SessionStatus::Running
                                    | hespa_proto::SessionStatus::WaitingPermission
                            )
                        })
                        .count();
                    let expanded = self.expanded_kanban_groups.contains(&bot.id);
                    entries.push(SidebarEntry::KanbanGroup {
                        bot_id: bot.id,
                        count: kanban_active.len(),
                        unread,
                        running,
                        expanded,
                    });
                    if expanded {
                        for sess in kanban_active {
                            entries.push(SidebarEntry::SessionRow {
                                bot_id: bot.id,
                                session_id: sess.id,
                                in_kanban_group: true,
                            });
                        }
                    }
                }

                if !archived.is_empty() {
                    let expanded = self.expanded_archive_groups.contains(&bot.id);
                    entries.push(SidebarEntry::ArchiveGroup {
                        bot_id: bot.id,
                        count: archived.len(),
                        expanded,
                    });
                    if expanded {
                        for sess in archived {
                            entries.push(SidebarEntry::SessionRow {
                                bot_id: bot.id,
                                session_id: sess.id,
                                in_kanban_group: is_kanban_session_title(&sess.title),
                            });
                        }
                    }
                }
            }
        }
        entries
    }

    /// Ensures the collapsible sidebar group containing `session_id` (if Kanban or Archive)
    /// is expanded so the user can see the active thread in the tree.
    pub fn reveal_session_in_sidebar(&mut self, bot_id: Uuid, session_id: Uuid) {
        let Some(sess) = self
            .sessions_by_bot
            .get(&bot_id)
            .and_then(|list| list.iter().find(|s| s.id == session_id))
        else {
            return;
        };
        if sess.kind == hespa_proto::SessionKind::Main {
            return;
        }
        if sess.archived {
            self.expanded_archive_groups.insert(bot_id);
        } else if is_kanban_session_title(&sess.title) {
            self.expanded_kanban_groups.insert(bot_id);
        }
    }

    /// Opens the 2-step Guided Onboarding flow (Step 1: Engines, Step 2: First Bot).
    pub fn open_onboarding(&mut self) {
        let choices = self.onboarding_engine_choices();
        let default_engine_idx = self
            .engines
            .iter()
            .find(|e| e.available)
            .and_then(|avail| choices.iter().position(|k| *k == avail.engine))
            .unwrap_or(0);
        let workspace = self.default_workspace_for("main");
        self.modal = Modal::Onboarding {
            step: 0,
            name: "main".to_owned(),
            workspace,
            workspace_custom: false,
            engine_idx: default_engine_idx,
            perm_idx: 0,
            field: 0,
        };
    }

    /// Opens the Create Bot modal pre-filled with a clean default workspace.
    pub fn open_create_bot_modal(&mut self) {
        let choices = self.visible_engine_choices(None);
        let default_engine_idx = self
            .engines
            .iter()
            .find(|e| e.available)
            .and_then(|avail| choices.iter().position(|k| *k == avail.engine))
            .unwrap_or(0);
        let workspace = self.default_workspace_for("bot");
        self.modal = Modal::CreateBot {
            name: String::new(),
            workspace,
            workspace_custom: false,
            engine_idx: default_engine_idx,
            persona: String::new(),
            model_idx: 0,
            perm_idx: 0,
            acp_agent: self.default_acp_agent(),
            field: 0,
        };
    }

    /// Opens the Edit Bot modal pre-populated from the currently selected bot.
    pub fn open_edit_bot_modal(&mut self) -> bool {
        let Some(bot) = self.active_bot().cloned() else {
            self.status_banner = Some("No active bot to edit".to_owned());
            return false;
        };
        let choices = self.visible_engine_choices(Some(bot.engine));
        let engine_idx = choices.iter().position(|e| *e == bot.engine).unwrap_or(0);
        let model_choices = self.models_for_edit_bot(bot.engine, bot.engine, bot.model.as_deref());
        let model_idx = match bot.model.as_deref() {
            None => 0,
            Some(m) => model_choices
                .iter()
                .position(|(_, choice)| choice.as_deref() == Some(m))
                .unwrap_or(0),
        };
        let effort_idx = ReasoningEffort::ALL
            .iter()
            .position(|e| *e == bot.effort)
            .unwrap_or(0);
        let perm_idx = PERMISSION_CHOICES
            .iter()
            .position(|p| *p == bot.permissions)
            .unwrap_or(0);
        let sandbox_cfg = self.bot_sandboxes.get(&bot.id);
        let sandbox_idx = sandbox_cfg
            .and_then(|cfg| SANDBOX_MODE_CHOICES.iter().position(|m| *m == cfg.mode))
            .unwrap_or(0);
        let sandbox_network_none = sandbox_cfg.is_some_and(|cfg| cfg.network_none);
        let sandbox_image = sandbox_cfg.and_then(|cfg| cfg.image.clone());
        let acp_agent = bot
            .acp
            .as_ref()
            .map_or_else(|| self.default_acp_agent(), acp_agent_input);
        self.modal = Modal::EditBot {
            bot_id: bot.id,
            bot_name: bot.name,
            original_engine: bot.engine,
            engine_idx,
            persona: bot.persona,
            model_idx,
            model_touched: false,
            original_model: bot.model,
            effort_idx,
            perm_idx,
            sandbox_idx,
            sandbox_network_none,
            sandbox_image,
            acp_agent,
            field: 0,
        };
        true
    }

    /// ACP presets detected by the daemon (`HelloAck.engines`), installed ones first.
    pub fn acp_presets(&self) -> Vec<AcpPresetInfo> {
        let mut presets: Vec<AcpPresetInfo> = self
            .engines
            .iter()
            .find(|e| e.engine == EngineKind::Acp)
            .map(|e| e.acp_presets.clone())
            .unwrap_or_default();
        presets.sort_by_key(|p| !p.available);
        presets
    }

    /// First installed ACP preset (pre-selected in the bot modals), else empty.
    fn default_acp_agent(&self) -> String {
        self.acp_presets()
            .into_iter()
            .find(|p| p.available)
            .map(|p| p.name)
            .unwrap_or_default()
    }

    /// Cycles the ACP agent field through the detected presets (`step` = ±1).
    pub fn cycle_acp_agent(&self, current: &str, step: isize) -> String {
        let names: Vec<String> = self.acp_presets().into_iter().map(|p| p.name).collect();
        if names.is_empty() {
            return current.to_owned();
        }
        let len = names.len() as isize;
        let next = match names.iter().position(|n| n == current.trim()) {
            Some(i) => (i as isize + step).rem_euclid(len),
            None if step < 0 => len - 1,
            None => 0,
        };
        names[next as usize].clone()
    }

    /// Parses the ACP agent field: a detected preset name, or a command line.
    pub fn parse_acp_agent(&self, input: &str) -> Option<AcpAgentConfig> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return None;
        }
        if self.acp_presets().iter().any(|p| p.name == trimmed) {
            return Some(AcpAgentConfig::from_preset(trimmed));
        }
        acp_config_from_command_line(trimmed)
    }

    /// Opens the instant `/model` picker pre-selected on the active bot's model.
    pub fn open_model_picker(&mut self) -> bool {
        let Some(bot) = self.active_bot().cloned() else {
            self.status_banner = Some("No active bot".to_owned());
            return false;
        };
        let choices = self.models_for_engine(bot.engine);
        let selected = match bot.model.as_deref() {
            None => 0,
            Some(m) => choices
                .iter()
                .position(|(label, choice)| {
                    choice.as_deref() == Some(m) || label.eq_ignore_ascii_case(m)
                })
                .unwrap_or(0),
        };
        self.modal = Modal::ModelPicker {
            selected,
            custom: String::new(),
        };
        true
    }

    /// Opens the instant `/effort` picker pre-selected on the active bot's effort.
    pub fn open_effort_picker(&mut self) -> bool {
        let Some(bot) = self.active_bot() else {
            self.status_banner = Some("No active bot".to_owned());
            return false;
        };
        let selected = ReasoningEffort::ALL
            .iter()
            .position(|e| *e == bot.effort)
            .unwrap_or(0);
        self.modal = Modal::EffortPicker { selected };
        true
    }

    /// Opens the instant `/mode` picker pre-selected on the active bot's permission mode.
    pub fn open_mode_picker(&mut self) -> bool {
        let Some(bot) = self.active_bot() else {
            self.status_banner = Some("No active bot".to_owned());
            return false;
        };
        let selected = MODE_PICKER_CHOICES
            .iter()
            .position(|p| *p == bot.permissions)
            .unwrap_or(0);
        self.modal = Modal::ModePicker { selected };
        true
    }

    pub fn default_workspace_for(&self, name: &str) -> String {
        let slug: String = name
            .trim()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect();
        let folder = if slug.is_empty() { "bot" } else { &slug };
        self.default_bots_dir
            .join(folder)
            .to_string_lossy()
            .into_owned()
    }

    // --- Rich composer editing helpers (char-indexed, UTF-8 safe) ---

    pub fn composer_insert_char(&mut self, c: char) {
        let byte_idx = char_to_byte_idx(&self.composer, self.composer_cursor);
        self.composer.insert(byte_idx, c);
        self.composer_cursor += 1;
        self.composer_history_idx = None;
        self.slash_popup_dismissed = false;
        self.slash_selected = 0;
        self.context_ref_dismissed = false;
        self.context_ref_selected = 0;
        self.sync_composer_scroll();
    }

    /// Inserts a pasted string at `composer_cursor`, normalizing `\r\n` and `\r` to `\n`.
    pub fn composer_insert_str(&mut self, text: &str) {
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        if normalized.is_empty() {
            return;
        }
        let byte_idx = char_to_byte_idx(&self.composer, self.composer_cursor);
        self.composer.insert_str(byte_idx, &normalized);
        self.composer_cursor += normalized.chars().count();
        self.composer_history_idx = None;
        self.slash_popup_dismissed = false;
        self.slash_selected = 0;
        self.context_ref_dismissed = false;
        self.context_ref_selected = 0;
        self.sync_composer_scroll();
    }

    /// Inserts pasted text into the composer, collapsing large multi-line or long
    /// pastes into a compact inline `[Pasted text #N +L lines]` token so the input
    /// box never overflows. Returns `Some(token)` when collapsed.
    pub fn composer_paste_text(&mut self, text: &str) -> Option<String> {
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        let line_count = normalized.lines().count().max(1);
        let char_count = normalized.chars().count();
        if line_count >= PASTE_COLLAPSE_MIN_LINES || char_count >= PASTE_COLLAPSE_MIN_CHARS {
            let id = self.composer_next_paste_id;
            self.composer_next_paste_id = self.composer_next_paste_id.saturating_add(1);
            let token = if line_count > 1 {
                format!("[Pasted text #{id} +{line_count} lines]")
            } else {
                format!("[Pasted text #{id} · {char_count} chars]")
            };
            self.composer_pasted_blocks.push(PastedTextBlock {
                id,
                token: token.clone(),
                text: normalized,
            });
            self.composer_insert_str(&token);
            Some(token)
        } else {
            self.composer_insert_str(&normalized);
            None
        }
    }

    /// Expands all `[Pasted text #N ...]` tokens in `input` back into their full
    /// original pasted text before sending a message to the daemon.
    pub fn composer_expand_pasted_text(&self, input: &str) -> String {
        if self.composer_pasted_blocks.is_empty() {
            return input.to_owned();
        }
        let mut expanded = input.to_owned();
        for block in &self.composer_pasted_blocks {
            if expanded.contains(&block.token) {
                expanded = expanded.replace(&block.token, &block.text);
            }
        }
        expanded
    }

    /// Replaces the char range `[start..end]` in the composer and moves cursor to the end of replacement.
    pub fn composer_replace_char_range(&mut self, start: usize, end: usize, replacement: &str) {
        let start_b = char_to_byte_idx(&self.composer, start);
        let end_b = char_to_byte_idx(&self.composer, end);
        self.composer.replace_range(start_b..end_b, replacement);
        self.composer_cursor = start + replacement.chars().count();
        self.composer_history_idx = None;
        self.context_ref_selected = 0;
        self.sync_composer_scroll();
    }

    pub fn composer_set(&mut self, text: &str) {
        self.composer = text.to_owned();
        self.composer_cursor = self.composer.chars().count();
        self.composer_history_idx = None;
        self.slash_selected = 0;
        self.context_ref_selected = 0;
        self.sync_composer_scroll();
    }

    /// Removes a `\` directly before the cursor and returns true, so Enter can insert a newline
    /// instead of submitting (works on terminals that cannot distinguish Shift+Enter).
    pub fn composer_take_backslash_before_cursor(&mut self) -> bool {
        if self.composer_cursor == 0 {
            return false;
        }
        let start = char_to_byte_idx(&self.composer, self.composer_cursor - 1);
        let end = char_to_byte_idx(&self.composer, self.composer_cursor);
        if &self.composer[start..end] != "\\" {
            return false;
        }
        self.composer.replace_range(start..end, "");
        self.composer_cursor -= 1;
        true
    }

    pub fn composer_backspace(&mut self) {
        if self.composer_cursor == 0 {
            return;
        }
        let end = char_to_byte_idx(&self.composer, self.composer_cursor);
        let prefix = &self.composer[..end];
        if let Some(pos) = self
            .composer_pasted_blocks
            .iter()
            .position(|b| prefix.ends_with(&b.token))
        {
            let block = self.composer_pasted_blocks.remove(pos);
            let token_chars = block.token.chars().count();
            let start = end.saturating_sub(block.token.len());
            self.composer.replace_range(start..end, "");
            self.composer_cursor = self.composer_cursor.saturating_sub(token_chars);
            self.composer_history_idx = None;
            self.slash_popup_dismissed = false;
            self.slash_selected = 0;
            self.context_ref_dismissed = false;
            self.context_ref_selected = 0;
            self.sync_composer_scroll();
            return;
        }
        let start = char_to_byte_idx(&self.composer, self.composer_cursor - 1);
        self.composer.replace_range(start..end, "");
        self.composer_cursor -= 1;
        self.composer_history_idx = None;
        self.slash_popup_dismissed = false;
        self.slash_selected = 0;
        self.context_ref_dismissed = false;
        self.context_ref_selected = 0;
        self.sync_composer_scroll();
    }

    pub fn composer_delete(&mut self) {
        let total = self.composer.chars().count();
        if self.composer_cursor >= total {
            return;
        }
        let start = char_to_byte_idx(&self.composer, self.composer_cursor);
        let end = char_to_byte_idx(&self.composer, self.composer_cursor + 1);
        self.composer.replace_range(start..end, "");
        self.composer_history_idx = None;
        self.slash_popup_dismissed = false;
        self.slash_selected = 0;
        self.context_ref_dismissed = false;
        self.context_ref_selected = 0;
        self.sync_composer_scroll();
    }

    pub fn composer_delete_word(&mut self) {
        if self.composer_cursor == 0 {
            return;
        }
        let chars: Vec<char> = self.composer.chars().collect();
        let mut idx = self.composer_cursor;
        while idx > 0 && chars[idx - 1].is_whitespace() {
            idx -= 1;
        }
        while idx > 0 && !chars[idx - 1].is_whitespace() {
            idx -= 1;
        }
        let start = char_to_byte_idx(&self.composer, idx);
        let end = char_to_byte_idx(&self.composer, self.composer_cursor);
        self.composer.replace_range(start..end, "");
        self.composer_cursor = idx;
        self.composer_history_idx = None;
        self.slash_popup_dismissed = false;
        self.slash_selected = 0;
        self.context_ref_dismissed = false;
        self.context_ref_selected = 0;
        self.sync_composer_scroll();
    }

    pub fn composer_clear(&mut self) {
        self.composer.clear();
        self.composer_cursor = 0;
        self.composer_scroll = 0;
        self.composer_pasted_blocks.clear();
        self.composer_next_paste_id = 1;
        self.composer_history_idx = None;
        self.slash_popup_dismissed = false;
        self.slash_selected = 0;
        self.context_ref_dismissed = false;
        self.context_ref_selected = 0;
    }

    pub fn composer_move_left(&mut self) {
        self.composer_cursor = self.composer_cursor.saturating_sub(1);
        self.sync_composer_scroll();
    }

    pub fn composer_move_right(&mut self) {
        let total = self.composer.chars().count();
        if self.composer_cursor < total {
            self.composer_cursor += 1;
        }
        self.sync_composer_scroll();
    }

    pub fn composer_home(&mut self) {
        self.composer_cursor = 0;
        self.sync_composer_scroll();
    }

    pub fn composer_end(&mut self) {
        self.composer_cursor = self.composer.chars().count();
        self.sync_composer_scroll();
    }

    /// Records a sent message in composer input history (deduplicating consecutive repeats).
    pub fn composer_push_history(&mut self, text: &str) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        if self.composer_history.last().map(String::as_str) != Some(trimmed) {
            self.composer_history.push(trimmed.to_owned());
            if self.composer_history.len() > 100 {
                self.composer_history.remove(0);
            }
        }
        self.composer_history_idx = None;
        self.composer_history_draft.clear();
    }

    /// Keeps `composer_scroll` clamped so the cursor's visual row is always inside
    /// `composer_scroll .. composer_scroll + COMPOSER_MAX_VISIBLE_LINES`.
    pub fn sync_composer_scroll(&mut self) {
        let width = self.last_composer_inner_width.get().max(1) as usize;
        let layout = layout_composer(&self.composer, self.composer_cursor, width);
        let total = layout.lines.len();
        let max_scroll = total.saturating_sub(COMPOSER_MAX_VISIBLE_LINES);
        if self.composer_scroll > max_scroll {
            self.composer_scroll = max_scroll;
        }
        if layout.cursor_row < self.composer_scroll {
            self.composer_scroll = layout.cursor_row;
        } else if layout.cursor_row >= self.composer_scroll + COMPOSER_MAX_VISIBLE_LINES {
            self.composer_scroll = layout.cursor_row + 1 - COMPOSER_MAX_VISIBLE_LINES;
        }
    }

    /// Moves the cursor one visual line up across wrapped/newline rows, scrolling if needed.
    /// When already on visual row `0` (or composer is empty), recalls previous input history.
    pub fn composer_move_up(&mut self) {
        let width = self.last_composer_inner_width.get().max(1) as usize;
        let layout = layout_composer(&self.composer, self.composer_cursor, width);
        if !self.composer.is_empty() && layout.cursor_row > 0 {
            let target_row = layout.cursor_row - 1;
            self.composer_cursor =
                char_index_for_visual_col(&self.composer, &layout, target_row, layout.cursor_col);
            self.sync_composer_scroll();
            return;
        }
        if self.composer_history.is_empty() {
            return;
        }
        let next_idx = match self.composer_history_idx {
            None => {
                self.composer_history_draft = self.composer.clone();
                self.composer_history.len() - 1
            }
            Some(0) => 0,
            Some(i) => i - 1,
        };
        self.composer_history_idx = Some(next_idx);
        self.composer = self.composer_history[next_idx].clone();
        self.composer_cursor = self.composer.chars().count();
        self.slash_popup_dismissed = true;
        self.context_ref_dismissed = true;
        self.sync_composer_scroll();
    }

    /// Moves the cursor one visual line down across wrapped/newline rows, scrolling if needed.
    /// When already on the last visual row (or composer is empty), navigates forward in history.
    pub fn composer_move_down(&mut self) {
        let width = self.last_composer_inner_width.get().max(1) as usize;
        let layout = layout_composer(&self.composer, self.composer_cursor, width);
        let last_row = layout.lines.len().saturating_sub(1);
        if !self.composer.is_empty() && layout.cursor_row < last_row {
            let target_row = layout.cursor_row + 1;
            self.composer_cursor =
                char_index_for_visual_col(&self.composer, &layout, target_row, layout.cursor_col);
            self.sync_composer_scroll();
            return;
        }
        let Some(idx) = self.composer_history_idx else {
            return;
        };
        if idx + 1 < self.composer_history.len() {
            let next_idx = idx + 1;
            self.composer_history_idx = Some(next_idx);
            self.composer = self.composer_history[next_idx].clone();
        } else {
            self.composer_history_idx = None;
            self.composer = std::mem::take(&mut self.composer_history_draft);
        }
        self.composer_cursor = self.composer.chars().count();
        self.slash_popup_dismissed = true;
        self.context_ref_dismissed = true;
        self.sync_composer_scroll();
    }

    pub fn scroll_up(&mut self, lines: u16) {
        let max_scroll = self.last_max_scroll.get();
        if max_scroll == 0 {
            self.scroll_offset = 0;
        } else {
            self.scroll_offset = self.scroll_offset.saturating_add(lines).min(max_scroll);
        }
    }

    pub fn scroll_down(&mut self, lines: u16) {
        self.scroll_offset = self.scroll_offset.saturating_sub(lines);
    }

    pub fn build_create_bot_spec(&self) -> Option<CreateBotSpec> {
        match &self.modal {
            Modal::Onboarding {
                name,
                workspace,
                engine_idx,
                perm_idx,
                ..
            } => {
                if name.trim().is_empty() || workspace.trim().is_empty() {
                    return None;
                }
                let choices = self.onboarding_engine_choices();
                let engine = choices
                    .get(*engine_idx)
                    .copied()
                    .unwrap_or(EngineKind::ClaudeCode);
                let permissions = ONBOARDING_PERMISSION_CHOICES
                    .get(*perm_idx)
                    .copied()
                    .unwrap_or(PermissionMode::BypassPermissions);
                Some(CreateBotSpec {
                    acp: None,
                    name: name.trim().to_owned(),
                    engine,
                    workspace_path: workspace.trim().to_owned(),
                    persona: String::new(),
                    model: None,
                    effort: ReasoningEffort::Default,
                    auth_mode: AuthMode::Subscription,
                    permissions,
                })
            }
            Modal::CreateBot {
                name,
                workspace,
                engine_idx,
                persona,
                model_idx,
                perm_idx,
                acp_agent,
                ..
            } => {
                if name.trim().is_empty() || workspace.trim().is_empty() {
                    return None;
                }
                let choices = self.visible_engine_choices(None);
                let engine = choices
                    .get(*engine_idx)
                    .copied()
                    .unwrap_or(EngineKind::ClaudeCode);
                let model = self
                    .models_for_engine(engine)
                    .get(*model_idx)
                    .and_then(|(_, m)| m.clone());
                let permissions = PERMISSION_CHOICES
                    .get(*perm_idx)
                    .copied()
                    .unwrap_or(PermissionMode::BypassPermissions);
                let acp = if engine == EngineKind::Acp {
                    Some(self.parse_acp_agent(acp_agent)?)
                } else {
                    None
                };
                Some(CreateBotSpec {
                    acp,
                    name: name.trim().to_owned(),
                    engine,
                    workspace_path: workspace.trim().to_owned(),
                    persona: persona.trim().to_owned(),
                    model,
                    effort: ReasoningEffort::Default,
                    auth_mode: AuthMode::Subscription,
                    permissions,
                })
            }
            _ => None,
        }
    }

    pub fn build_update_bot_spec(&self) -> Option<(Uuid, UpdateBotSpec)> {
        if let Modal::EditBot {
            bot_id,
            original_engine,
            engine_idx,
            persona,
            model_idx,
            model_touched,
            original_model,
            effort_idx,
            perm_idx,
            acp_agent,
            ..
        } = &self.modal
        {
            let choices = self.visible_engine_choices(Some(*original_engine));
            let engine = choices.get(*engine_idx).copied();
            let selected_engine = engine.unwrap_or(*original_engine);
            let acp = if selected_engine == EngineKind::Acp {
                let mut cfg = self.parse_acp_agent(acp_agent)?;
                // The modal edits the agent only: keep env vars set via CLI / Web.
                if let Some(prev) = self
                    .bots
                    .iter()
                    .find(|b| b.id == *bot_id)
                    .and_then(|b| b.acp.as_ref())
                {
                    cfg.env.clone_from(&prev.env);
                }
                Some(cfg)
            } else {
                None
            };
            let model = if *model_touched {
                Some(
                    self.models_for_edit_bot(
                        selected_engine,
                        *original_engine,
                        original_model.as_deref(),
                    )
                    .get(*model_idx)
                    .and_then(|(_, m)| m.clone()),
                )
            } else {
                None
            };
            let effort = ReasoningEffort::ALL.get(*effort_idx).copied();
            let permissions = PERMISSION_CHOICES.get(*perm_idx).copied();
            return Some((
                *bot_id,
                UpdateBotSpec {
                    acp,
                    engine,
                    persona: Some(persona.trim().to_owned()),
                    model,
                    effort,
                    permissions,
                    auth_mode: None,
                },
            ));
        }
        None
    }

    pub fn build_edit_bot_sandbox_config(&self) -> Option<BotSandboxConfig> {
        if let Modal::EditBot {
            bot_id,
            sandbox_idx,
            sandbox_network_none,
            sandbox_image,
            ..
        } = &self.modal
        {
            let mode = SANDBOX_MODE_CHOICES
                .get(*sandbox_idx)
                .copied()
                .unwrap_or(SandboxMode::Off);
            return Some(BotSandboxConfig {
                bot_id: *bot_id,
                mode,
                image: sandbox_image.clone(),
                network_none: *sandbox_network_none,
            });
        }
        None
    }
}

/// Text shown in the ACP agent field for a saved config.
fn acp_agent_input(cfg: &AcpAgentConfig) -> String {
    match cfg.preset_name() {
        Some(preset) if cfg.command.trim().is_empty() => preset.to_owned(),
        _ => cfg.command_line(),
    }
}

fn char_to_byte_idx(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map_or(s.len(), |(byte_idx, _)| byte_idx)
}

/// Returns `true` when a thread title represents a Kanban worker thread (`kanban: ...`).
pub fn is_kanban_session_title(title: &str) -> bool {
    let trimmed = title.trim_start();
    trimmed.len() >= 7 && trimmed.as_bytes()[..7].eq_ignore_ascii_case(b"kanban:")
}

/// Strips the redundant leading `kanban:` prefix (case-insensitive) for compact display
/// inside the collapsible `Kanban (N)` sidebar group.
pub fn strip_kanban_prefix(title: &str) -> &str {
    let trimmed = title.trim_start();
    if trimmed.len() >= 7 && trimmed.as_bytes()[..7].eq_ignore_ascii_case(b"kanban:") {
        let rest = trimmed[7..].trim_start();
        if !rest.is_empty() {
            return rest;
        }
    }
    trimmed
}

/// Deterministic smart ordering for sessions within a bot or group:
/// `Main` -> Pinned -> Running / WaitingPermission -> Unread -> `updated_at DESC` -> `created_at DESC`.
pub fn compare_sessions(a: &Session, b: &Session) -> std::cmp::Ordering {
    let main_a = u8::from(a.kind != hespa_proto::SessionKind::Main);
    let main_b = u8::from(b.kind != hespa_proto::SessionKind::Main);
    let pin_a = u8::from(!a.pinned);
    let pin_b = u8::from(!b.pinned);
    let active_a = u8::from(!matches!(
        a.status,
        hespa_proto::SessionStatus::Running | hespa_proto::SessionStatus::WaitingPermission
    ));
    let active_b = u8::from(!matches!(
        b.status,
        hespa_proto::SessionStatus::Running | hespa_proto::SessionStatus::WaitingPermission
    ));
    let unread_a = u8::from(a.unread_count == 0);
    let unread_b = u8::from(b.unread_count == 0);

    main_a
        .cmp(&main_b)
        .then_with(|| pin_a.cmp(&pin_b))
        .then_with(|| active_a.cmp(&active_b))
        .then_with(|| unread_a.cmp(&unread_b))
        .then_with(|| b.updated_at.cmp(&a.updated_at))
        .then_with(|| b.created_at.cmp(&a.created_at))
}

/// Sorts a bot's sessions in place using [`compare_sessions`].
pub fn sort_sessions_in_place(sessions: &mut [Session]) {
    sessions.sort_by(compare_sessions);
}

/// Default job name for a reminder: the first words of its text.
pub fn reminder_job_name(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut name: String = flat.chars().take(40).collect();
    if flat.chars().count() > 40 {
        name.push('…');
    }
    if name.is_empty() {
        "reminder".to_owned()
    } else {
        format!("remind: {name}")
    }
}

/// Splits `/remind <when> | <text>`; `None` when there is no `|` separator.
pub fn parse_remind_arg(arg: &str) -> Option<(String, String)> {
    let (when, text) = arg.split_once('|')?;
    Some((when.trim().to_owned(), text.trim().to_owned()))
}
