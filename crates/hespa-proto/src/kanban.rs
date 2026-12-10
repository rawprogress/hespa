//! Multi-agent Kanban board domain types.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize};
use uuid::Uuid;

/// Default Kanban board name when omitted by a client.
pub const DEFAULT_KANBAN_BOARD: &str = "default";

/// Default retry ceiling for failed Kanban tasks.
pub const DEFAULT_KANBAN_MAX_RETRIES: u32 = 2;

pub(crate) fn default_kanban_board() -> String {
    DEFAULT_KANBAN_BOARD.to_owned()
}

pub(crate) const fn default_kanban_max_retries() -> u32 {
    DEFAULT_KANBAN_MAX_RETRIES
}

/// Deserializes a three-state patch field (`absent` -> `None`, `null` -> `Some(None)`, `value` -> `Some(Some(v))`).
pub(crate) fn deserialize_double_option<'de, T, D>(
    deserializer: D,
) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// Workflow column of a [`KanbanTask`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum KanbanStatus {
    /// Part of an epic plan that waits for approval; never dispatched until approved.
    Planned,
    #[default]
    Todo,
    Ready,
    Running,
    Review,
    /// Approved and shipped as a pull request; waiting for remote CI (and the merge queue).
    AwaitingCi,
    Blocked,
    Done,
    Archived,
}

impl KanbanStatus {
    /// All workflow columns in canonical display order.
    pub const ALL: &'static [Self] = &[
        Self::Planned,
        Self::Todo,
        Self::Ready,
        Self::Running,
        Self::Review,
        Self::AwaitingCi,
        Self::Blocked,
        Self::Done,
        Self::Archived,
    ];

    /// Returns the canonical snake_case wire/storage name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Planned => "planned",
            Self::Todo => "todo",
            Self::Ready => "ready",
            Self::Running => "running",
            Self::Review => "review",
            Self::AwaitingCi => "awaiting_ci",
            Self::Blocked => "blocked",
            Self::Done => "done",
            Self::Archived => "archived",
        }
    }

    /// Parses a column name (case-insensitive), falling back to [`Self::Todo`].
    pub fn parse_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "planned" | "plan" => Self::Planned,
            "ready" => Self::Ready,
            "running" | "in_progress" => Self::Running,
            "review" => Self::Review,
            "awaiting_ci" | "awaitingci" | "ci" => Self::AwaitingCi,
            "blocked" => Self::Blocked,
            "done" => Self::Done,
            "archived" => Self::Archived,
            _ => Self::Todo,
        }
    }

    /// Returns `true` when the task is still open (not `Done` or `Archived`).
    pub const fn is_open(self) -> bool {
        !matches!(self, Self::Done | Self::Archived)
    }
}

/// Execution workspace strategy for a dispatched [`KanbanTask`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum KanbanWorkspaceMode {
    /// Run directly in the assigned bot's configured workspace directory.
    #[default]
    BotCwd,
    /// Allocate an isolated Git worktree for the task's execution session.
    Worktree,
    /// Run inside an explicit filesystem directory.
    Dir { path: String },
}

/// A unit of work tracked on a Hespa multi-agent Kanban board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct KanbanTask {
    pub id: Uuid,
    #[serde(default = "default_kanban_board")]
    pub board: String,
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub status: KanbanStatus,
    #[serde(default)]
    pub assignee_bot_id: Option<Uuid>,
    #[serde(default)]
    pub reviewer_bot_id: Option<Uuid>,
    #[serde(default)]
    pub workspace_mode: KanbanWorkspaceMode,
    #[serde(default)]
    pub worktree_path: Option<String>,
    #[serde(default)]
    pub session_id: Option<Uuid>,
    #[serde(default)]
    pub pr_url: Option<String>,
    #[serde(default)]
    pub goal_mode: bool,
    #[serde(default)]
    pub quality_gate_cmd: Option<String>,
    #[serde(default)]
    pub parent_ids: Vec<Uuid>,
    #[serde(default)]
    pub artifacts: Vec<String>,
    #[serde(default)]
    pub retries: u32,
    #[serde(default = "default_kanban_max_retries")]
    pub max_retries: u32,
    #[serde(default)]
    pub last_error: Option<String>,
    /// Ship pipeline state (pull request, remote CI, review rounds, merge queue).
    #[serde(default)]
    pub ship: KanbanShipState,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// A comment or progress note posted on a [`KanbanTask`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct KanbanComment {
    pub id: i64,
    pub task_id: Uuid,
    pub author: String,
    pub body: String,
    pub created_at: DateTime<Utc>,
}

/// How an approved Kanban task leaves the board (`.hespa.toml` `ship`, per-board override).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default, schemars::JsonSchema,
)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum KanbanShipMode {
    /// Approval marks the task `Done` (the worktree stays local).
    #[default]
    None,
    /// Approval pushes the worktree branch, opens a pull request and waits for green CI.
    Pr,
}

impl KanbanShipMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Pr => "pr",
        }
    }

    /// Parses `pr` / `none` (case-insensitive).
    pub fn parse_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "pr" | "pull_request" => Some(Self::Pr),
            "none" | "off" | "local" => Some(Self::None),
            _ => None,
        }
    }
}

/// Aggregated remote CI state of a shipped task's pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum KanbanCiState {
    /// Not shipped yet, or no checks were observed.
    #[default]
    Unknown,
    Pending,
    Passing,
    Failing,
}

impl KanbanCiState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Pending => "pending",
            Self::Passing => "passing",
            Self::Failing => "failing",
        }
    }
}

/// Merge-queue state of a shipped task's pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum KanbanMergeState {
    #[default]
    None,
    /// Waiting for its turn in the serial merge queue (or for green CI).
    Queued,
    /// `gh pr merge --auto` is armed; GitHub merges once requirements pass.
    AutoArmed,
    Merged,
    Failed,
}

impl KanbanMergeState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Queued => "queued",
            Self::AutoArmed => "auto_armed",
            Self::Merged => "merged",
            Self::Failed => "failed",
        }
    }
}

/// Ship pipeline bookkeeping persisted with each [`KanbanTask`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct KanbanShipState {
    /// Pull request number, when known.
    #[serde(default)]
    pub pr_number: Option<u64>,
    /// Base branch the pull request targets.
    #[serde(default)]
    pub base_branch: Option<String>,
    /// Head commit of the pull request as last observed.
    #[serde(default)]
    pub head_sha: Option<String>,
    #[serde(default)]
    pub ci: KanbanCiState,
    /// Names of failing checks at `head_sha`.
    #[serde(default)]
    pub failing_checks: Vec<String>,
    /// Names of checks still running at `head_sha`.
    #[serde(default)]
    pub pending_checks: Vec<String>,
    /// Head commit a CI-fix turn was already dispatched for (dedupe).
    #[serde(default)]
    pub fix_dispatched_sha: Option<String>,
    /// CI-fix turns dispatched so far.
    #[serde(default)]
    pub ci_fix_rounds: u32,
    /// `changes` review verdicts fed back to the coder so far.
    #[serde(default)]
    pub review_rounds: u32,
    #[serde(default)]
    pub merge: KanbanMergeState,
    /// Last time the daemon polled the pull request.
    #[serde(default)]
    pub checked_at: Option<DateTime<Utc>>,
    /// Short human-readable note about the last pipeline step.
    #[serde(default)]
    pub note: Option<String>,
    /// Worktree branch of the task (`hespa/<slug>-<id>`), recorded at launch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Parent task whose (not yet merged) branch this task is stacked on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stack_parent: Option<Uuid>,
    /// Parent branch commit this task's branch was created from / last rebased onto
    /// (`git rebase --onto <new base> <stack_fork_sha>` drops the parent's commits).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stack_fork_sha: Option<String>,
    /// A conflict-resolver turn is running in the coder's session.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub resolving: bool,
    /// Conflict-resolver turns dispatched so far.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub conflict_rounds: u32,
    /// Pull request review feedback collected while the debounce window is open; handed
    /// to the coder as one follow-up turn.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pr_feedback: Vec<KanbanPrFeedback>,
    /// Feedback already handed to the coder; answered (and its review threads resolved)
    /// on GitHub once the fix is pushed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pr_feedback_sent: Vec<KanbanPrFeedback>,
    /// Commit the branch was at when the last feedback batch was handed to the coder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr_feedback_sha: Option<String>,
    /// Feedback batches handed to the coder so far.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub pr_feedback_rounds: u32,
    /// Review comments answered on GitHub so far.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub pr_feedback_replied: u32,
    /// Gate-integrity findings in the task's diff: deleted tests, newly skipped tests,
    /// changed gate or CI configuration.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub integrity_flags: Vec<String>,
    /// Findings the operator accepted by approving the task anyway.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub integrity_accepted: Vec<String>,
    /// Gate-integrity failures sent back to the coder so far (`gate_integrity = "fail"`).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub integrity_rounds: u32,
    /// Column a task outside the ship pipeline returns to after a follow-up turn (CI fix,
    /// PR feedback) that ran without an active goal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_status: Option<KanbanStatus>,
    /// Failed CI runs of one head commit, collected before one aggregated CI-fix turn
    /// (tasks outside the ship pipeline; shipped tasks aggregate through `gh pr checks`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ci_batch: Option<KanbanCiBatch>,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
const fn is_zero(n: &u32) -> bool {
    *n == 0
}

impl KanbanShipState {
    /// Whether this task has been shipped as a pull request.
    pub const fn is_shipped(&self) -> bool {
        self.pr_number.is_some()
    }

    /// Integrity findings the operator has not accepted yet.
    pub fn open_integrity_flags(&self) -> Vec<&str> {
        self.integrity_flags
            .iter()
            .filter(|f| !self.integrity_accepted.contains(f))
            .map(String::as_str)
            .collect()
    }
}

/// Where a piece of pull request feedback came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum KanbanPrFeedbackKind {
    /// Inline review comment on a diff line (`pull_request_review_comment`); answered in
    /// its thread, which is then resolved.
    #[default]
    ReviewComment,
    /// Body of a submitted review (`pull_request_review`).
    Review,
    /// Conversation comment on the pull request (`issue_comment`).
    Comment,
}

impl KanbanPrFeedbackKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReviewComment => "review_comment",
            Self::Review => "review",
            Self::Comment => "comment",
        }
    }
}

/// One piece of untrusted pull request feedback (review comment, review, PR comment).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct KanbanPrFeedback {
    /// GitHub id of the comment or review.
    pub id: u64,
    #[serde(default)]
    pub kind: KanbanPrFeedbackKind,
    /// GitHub login of the author.
    pub author: String,
    /// Comment text (truncated).
    pub body: String,
    /// File of an inline review comment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Line of an inline review comment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    /// Link to the comment on GitHub.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub received_at: DateTime<Utc>,
}

/// One failed CI run of a [`KanbanCiBatch`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct KanbanCiRun {
    /// Workflow or check name.
    pub name: String,
    /// `failure`, `timed_out`, `startup_failure`, ...
    pub conclusion: String,
    /// GitHub Actions run id, when known (for `gh run view --log-failed`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// Failed CI runs of one head commit collected before one aggregated CI-fix turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct KanbanCiBatch {
    pub head_sha: String,
    #[serde(default)]
    pub runs: Vec<KanbanCiRun>,
    /// `owner/repo` of the webhook, for `gh run view --repo`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_repo: Option<String>,
    pub first_at: DateTime<Utc>,
    pub last_at: DateTime<Utc>,
}

/// What the gate-integrity check does when a task's diff deletes tests, skips tests or
/// changes the gate/CI configuration (`.hespa.toml` `gate_integrity`, per-board override).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default, schemars::JsonSchema,
)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum KanbanGateIntegrityMode {
    /// No check.
    Off,
    /// The task waits in review for the operator (Needs You) instead of shipping or
    /// completing on its own.
    #[default]
    Flag,
    /// Treated like a failing quality gate: the findings go back to the coder.
    Fail,
}

impl KanbanGateIntegrityMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Flag => "flag",
            Self::Fail => "fail",
        }
    }

    /// Parses `off` / `flag` / `fail` (case-insensitive).
    pub fn parse_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" | "none" | "disabled" => Some(Self::Off),
            "flag" | "review" | "warn" => Some(Self::Flag),
            "fail" | "block" | "gate" => Some(Self::Fail),
            _ => None,
        }
    }
}

/// Per-board (per-epic) overrides for the ship pipeline. `None` falls back to the
/// repository's `.hespa.toml`, then to the built-in default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct KanbanBoardSettings {
    pub board: String,
    #[serde(default)]
    pub ship: Option<KanbanShipMode>,
    #[serde(default)]
    pub auto_merge: Option<bool>,
    #[serde(default)]
    pub draft: Option<bool>,
    #[serde(default)]
    pub labels: Option<Vec<String>>,
    #[serde(default)]
    pub max_review_rounds: Option<u32>,
    #[serde(default)]
    pub max_ci_fix_rounds: Option<u32>,
    /// Start planned tasks right away instead of waiting for plan approval (overnight runs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_approve_plan: Option<bool>,
    /// Conflict-resolver turns before a rebase conflict escalates (default 2, 0 = no limit).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_conflict_rounds: Option<u32>,
    /// Gate-integrity check for this board (default: `.hespa.toml`, then `flag`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate_integrity: Option<KanbanGateIntegrityMode>,
}

/// Lifecycle of an epic plan (a DAG of `Planned` tasks on one board).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum KanbanPlanStatus {
    /// The architect is still writing the plan; its tasks wait.
    #[default]
    Drafting,
    /// The plan is complete and waits for the operator's approval.
    Pending,
    /// Approved: the tasks were released into the DAG.
    Approved,
    /// Rejected: the planned tasks were removed.
    Rejected,
}

impl KanbanPlanStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Drafting => "drafting",
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
        }
    }

    pub fn parse_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "pending" => Self::Pending,
            "approved" => Self::Approved,
            "rejected" => Self::Rejected,
            _ => Self::Drafting,
        }
    }

    /// Whether the plan still needs a decision (drafting or pending).
    pub const fn is_open(self) -> bool {
        matches!(self, Self::Drafting | Self::Pending)
    }
}

/// An epic plan: the architect's DAG for one board, gated by operator approval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct KanbanPlan {
    pub board: String,
    pub status: KanbanPlanStatus,
    /// Session that writes the plan (the architect's epic thread), when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<Uuid>,
    /// Number of `Planned` tasks on the board.
    #[serde(default)]
    pub task_count: u32,
    /// Operator feedback from the last rejection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feedback: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Reviewer decision on a task in `Review`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "proto.gen.ts", optional_fields = nullable))]
#[serde(rename_all = "snake_case")]
pub enum KanbanReviewVerdict {
    /// Ready to ship: the task moves to `Done` or into the ship pipeline.
    Approve,
    /// Findings must be fixed: they go back into the coder's worktree session.
    Changes,
}

impl KanbanReviewVerdict {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Approve => "approve",
            Self::Changes => "changes",
        }
    }

    pub fn parse_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "approve" | "approved" | "lgtm" => Some(Self::Approve),
            "changes" | "request_changes" | "changes_requested" | "reject" => Some(Self::Changes),
            _ => None,
        }
    }
}

/// One task line of an [`EpicReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct EpicReportItem {
    pub task_id: Uuid,
    pub title: String,
    pub status: KanbanStatus,
    #[serde(default)]
    pub pr_url: Option<String>,
    #[serde(default)]
    pub ci: KanbanCiState,
    #[serde(default)]
    pub failing_checks: Vec<String>,
    #[serde(default)]
    pub merge: KanbanMergeState,
    #[serde(default)]
    pub review_rounds: u32,
    #[serde(default)]
    pub ci_fix_rounds: u32,
    /// Why a human should look at this task (blocker, escalation, decision), if any.
    #[serde(default)]
    pub attention: Option<String>,
}

/// Morning digest of one board/epic: PRs, CI state, blockers and decisions needed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct EpicReport {
    /// Board name, or `None` for a report over all boards.
    #[serde(default)]
    pub board: Option<String>,
    pub generated_at: DateTime<Utc>,
    /// Task count per status (statuses without tasks are omitted).
    #[serde(default)]
    pub counts: Vec<(KanbanStatus, u32)>,
    #[serde(default)]
    pub items: Vec<EpicReportItem>,
    /// Plain-text/Markdown rendering shared by every client and channel.
    pub markdown: String,
}
