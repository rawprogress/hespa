//! "What needs me?" cockpit: the cross-bot **Needs-You** queue and the **Mission
//! Control** overview of everything running.
//!
//! The daemon computes both views from state it already owns (pending permission
//! prompts, Inbox digests, `shared/USER.md` proposals, Kanban cards, goals, loops,
//! job runs and engine background tasks); clients only render them and answer items
//! through [`crate::ClientFrame::NeedsYouAct`].

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::autopilot::SessionPark;
use crate::goals::{SessionGoal, SessionLoop};
use crate::kanban::{KanbanCiState, KanbanShipState};
use crate::{
    BackgroundTaskInfo, ContextUsage, EngineKind, PendingPermission, PermissionBehavior,
    SessionStatus,
};

/// Client capability: understands unsolicited `needs_you_updated` server frames.
pub const FEATURE_NEEDS_YOU: &str = "needs_you";

/// What kind of human attention an item asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum NeedsYouKind {
    /// A tool permission prompt is blocking a running turn.
    Permission,
    /// An `AskUserQuestion` prompt is blocking a running turn.
    Question,
    /// An `ExitPlanMode` plan waits for approval.
    PlanReview,
    /// A Kanban card or goal failed its quality gate / CI completion contract.
    GateFailed,
    /// A Kanban card is blocked and waits for a human decision.
    KanbanBlocked,
    /// A goal is paused and waits to be resumed.
    GoalPaused,
    /// A scheduled job run failed.
    JobFailed,
    /// A channel bridge gave up delivering a message.
    DeadLetter,
    /// A Kanban card waits in the review column.
    KanbanReview,
    /// An epic plan (DAG of planned tasks) waits for approval.
    KanbanPlan,
    /// A pending `shared/USER.md` proposal.
    Proposal,
    /// An unread Inbox digest.
    InboxItem,
    /// The turn watchdog gave up on an unattended run after repeated stalls.
    RunStalled,
    /// An unattended run was stopped after too many consecutive restart resumes.
    ResumeExhausted,
}

impl NeedsYouKind {
    /// Canonical snake_case wire name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Permission => "permission",
            Self::Question => "question",
            Self::PlanReview => "plan_review",
            Self::GateFailed => "gate_failed",
            Self::KanbanBlocked => "kanban_blocked",
            Self::GoalPaused => "goal_paused",
            Self::JobFailed => "job_failed",
            Self::DeadLetter => "dead_letter",
            Self::KanbanReview => "kanban_review",
            Self::KanbanPlan => "kanban_plan",
            Self::Proposal => "proposal",
            Self::InboxItem => "inbox_item",
            Self::RunStalled => "run_stalled",
            Self::ResumeExhausted => "resume_exhausted",
        }
    }

    /// Short human label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Permission => "Permission",
            Self::Question => "Question",
            Self::PlanReview => "Plan review",
            Self::GateFailed => "Gate failed",
            Self::KanbanBlocked => "Blocked",
            Self::GoalPaused => "Goal paused",
            Self::JobFailed => "Job failed",
            Self::DeadLetter => "Undelivered",
            Self::KanbanReview => "Review",
            Self::KanbanPlan => "Epic plan",
            Self::Proposal => "Proposal",
            Self::InboxItem => "Inbox",
            Self::RunStalled => "Stalled",
            Self::ResumeExhausted => "Restart loop",
        }
    }

    /// Default urgency of this kind (the daemon may raise it, never lower it).
    pub const fn urgency(self) -> NeedsYouUrgency {
        match self {
            Self::Permission | Self::Question | Self::PlanReview => NeedsYouUrgency::High,
            Self::GateFailed
            | Self::KanbanBlocked
            | Self::GoalPaused
            | Self::JobFailed
            | Self::DeadLetter
            | Self::RunStalled
            | Self::ResumeExhausted
            | Self::KanbanPlan => NeedsYouUrgency::Normal,
            Self::KanbanReview | Self::Proposal | Self::InboxItem => NeedsYouUrgency::Low,
        }
    }
}

/// How urgently an item needs attention (`High` blocks a running agent).
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum NeedsYouUrgency {
    Low,
    #[default]
    Normal,
    High,
}

impl NeedsYouUrgency {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Normal => "normal",
            Self::High => "high",
        }
    }
}

/// An action a client can offer for an item (see [`NeedsYouAction`] for the payloads).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum NeedsYouActionKind {
    /// Allow a permission prompt once.
    Allow,
    /// Allow a permission prompt and remember the engine's suggested rule.
    AllowAlways,
    /// Deny a permission prompt / dismiss a question.
    Deny,
    /// Answer an `AskUserQuestion` prompt.
    Answer,
    /// Approve a plan, a proposal or a Kanban card in review.
    Approve,
    /// Reject a plan (keep planning), a proposal or a Kanban card in review.
    Reject,
    /// Resume a paused goal.
    Resume,
    /// Reply to a blocked Kanban card (unblocks it and resumes its session).
    Reply,
    /// Mark as read / acknowledged; hides the item until it changes again.
    Ack,
}

impl NeedsYouActionKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Allow => "Allow",
            Self::AllowAlways => "Always allow",
            Self::Deny => "Deny",
            Self::Answer => "Answer",
            Self::Approve => "Approve",
            Self::Reject => "Reject",
            Self::Resume => "Resume",
            Self::Reply => "Reply",
            Self::Ack => "Ack",
        }
    }

    /// Whether this action needs extra input (answers or a message) from the user.
    pub const fn needs_input(self) -> bool {
        matches!(self, Self::Answer | Self::Reply)
    }
}

/// An answer to a [`NeedsYouItem`], sent with [`crate::ClientFrame::NeedsYouAct`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "proto.gen.ts", optional_fields = nullable))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NeedsYouAction {
    Allow,
    AllowAlways,
    Deny {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// Question text -> answer, as in [`crate::ClientFrame::AnswerQuestion`].
    Answer {
        answers: BTreeMap<String, String>,
    },
    /// For plan reviews: approve and auto-accept edits when `auto_accept` is set.
    Approve {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
        auto_accept: bool,
    },
    Reject {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    Resume,
    Reply {
        message: String,
    },
    Ack,
}

impl NeedsYouAction {
    pub const fn kind(&self) -> NeedsYouActionKind {
        match self {
            Self::Allow => NeedsYouActionKind::Allow,
            Self::AllowAlways => NeedsYouActionKind::AllowAlways,
            Self::Deny { .. } => NeedsYouActionKind::Deny,
            Self::Answer { .. } => NeedsYouActionKind::Answer,
            Self::Approve { .. } => NeedsYouActionKind::Approve,
            Self::Reject { .. } => NeedsYouActionKind::Reject,
            Self::Resume => NeedsYouActionKind::Resume,
            Self::Reply { .. } => NeedsYouActionKind::Reply,
            Self::Ack => NeedsYouActionKind::Ack,
        }
    }

    /// The permission answer this action stands for on a permission / plan item.
    pub fn permission_behavior(&self) -> Option<PermissionBehavior> {
        match self {
            Self::Allow | Self::Approve { auto_accept: false } => {
                Some(PermissionBehavior::AllowOnce)
            }
            Self::AllowAlways | Self::Approve { auto_accept: true } => {
                Some(PermissionBehavior::AllowAlways)
            }
            Self::Deny { reason } | Self::Reject { reason } => Some(PermissionBehavior::Reject {
                reason: reason.clone().filter(|r| !r.trim().is_empty()),
            }),
            _ => None,
        }
    }
}

/// One entry of the Needs-You queue.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct NeedsYouItem {
    /// Stable key (`perm:<session>:<request>`, `inbox:<id>`, `kanban:<id>`, …).
    pub id: String,
    pub kind: NeedsYouKind,
    pub urgency: NeedsYouUrgency,
    /// Peer host the item lives on (`None` = this daemon).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<Uuid>,
    #[serde(default)]
    pub bot_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_title: Option<String>,
    pub title: String,
    #[serde(default)]
    pub detail: String,
    /// When the item started waiting.
    pub created_at: DateTime<Utc>,
    /// Actions the item supports, in display order.
    #[serde(default)]
    pub actions: Vec<NeedsYouActionKind>,
    /// The full prompt for permission / question / plan items (renders question cards).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission: Option<PendingPermission>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<Uuid>,
    /// Related link (pull request URL), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

impl NeedsYouItem {
    /// Whether the item offers `action`.
    pub fn supports(&self, action: NeedsYouActionKind) -> bool {
        self.actions.contains(&action)
    }

    /// `host/bot` (or just `bot`) label.
    pub fn origin_label(&self) -> String {
        match (&self.host, self.bot_name.is_empty()) {
            (Some(host), false) => format!("{host}/{}", self.bot_name),
            (Some(host), true) => host.clone(),
            (None, false) => self.bot_name.clone(),
            (None, true) => "hespa".to_owned(),
        }
    }
}

/// Sorts most urgent first, then oldest first (longest waiting), then by id.
pub fn sort_needs_you(items: &mut [NeedsYouItem]) {
    items.sort_by(|a, b| {
        b.urgency
            .cmp(&a.urgency)
            .then(a.created_at.cmp(&b.created_at))
            .then_with(|| a.id.cmp(&b.id))
    });
}

/// Reachability of one peer host while collecting remote items.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct NeedsYouHostStatus {
    pub name: String,
    pub connected: bool,
    #[serde(default)]
    pub count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The Needs-You queue as computed by the daemon.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct NeedsYouSnapshot {
    /// Sorted with [`sort_needs_you`].
    pub items: Vec<NeedsYouItem>,
    /// Peer hosts queried for this snapshot (empty for local-only snapshots).
    #[serde(default)]
    pub hosts: Vec<NeedsYouHostStatus>,
    /// Items the daemon left out because a per-kind cap was reached.
    #[serde(default)]
    pub truncated: usize,
    pub generated_at: DateTime<Utc>,
}

impl NeedsYouSnapshot {
    /// Number of items blocking a running agent.
    pub fn urgent_count(&self) -> usize {
        self.items
            .iter()
            .filter(|i| i.urgency == NeedsYouUrgency::High)
            .count()
    }

    /// Replaces the local (host-less) items with those of a fresh local snapshot,
    /// keeping remote items and host statuses (used for `needs_you_updated` pushes).
    pub fn merge_local(&mut self, local: Self) {
        self.items.retain(|i| i.host.is_some());
        self.items.extend(local.items);
        sort_needs_you(&mut self.items);
        self.truncated = local.truncated;
        self.generated_at = local.generated_at;
    }

    /// Removes an item optimistically after the user answered it.
    pub fn remove(&mut self, id: &str, host: Option<&str>) {
        self.items
            .retain(|i| !(i.id == id && i.host.as_deref() == host));
    }
}

// ============================================================================
// Mission Control
// ============================================================================

/// A turn an engine is working on right now.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct MissionTurn {
    pub session_id: Uuid,
    pub session_title: String,
    pub bot_id: Uuid,
    pub bot_name: String,
    pub engine: EngineKind,
    pub status: SessionStatus,
    /// When the turn was handed to the engine (unknown for turns started before the
    /// daemon's activity tracker saw them).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_tool: Option<String>,
    #[serde(default)]
    pub tool_calls: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<ContextUsage>,
    /// What started the turn: `chat`, `job`, `kanban`, `goal`, `loop` or `room`.
    #[serde(default)]
    pub origin: String,
    /// Queued messages waiting behind this turn.
    #[serde(default)]
    pub queued: u32,
}

/// A goal being pursued (active or paused).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct MissionGoal {
    pub goal: SessionGoal,
    pub bot_name: String,
    pub session_title: String,
}

/// A recurring session loop (active or paused).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct MissionLoop {
    pub session_loop: SessionLoop,
    pub bot_name: String,
    pub session_title: String,
}

/// A scheduled job run in progress.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct MissionJobRun {
    pub run_id: Uuid,
    pub job_id: Uuid,
    pub job_name: String,
    pub bot_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<Uuid>,
    pub started_at: DateTime<Utc>,
}

/// A Kanban card in the running column.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct MissionKanbanTask {
    pub task_id: Uuid,
    pub board: String,
    pub title: String,
    #[serde(default)]
    pub bot_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<Uuid>,
    pub updated_at: DateTime<Utc>,
}

/// An engine background task (subagent, background shell, monitor).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct MissionBackgroundTask {
    pub session_id: Uuid,
    pub session_title: String,
    pub bot_name: String,
    pub task: BackgroundTaskInfo,
}

/// An unattended run that sits out an engine rate limit and continues by itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct MissionParked {
    pub session_id: Uuid,
    pub session_title: String,
    pub bot_id: Uuid,
    pub bot_name: String,
    /// What waits: `kanban`, `goal` or `job`.
    #[serde(default)]
    pub origin: String,
    /// Kanban card title, goal objective or job name.
    #[serde(default)]
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<Uuid>,
    pub park: SessionPark,
}

impl MissionParked {
    /// `waiting until HH:MM` (local time; with the weekday when not today).
    pub fn waiting_label(&self) -> String {
        self.park.waiting_label()
    }
}

/// A Kanban card shipped as a pull request, waiting for remote CI (`awaiting_ci`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct MissionShipping {
    pub task_id: Uuid,
    pub board: String,
    pub title: String,
    #[serde(default)]
    pub bot_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr_url: Option<String>,
    /// PR number, CI state, failing / pending checks, rounds, merge state, last poll.
    #[serde(default)]
    pub ship: KanbanShipState,
    pub updated_at: DateTime<Utc>,
}

impl MissionShipping {
    /// The current CI round (1 = the first CI run; each CI-fix turn starts a new one).
    pub const fn ci_round(&self) -> u32 {
        self.ship.ci_fix_rounds.saturating_add(1)
    }

    /// `#42` (or `PR` when the number is not known yet).
    pub fn pr_label(&self) -> String {
        self.ship
            .pr_number
            .map_or_else(|| "PR".to_owned(), |n| format!("#{n}"))
    }

    /// Last observed check state: `passing`, `pending (2)`, `failing: test, lint`.
    pub fn checks_label(&self) -> String {
        match self.ship.ci {
            KanbanCiState::Failing if !self.ship.failing_checks.is_empty() => {
                format!("failing: {}", self.ship.failing_checks.join(", "))
            }
            KanbanCiState::Pending if !self.ship.pending_checks.is_empty() => {
                format!("pending ({})", self.ship.pending_checks.len())
            }
            state => state.as_str().to_owned(),
        }
    }
}

/// What a client can do with a parked (waiting) run in Mission Control.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum ParkAction {
    /// Lift the park and continue the run immediately.
    ResumeNow,
    /// Stop waiting: the Kanban card is blocked, the goal paused, the job run failed.
    Cancel,
}

impl ParkAction {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ResumeNow => "resume_now",
            Self::Cancel => "cancel",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::ResumeNow => "Resume now",
            Self::Cancel => "Cancel",
        }
    }
}

/// Live overview of everything running on one daemon.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct MissionSnapshot {
    #[serde(default)]
    pub turns: Vec<MissionTurn>,
    #[serde(default)]
    pub goals: Vec<MissionGoal>,
    #[serde(default)]
    pub loops: Vec<MissionLoop>,
    #[serde(default)]
    pub jobs: Vec<MissionJobRun>,
    #[serde(default)]
    pub kanban: Vec<MissionKanbanTask>,
    #[serde(default)]
    pub background: Vec<MissionBackgroundTask>,
    /// Unattended runs waiting for an engine rate-limit reset.
    #[serde(default)]
    pub waiting: Vec<MissionParked>,
    /// Kanban cards shipped as pull requests, waiting for remote CI.
    #[serde(default)]
    pub shipping: Vec<MissionShipping>,
    pub generated_at: DateTime<Utc>,
}

impl MissionSnapshot {
    /// Total number of running things across all sections.
    pub fn total(&self) -> usize {
        self.turns.len()
            + self.goals.len()
            + self.loops.len()
            + self.jobs.len()
            + self.kanban.len()
            + self.background.len()
            + self.waiting.len()
            + self.shipping.len()
    }

    pub fn is_empty(&self) -> bool {
        self.total() == 0
    }
}

/// Compact age / runtime label: `42s`, `5m`, `3h12m`, `2d`.
pub fn compact_duration(secs: i64) -> String {
    let secs = secs.max(0);
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3_600 {
        format!("{}m", secs / 60)
    } else if secs < 86_400 {
        let h = secs / 3_600;
        let m = (secs % 3_600) / 60;
        if m == 0 {
            format!("{h}h")
        } else {
            format!("{h}h{m:02}m")
        }
    } else {
        format!("{}d", secs / 86_400)
    }
}

/// [`compact_duration`] of the time elapsed since `since`.
pub fn compact_age(now: DateTime<Utc>, since: DateTime<Utc>) -> String {
    compact_duration((now - since).num_seconds())
}

// ============================================================================
// Item handles (CLI and chat commands)
// ============================================================================

/// Minimum characters after the `kind:` prefix of a short item handle.
pub const SHORT_ID_MIN_CHARS: usize = 8;

/// Shortest unambiguous handle of every item (`perm:1a2b3c4d`, `kanban:9f8e7d6c`): the id's
/// `kind:` prefix plus at least [`SHORT_ID_MIN_CHARS`] characters, extended until no other
/// item id starts with it. Returned in the order of `items`; every handle resolves back
/// with [`find_needs_you_item`] (items sharing one id on several hosts need a host too).
pub fn needs_you_short_ids(items: &[NeedsYouItem]) -> Vec<String> {
    items
        .iter()
        .map(|item| {
            let id = item.id.as_str();
            let start = id.find(':').map_or(0, |i| i + 1);
            let ends = id
                .char_indices()
                .map(|(i, _)| i)
                .chain(std::iter::once(id.len()))
                .filter(|&end| end >= start);
            for end in ends {
                let candidate = &id[..end];
                if end < id.len() && id[start..end].chars().count() < SHORT_ID_MIN_CHARS {
                    continue;
                }
                if items
                    .iter()
                    .all(|other| other.id == id || !other.id.starts_with(candidate))
                {
                    return candidate.to_owned();
                }
            }
            id.to_owned()
        })
        .collect()
}

/// Finds the item `query` names: its exact id, or a unique prefix of an id (with or
/// without the `kind:` prefix, so `perm:1a2b3c4d` and `1a2b3c4d` both work). `host`
/// restricts the search to the items of that mesh peer. Errors are user-facing.
pub fn find_needs_you_item<'a>(
    items: &'a [NeedsYouItem],
    query: &str,
    host: Option<&str>,
) -> Result<&'a NeedsYouItem, String> {
    let query = query.trim();
    if query.is_empty() {
        return Err("missing item id".to_owned());
    }
    let host = host.map(str::trim).filter(|h| !h.is_empty());
    let pool: Vec<&NeedsYouItem> = items
        .iter()
        .filter(|i| host.is_none_or(|h| i.host.as_deref() == Some(h)))
        .collect();
    let exact: Vec<&NeedsYouItem> = pool.iter().copied().filter(|i| i.id == query).collect();
    let matches = if exact.is_empty() {
        pool.into_iter()
            .filter(|i| {
                i.id.starts_with(query)
                    || i.id
                        .split_once(':')
                        .is_some_and(|(_, rest)| rest.starts_with(query))
            })
            .collect()
    } else {
        exact
    };
    match matches.as_slice() {
        [one] => Ok(one),
        [] => Err(match host {
            Some(h) => format!("no item on {h} matches `{query}`"),
            None => format!("no item matches `{query}`"),
        }),
        many => {
            let shown: Vec<String> = many
                .iter()
                .take(5)
                .map(|i| match &i.host {
                    Some(h) => format!("{} (on {h})", i.id),
                    None => i.id.clone(),
                })
                .collect();
            let more = many.len().saturating_sub(shown.len());
            let tail = if more > 0 {
                format!(", +{more} more")
            } else {
                String::new()
            };
            Err(format!(
                "`{query}` matches {} items: {}{tail}",
                many.len(),
                shown.join(", ")
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, host: Option<&str>) -> NeedsYouItem {
        NeedsYouItem {
            id: id.to_owned(),
            kind: NeedsYouKind::InboxItem,
            urgency: NeedsYouUrgency::Low,
            host: host.map(str::to_owned),
            bot_id: None,
            bot_name: String::new(),
            session_id: None,
            session_title: None,
            title: "t".to_owned(),
            detail: String::new(),
            created_at: DateTime::<Utc>::default(),
            actions: Vec::new(),
            permission: None,
            task_id: None,
            url: None,
        }
    }

    #[test]
    fn short_ids_are_minimal_and_unambiguous() {
        let items = vec![
            item("inbox:11111111-aaaa-4000-8000-000000000001", None),
            item("perm:22222222-bbbb-4000-8000-000000000002:req-1", None),
            item("perm:22222222-bbbb-4000-8000-000000000002:req-2", None),
            item("kanban:abc", None),
        ];
        let short = needs_you_short_ids(&items);
        assert_eq!(short[0], "inbox:11111111");
        assert_eq!(short[1], "perm:22222222-bbbb-4000-8000-000000000002:req-1");
        assert_eq!(short[2], "perm:22222222-bbbb-4000-8000-000000000002:req-2");
        assert_eq!(short[3], "kanban:abc");
        for (handle, it) in short.iter().zip(&items) {
            assert_eq!(
                find_needs_you_item(&items, handle, None).map(|i| i.id.as_str()),
                Ok(it.id.as_str())
            );
        }
    }

    #[test]
    fn find_accepts_prefixes_with_or_without_kind_and_filters_hosts() {
        let items = vec![
            item("inbox:aaaa1111", None),
            item("goal:bbbb2222", Some("laptop")),
            item("goal:bbbb3333", Some("server")),
        ];
        assert_eq!(
            find_needs_you_item(&items, "aaaa", None).map(|i| i.id.as_str()),
            Ok("inbox:aaaa1111")
        );
        assert_eq!(
            find_needs_you_item(&items, "goal:bbbb2", None).map(|i| i.host.as_deref()),
            Ok(Some("laptop"))
        );
        let ambiguous = find_needs_you_item(&items, "bbbb", None);
        assert!(ambiguous.is_err_and(|e| e.contains("matches 2 items") && e.contains("on server")));
        assert_eq!(
            find_needs_you_item(&items, "bbbb", Some("server")).map(|i| i.id.as_str()),
            Ok("goal:bbbb3333")
        );
        assert!(find_needs_you_item(&items, "zzz", None).is_err());
        assert!(find_needs_you_item(&items, "  ", None).is_err());
    }
}
