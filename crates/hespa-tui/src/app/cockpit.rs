//! "What needs me?" cockpit state: the cross-bot **Needs-You** queue (`Ctrl+R` /
//! `/needs`) and the **Mission Control** overview of everything running (`Ctrl+X` /
//! `/ps`). The daemon computes both; the TUI only keeps the latest snapshots.

use std::time::{Duration, Instant};

use chrono::{Duration as ChronoDuration, Utc};
use hespa_proto::{
    BackgroundTaskInfo, ContextUsage, EngineKind, GoalStatus, JobRunOutcome, KanbanStatus,
    LoopStatus, MissionBackgroundTask, MissionGoal, MissionJobRun, MissionKanbanTask, MissionLoop,
    MissionParked, MissionShipping, MissionSnapshot, MissionTurn, NeedsYouAction,
    NeedsYouActionKind, NeedsYouHostStatus, NeedsYouItem, NeedsYouKind, NeedsYouSnapshot,
    ParkAction, PendingPermission, ProposalStatus, SessionStatus, prompts::PromptKind,
    sort_needs_you,
};
use uuid::Uuid;

use super::{AppState, Modal};

/// Mission Control re-polls the daemon this often while it is visible.
pub const MISSION_REFRESH_INTERVAL: Duration = Duration::from_secs(2);

/// Where a question / plan modal opened from the Needs-You view returns to, and the
/// host that owns the prompt (`None` = this daemon).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeedsYouReturn {
    pub item_id: String,
    pub host: Option<String>,
    pub selected: usize,
}

/// One-line text entry inside the Needs-You view (deny / reject reason, Kanban reply).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeedsYouInput {
    pub item_id: String,
    pub host: Option<String>,
    pub action: NeedsYouActionKind,
    pub text: String,
}

impl NeedsYouInput {
    /// Prompt label shown in front of the text field.
    pub const fn label(&self) -> &'static str {
        match self.action {
            NeedsYouActionKind::Reply => "Reply",
            NeedsYouActionKind::Reject => "Reject reason (optional)",
            _ => "Deny reason (optional)",
        }
    }

    /// The action this input submits, `None` for an empty reply.
    pub fn to_action(&self) -> Option<NeedsYouAction> {
        let text = self.text.trim();
        let reason = (!text.is_empty()).then(|| text.to_owned());
        match self.action {
            NeedsYouActionKind::Reply => reason.map(|message| NeedsYouAction::Reply { message }),
            NeedsYouActionKind::Reject => Some(NeedsYouAction::Reject { reason }),
            _ => Some(NeedsYouAction::Deny { reason }),
        }
    }
}

/// A selectable row of Mission Control (index into the matching snapshot section).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissionRow {
    Turn(usize),
    /// A run waiting for a rate-limit reset.
    Waiting(usize),
    Goal(usize),
    Loop(usize),
    Job(usize),
    Kanban(usize),
    /// A Kanban card shipped as a pull request, waiting for remote CI.
    Shipping(usize),
    Background(usize),
}

impl MissionRow {
    /// Session the row belongs to (interrupt / open target).
    pub fn session_id(self, snapshot: &MissionSnapshot) -> Option<Uuid> {
        match self {
            Self::Turn(i) => snapshot.turns.get(i).map(|t| t.session_id),
            Self::Waiting(i) => snapshot.waiting.get(i).map(|w| w.session_id),
            Self::Goal(i) => snapshot.goals.get(i).map(|g| g.goal.session_id),
            Self::Loop(i) => snapshot.loops.get(i).map(|l| l.session_loop.session_id),
            Self::Job(i) => snapshot.jobs.get(i).and_then(|j| j.session_id),
            Self::Kanban(i) => snapshot.kanban.get(i).and_then(|k| k.session_id),
            Self::Shipping(i) => snapshot.shipping.get(i).and_then(|s| s.session_id),
            Self::Background(i) => snapshot.background.get(i).map(|b| b.session_id),
        }
    }
}

/// Rows of a Mission Control snapshot in display order.
pub fn mission_rows(snapshot: &MissionSnapshot) -> Vec<MissionRow> {
    let mut rows = Vec::with_capacity(snapshot.total());
    rows.extend((0..snapshot.turns.len()).map(MissionRow::Turn));
    rows.extend((0..snapshot.waiting.len()).map(MissionRow::Waiting));
    rows.extend((0..snapshot.goals.len()).map(MissionRow::Goal));
    rows.extend((0..snapshot.loops.len()).map(MissionRow::Loop));
    rows.extend((0..snapshot.jobs.len()).map(MissionRow::Job));
    rows.extend((0..snapshot.kanban.len()).map(MissionRow::Kanban));
    rows.extend((0..snapshot.shipping.len()).map(MissionRow::Shipping));
    rows.extend((0..snapshot.background.len()).map(MissionRow::Background));
    rows
}

/// Key hint for an action in the Needs-You view.
pub const fn needs_you_action_key(action: NeedsYouActionKind) -> &'static str {
    match action {
        NeedsYouActionKind::Allow | NeedsYouActionKind::Approve | NeedsYouActionKind::Resume => "y",
        NeedsYouActionKind::AllowAlways => "a",
        NeedsYouActionKind::Deny | NeedsYouActionKind::Reject => "n",
        NeedsYouActionKind::Answer => "Enter",
        NeedsYouActionKind::Reply => "r",
        NeedsYouActionKind::Ack => "x",
    }
}

/// The action a Needs-You key stands for on `item` (`None` when unsupported).
pub fn needs_you_action_for_key(item: &NeedsYouItem, key: char) -> Option<NeedsYouActionKind> {
    let candidates: &[NeedsYouActionKind] = match key {
        'y' => &[
            NeedsYouActionKind::Allow,
            NeedsYouActionKind::Approve,
            NeedsYouActionKind::Resume,
        ],
        'a' => &[NeedsYouActionKind::AllowAlways],
        'n' => &[NeedsYouActionKind::Deny, NeedsYouActionKind::Reject],
        'r' => &[NeedsYouActionKind::Reply],
        'x' => &[NeedsYouActionKind::Ack],
        _ => &[],
    };
    candidates.iter().copied().find(|a| item.supports(*a))
}

impl AppState {
    /// Number of items in the Needs-You queue (badge count).
    pub fn needs_you_count(&self) -> usize {
        self.needs_you.items.len()
    }

    /// Number of Needs-You items blocking a running agent.
    pub fn needs_you_urgent_count(&self) -> usize {
        self.needs_you.urgent_count()
    }

    /// Number of things running right now (Mission Control badge). Falls back to live
    /// session statuses until the first Mission Control snapshot arrived.
    pub fn running_count(&self) -> usize {
        if self.mission_loaded {
            return self.mission.total();
        }
        self.sessions_by_bot
            .values()
            .flatten()
            .filter(|s| {
                matches!(
                    s.status,
                    SessionStatus::Running | SessionStatus::WaitingPermission
                )
            })
            .count()
    }

    /// Rows of the current Mission Control snapshot in display order.
    pub fn mission_rows(&self) -> Vec<MissionRow> {
        mission_rows(&self.mission)
    }

    /// Applies a Needs-You snapshot. `full` replies (`needs_you`) replace everything;
    /// pushes (`needs_you_updated`) only carry local items and keep remote ones.
    pub fn apply_needs_you_snapshot(&mut self, snapshot: NeedsYouSnapshot, full: bool) {
        if full {
            self.needs_you = snapshot;
        } else {
            self.needs_you.merge_local(snapshot);
        }
        self.needs_you_loaded = true;
        self.reconcile_needs_you_prompt();
    }

    /// Removes an answered item and shows the daemon's result.
    pub fn apply_needs_you_acted(&mut self, item_id: &str, host: Option<&str>, detail: &str) {
        self.needs_you.remove(item_id, host);
        let detail = detail.trim();
        self.status_banner = Some(if detail.is_empty() {
            "Done".to_owned()
        } else {
            detail.to_owned()
        });
    }

    /// Closes a question / plan modal opened from the Needs-You view once its item is
    /// gone (answered elsewhere or withdrawn).
    fn reconcile_needs_you_prompt(&mut self) {
        let ret = match &self.modal {
            Modal::Question(d) => d.via_needs_you.clone(),
            Modal::PlanReview(d) => d.via_needs_you.clone(),
            _ => None,
        };
        if let Some(ret) = ret
            && !self
                .needs_you
                .items
                .iter()
                .any(|i| i.id == ret.item_id && i.host == ret.host)
        {
            self.modal = Modal::NeedsYou {
                selected: ret.selected,
                input: None,
            };
            self.status_banner = Some("Prompt answered elsewhere".to_owned());
        }
    }

    /// Whether Mission Control is visible and due for a refresh; marks it refreshed.
    pub fn take_mission_refresh_due(&mut self, now: Instant) -> bool {
        if self.demo_mode || !matches!(self.modal, Modal::Mission { .. }) {
            return false;
        }
        let due = self
            .mission_refreshed_at
            .is_none_or(|at| now.duration_since(at) >= MISSION_REFRESH_INTERVAL);
        if due {
            self.mission_refreshed_at = Some(now);
        }
        due
    }

    /// Demo mode: applies a Needs-You action locally.
    pub fn demo_needs_you_act(&mut self, item_id: &str, action: &NeedsYouAction) {
        let Some(item) = self
            .needs_you
            .items
            .iter()
            .find(|i| i.id == item_id)
            .cloned()
        else {
            return;
        };
        if let Some(perm) = &item.permission
            && let Some(list) = self.pending_permissions.get_mut(&perm.session_id)
        {
            list.retain(|p| p.request_id != perm.request_id);
        }
        let detail = match action {
            NeedsYouAction::Allow => "Allowed.",
            NeedsYouAction::AllowAlways => "Allowed (always).",
            NeedsYouAction::Deny { .. } => "Denied.",
            NeedsYouAction::Answer { .. } => "Answered.",
            NeedsYouAction::Approve { .. } => "Approved.",
            NeedsYouAction::Reject { .. } => "Rejected.",
            NeedsYouAction::Resume => match item.kind {
                NeedsYouKind::RunStalled | NeedsYouKind::ResumeExhausted => "Run resumed.",
                _ => "Goal resumed.",
            },
            NeedsYouAction::Reply { .. } => "Reply posted; the card resumes.",
            NeedsYouAction::Ack => "Acknowledged.",
        };
        if item.kind == NeedsYouKind::KanbanPlan
            && let Some(board) = item.id.strip_prefix("plan:")
        {
            let now = Utc::now();
            let feedback = match action {
                NeedsYouAction::Reject { reason } => Some(reason.clone()),
                NeedsYouAction::Reply { message } => Some(Some(message.clone())),
                _ => None,
            };
            if matches!(action, NeedsYouAction::Approve { .. }) {
                super::kanban_ship::demo_approve_plan(
                    &mut self.kanban_plans,
                    &mut self.kanban_tasks,
                    board,
                    now,
                );
            } else if let Some(fb) = feedback {
                super::kanban_ship::demo_reject_plan(
                    &mut self.kanban_plans,
                    &mut self.kanban_tasks,
                    board,
                    fb.filter(|f| !f.trim().is_empty()),
                    now,
                );
            }
        }
        self.apply_needs_you_acted(item_id, item.host.as_deref(), detail);
    }

    /// Demo mode: resumes or cancels a waiting run locally.
    pub fn demo_park_act(&mut self, session_id: Uuid, action: ParkAction) {
        self.mission.waiting.retain(|w| w.session_id != session_id);
        for sessions in self.sessions_by_bot.values_mut() {
            for s in sessions.iter_mut().filter(|s| s.id == session_id) {
                s.parked = None;
            }
        }
        self.status_banner = Some(
            match action {
                ParkAction::ResumeNow => "Resumed; the run continues now.",
                ParkAction::Cancel => "Wait cancelled.",
            }
            .to_owned(),
        );
    }

    /// Applies the daemon's answer to a resume-now / cancel request.
    pub fn apply_park_acted(&mut self, session_id: Uuid, detail: &str) {
        self.mission.waiting.retain(|w| w.session_id != session_id);
        self.mission_refreshed_at = None;
        let detail = detail.trim();
        self.status_banner = Some(if detail.is_empty() {
            "Done".to_owned()
        } else {
            detail.to_owned()
        });
    }

    /// Demo samples for both cockpit views, derived from the demo fixtures where they
    /// exist (pending prompt, proposals, Inbox, Kanban) plus a remote host.
    pub(super) fn populate_demo_cockpit(&mut self) {
        let now = Utc::now();
        let mut items = Vec::new();
        let bot_of = |state: &Self, sid: Uuid| -> (Option<Uuid>, String, Option<String>) {
            for (bot_id, sessions) in &state.sessions_by_bot {
                if let Some(s) = sessions.iter().find(|s| s.id == sid) {
                    let name = state
                        .bots
                        .iter()
                        .find(|b| b.id == *bot_id)
                        .map(|b| b.name.clone())
                        .unwrap_or_default();
                    return (Some(*bot_id), name, Some(s.title.clone()));
                }
            }
            (None, String::new(), None)
        };
        let blank = |id: String, kind: NeedsYouKind, title: &str, mins: i64| NeedsYouItem {
            id,
            kind,
            urgency: kind.urgency(),
            host: None,
            bot_id: None,
            bot_name: String::new(),
            session_id: None,
            session_title: None,
            title: title.to_owned(),
            detail: String::new(),
            created_at: now - ChronoDuration::minutes(mins),
            actions: Vec::new(),
            permission: None,
            task_id: None,
            url: None,
        };

        let perms: Vec<PendingPermission> = self
            .pending_permissions
            .values()
            .flatten()
            .cloned()
            .collect();
        for perm in perms {
            let (bot_id, bot_name, session_title) = bot_of(self, perm.session_id);
            let (kind, title, actions) =
                match hespa_proto::prompts::PromptKind::of(&perm.tool_name, &perm.input) {
                    PromptKind::Question => (
                        NeedsYouKind::Question,
                        hespa_proto::prompts::parse_questions(&perm.input)
                            .first()
                            .map(|q| q.question.clone())
                            .unwrap_or_default(),
                        vec![NeedsYouActionKind::Answer, NeedsYouActionKind::Deny],
                    ),
                    PromptKind::Plan => (
                        NeedsYouKind::PlanReview,
                        super::prompts::plan_summary(&perm),
                        vec![NeedsYouActionKind::Approve, NeedsYouActionKind::Reject],
                    ),
                    PromptKind::Permission => {
                        let mut actions = vec![NeedsYouActionKind::Allow];
                        if !perm.suggestions.is_empty() {
                            actions.push(NeedsYouActionKind::AllowAlways);
                        }
                        actions.push(NeedsYouActionKind::Deny);
                        (
                            NeedsYouKind::Permission,
                            format!("{} wants to run", perm.tool_name),
                            actions,
                        )
                    }
                };
            let mut item = blank(
                format!("perm:{}:{}", perm.session_id, perm.request_id),
                kind,
                &title,
                0,
            );
            item.created_at = perm.created_at;
            item.detail = perm
                .input
                .get("command")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_owned();
            item.bot_id = bot_id;
            item.bot_name = bot_name;
            item.session_id = Some(perm.session_id);
            item.session_title = session_title;
            item.actions = actions;
            item.permission = Some(perm);
            items.push(item);
        }

        let first_bot = self.bots.first().map(|b| (b.id, b.name.clone()));
        let mut plan = blank(
            "perm:demo-plan".to_owned(),
            NeedsYouKind::PlanReview,
            "Migrate the session store to WAL checkpoints",
            6,
        );
        plan.detail = "1. Add checkpoint job  2. Backfill  3. Verify restore".to_owned();
        plan.actions = vec![NeedsYouActionKind::Approve, NeedsYouActionKind::Reject];
        plan.host = Some("build-box".to_owned());
        plan.bot_name = "infra".to_owned();
        items.push(plan);

        for task in self
            .kanban_tasks
            .iter()
            .filter(|t| matches!(t.status, KanbanStatus::Review | KanbanStatus::Blocked))
        {
            let review = task.status == KanbanStatus::Review;
            let flags = task.ship.open_integrity_flags();
            let (kind, title, actions) = if review {
                (
                    NeedsYouKind::KanbanReview,
                    if flags.is_empty() {
                        format!("Review: {}", task.title)
                    } else {
                        format!("Gate integrity: {}", task.title)
                    },
                    vec![
                        NeedsYouActionKind::Approve,
                        NeedsYouActionKind::Reply,
                        NeedsYouActionKind::Ack,
                    ],
                )
            } else {
                (
                    NeedsYouKind::KanbanBlocked,
                    format!("Blocked: {}", task.title),
                    vec![NeedsYouActionKind::Reply, NeedsYouActionKind::Ack],
                )
            };
            let mut item = blank(format!("kanban:{}", task.id), kind, &title, 0);
            item.created_at = task.updated_at;
            item.detail = if review && !flags.is_empty() {
                flags.join(" · ")
            } else {
                task.last_error.clone().unwrap_or_default()
            };
            item.actions = actions;
            item.task_id = Some(task.id);
            item.session_id = task.session_id;
            item.url = task.pr_url.clone();
            if let Some(bot) = task
                .assignee_bot_id
                .and_then(|id| self.bots.iter().find(|b| b.id == id))
            {
                item.bot_id = Some(bot.id);
                item.bot_name = bot.name.clone();
            }
            items.push(item);
        }

        for plan in self
            .kanban_plans
            .iter()
            .filter(|p| p.status == hespa_proto::KanbanPlanStatus::Pending && p.task_count > 0)
        {
            let mut item = blank(
                format!("plan:{}", plan.board),
                NeedsYouKind::KanbanPlan,
                &format!(
                    "Approve epic plan: {} ({} tasks)",
                    plan.board, plan.task_count
                ),
                0,
            );
            item.created_at = plan.updated_at;
            item.detail = self
                .kanban_tasks
                .iter()
                .filter(|t| t.board == plan.board && t.status == KanbanStatus::Planned)
                .map(|t| t.title.as_str())
                .collect::<Vec<_>>()
                .join(" · ");
            item.actions = vec![
                NeedsYouActionKind::Approve,
                NeedsYouActionKind::Reject,
                NeedsYouActionKind::Reply,
                NeedsYouActionKind::Ack,
            ];
            item.session_id = plan.session_id;
            items.push(item);
        }

        let mut gate = blank(
            "kanban:demo-gate".to_owned(),
            NeedsYouKind::GateFailed,
            "Gate failed: Ship release notes",
            42,
        );
        gate.detail = "quality gate `cargo test` failed: 2 tests failed".to_owned();
        gate.actions = vec![NeedsYouActionKind::Reply, NeedsYouActionKind::Ack];
        if let Some((id, name)) = &first_bot {
            gate.bot_id = Some(*id);
            gate.bot_name = name.clone();
        }
        items.push(gate);

        let mut goal = blank(
            "goal:demo".to_owned(),
            NeedsYouKind::GoalPaused,
            "Goal paused: Keep all workspace tests green",
            75,
        );
        goal.detail = "9/15 turns used".to_owned();
        goal.actions = vec![NeedsYouActionKind::Resume, NeedsYouActionKind::Ack];
        if let Some((id, name)) = &first_bot {
            goal.bot_id = Some(*id);
            goal.bot_name = name.clone();
        }
        items.push(goal);

        // Autopilot: the turn watchdog gave up on an overnight run.
        let mut stalled = blank(
            "autopilot:demo-stalled".to_owned(),
            NeedsYouKind::RunStalled,
            "Stalled: Benchmark Tailscale mesh relay",
            18,
        );
        stalled.detail = "Turn watchdog: no engine activity for 20 minutes, 3 stalls in a row — \
                          stopped retrying. Inspect the session and continue it manually."
            .to_owned();
        stalled.actions = vec![
            NeedsYouActionKind::Resume,
            NeedsYouActionKind::Reply,
            NeedsYouActionKind::Ack,
        ];
        if let Some((id, name)) = &first_bot {
            stalled.bot_id = Some(*id);
            stalled.bot_name = name.clone();
        }
        items.push(stalled);

        for run in self
            .job_runs
            .iter()
            .filter(|r| r.outcome == JobRunOutcome::Failed)
        {
            let name = self
                .jobs
                .iter()
                .find(|j| j.id == run.job_id)
                .map_or("job", |j| j.name.as_str());
            let mut item = blank(
                format!("jobrun:{}", run.id),
                NeedsYouKind::JobFailed,
                &format!("Job failed: {name}"),
                0,
            );
            item.created_at = run.finished_at.unwrap_or(run.started_at);
            item.detail = run.summary.clone();
            item.actions = vec![NeedsYouActionKind::Ack];
            item.bot_id = Some(run.bot_id);
            item.bot_name = self
                .bots
                .iter()
                .find(|b| b.id == run.bot_id)
                .map(|b| b.name.clone())
                .unwrap_or_default();
            items.push(item);
        }

        for proposal in self
            .proposals
            .iter()
            .filter(|p| p.status == ProposalStatus::Pending)
        {
            let mut item = blank(
                format!("proposal:{}", proposal.id),
                NeedsYouKind::Proposal,
                &proposal.proposed_text,
                0,
            );
            item.created_at = proposal.created_at;
            item.detail = proposal.reason.clone();
            item.actions = vec![NeedsYouActionKind::Approve, NeedsYouActionKind::Reject];
            item.bot_id = Some(proposal.bot_id);
            items.push(item);
        }

        for entry in self.postfach.iter().filter(|p| !p.read) {
            let kind = if entry.title.starts_with("Undelivered ") {
                NeedsYouKind::DeadLetter
            } else {
                NeedsYouKind::InboxItem
            };
            let mut item = blank(format!("inbox:{}", entry.id), kind, &entry.title, 0);
            item.created_at = entry.created_at;
            item.detail = entry.summary.clone();
            item.actions = vec![NeedsYouActionKind::Ack];
            item.bot_id = Some(entry.bot_id);
            items.push(item);
        }

        for item in &mut items {
            if item.bot_name.is_empty()
                && let Some(bot) = item
                    .bot_id
                    .and_then(|id| self.bots.iter().find(|b| b.id == id))
            {
                item.bot_name = bot.name.clone();
            }
        }
        sort_needs_you(&mut items);
        self.needs_you = NeedsYouSnapshot {
            items,
            hosts: vec![
                NeedsYouHostStatus {
                    name: "build-box".to_owned(),
                    connected: true,
                    count: 1,
                    error: None,
                },
                NeedsYouHostStatus {
                    name: "nas".to_owned(),
                    connected: false,
                    count: 0,
                    error: Some("connection refused".to_owned()),
                },
            ],
            truncated: 0,
            generated_at: now,
        };
        self.needs_you_loaded = true;
        self.mission = self.demo_mission(now);
        self.mission_loaded = true;
    }

    fn demo_mission(&self, now: chrono::DateTime<Utc>) -> MissionSnapshot {
        let mut snapshot = MissionSnapshot {
            generated_at: now,
            ..MissionSnapshot::default()
        };
        // Bot order, not `HashMap` order, so the demo renders the same way every time.
        for bot in &self.bots {
            let bot_id = &bot.id;
            let Some(sessions) = self.sessions_by_bot.get(bot_id) else {
                continue;
            };
            for (idx, s) in sessions
                .iter()
                .filter(|s| {
                    matches!(
                        s.status,
                        SessionStatus::Running | SessionStatus::WaitingPermission
                    )
                })
                .enumerate()
            {
                snapshot.turns.push(MissionTurn {
                    session_id: s.id,
                    session_title: s.title.clone(),
                    bot_id: *bot_id,
                    bot_name: bot.name.clone(),
                    engine: bot.engine,
                    status: s.status,
                    started_at: Some(now - ChronoDuration::seconds(95 + 60 * idx as i64)),
                    last_tool: Some(if idx == 0 { "Bash" } else { "Edit" }.to_owned()),
                    tool_calls: 14 + 3 * idx as u32,
                    context: s.context.or(Some(ContextUsage {
                        used_tokens: 84_000,
                        window_tokens: 200_000,
                    })),
                    origin: "chat".to_owned(),
                    queued: 0,
                });
            }
        }
        if snapshot.turns.is_empty()
            && let Some(bot) = self.bots.first()
        {
            snapshot.turns.push(MissionTurn {
                session_id: Uuid::new_v4(),
                session_title: "Refactor auth middleware".to_owned(),
                bot_id: bot.id,
                bot_name: bot.name.clone(),
                engine: EngineKind::ClaudeCode,
                status: SessionStatus::Running,
                started_at: Some(now - ChronoDuration::seconds(95)),
                last_tool: Some("Bash".to_owned()),
                tool_calls: 14,
                context: Some(ContextUsage {
                    used_tokens: 84_000,
                    window_tokens: 200_000,
                }),
                origin: "chat".to_owned(),
                queued: 1,
            });
        }
        let first = snapshot.turns.first().cloned();
        if let Some(turn) = &first {
            if let Some(goal) = self
                .goals_by_session
                .iter()
                .min_by_key(|(sid, _)| **sid)
                .map(|(_, goal)| goal)
            {
                snapshot.goals.push(MissionGoal {
                    goal: goal.clone(),
                    bot_name: turn.bot_name.clone(),
                    session_title: turn.session_title.clone(),
                });
            }
            if let Some(session_loop) = self
                .loops_by_session
                .iter()
                .min_by_key(|(sid, _)| **sid)
                .map(|(_, session_loop)| session_loop)
            {
                snapshot.loops.push(MissionLoop {
                    session_loop: session_loop.clone(),
                    bot_name: turn.bot_name.clone(),
                    session_title: turn.session_title.clone(),
                });
            }
            snapshot.background.push(MissionBackgroundTask {
                session_id: turn.session_id,
                session_title: turn.session_title.clone(),
                bot_name: turn.bot_name.clone(),
                task: BackgroundTaskInfo {
                    task_id: "bg-demo-1".to_owned(),
                    task_type: "local_bash".to_owned(),
                    description: "cargo test --workspace".to_owned(),
                    subagent_type: None,
                    start_time_ms: u64::try_from(
                        (now - ChronoDuration::seconds(40)).timestamp_millis(),
                    )
                    .ok(),
                },
            });
        }
        if let Some(job) = self.jobs.first() {
            snapshot.jobs.push(MissionJobRun {
                run_id: Uuid::new_v4(),
                job_id: job.id,
                job_name: job.name.clone(),
                bot_name: self
                    .bots
                    .iter()
                    .find(|b| b.id == job.bot_id)
                    .map(|b| b.name.clone())
                    .unwrap_or_default(),
                session_id: None,
                started_at: now - ChronoDuration::seconds(20),
            });
        }
        for task in self
            .kanban_tasks
            .iter()
            .filter(|t| t.status == KanbanStatus::Running)
        {
            snapshot.kanban.push(MissionKanbanTask {
                task_id: task.id,
                board: task.board.clone(),
                title: task.title.clone(),
                bot_name: task
                    .assignee_bot_id
                    .and_then(|id| self.bots.iter().find(|b| b.id == id))
                    .map(|b| b.name.clone())
                    .unwrap_or_default(),
                session_id: task.session_id,
                updated_at: task.updated_at,
            });
        }
        // Cards shipped as pull requests, waiting for CI.
        for task in self
            .kanban_tasks
            .iter()
            .filter(|t| t.status == KanbanStatus::AwaitingCi)
        {
            snapshot.shipping.push(MissionShipping {
                task_id: task.id,
                board: task.board.clone(),
                title: task.title.clone(),
                bot_name: task
                    .assignee_bot_id
                    .and_then(|id| self.bots.iter().find(|b| b.id == id))
                    .map(|b| b.name.clone())
                    .unwrap_or_default(),
                session_id: task.session_id,
                pr_url: task.pr_url.clone(),
                ship: task.ship.clone(),
                updated_at: task.updated_at,
            });
        }
        // Runs waiting for a rate-limit reset (the demo's parked session).
        for (bot_id, sessions) in &self.sessions_by_bot {
            for s in sessions {
                let Some(park) = s.parked.clone() else {
                    continue;
                };
                let task = self
                    .kanban_tasks
                    .iter()
                    .find(|t| t.session_id == Some(s.id) && t.status == KanbanStatus::Running);
                snapshot.waiting.push(MissionParked {
                    session_id: s.id,
                    session_title: s.title.clone(),
                    bot_id: *bot_id,
                    bot_name: self
                        .bots
                        .iter()
                        .find(|b| b.id == *bot_id)
                        .map(|b| b.name.clone())
                        .unwrap_or_default(),
                    origin: if task.is_some() { "kanban" } else { "session" }.to_owned(),
                    title: task.map_or_else(|| s.title.clone(), |t| t.title.clone()),
                    task_id: task.map(|t| t.id),
                    park,
                });
            }
        }
        // Keep paused / stopped loops and goals out of "running" except paused ones,
        // which Mission Control lists so they can be resumed.
        snapshot
            .goals
            .retain(|g| matches!(g.goal.status, GoalStatus::Active | GoalStatus::Paused));
        snapshot.loops.retain(|l| {
            matches!(
                l.session_loop.status,
                LoopStatus::Active | LoopStatus::Paused
            )
        });
        snapshot
    }
}
