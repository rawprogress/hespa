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
pub(crate) use demo::demo_rewind_preview;
pub mod devices;
pub mod endpoint_bots;
mod events;
pub mod history;
pub mod hub;
pub mod identity;
pub mod kanban_ship;
pub mod maintenance;
pub mod memory_view;
pub mod message_actions;
pub(crate) use events::steer_outcome_toast;
pub mod modals;
pub mod pager;
pub mod prompts;
pub mod selection;
pub mod tasks;
#[cfg(test)]
mod tests;
pub mod tool_diff;
pub mod update;
pub mod v5_parsers;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use hespa_proto::{
    AcpAgentConfig, AcpPresetInfo, Attachment, AuditEntry, AuthMode, Bot, BotSandboxConfig,
    ChannelPairingCode, Checkpoint, ConfigIssue, ContextRefSuggestion, CreateBotSpec,
    CreateJobSpec, CreateLibraryItemSpec, DEFAULT_KANBAN_BOARD, EngineAvailability, EngineKind,
    EngineReadiness, EpicReport, EventPayload, EvolutionCampaign, EvolutionCandidate,
    EvolutionCandidateStatus, EvolutionSummary, EvolutionVariant, EvolutionVariantStatus,
    FrictionEpisode, HookConfig, HostNode, InboxMode, Job, JobAction, JobDelivery, JobKind, JobRun,
    JobTarget, KanbanBoardSettings, KanbanComment, KanbanPlan, KanbanPlanStatus, KanbanStatus,
    KanbanTask, KnowledgeDoc, KnowledgeHit, LibraryItem, LibraryItemKind, LibraryItemMeta,
    MemoryFact, MemoryStats, PendingPermission, PermissionMode, PlaybookCapabilities,
    PlaybookGuideSummary, PlaybookIngestProgress, PlaybookObservationSummary, PlaybookSearchHit,
    PlaybookSummary, PostfachItem, ProposalStatus, QuotaPolicy, QuotaStats, RateLimitStatus,
    ReasoningEffort, RecalledFact, RemoteHostState, Room, RoomMessage, SandboxMode, SearchHit,
    Session, SessionEvent, SessionGoal, SessionLoop, SlashCommandInfo, UpdateBotSpec,
    UpdateJobSpec, UpdateStatus, UserCoreProposal, WorktreeDiffFile, acp_config_from_command_line,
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
    ONBOARDING_PERMISSION_CHOICES, OnboardingEngine, PALETTE_COMMANDS, PERMISSION_CHOICES,
    PROFILE_CHOICES, PaletteCommand, ROUTINE_PRESET_NAMES, SANDBOX_MODE_CHOICES, SLASH_COMMANDS,
    SlashCommand, SlashCommandDef, SlashPopupItem, effort_hint, engine_short_tag,
    filter_slash_commands, fit_action_to_kind, fuzzy_filter_commands, is_watch_kind_idx,
    next_permission_mode, next_watch_action_idx, parse_effort_arg, parse_model_arg,
    parse_permission_mode_arg, parse_remember_arg, parse_slash_command, permission_hint,
    permission_short_label, profile_choice_label,
};
pub use composer::{
    COMPOSER_MAX_VISIBLE_LINES, ComposerLayout, ComposerVisualLine, char_index_for_visual_col,
    layout_composer,
};
pub use devices::{
    DEVICES_POLL_INTERVAL, DevicesAction, relative_ago, remaining_mmss, session_origin_label,
};
pub use endpoint_bots::{EndpointBotForm, EndpointModelList, EndpointPicker, demo_endpoint_models};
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

mod bot_forms;
mod composer_edit;
mod job_forms;
mod popups;
mod sidebar_rows;
mod views;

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
    /// Thumbnails reserved in the chat, and the image cache revision (captions show pixel
    /// sizes learned on decode).
    pub thumbnails: bool,
    pub images_rev: u64,
}

/// Cached wrapped historical chat entries + extracted fenced code blocks for O(1) 60 FPS streaming.
#[derive(Debug, Default)]
pub struct ChatRenderCache {
    pub key: Option<ChatCacheKey>,
    pub wrapped_history: Vec<(Line<'static>, Option<ChatRowTarget>)>,
    /// Wrap metadata per `wrapped_history` row (text selection rejoins wrapped lines).
    pub history_meta: Vec<crate::markdown::WrapMeta>,
    /// Live tail rows of the last frame (streaming reply, thinking) and their metadata.
    pub wrapped_tail: Vec<(Line<'static>, Option<ChatRowTarget>)>,
    pub tail_meta: Vec<crate::markdown::WrapMeta>,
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
    /// Inline chat images: render mode, caches and background loads.
    pub images: crate::images::InlineImages,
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
    /// Preview of the restore awaiting confirmation in `Modal::RewindConfirm`.
    pub rewind_preview: Option<RewindPreviewState>,
    /// Session and pre-rewind snapshot ref of the last restore ("Undo restore").
    pub last_rewind_undo: Option<(Uuid, String)>,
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
    /// Set when the next frame must repaint every cell (`Ctrl+L`, `Ctrl+K`, focus regained):
    /// the terminal may have wiped its screen behind ratatui's back (e.g. `Cmd+K`), and the
    /// diffing renderer would otherwise only redraw the cells it thinks changed.
    pub full_redraw_pending: bool,
    /// Mouse selection in the chat transcript (press-drag, double / triple click).
    pub chat_selection: Option<selection::ChatSelection>,
    /// Last press in the chat, for double / triple click detection.
    pub chat_last_click: Option<selection::ChatClick>,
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
    /// Data retention / maintenance state (`/maintenance`, reply to `GetMaintenanceStatus`).
    pub maintenance: Option<hespa_proto::MaintenanceStatus>,
    /// A maintenance run requested from this TUI is in flight.
    pub maintenance_busy: bool,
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
    /// Unsent diff reviews per session (comments, summary, files marked seen), stored by
    /// the daemon and shared with the Web PWA.
    pub review_drafts: HashMap<Uuid, hespa_proto::ReviewDraft>,
    pub diff_branch: String,
    pub diff_base_branch: String,
    pub diff_pr_url: Option<String>,

    // Hespa v0.4 Competitive Upgrades: Sandbox, Host Auth, Pairing, Portable Skills, Job Scratch, CI Contracts
    pub bot_sandboxes: HashMap<Uuid, BotSandboxConfig>,
    pub host_auth_envs: HashMap<Uuid, String>,
    pub pending_host_auth: Option<(String, String)>,
    /// API key to store for a just-created bot (name, key): sent as `set_bot_api_key`
    /// once `bot_created` arrives.
    pub pending_bot_api_key: Option<(String, hespa_proto::SecretString)>,
    /// Model list of the open endpoint modal (`list_endpoint_models` replies).
    pub endpoint_models: EndpointModelList,
    /// A model list request waits for the event loop (`take_endpoint_models_request`).
    pub endpoint_fetch_pending: bool,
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
    /// Knowledge doc (slug) armed by a first save over an existing doc, or a first `d`
    /// press in `Modal::Knowledge`; the second press goes through.
    pub knowledge_armed: Option<String>,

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
    /// Parent of a fork requested from the message actions: the new thread is opened
    /// when the daemon announces it.
    pub pending_fork_parent: Option<Uuid>,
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
    /// First transcript row shown in the last frame and the wrap width it used.
    pub last_chat_top: Cell<usize>,
    pub last_chat_wrap_width: Cell<usize>,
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
    /// Paging state of each session whose history arrived as a tail window.
    pub history_windows: HashMap<Uuid, history::HistoryWindow>,
    /// History the main loop should request next (see [`Self::take_history_request`]).
    pub history_request: Option<history::HistoryRequest>,
    /// Live events held back while a window around an older message is shown.
    pub held_live_events: HashMap<Uuid, Vec<SessionEvent>>,
    /// `last_max_scroll` before a newer page was appended: the renderer keeps the rows
    /// on screen where they were.
    pub newer_page_anchor: Cell<Option<u16>>,
}

impl AppState {
    pub fn new(theme: Theme, demo_mode: bool, default_bots_dir: PathBuf) -> Self {
        let mut state = Self {
            connected: demo_mode,
            demo_mode,
            color_caps: crate::fx::ColorCaps::detect(),
            images: crate::images::InlineImages::default(),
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
            rewind_preview: None,
            last_rewind_undo: None,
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
            full_redraw_pending: false,
            chat_selection: None,
            chat_last_click: None,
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
            maintenance: None,
            maintenance_busy: false,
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
            review_drafts: HashMap::new(),
            diff_branch: String::new(),
            diff_base_branch: String::new(),
            diff_pr_url: None,
            bot_sandboxes: HashMap::new(),
            host_auth_envs: HashMap::new(),
            pending_host_auth: None,
            pending_bot_api_key: None,
            endpoint_models: EndpointModelList::default(),
            endpoint_fetch_pending: false,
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
            knowledge_armed: None,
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
            pending_fork_parent: None,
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
            last_chat_top: Cell::new(0),
            last_chat_wrap_width: Cell::new(0),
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
            history_windows: HashMap::new(),
            history_request: None,
            held_live_events: HashMap::new(),
            newer_page_anchor: Cell::new(None),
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
    /// Asks the event loop to repaint the whole screen on the next frame.
    pub fn request_full_redraw(&mut self) {
        self.full_redraw_pending = true;
    }

    /// Returns (and clears) a pending full-repaint request.
    pub fn take_full_redraw(&mut self) -> bool {
        std::mem::take(&mut self.full_redraw_pending)
    }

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

/// What restoring a checkpoint changes (`RewindPreview` frame), or why it can't be shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RewindPreviewState {
    pub checkpoint_id: Uuid,
    pub result: Result<(String, Vec<hespa_proto::WorktreeDiffFile>), String>,
}
