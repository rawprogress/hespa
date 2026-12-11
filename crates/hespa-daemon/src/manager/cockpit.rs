//! "What needs me?" cockpit: computes the Needs-You queue and the Mission Control
//! overview from state the daemon already owns, answers Needs-You items, and pushes
//! `needs_you_updated` whenever the local queue changes.
//!
//! Nothing here duplicates durable state: pending prompts, background tasks and job
//! runs come from the manager's live maps, everything else from narrow, index-backed
//! store queries. The only state of its own is an in-memory activity tracker (turn
//! start, last tool) and the last published queue for change detection.

use std::collections::HashMap;
use std::sync::{Arc, Weak};

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use hespa_proto::prompts::{self, PromptKind};
use hespa_proto::{
    AutopilotStop, AutopilotStopKind, Bot, ClientFrame, EventPayload, GoalActionKind, GoalStatus,
    KanbanStatus, MissionBackgroundTask, MissionGoal, MissionJobRun, MissionKanbanTask,
    MissionLoop, MissionParked, MissionShipping, MissionSnapshot, MissionTurn, NeedsYouAction,
    NeedsYouActionKind, NeedsYouHostStatus, NeedsYouItem, NeedsYouKind, NeedsYouSnapshot,
    PendingPermission, Session, SessionStatus, sort_needs_you,
};
use serde_json::Value;
use tokio::sync::broadcast;
use tracing::warn;
use uuid::Uuid;

use super::{DaemonBroadcast, ManagerError, SessionManager};

/// Most items listed per kind; the rest only count towards `truncated`.
const MAX_ITEMS_PER_KIND: usize = 50;
/// Failed job runs and goals older than this no longer need attention.
const FAILURE_WINDOW_DAYS: i64 = 7;
/// Coalescing window for `needs_you_updated` pushes.
const PUSH_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(250);
/// Inbox entries filed for messages a channel bridge gave up delivering.
const DEAD_LETTER_TITLE_PREFIX: &str = "Undelivered ";

/// Live activity of a turn, learned from the broadcast stream.
#[derive(Debug, Clone)]
struct TurnActivity {
    started_at: DateTime<Utc>,
    last_tool: Option<String>,
    tool_calls: u32,
}

/// Cockpit state owned by the [`SessionManager`].
#[derive(Debug, Default)]
pub(crate) struct CockpitState {
    activity: std::sync::Mutex<HashMap<Uuid, TurnActivity>>,
    /// Last published local queue (items + truncated), for change detection.
    last_published: std::sync::Mutex<Option<(Vec<NeedsYouItem>, usize)>>,
    /// Serializes compute-and-publish so a stale snapshot never overtakes a fresh one.
    publish_lock: tokio::sync::Mutex<()>,
}

impl CockpitState {
    /// Folds one broadcast into the activity tracker; returns `true` when it may change
    /// the Needs-You queue.
    fn observe(&self, msg: &DaemonBroadcast) -> bool {
        match msg {
            DaemonBroadcast::TurnDispatched { session_id, .. } => {
                if let Ok(mut map) = self.activity.lock() {
                    map.insert(
                        *session_id,
                        TurnActivity {
                            started_at: Utc::now(),
                            last_tool: None,
                            tool_calls: 0,
                        },
                    );
                }
                false
            }
            DaemonBroadcast::Event(ev) => match &ev.payload {
                EventPayload::ToolCall { tool_name, .. } => {
                    if let Ok(mut map) = self.activity.lock() {
                        let entry = map.entry(ev.session_id).or_insert_with(|| TurnActivity {
                            started_at: ev.ts,
                            last_tool: None,
                            tool_calls: 0,
                        });
                        entry.last_tool = Some(tool_name.clone());
                        entry.tool_calls = entry.tool_calls.saturating_add(1);
                    }
                    false
                }
                EventPayload::TurnComplete { .. } => {
                    if let Ok(mut map) = self.activity.lock() {
                        map.remove(&ev.session_id);
                    }
                    true
                }
                EventPayload::PermissionRequest { .. }
                | EventPayload::PermissionDecision { .. }
                | EventPayload::PermissionCancelled { .. }
                | EventPayload::GoalStatusChanged { .. } => true,
                _ => false,
            },
            DaemonBroadcast::SessionUpdated(session) => {
                if !matches!(
                    session.status,
                    SessionStatus::Running | SessionStatus::WaitingPermission
                ) && let Ok(mut map) = self.activity.lock()
                {
                    map.remove(&session.id);
                }
                false
            }
            DaemonBroadcast::SessionDeleted { session_id, .. } => {
                if let Ok(mut map) = self.activity.lock() {
                    map.remove(session_id);
                }
                true
            }
            DaemonBroadcast::PostfachAdded(..)
            | DaemonBroadcast::PostfachRecorded(_)
            | DaemonBroadcast::ProposalUpdated(_)
            | DaemonBroadcast::KanbanTaskUpdated(_)
            | DaemonBroadcast::KanbanTaskDeleted(_)
            | DaemonBroadcast::KanbanPlans(_)
            | DaemonBroadcast::GoalUpdated(..)
            | DaemonBroadcast::JobRunUpdated(_)
            | DaemonBroadcast::JobDeleted(_)
            | DaemonBroadcast::BotUpdated(..)
            | DaemonBroadcast::BotDeleted(_) => true,
            _ => false,
        }
    }

    fn activity_of(&self, session_id: Uuid) -> Option<TurnActivity> {
        self.activity
            .lock()
            .ok()
            .and_then(|map| map.get(&session_id).cloned())
    }
}

/// Spawns the watcher that keeps the activity tracker current and pushes
/// `needs_you_updated` (debounced) whenever the local queue changes.
pub(super) fn spawn_watcher(
    weak: Weak<SessionManager>,
    mut rx: broadcast::Receiver<DaemonBroadcast>,
) {
    tokio::spawn(async move {
        loop {
            let dirty = match rx.recv().await {
                Ok(msg) => {
                    let Some(mgr) = weak.upgrade() else { break };
                    mgr.cockpit.observe(&msg)
                }
                Err(broadcast::error::RecvError::Lagged(_)) => true,
                Err(broadcast::error::RecvError::Closed) => break,
            };
            if !dirty {
                continue;
            }
            // Coalesce bursts (a turn end resolves several prompts at once).
            let deadline = tokio::time::Instant::now() + PUSH_DEBOUNCE;
            loop {
                match tokio::time::timeout_at(deadline, rx.recv()).await {
                    Err(_) => break,
                    Ok(Ok(msg)) => {
                        let Some(mgr) = weak.upgrade() else { return };
                        mgr.cockpit.observe(&msg);
                    }
                    Ok(Err(broadcast::error::RecvError::Lagged(_))) => {}
                    Ok(Err(broadcast::error::RecvError::Closed)) => return,
                }
            }
            let Some(mgr) = weak.upgrade() else { break };
            mgr.publish_needs_you_if_changed().await;
        }
    });
}

/// Resolves bot and session names, caching session lookups.
struct Names {
    bots: HashMap<Uuid, Bot>,
    sessions: HashMap<Uuid, Option<Session>>,
}

impl Names {
    fn load(mgr: &SessionManager) -> Result<Self, ManagerError> {
        let bots = mgr
            .store
            .list_bots()?
            .into_iter()
            .map(|b| (b.id, b))
            .collect();
        Ok(Self {
            bots,
            sessions: HashMap::new(),
        })
    }

    fn session(&mut self, mgr: &SessionManager, session_id: Uuid) -> Option<&Session> {
        self.sessions
            .entry(session_id)
            .or_insert_with(|| mgr.store.get_session(session_id).ok())
            .as_ref()
    }

    fn bot_name(&self, bot_id: Option<Uuid>) -> String {
        bot_id
            .and_then(|id| self.bots.get(&id))
            .map(|b| b.name.clone())
            .unwrap_or_default()
    }

    /// `(bot_id, bot_name, session_title)` of a session.
    fn session_origin(
        &mut self,
        mgr: &SessionManager,
        session_id: Uuid,
    ) -> (Option<Uuid>, String, Option<String>) {
        let (bot_id, title) = match self.session(mgr, session_id) {
            Some(s) => (Some(s.bot_id), Some(s.title.clone())),
            None => (None, None),
        };
        (bot_id, self.bot_name(bot_id), title)
    }
}

/// Collects items per kind, enforcing [`MAX_ITEMS_PER_KIND`].
#[derive(Default)]
struct Collector {
    items: Vec<NeedsYouItem>,
    per_kind: HashMap<NeedsYouKind, usize>,
    truncated: usize,
}

impl Collector {
    fn push(&mut self, item: NeedsYouItem) {
        let count = self.per_kind.entry(item.kind).or_insert(0);
        if *count >= MAX_ITEMS_PER_KIND {
            self.truncated += 1;
            return;
        }
        *count += 1;
        self.items.push(item);
    }
}

fn base_item(
    id: String,
    kind: NeedsYouKind,
    title: String,
    created_at: DateTime<Utc>,
) -> NeedsYouItem {
    NeedsYouItem {
        id,
        kind,
        urgency: kind.urgency(),
        host: None,
        bot_id: None,
        bot_name: String::new(),
        session_id: None,
        session_title: None,
        title,
        detail: String::new(),
        created_at,
        actions: Vec::new(),
        permission: None,
        task_id: None,
        url: None,
    }
}

fn truncate(text: &str, max_chars: usize) -> String {
    crate::session_ops::truncate_chars(text.trim(), max_chars)
}

/// One-line summary of a tool input (`command`, `file_path`, `url`, … or compact JSON).
fn summarize_tool_input(input: &Value) -> String {
    for key in [
        "command",
        "file_path",
        "path",
        "url",
        "pattern",
        "query",
        "prompt",
    ] {
        if let Some(text) = input.get(key).and_then(Value::as_str)
            && !text.trim().is_empty()
        {
            return truncate(text, 200);
        }
    }
    match input {
        Value::Null => String::new(),
        Value::Object(map) if map.is_empty() => String::new(),
        other => truncate(&other.to_string(), 200),
    }
}

fn permission_item(perm: &PendingPermission) -> NeedsYouItem {
    let id = format!("perm:{}:{}", perm.session_id, perm.request_id);
    let (kind, title, detail, actions) = match PromptKind::of(&perm.tool_name, &perm.input) {
        PromptKind::Question => {
            let questions = prompts::parse_questions(&perm.input);
            let first = questions
                .first()
                .map(|q| q.question.clone())
                .unwrap_or_default();
            let detail = if questions.len() > 1 {
                format!("{} questions", questions.len())
            } else {
                String::new()
            };
            (
                NeedsYouKind::Question,
                truncate(&first, 200),
                detail,
                vec![NeedsYouActionKind::Answer, NeedsYouActionKind::Deny],
            )
        }
        PromptKind::Plan => {
            let plan = prompts::plan_markdown(&perm.input).unwrap_or_default();
            let first_line = plan
                .lines()
                .map(|l| l.trim().trim_start_matches('#').trim())
                .find(|l| !l.is_empty())
                .unwrap_or("A plan is ready for review");
            (
                NeedsYouKind::PlanReview,
                truncate(first_line, 160),
                truncate(plan, 400),
                vec![NeedsYouActionKind::Approve, NeedsYouActionKind::Reject],
            )
        }
        PromptKind::Permission => {
            let mut actions = vec![NeedsYouActionKind::Allow];
            if !perm.suggestions.is_empty() {
                actions.push(NeedsYouActionKind::AllowAlways);
            }
            actions.push(NeedsYouActionKind::Deny);
            let detail = perm
                .description
                .as_deref()
                .map(|d| truncate(d, 200))
                .filter(|d| !d.is_empty())
                .unwrap_or_else(|| summarize_tool_input(&perm.input));
            (
                NeedsYouKind::Permission,
                format!("{} wants to run", perm.tool_name),
                detail,
                actions,
            )
        }
    };
    let mut item = base_item(id, kind, title, perm.created_at);
    item.detail = detail;
    item.actions = actions;
    item.session_id = Some(perm.session_id);
    item.permission = Some(perm.clone());
    item
}

/// Gate / CI failures leave a recognizable `last_error` on blocked Kanban cards.
fn is_gate_failure(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    ["gate", "ci ", "ci:", "check", "contract"]
        .iter()
        .any(|needle| lower.contains(needle))
}

fn stamp(ts: DateTime<Utc>) -> String {
    ts.to_rfc3339()
}

impl SessionManager {
    /// The Needs-You queue of this daemon (no remote hosts).
    pub async fn local_needs_you(&self) -> Result<NeedsYouSnapshot, ManagerError> {
        let now = Utc::now();
        let failure_since = now - ChronoDuration::days(FAILURE_WINDOW_DAYS);
        let mut names = Names::load(self)?;
        let dismissed = self.store.needs_you_dismissals()?;
        let is_dismissed = |item: &NeedsYouItem| {
            dismissed
                .get(&item.id)
                .is_some_and(|s| *s == stamp(item.created_at))
        };
        let mut out = Collector::default();

        // Runs the autopilot stopped and handed to a person (watchdog escalations,
        // exhausted restart resumes). Their Kanban / goal / Inbox items fold into one.
        let stops: HashMap<Uuid, AutopilotStop> =
            self.store.list_autopilot_stops()?.into_iter().collect();

        // 1. Prompts blocking a running turn.
        let perms: Vec<PendingPermission> = {
            let guard = self.pending_perms.lock().await;
            guard.values().flat_map(|m| m.values().cloned()).collect()
        };
        for perm in &perms {
            let mut item = permission_item(perm);
            let (bot_id, bot_name, title) = names.session_origin(self, perm.session_id);
            item.bot_id = bot_id;
            item.bot_name = bot_name;
            item.session_title = title;
            out.push(item);
        }

        // 2. Kanban cards waiting for a human.
        for task in self
            .store
            .list_kanban_tasks_with_status(&[KanbanStatus::Blocked, KanbanStatus::Review], 200)?
        {
            if task.status == KanbanStatus::Blocked
                && task.session_id.is_some_and(|sid| stops.contains_key(&sid))
            {
                continue;
            }
            let integrity_flags = task.ship.open_integrity_flags();
            let (kind, title, actions) = match task.status {
                // Gate-integrity findings need a person even when a reviewer bot exists.
                KanbanStatus::Review if !integrity_flags.is_empty() => (
                    NeedsYouKind::KanbanReview,
                    format!("Gate integrity: {}", task.title),
                    vec![
                        NeedsYouActionKind::Approve,
                        NeedsYouActionKind::Reply,
                        NeedsYouActionKind::Ack,
                    ],
                ),
                // No reviewer bot, or the reviewer finished and left a note (no verdict,
                // or an untrusted task that needs the operator's approval).
                KanbanStatus::Review
                    if task.reviewer_bot_id.is_none() || task.last_error.is_some() =>
                {
                    (
                        NeedsYouKind::KanbanReview,
                        format!("Review: {}", task.title),
                        vec![
                            NeedsYouActionKind::Approve,
                            NeedsYouActionKind::Reply,
                            NeedsYouActionKind::Ack,
                        ],
                    )
                }
                // A reviewer bot handles the card; no human needed yet.
                KanbanStatus::Review => continue,
                _ if task.last_error.as_deref().is_some_and(is_gate_failure) => (
                    NeedsYouKind::GateFailed,
                    format!("Gate failed: {}", task.title),
                    vec![NeedsYouActionKind::Reply, NeedsYouActionKind::Ack],
                ),
                _ => (
                    NeedsYouKind::KanbanBlocked,
                    format!("Blocked: {}", task.title),
                    vec![NeedsYouActionKind::Reply, NeedsYouActionKind::Ack],
                ),
            };
            let mut item = base_item(format!("kanban:{}", task.id), kind, title, task.updated_at);
            if is_dismissed(&item) {
                continue;
            }
            item.detail = if task.status == KanbanStatus::Review && !integrity_flags.is_empty() {
                truncate(&integrity_flags.join(" · "), 300)
            } else {
                task.last_error
                    .as_deref()
                    .map(|e| truncate(e, 300))
                    .unwrap_or_else(|| truncate(&task.body, 200))
            };
            item.actions = actions;
            item.task_id = Some(task.id);
            item.url = task.pr_url.clone();
            item.session_id = task.session_id;
            let bot = task.assignee_bot_id;
            item.bot_id = bot;
            item.bot_name = names.bot_name(bot);
            if let Some(sid) = task.session_id {
                item.session_title = names.session(self, sid).map(|s| s.title.clone());
            }
            out.push(item);
        }

        // 2b. Epic plans waiting for approval.
        for plan in self
            .store
            .list_kanban_plans()?
            .into_iter()
            .filter(|p| p.status == hespa_proto::KanbanPlanStatus::Pending && p.task_count > 0)
        {
            let mut item = base_item(
                format!("plan:{}", plan.board),
                NeedsYouKind::KanbanPlan,
                format!(
                    "Approve epic plan: {} ({} tasks)",
                    plan.board, plan.task_count
                ),
                plan.updated_at,
            );
            if is_dismissed(&item) {
                continue;
            }
            let titles: Vec<String> = self
                .store
                .list_kanban_tasks(Some(&plan.board))?
                .into_iter()
                .filter(|t| t.status == KanbanStatus::Planned)
                .map(|t| t.title)
                .take(8)
                .collect();
            item.detail = truncate(&titles.join(" · "), 300);
            item.actions = vec![
                NeedsYouActionKind::Approve,
                NeedsYouActionKind::Reject,
                NeedsYouActionKind::Reply,
                NeedsYouActionKind::Ack,
            ];
            item.session_id = plan.session_id;
            if let Some(sid) = plan.session_id
                && let Some(session) = names.session(self, sid).cloned()
            {
                item.session_title = Some(session.title.clone());
                item.bot_id = Some(session.bot_id);
                item.bot_name = names.bot_name(Some(session.bot_id));
            }
            out.push(item);
        }

        // 3. Goals: paused ones wait to be resumed; recently failed ones need a look.
        let paused = self
            .store
            .list_active_goals()?
            .into_iter()
            .filter(|g| g.status == GoalStatus::Paused);
        let failed = self.store.list_goals_with_status_since(
            GoalStatus::Failed,
            failure_since,
            MAX_ITEMS_PER_KIND,
        )?;
        for goal in paused.chain(failed) {
            let paused = goal.status == GoalStatus::Paused;
            if paused && stops.contains_key(&goal.session_id) {
                continue;
            }
            let (kind, prefix, actions) = if paused {
                (
                    NeedsYouKind::GoalPaused,
                    "Goal paused",
                    vec![NeedsYouActionKind::Resume, NeedsYouActionKind::Ack],
                )
            } else {
                (
                    NeedsYouKind::GateFailed,
                    "Goal failed",
                    vec![NeedsYouActionKind::Ack],
                )
            };
            let mut item = base_item(
                format!("goal:{}", goal.session_id),
                kind,
                format!("{prefix}: {}", truncate(&goal.objective, 160)),
                goal.updated_at,
            );
            if is_dismissed(&item) {
                continue;
            }
            item.detail = goal
                .last_gate_summary
                .as_deref()
                .map(|s| truncate(s, 300))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("{}/{} turns used", goal.turns_used, goal.max_turns));
            item.actions = actions;
            item.session_id = Some(goal.session_id);
            let (bot_id, bot_name, title) = names.session_origin(self, goal.session_id);
            item.bot_id = bot_id;
            item.bot_name = bot_name;
            item.session_title = title;
            out.push(item);
        }

        // 4. Failed job runs since the last acknowledgement.
        let runs = self.store.list_job_runs_with_outcome_since(
            hespa_proto::JobRunOutcome::Failed.as_str(),
            Some(failure_since),
            200,
        )?;
        if !runs.is_empty() {
            let job_names: HashMap<Uuid, String> = self
                .store
                .list_jobs(None)?
                .into_iter()
                .map(|j| (j.id, j.name))
                .collect();
            for run in runs {
                let job_name = job_names
                    .get(&run.job_id)
                    .cloned()
                    .unwrap_or_else(|| "job".to_owned());
                let mut item = base_item(
                    format!("jobrun:{}", run.id),
                    NeedsYouKind::JobFailed,
                    format!("Job failed: {job_name}"),
                    run.finished_at.unwrap_or(run.started_at),
                );
                if is_dismissed(&item) {
                    continue;
                }
                item.detail = truncate(&run.summary, 300);
                item.actions = vec![NeedsYouActionKind::Ack];
                item.bot_id = Some(run.bot_id);
                item.bot_name = names.bot_name(Some(run.bot_id));
                item.session_id = run.session_id;
                if let Some(sid) = run.session_id {
                    item.session_title = names.session(self, sid).map(|s| s.title.clone());
                }
                out.push(item);
            }
        }

        // 5. Pending `shared/USER.md` proposals.
        for proposal in self
            .store
            .list_proposals()?
            .into_iter()
            .filter(|p| p.status == hespa_proto::ProposalStatus::Pending)
        {
            let mut item = base_item(
                format!("proposal:{}", proposal.id),
                NeedsYouKind::Proposal,
                truncate(&proposal.proposed_text, 160),
                proposal.created_at,
            );
            item.detail = truncate(&proposal.reason, 300);
            item.actions = vec![NeedsYouActionKind::Approve, NeedsYouActionKind::Reject];
            item.bot_id = Some(proposal.bot_id);
            item.bot_name = names.bot_name(Some(proposal.bot_id));
            item.session_id = proposal.session_id;
            out.push(item);
        }

        // 6. Unread Inbox digests and dead letters.
        for entry in self.store.list_postfach(true)? {
            if entry
                .title
                .starts_with(crate::autopilot::STALLED_INBOX_PREFIX)
                && entry.session_id.is_some_and(|sid| stops.contains_key(&sid))
            {
                continue;
            }
            let kind = if entry.title.starts_with(DEAD_LETTER_TITLE_PREFIX) {
                NeedsYouKind::DeadLetter
            } else {
                NeedsYouKind::InboxItem
            };
            let mut item = base_item(
                format!("inbox:{}", entry.id),
                kind,
                truncate(&entry.title, 160),
                entry.created_at,
            );
            item.detail = truncate(&entry.summary, 300);
            item.actions = vec![NeedsYouActionKind::Ack];
            item.bot_id = Some(entry.bot_id);
            item.bot_name = names.bot_name(Some(entry.bot_id));
            item.session_id = entry.session_id;
            out.push(item);
        }

        // 7. Stopped autonomous runs.
        for (session_id, stop) in &stops {
            let task = self.store.get_kanban_task_by_session(*session_id)?;
            let goal = self.store.get_session_goal(*session_id)?;
            let (kind, prefix) = match stop.kind {
                AutopilotStopKind::Stalled => (NeedsYouKind::RunStalled, "Stalled"),
                AutopilotStopKind::ResumeExhausted => {
                    (NeedsYouKind::ResumeExhausted, "Restart loop")
                }
            };
            let (bot_id, bot_name, session_title) = names.session_origin(self, *session_id);
            let subject = task
                .as_ref()
                .map(|t| t.title.clone())
                .or_else(|| goal.as_ref().map(|g| g.objective.clone()))
                .or_else(|| session_title.clone())
                .unwrap_or_else(|| "autonomous run".to_owned());
            let mut item = base_item(
                format!("autopilot:{session_id}"),
                kind,
                format!("{prefix}: {}", truncate(&subject, 160)),
                stop.at,
            );
            if is_dismissed(&item) {
                continue;
            }
            item.detail = truncate(&stop.detail, 300);
            item.actions = vec![NeedsYouActionKind::Resume];
            if task
                .as_ref()
                .is_some_and(|t| t.status == KanbanStatus::Blocked)
            {
                item.actions.push(NeedsYouActionKind::Reply);
            }
            item.actions.push(NeedsYouActionKind::Ack);
            item.task_id = task.as_ref().map(|t| t.id);
            item.url = task.as_ref().and_then(|t| t.pr_url.clone());
            item.session_id = Some(*session_id);
            item.bot_id = bot_id;
            item.bot_name = bot_name;
            item.session_title = session_title;
            out.push(item);
        }

        let mut items = out.items;
        sort_needs_you(&mut items);
        Ok(NeedsYouSnapshot {
            items,
            hosts: Vec::new(),
            truncated: out.truncated,
            generated_at: now,
        })
    }

    /// The Needs-You queue, optionally merged with every registered mesh host's queue
    /// (best effort: unreachable hosts are reported in `hosts`).
    pub async fn needs_you(&self, include_remote: bool) -> Result<NeedsYouSnapshot, ManagerError> {
        let mut snapshot = self.local_needs_you().await?;
        if !include_remote {
            return Ok(snapshot);
        }
        let hosts = self.store.list_hosts()?;
        if hosts.is_empty() {
            return Ok(snapshot);
        }
        let auth_envs = self.store.list_host_auth_envs()?;
        let fetches = hosts.iter().map(|host| {
            let token = crate::mesh::resolve_peer_auth_token(
                &host.name,
                auth_envs.get(&host.id).map(String::as_str),
            );
            async move {
                let result =
                    crate::mesh::fetch_needs_you_with_auth(&host.ws_url, token.as_deref()).await;
                (host.name.clone(), result)
            }
        });
        for (name, result) in futures_util::future::join_all(fetches).await {
            match result {
                Ok(remote) => {
                    let count = remote.items.len();
                    snapshot
                        .items
                        .extend(remote.items.into_iter().map(|mut item| {
                            item.host.get_or_insert_with(|| name.clone());
                            item
                        }));
                    snapshot.truncated += remote.truncated;
                    snapshot.hosts.push(NeedsYouHostStatus {
                        name,
                        connected: true,
                        count,
                        error: None,
                    });
                }
                Err(err) => snapshot.hosts.push(NeedsYouHostStatus {
                    name,
                    connected: false,
                    count: 0,
                    error: Some(err),
                }),
            }
        }
        sort_needs_you(&mut snapshot.items);
        Ok(snapshot)
    }

    /// Recomputes the local queue and broadcasts it when it differs from the last push.
    pub(crate) async fn publish_needs_you_if_changed(&self) {
        let _serial = self.cockpit.publish_lock.lock().await;
        let snapshot = match self.local_needs_you().await {
            Ok(s) => s,
            Err(err) => {
                warn!(error = %err, "failed computing the Needs-You queue");
                return;
            }
        };
        let changed = match self.cockpit.last_published.lock() {
            Ok(mut last) => {
                let current = (snapshot.items.clone(), snapshot.truncated);
                if last.as_ref() == Some(&current) {
                    false
                } else {
                    *last = Some(current);
                    true
                }
            }
            Err(_) => true,
        };
        if changed {
            let _ = self
                .tx
                .send(DaemonBroadcast::NeedsYouUpdated(Box::new(snapshot)));
        }
    }

    /// Answers or acknowledges one Needs-You item; `host` routes the action to the mesh
    /// peer that owns it. Returns a short human-readable result.
    pub async fn needs_you_act(
        self: &Arc<Self>,
        item_id: &str,
        host: Option<&str>,
        action: NeedsYouAction,
    ) -> Result<String, ManagerError> {
        if let Some(host) = host.map(str::trim).filter(|h| !h.is_empty()) {
            self.send_remote_frame(
                host,
                ClientFrame::NeedsYouAct {
                    item_id: item_id.to_owned(),
                    host: None,
                    action,
                },
            )
            .await?;
            return Ok(format!("Sent to {host}."));
        }

        let snapshot = self.local_needs_you().await?;
        let item = snapshot
            .items
            .into_iter()
            .find(|i| i.id == item_id)
            .ok_or_else(|| ManagerError::NeedsYou(format!("`{item_id}` no longer needs you")))?;
        let kind = action.kind();
        if !item.supports(kind) {
            return Err(ManagerError::NeedsYou(format!(
                "{} is not available for a {} item",
                kind.label(),
                item.kind.label().to_ascii_lowercase()
            )));
        }
        let detail = self.apply_needs_you_action(&item, action).await?;
        self.publish_needs_you_if_changed().await;
        Ok(detail)
    }

    async fn apply_needs_you_action(
        self: &Arc<Self>,
        item: &NeedsYouItem,
        action: NeedsYouAction,
    ) -> Result<String, ManagerError> {
        let target_str = |prefix: &str| -> Result<String, ManagerError> {
            item.id
                .strip_prefix(prefix)
                .filter(|rest| !rest.trim().is_empty())
                .map(str::to_owned)
                .ok_or_else(|| ManagerError::NeedsYou(format!("malformed item id `{}`", item.id)))
        };
        let target = |prefix: &str| -> Result<Uuid, ManagerError> {
            item.id
                .strip_prefix(prefix)
                .and_then(|rest| Uuid::parse_str(rest).ok())
                .ok_or_else(|| ManagerError::NeedsYou(format!("malformed item id `{}`", item.id)))
        };

        if let Some(perm) = &item.permission {
            if let NeedsYouAction::Answer { answers } = action {
                self.answer_question(perm.session_id, &perm.request_id, answers)
                    .await?;
                return Ok("Answered.".to_owned());
            }
            let behavior = action.permission_behavior().ok_or_else(|| {
                ManagerError::NeedsYou("unsupported action for a prompt".to_owned())
            })?;
            let label = match &behavior {
                hespa_proto::PermissionBehavior::AllowOnce => "Allowed.",
                hespa_proto::PermissionBehavior::AllowAlways => "Allowed (always).",
                hespa_proto::PermissionBehavior::Reject { .. } => "Denied.",
            };
            self.respond_permission(perm.session_id, &perm.request_id, behavior)
                .await?;
            return Ok(label.to_owned());
        }

        match (item.kind, action) {
            (NeedsYouKind::Proposal, NeedsYouAction::Approve { .. }) => {
                self.resolve_proposal(target("proposal:")?, true)?;
                Ok("Proposal approved.".to_owned())
            }
            (NeedsYouKind::Proposal, NeedsYouAction::Reject { .. }) => {
                self.resolve_proposal(target("proposal:")?, false)?;
                Ok("Proposal rejected.".to_owned())
            }
            (NeedsYouKind::InboxItem | NeedsYouKind::DeadLetter, NeedsYouAction::Ack) => {
                self.mark_postfach_read(target("inbox:")?)?;
                Ok("Marked as read.".to_owned())
            }
            (NeedsYouKind::KanbanReview, NeedsYouAction::Approve { .. }) => {
                let task_id = target("kanban:")?;
                let task = self.store.get_kanban_task(task_id)?;
                if !self.ship_applies(&task) && !task.ship.is_shipped() {
                    // Completing locally: refuse up front when the CI contract is unmet.
                    self.verify_kanban_done_contract(task_id)
                        .await
                        .map_err(ManagerError::NeedsYou)?;
                }
                // The operator's verdict: ships the card with `ship = "pr"`, else completes it.
                let updated = self
                    .kanban_review_verdict(
                        task_id,
                        hespa_proto::KanbanReviewVerdict::Approve,
                        &[],
                        Some("from Needs-You"),
                        "operator",
                        crate::ship::VerdictActor::Operator,
                    )
                    .await?;
                Ok(match updated.status {
                    KanbanStatus::AwaitingCi => "Card approved; shipping the pull request.",
                    KanbanStatus::Done => "Card approved and moved to done.",
                    _ => "Card approved.",
                }
                .to_owned())
            }
            (NeedsYouKind::KanbanPlan, NeedsYouAction::Approve { .. }) => {
                let board = target_str("plan:")?;
                let plan = self.approve_kanban_plan(&board).await?;
                Ok(format!(
                    "Plan approved; the tasks on `{}` start as their dependencies finish.",
                    plan.board
                ))
            }
            (NeedsYouKind::KanbanPlan, NeedsYouAction::Reject { reason }) => {
                let board = target_str("plan:")?;
                self.reject_kanban_plan(&board, reason.as_deref()).await?;
                Ok("Plan rejected; the planned tasks were removed.".to_owned())
            }
            (NeedsYouKind::KanbanPlan, NeedsYouAction::Reply { message }) => {
                if message.trim().is_empty() {
                    return Err(ManagerError::NeedsYou("the feedback is empty".to_owned()));
                }
                let board = target_str("plan:")?;
                self.reject_kanban_plan(&board, Some(&message)).await?;
                Ok("Feedback sent; the architect re-plans.".to_owned())
            }
            (
                NeedsYouKind::KanbanReview | NeedsYouKind::KanbanBlocked | NeedsYouKind::GateFailed,
                NeedsYouAction::Reply { message },
            ) => {
                if message.trim().is_empty() {
                    return Err(ManagerError::NeedsYou("the reply is empty".to_owned()));
                }
                self.reply_kanban_task(target("kanban:")?, &message, true)
                    .await?;
                Ok("Reply posted; the card resumes.".to_owned())
            }
            (NeedsYouKind::RunStalled | NeedsYouKind::ResumeExhausted, NeedsYouAction::Resume) => {
                self.resume_stopped_run(target("autopilot:")?).await
            }
            (
                NeedsYouKind::RunStalled | NeedsYouKind::ResumeExhausted,
                NeedsYouAction::Reply { message },
            ) => {
                if message.trim().is_empty() {
                    return Err(ManagerError::NeedsYou("the reply is empty".to_owned()));
                }
                let session_id = target("autopilot:")?;
                let task_id = item.task_id.ok_or_else(|| {
                    ManagerError::NeedsYou("this run has no Kanban card to reply to".to_owned())
                })?;
                self.store.set_autopilot_stop(session_id, None)?;
                self.store.set_restart_resumes(session_id, 0)?;
                self.reply_kanban_task(task_id, &message, true).await?;
                Ok("Reply posted; the card resumes.".to_owned())
            }
            (NeedsYouKind::GoalPaused, NeedsYouAction::Resume) => {
                let session_id = target("goal:")?;
                self.goal_action(session_id, GoalActionKind::Resume).await?;
                Ok("Goal resumed.".to_owned())
            }
            (_, NeedsYouAction::Ack) => {
                self.store
                    .dismiss_needs_you(&item.id, &stamp(item.created_at))?;
                Ok("Acknowledged.".to_owned())
            }
            (kind, action) => Err(ManagerError::NeedsYou(format!(
                "{} is not available for a {} item",
                action.kind().label(),
                kind.label().to_ascii_lowercase()
            ))),
        }
    }

    /// Live overview of everything running on this daemon.
    pub async fn mission_control(&self) -> Result<MissionSnapshot, ManagerError> {
        let now = Utc::now();
        let mut names = Names::load(self)?;

        let running: Vec<Uuid> = {
            let warm = self.warm.lock().await;
            warm.iter()
                .filter(|(_, p)| p.running)
                .map(|(sid, _)| *sid)
                .collect()
        };
        let job_sessions: std::collections::HashSet<Uuid> =
            self.active_job_runs.lock().await.keys().copied().collect();
        let loop_sessions = self.active_loop_turns.lock().await.clone();
        let room_sessions: std::collections::HashSet<Uuid> = self
            .active_room_turns
            .lock()
            .await
            .keys()
            .copied()
            .collect();
        let snapshots: Vec<(Uuid, Vec<hespa_proto::BackgroundTaskInfo>)> = self
            .task_snapshots
            .lock()
            .await
            .iter()
            .filter(|(_, s)| !s.tasks.is_empty())
            .map(|(sid, s)| (*sid, s.tasks.clone()))
            .collect();

        let goals = self.store.list_active_goals()?;
        let loops = self.store.list_active_loops()?;
        let kanban = self
            .store
            .list_kanban_tasks_with_status(&[KanbanStatus::Running], 200)?;
        let queued = self.store.pending_inbox_counts()?;

        let goal_sessions: std::collections::HashSet<Uuid> = goals
            .iter()
            .filter(|g| g.status == GoalStatus::Active)
            .map(|g| g.session_id)
            .collect();
        let kanban_sessions: std::collections::HashSet<Uuid> =
            kanban.iter().filter_map(|t| t.session_id).collect();

        let mut turns = Vec::new();
        for session_id in running {
            let Some(session) = names.session(self, session_id).cloned() else {
                continue;
            };
            let engine = names
                .bots
                .get(&session.bot_id)
                .map(|b| b.engine)
                .unwrap_or_default();
            let activity = self.cockpit.activity_of(session_id);
            let origin = if job_sessions.contains(&session_id) {
                "job"
            } else if kanban_sessions.contains(&session_id) {
                "kanban"
            } else if loop_sessions.contains(&session_id) {
                "loop"
            } else if room_sessions.contains(&session_id) {
                "room"
            } else if goal_sessions.contains(&session_id) {
                "goal"
            } else {
                "chat"
            };
            turns.push(MissionTurn {
                session_id,
                session_title: session.title.clone(),
                bot_id: session.bot_id,
                bot_name: names.bot_name(Some(session.bot_id)),
                engine,
                status: session.status,
                started_at: activity.as_ref().map(|a| a.started_at),
                last_tool: activity.as_ref().and_then(|a| a.last_tool.clone()),
                tool_calls: activity.as_ref().map_or(0, |a| a.tool_calls),
                context: session.context,
                origin: origin.to_owned(),
                queued: queued.get(&session_id).copied().unwrap_or(0),
            });
        }
        turns.sort_by(|a, b| {
            a.started_at
                .cmp(&b.started_at)
                .then_with(|| a.bot_name.cmp(&b.bot_name))
        });

        let goals = goals
            .into_iter()
            .map(|goal| {
                let (_, bot_name, title) = names.session_origin(self, goal.session_id);
                MissionGoal {
                    goal,
                    bot_name,
                    session_title: title.unwrap_or_default(),
                }
            })
            .collect();
        let loops = loops
            .into_iter()
            .map(|session_loop| {
                let (_, bot_name, title) = names.session_origin(self, session_loop.session_id);
                MissionLoop {
                    session_loop,
                    bot_name,
                    session_title: title.unwrap_or_default(),
                }
            })
            .collect();

        let runs = self.store.list_job_runs_with_outcome_since(
            hespa_proto::JobRunOutcome::Running.as_str(),
            None,
            100,
        )?;
        let jobs = if runs.is_empty() {
            Vec::new()
        } else {
            let job_names: HashMap<Uuid, String> = self
                .store
                .list_jobs(None)?
                .into_iter()
                .map(|j| (j.id, j.name))
                .collect();
            runs.into_iter()
                .map(|run| MissionJobRun {
                    run_id: run.id,
                    job_id: run.job_id,
                    job_name: job_names.get(&run.job_id).cloned().unwrap_or_default(),
                    bot_name: names.bot_name(Some(run.bot_id)),
                    session_id: run.session_id,
                    started_at: run.started_at,
                })
                .collect()
        };

        let kanban = kanban
            .into_iter()
            .map(|task| MissionKanbanTask {
                task_id: task.id,
                board: task.board,
                title: task.title,
                bot_name: names.bot_name(task.assignee_bot_id),
                session_id: task.session_id,
                updated_at: task.updated_at,
            })
            .collect();

        let mut background = Vec::new();
        for (session_id, tasks) in snapshots {
            let (_, bot_name, title) = names.session_origin(self, session_id);
            for task in tasks {
                background.push(MissionBackgroundTask {
                    session_id,
                    session_title: title.clone().unwrap_or_default(),
                    bot_name: bot_name.clone(),
                    task,
                });
            }
        }

        let mut waiting = Vec::new();
        for session_id in self.store.list_parked_session_ids()? {
            let Some(session) = names.session(self, session_id).cloned() else {
                continue;
            };
            let Some(park) = session.parked.clone() else {
                continue;
            };
            let task = self
                .store
                .get_kanban_task_by_session(session_id)?
                .filter(|t| t.status == KanbanStatus::Running);
            let goal = self
                .store
                .get_session_goal(session_id)?
                .filter(|g| g.status == GoalStatus::Active);
            let (origin, title) = if let Some(task) = &task {
                ("kanban", task.title.clone())
            } else if let Some(goal) = &goal {
                ("goal", goal.objective.clone())
            } else if let Some(job) = self.parked_job_name(session_id) {
                ("job", job)
            } else {
                ("session", session.title.clone())
            };
            waiting.push(MissionParked {
                session_id,
                session_title: session.title.clone(),
                bot_id: session.bot_id,
                bot_name: names.bot_name(Some(session.bot_id)),
                origin: origin.to_owned(),
                title,
                task_id: task.as_ref().map(|t| t.id),
                park,
            });
        }

        let shipping = self
            .store
            .list_kanban_tasks_with_status(&[KanbanStatus::AwaitingCi], 200)?
            .into_iter()
            .map(|task| MissionShipping {
                task_id: task.id,
                bot_name: names.bot_name(task.assignee_bot_id),
                board: task.board,
                title: task.title,
                session_id: task.session_id,
                pr_url: task.pr_url,
                ship: task.ship,
                updated_at: task.updated_at,
            })
            .collect();

        Ok(MissionSnapshot {
            turns,
            goals,
            loops,
            jobs,
            kanban,
            background,
            waiting,
            shipping,
            generated_at: now,
        })
    }
}

#[cfg(test)]
#[path = "cockpit_tests.rs"]
mod tests;
