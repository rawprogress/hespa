use super::*;

// ============================================================================
// Proactivity: Jobs, Zero-Token Pre-Checks, File Watchers & Quota Guardrails
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum JobKind {
    Cron,
    Every,
    At,
    Heartbeat,
    Webhook,
    FileWatch,
    /// Polls an RSS/Atom feed; new items wake the bot (untrusted content).
    FeedWatch,
    /// Polls an iCalendar URL or `.ics` file for reminders/briefings (untrusted content).
    CalendarWatch,
}

impl JobKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cron => "cron",
            Self::Every => "every",
            Self::At => "at",
            Self::Heartbeat => "heartbeat",
            Self::Webhook => "webhook",
            Self::FileWatch => "file_watch",
            Self::FeedWatch => "feed_watch",
            Self::CalendarWatch => "calendar_watch",
        }
    }

    pub fn parse_str(s: &str) -> Self {
        match s {
            "every" => Self::Every,
            "at" => Self::At,
            "heartbeat" => Self::Heartbeat,
            "webhook" => Self::Webhook,
            "file_watch" => Self::FileWatch,
            "feed_watch" => Self::FeedWatch,
            "calendar_watch" => Self::CalendarWatch,
            _ => Self::Cron,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum JobTarget {
    Main,
    #[default]
    Thread,
}

impl JobTarget {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::Thread => "thread",
        }
    }
}

/// Deprecated and ignored: jobs are never skipped because of engine usage. Kept so
/// stored jobs, older clients and MCP calls that send it keep working.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum QuotaPolicy {
    Run,
    #[default]
    SkipWhenHigh,
}

impl QuotaPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Run => "run",
            Self::SkipWhenHigh => "skip_when_high",
        }
    }

    pub fn parse_str(s: &str) -> Self {
        match s {
            "run" => Self::Run,
            _ => Self::SkipWhenHigh,
        }
    }
}

/// Action executed when a scheduled Job / Routine fires.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum JobAction {
    /// Classic bot turn dispatching `job.prompt` to `job.target` (`Main` or `Thread`).
    #[default]
    BotPrompt,
    /// Layer-A Evolution routine: deterministic `mine_friction` -> 1 read-only ACE/GEPA reflection turn ONLY if open friction exists.
    EvolveLayerA,
    /// Layer-B Evolution routine: executes 1 isolated DGM/HGM worktree generation step on `campaign_id`.
    EvolveLayerB { campaign_id: Uuid },
    /// Consistent SQLite `VACUUM INTO` snapshot backup with automatic retention pruning (0 LLM tokens).
    Backup {
        #[serde(default)]
        dest_dir: Option<String>,
        #[serde(default)]
        keep_last: Option<u32>,
    },
    /// Drains queued sources in the named Playbook.
    PlaybookQueue { playbook: String },
    /// Morning digest: PRs, CI state, blockers and decisions for one board (or all boards),
    /// delivered to the Inbox, push notifications and channels (0 LLM tokens).
    EpicReport {
        #[serde(default)]
        board: Option<String>,
    },
    /// Sends `job.prompt` as a fixed reminder text to the job's delivery targets (0 LLM tokens).
    Reminder,
    /// Collects Inbox items since the previous digest into one summary. LLM-free list by
    /// default; `summarize = true` asks the job's bot for a short summary instead.
    Digest {
        #[serde(default)]
        summarize: bool,
    },
    /// Memory review: flags contradicting, low-confidence and stale facts and posts the
    /// digest to the Inbox (and Needs-You) when anything needs a look (0 LLM tokens).
    MemoryReview,
}

impl JobAction {
    pub const fn kind_str(&self) -> &'static str {
        match self {
            Self::BotPrompt => "bot_prompt",
            Self::EvolveLayerA => "evolve_layer_a",
            Self::EvolveLayerB { .. } => "evolve_layer_b",
            Self::Backup { .. } => "backup",
            Self::PlaybookQueue { .. } => "playbook_queue",
            Self::EpicReport { .. } => "epic_report",
            Self::Reminder => "reminder",
            Self::Digest { .. } => "digest",
            Self::MemoryReview => "memory_review",
        }
    }

    pub fn display_label(&self) -> String {
        match self {
            Self::BotPrompt => "Bot Prompt".to_owned(),
            Self::EvolveLayerA => "Evolution · Layer A (Skills)".to_owned(),
            Self::EvolveLayerB { campaign_id } => {
                let s = campaign_id.to_string();
                format!("Evolution · Layer B ({})", &s[..s.len().min(8)])
            }
            Self::Backup { .. } => "Auto Backup".to_owned(),
            Self::PlaybookQueue { playbook } => format!("Playbook Queue ({playbook})"),
            Self::EpicReport { board: Some(board) } => format!("Epic Report ({board})"),
            Self::EpicReport { board: None } => "Epic Report (all boards)".to_owned(),
            Self::Reminder => "Reminder".to_owned(),
            Self::Digest { summarize: false } => "Digest".to_owned(),
            Self::Digest { summarize: true } => "Digest (LLM summary)".to_owned(),
            Self::MemoryReview => "Memory Review".to_owned(),
        }
    }
}

/// Delivery policy controlling how routine outputs reach Inbox and messaging bridges.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum JobDelivery {
    /// Record run history only; never push to Inbox or channels.
    Silent,
    /// Post to Inbox only when actionable output is produced (silent on `nothing_to_do` / pre-check skip).
    #[default]
    InboxOnOutput,
    /// Always post a summary to Inbox (including quiet runs).
    InboxAlways,
    /// Push actionable output straight to messaging channels (`deliver_to`, or each
    /// bridge's Inbox targets) and record it quietly in the Inbox.
    ChannelPush,
    /// Record actionable output quietly in the Inbox (no push); a `digest` job sends it
    /// later as one summary.
    Digest,
}

impl JobDelivery {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Silent => "silent",
            Self::InboxOnOutput => "inbox_on_output",
            Self::InboxAlways => "inbox_always",
            Self::ChannelPush => "channel_push",
            Self::Digest => "digest",
        }
    }

    pub fn parse_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "silent" => Self::Silent,
            "inbox_always" | "always" => Self::InboxAlways,
            "channel_push" | "channel" | "push" => Self::ChannelPush,
            "digest" => Self::Digest,
            _ => Self::InboxOnOutput,
        }
    }
}

/// Recorded outcome for a single execution of a Job / Routine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum JobRunOutcome {
    Running,
    Succeeded,
    NothingToDo,
    SkippedPreCheck,
    /// Legacy: skipped by the removed quota guardrail (runs recorded by older versions).
    SkippedQuota,
    SkippedActiveHours,
    SkippedIdleGuard,
    Failed,
}

impl JobRunOutcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::NothingToDo => "nothing_to_do",
            Self::SkippedPreCheck => "skipped_pre_check",
            Self::SkippedQuota => "skipped_quota",
            Self::SkippedActiveHours => "skipped_active_hours",
            Self::SkippedIdleGuard => "skipped_idle_guard",
            Self::Failed => "failed",
        }
    }

    pub fn parse_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "running" => Self::Running,
            "nothing_to_do" => Self::NothingToDo,
            "skipped_pre_check" => Self::SkippedPreCheck,
            "skipped_quota" => Self::SkippedQuota,
            "skipped_active_hours" => Self::SkippedActiveHours,
            "skipped_idle_guard" => Self::SkippedIdleGuard,
            "failed" => Self::Failed,
            _ => Self::Succeeded,
        }
    }
}

/// Durable execution log entry for a Job / Routine run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct JobRun {
    pub id: Uuid,
    pub job_id: Uuid,
    pub bot_id: Uuid,
    pub trigger: String,
    pub outcome: JobRunOutcome,
    #[serde(default)]
    pub session_id: Option<Uuid>,
    #[serde(default)]
    pub summary: String,
    pub started_at: DateTime<Utc>,
    #[serde(default)]
    pub finished_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct Job {
    pub id: Uuid,
    pub bot_id: Uuid,
    pub name: String,
    pub kind: JobKind,
    pub spec: String,
    pub prompt: String,
    pub target: JobTarget,
    pub active_hours: Option<String>,
    pub idle_only: bool,
    #[serde(default)]
    pub pre_check_cmd: Option<String>,
    #[serde(default)]
    pub quota_policy: QuotaPolicy,
    #[serde(default)]
    pub action: JobAction,
    #[serde(default)]
    pub delivery: JobDelivery,
    /// Evaluate Cron expressions and `active_hours` in the host's local timezone (default `true`).
    #[serde(default = "default_true")]
    pub use_local_tz: bool,
    /// IANA time zone for Cron, `active_hours` and `at` expressions (overrides `use_local_tz`).
    #[serde(default)]
    pub timezone: Option<String>,
    /// Where output goes. Empty = Inbox (and, for `channel_push`, each bridge's Inbox targets).
    #[serde(default)]
    pub deliver_to: Vec<DeliveryTarget>,
    pub enabled: bool,
    pub webhook_secret: Option<String>,
    pub next_run_at: Option<DateTime<Utc>>,
    pub last_run_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "proto.gen.ts", optional_fields = nullable))]
pub struct CreateJobSpec {
    pub bot_id: Uuid,
    pub name: String,
    pub kind: JobKind,
    pub spec: String,
    pub prompt: String,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<JobTarget>", optional))]
    pub target: JobTarget,
    #[serde(default)]
    pub active_hours: Option<String>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub idle_only: bool,
    #[serde(default)]
    pub pre_check_cmd: Option<String>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<QuotaPolicy>", optional))]
    pub quota_policy: QuotaPolicy,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<JobAction>", optional))]
    pub action: JobAction,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<JobDelivery>", optional))]
    pub delivery: JobDelivery,
    #[serde(default = "default_true")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub use_local_tz: bool,
    #[serde(default)]
    pub timezone: Option<String>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<DeliveryTarget>>", optional))]
    pub deliver_to: Vec<DeliveryTarget>,
}

/// Editable fields for updating an existing Job / Routine in place.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "proto.gen.ts", optional_fields = nullable))]
pub struct UpdateJobSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<JobKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<JobTarget>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub active_hours: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_only: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub pre_check_cmd: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_policy: Option<QuotaPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<JobAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<JobDelivery>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub use_local_tz: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub timezone: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deliver_to: Option<Vec<DeliveryTarget>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct PostfachItem {
    pub id: Uuid,
    pub bot_id: Uuid,
    pub session_id: Option<Uuid>,
    pub title: String,
    pub summary: String,
    pub read: bool,
    pub created_at: DateTime<Utc>,
    /// Carries content from an untrusted source (feeds, calendars, webhooks, or a
    /// session that ingested them). Digests that summarize it run untrusted.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub untrusted: bool,
}
