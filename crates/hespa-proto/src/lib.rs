//! Shared wire protocol and domain model for Hespa v0.4.
//!
//! Covers untouched multi-engine CLIs, bi-temporal ACT-R cognitive memory,
//! Git-worktree actions & checkpoints, War-Rooms, live Tailscale remote session
//! streaming, native push notifications, Discord & Telegram channels, live
//! audit trails, Ralph-loop goals & recurring session loops, multi-agent Kanban
//! boards, power-user session commands (`/btw`, `/bg`, `/handoff`, `/save`) &
//! `@`-context completions, Deliverable Mode artifacts, and event-hooks /
//! outbound webhooks.

pub mod acp;
pub mod autopilot;
pub mod catalog;
pub mod channels;
pub mod cockpit;
pub mod config_issues;
pub mod delivery;
pub mod endpoint;
pub mod evolution;
pub mod goals;
pub mod hooks;
pub mod hub;
pub mod identity;
pub mod kanban;
pub mod maintenance;
pub mod memory;
pub mod playbooks;
pub mod prompts;
pub mod readiness;
pub mod remote;
pub mod session_ops;
pub mod update;
#[cfg(feature = "ws")]
pub mod ws_close;

pub use acp::{AcpAgentConfig, AcpPresetInfo, acp_config_from_command_line, split_command_line};
pub use autopilot::{
    AutopilotBotOverride, AutopilotConfig, AutopilotStop, AutopilotStopKind,
    DEFAULT_GATE_TIMEOUT_SECS, GateStage, ParkKind, QualityGate, SessionPark,
};
pub use catalog::{
    CatalogEntry, CatalogRecipe, GalleryEntry, GalleryRecipe, builtin_catalog, builtin_gallery,
    evaluate_catalog_recipe, evaluate_gallery_recipe, find_catalog_recipe, find_gallery_recipe,
};
pub use channels::{
    ChannelState, ChannelStatus, ChannelStatusReport, EmailConfig, FEATURE_CHANNEL_STATUS,
    MailSecurity, MatrixConfig, SignalConfig,
};
pub use cockpit::{
    FEATURE_NEEDS_YOU, MissionBackgroundTask, MissionGoal, MissionJobRun, MissionKanbanTask,
    MissionLoop, MissionParked, MissionShipping, MissionSnapshot, MissionTurn, NeedsYouAction,
    NeedsYouActionKind, NeedsYouHostStatus, NeedsYouItem, NeedsYouKind, NeedsYouSnapshot,
    NeedsYouUrgency, ParkAction, compact_age, compact_duration, sort_needs_you,
};
pub use config_issues::{ConfigIssue, ConfigIssueKind};
pub use delivery::{
    ChannelDelivery, ChannelRoute, ChannelSendReport, ChannelSessionChat, DeliveryTarget,
    FEATURE_CHANNEL_DELIVERY, FEATURE_TURN_STARTED, JobsConfig, inbox_route_chats,
    mention_required, resolve_route, route_mirrors, routes_for,
};
pub use endpoint::{
    BotEndpoint, EndpointModelInfo, MANAGED_KEY_ENV_PREFIX, OPENCODE_PRESET, SecretString,
    compact_tokens, endpoint_acp_config, endpoint_host, filter_endpoint_models, is_endpoint_bot,
    managed_key_env, normalize_base_url, sort_endpoint_models,
};
pub use evolution::{
    CreateEvolutionCampaignSpec, DEFAULT_EVOLUTION_MAX_GENERATIONS, EvolutionArtifactKind,
    EvolutionCampaign, EvolutionCampaignStatus, EvolutionCandidate, EvolutionCandidateStatus,
    EvolutionSummary, EvolutionVariant, EvolutionVariantStatus, FrictionEpisode, FrictionKind,
    ParetoStatus,
};
pub use goals::{
    DEFAULT_GOAL_MAX_TURNS, DEFAULT_LOOP_MAX_TICKS, GoalActionKind, GoalContract, GoalStatus,
    LoopActionKind, LoopStatus, SessionGoal, SessionLoop,
};
pub use hooks::{DEFAULT_HOOK_TIMEOUT_SECS, HookAction, HookConfig, HookEvent};
pub use hub::{
    BridgeClaim, BridgeState, DEFAULT_HUB_OFFLINE_TIMEOUT_SECS, HubConfig, HubHostStatus,
    HubInboxItem, HubOverview, HubReply, HubRequest, HubRequestStatus, HubSubmission, HubTarget,
    PeerScope, PeerTokenInfo,
};
pub use identity::{IdentityGroup, IdentityRef, link_into, unlink_from};
pub use kanban::{
    DEFAULT_KANBAN_BOARD, DEFAULT_KANBAN_MAX_RETRIES, EpicReport, EpicReportItem,
    KanbanBoardSettings, KanbanCiBatch, KanbanCiRun, KanbanCiState, KanbanComment,
    KanbanGateIntegrityMode, KanbanMergeState, KanbanPlan, KanbanPlanStatus, KanbanPrFeedback,
    KanbanPrFeedbackKind, KanbanReviewVerdict, KanbanShipMode, KanbanShipState, KanbanStatus,
    KanbanTask, KanbanWorkspaceMode,
};
pub use maintenance::{
    LogConfig, LogFormat, MaintenanceReport, MaintenanceStatus, MaintenanceTrigger,
    RetentionConfig, format_bytes,
};
pub use memory::{
    MemoryCompaction, MemoryConfig, MemoryEmbeddingStatus, MemoryEmbeddingsConfig, MemoryExport,
    MemoryExportFormat, MemoryReviewItem, MemoryReviewReason, MemoryReviewReport,
};
pub use playbooks::{
    DEFAULT_PLAYBOOK_FRAME_WIDTH, DEFAULT_PLAYBOOK_MAX_FRAMES, PlaybookCapabilities,
    PlaybookConfig, PlaybookGuideSummary, PlaybookIngestProgress, PlaybookLlmConfig,
    PlaybookObservationSummary, PlaybookSearchHit, PlaybookSourceKind, PlaybookSummary,
};
pub use readiness::{
    DEFAULT_PERMISSION_MODE, EngineReadiness, OPENCODE_INSTALL_COMMAND, acp_preset_readiness,
    endpoint_readiness, engine_readiness, readiness_message,
};
pub use remote::{
    DEMO_HOST_NAME, EscalationConfig, NotifyKind, NotifyPriority, PairingInfo, QuietHoursMode,
    ReachableUrlSource, RemoteConfig, RemoteNotifyStatus, WebSessionInfo, WebSessionOrigin,
};
pub use session_ops::{
    ContextRefSuggestion, DeliverableFile, DeliverableKind, ExportFormat, HandoffTarget,
};
pub use update::{AppliedUpdate, InstallMethod, UpdateConfig, UpdatePhase, UpdateStatus};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::goals::{default_goal_max_turns, default_loop_max_ticks};
use crate::kanban::deserialize_double_option;

mod bots;
mod config;
mod frames;
mod jobs;
mod library;
mod sessions;
mod workspace;

pub use bots::*;
pub use config::*;
pub use frames::*;
pub use jobs::*;
pub use library::*;
pub use sessions::*;
pub use workspace::*;

/// Current wire protocol version spoken by this binary.
pub const PROTOCOL_VERSION: u32 = 5;

/// Daemon capability (`hello_ack.features`): answers `request` frames with `reply` frames
/// carrying the request's id and ends each with `request_done`, so clients can tell their
/// answer apart from broadcasts.
pub const FEATURE_REQUEST_IDS: &str = "request_ids";

/// Client capability: understands unsolicited `update_status` server frames.
pub const FEATURE_UPDATE_STATUS: &str = "update_status";

/// Client capability: understands `permission_cancelled` events (engine-withdrawn
/// permission prompts, questions and plan reviews). Clients without it never receive them.
pub const FEATURE_INTERACTIVE_PROMPTS: &str = "interactive_prompts";

/// Client capability: receives `identity_links` (after the handshake and on changes) and
/// `chat_retargeted` pushes. Channel bridges use them for cross-channel continuity.
pub const FEATURE_IDENTITY_LINKS: &str = "identity_links";

/// Client capability: understands unsolicited `hub_request_updated` server frames.
pub const FEATURE_HUB: &str = "hub";

/// Client capability: pages long histories. `subscribe` honours `tail` (a `replay` with a
/// [`ReplayWindow`]) only for clients advertising it; older clients get the full replay.
pub const FEATURE_PAGED_HISTORY: &str = "paged_history";

/// Events a client asks for on open (`subscribe.tail`) in the bundled TUI and Web PWA.
pub const DEFAULT_HISTORY_TAIL: u32 = 400;

/// Default page size of `load_older_events` and `load_newer_events`.
pub const DEFAULT_HISTORY_PAGE: u32 = 400;

/// Default events on each side of the target of `load_events_around`.
pub const DEFAULT_HISTORY_AROUND: u32 = 200;

/// Largest `tail` / `limit` / `radius` the daemon serves in one frame.
pub const MAX_HISTORY_PAGE: u32 = 5_000;

/// Minimum wire protocol version accepted by the daemon.
pub const MIN_PROTOCOL_VERSION: u32 = 1;

#[cfg(test)]
mod tests;
