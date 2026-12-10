//! Kanban ship pipeline helpers: pull request / remote CI / merge summaries, the
//! per-board ship settings form, and an offline epic report used by `--demo` mode.

use std::fmt::Write as _;

use chrono::{DateTime, Utc};
use hespa_proto::{
    EpicReport, EpicReportItem, KanbanBoardSettings, KanbanCiState, KanbanGateIntegrityMode,
    KanbanMergeState, KanbanPlan, KanbanPlanStatus, KanbanShipMode, KanbanShipState, KanbanStatus,
    KanbanTask, KanbanWorkspaceMode,
};

use super::KanbanModalMode;

/// Status choices offered by the Kanban edit form and the `s` status cycle.
pub const KANBAN_STATUS_CYCLE: &[KanbanStatus] = &[
    KanbanStatus::Todo,
    KanbanStatus::Ready,
    KanbanStatus::Running,
    KanbanStatus::Review,
    KanbanStatus::AwaitingCi,
    KanbanStatus::Blocked,
    KanbanStatus::Done,
];

/// Board filter tabs in display order (`None` = all statuses).
pub const KANBAN_FILTER_TABS: &[(Option<KanbanStatus>, &str)] = &[
    (None, "All"),
    (Some(KanbanStatus::Todo), "Todo"),
    (Some(KanbanStatus::Ready), "Ready"),
    (Some(KanbanStatus::Running), "Running"),
    (Some(KanbanStatus::Review), "Review"),
    (Some(KanbanStatus::AwaitingCi), "CI"),
    (Some(KanbanStatus::Blocked), "Blocked"),
    (Some(KanbanStatus::Done), "Done"),
    (Some(KanbanStatus::Planned), "Planned"),
];

/// Ship mode choices (`None` = inherit from `.hespa.toml` / built-in default).
pub const KANBAN_SHIP_CHOICES: &[Option<KanbanShipMode>] =
    &[None, Some(KanbanShipMode::Pr), Some(KanbanShipMode::None)];

/// Tri-state toggle choices (`None` = inherit).
pub const KANBAN_TRI_BOOL_CHOICES: &[Option<bool>] = &[None, Some(true), Some(false)];

/// Number of editable fields in `KanbanModalMode::BoardSettings`.
pub const BOARD_SETTINGS_FIELDS: usize = 9;

/// Gate-integrity choices (`None` = inherit from `.hespa.toml` / default `flag`).
pub const KANBAN_INTEGRITY_CHOICES: &[Option<KanbanGateIntegrityMode>] = &[
    None,
    Some(KanbanGateIntegrityMode::Flag),
    Some(KanbanGateIntegrityMode::Fail),
    Some(KanbanGateIntegrityMode::Off),
];

pub const fn integrity_choice_label(choice: Option<KanbanGateIntegrityMode>) -> &'static str {
    match choice {
        None => "inherit",
        Some(KanbanGateIntegrityMode::Flag) => "flag (wait for you)",
        Some(KanbanGateIntegrityMode::Fail) => "fail (back to the coder)",
        Some(KanbanGateIntegrityMode::Off) => "off",
    }
}

pub fn integrity_choice_idx(choice: Option<KanbanGateIntegrityMode>) -> usize {
    KANBAN_INTEGRITY_CHOICES
        .iter()
        .position(|c| *c == choice)
        .unwrap_or(0)
}

pub fn integrity_choice_at(idx: usize) -> Option<KanbanGateIntegrityMode> {
    KANBAN_INTEGRITY_CHOICES.get(idx).copied().flatten()
}

/// Number of editable fields in `KanbanModalMode::PlanEpic`.
pub const PLAN_EPIC_FIELDS: usize = 6;

pub const fn ship_choice_label(choice: Option<KanbanShipMode>) -> &'static str {
    match choice {
        None => "inherit",
        Some(KanbanShipMode::Pr) => "pr (push + pull request)",
        Some(KanbanShipMode::None) => "none (local Done)",
    }
}

pub const fn tri_bool_label(choice: Option<bool>) -> &'static str {
    match choice {
        None => "inherit",
        Some(true) => "on",
        Some(false) => "off",
    }
}

pub fn ship_choice_idx(choice: Option<KanbanShipMode>) -> usize {
    KANBAN_SHIP_CHOICES
        .iter()
        .position(|c| *c == choice)
        .unwrap_or(0)
}

pub fn tri_bool_idx(choice: Option<bool>) -> usize {
    KANBAN_TRI_BOOL_CHOICES
        .iter()
        .position(|c| *c == choice)
        .unwrap_or(0)
}

pub fn ship_choice_at(idx: usize) -> Option<KanbanShipMode> {
    KANBAN_SHIP_CHOICES.get(idx).copied().flatten()
}

pub fn tri_bool_at(idx: usize) -> Option<bool> {
    KANBAN_TRI_BOOL_CHOICES.get(idx).copied().flatten()
}

pub const fn ci_state_label(ci: KanbanCiState) -> &'static str {
    match ci {
        KanbanCiState::Unknown => "unknown",
        KanbanCiState::Pending => "pending",
        KanbanCiState::Passing => "passing",
        KanbanCiState::Failing => "failing",
    }
}

pub const fn merge_state_label(merge: KanbanMergeState) -> &'static str {
    match merge {
        KanbanMergeState::None => "none",
        KanbanMergeState::Queued => "queued",
        KanbanMergeState::AutoArmed => "auto-merge armed",
        KanbanMergeState::Merged => "merged",
        KanbanMergeState::Failed => "merge failed",
    }
}

/// Joins up to `max` check names, appending `+N` for the rest (`lint, test +2`).
pub fn summarize_checks(names: &[String], max: usize) -> String {
    let shown: Vec<&str> = names.iter().take(max.max(1)).map(String::as_str).collect();
    let mut out = shown.join(", ");
    let rest = names.len().saturating_sub(shown.len());
    if rest > 0 {
        let _ = write!(out, " +{rest}");
    }
    out
}

/// `PR #<n>` when the number is known, else the raw PR URL.
pub fn pr_label(task: &KanbanTask) -> Option<String> {
    match (task.ship.pr_number, &task.pr_url) {
        (Some(n), _) => Some(format!("PR #{n}")),
        (None, Some(url)) if !url.trim().is_empty() => Some(url.clone()),
        _ => None,
    }
}

/// CI part of the compact ship summary (`CI failing: lint +1`, `CI pending`), if shipped.
pub fn ci_summary(task: &KanbanTask, max_checks: usize) -> Option<String> {
    if !task.ship.is_shipped() && task.ship.ci == KanbanCiState::Unknown {
        return None;
    }
    let ci = task.ship.ci;
    let label = ci_state_label(ci);
    Some(match ci {
        KanbanCiState::Failing if !task.ship.failing_checks.is_empty() => format!(
            "CI {label}: {}",
            summarize_checks(&task.ship.failing_checks, max_checks)
        ),
        KanbanCiState::Pending if !task.ship.pending_checks.is_empty() => format!(
            "CI {label}: {}",
            summarize_checks(&task.ship.pending_checks, max_checks)
        ),
        _ => format!("CI {label}"),
    })
}

/// Compact one-line ship summary for board cards and list rows, or `None` when there is
/// nothing to show (not shipped and no review / CI-fix rounds yet).
pub fn ship_summary(task: &KanbanTask, max_checks: usize) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if let Some(pr) = pr_label(task) {
        parts.push(pr);
    }
    if let Some(ci) = ci_summary(task, max_checks) {
        parts.push(ci);
    }
    if task.ship.merge != KanbanMergeState::None {
        parts.push(match task.ship.merge {
            KanbanMergeState::Queued => "merge queued".to_owned(),
            other => merge_state_label(other).to_owned(),
        });
    }
    if task.ship.review_rounds > 0 {
        parts.push(format!("review rounds {}", task.ship.review_rounds));
    }
    if task.ship.ci_fix_rounds > 0 {
        parts.push(format!("CI fixes {}", task.ship.ci_fix_rounds));
    }
    if let Some(conflict) = conflict_label(task) {
        parts.push(conflict);
    }
    if task.ship.stack_parent.is_some() {
        parts.push("stacked".to_owned());
    }
    let open_flags = task.ship.open_integrity_flags().len();
    if open_flags > 0 {
        parts.push(format!("integrity flags {open_flags}"));
    }
    let feedback = task.ship.pr_feedback.len() + task.ship.pr_feedback_sent.len();
    if feedback > 0 {
        parts.push(format!("PR feedback {feedback}"));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// PR review feedback state (`2 collecting · 1 with the coder · 3 answered`), if any.
pub fn feedback_summary(ship: &KanbanShipState) -> Option<String> {
    if ship.pr_feedback.is_empty()
        && ship.pr_feedback_sent.is_empty()
        && ship.pr_feedback_rounds == 0
    {
        return None;
    }
    let mut parts = Vec::new();
    if !ship.pr_feedback.is_empty() {
        parts.push(format!("{} collecting", ship.pr_feedback.len()));
    }
    if !ship.pr_feedback_sent.is_empty() {
        parts.push(format!("{} with the coder", ship.pr_feedback_sent.len()));
    }
    parts.push(format!(
        "{} round{}",
        ship.pr_feedback_rounds,
        if ship.pr_feedback_rounds == 1 {
            ""
        } else {
            "s"
        }
    ));
    parts.push(format!("{} answered", ship.pr_feedback_replied));
    Some(parts.join(" · "))
}

/// One line per pending / handed-over feedback item (`@alice src/a.rs:4: Rename this`).
pub fn feedback_items(ship: &KanbanShipState, max: usize) -> Vec<String> {
    ship.pr_feedback
        .iter()
        .chain(&ship.pr_feedback_sent)
        .take(max)
        .map(|item| {
            let loc = match (&item.path, item.line) {
                (Some(p), Some(l)) => format!(" {p}:{l}"),
                (Some(p), None) => format!(" {p}"),
                _ => String::new(),
            };
            let first: String = item
                .body
                .lines()
                .next()
                .unwrap_or("")
                .chars()
                .take(90)
                .collect();
            format!("@{}{loc}: {first}", item.author)
        })
        .collect()
}

/// Collected CI failures of one commit (`2 failed runs at abc1234: ci, lint`), if any.
pub fn ci_batch_summary(ship: &KanbanShipState) -> Option<String> {
    let batch = ship.ci_batch.as_ref()?;
    let names: Vec<String> = batch.runs.iter().map(|r| r.name.clone()).collect();
    Some(format!(
        "{} failed run{} at {}: {} (one fix turn follows)",
        batch.runs.len(),
        if batch.runs.len() == 1 { "" } else { "s" },
        batch.head_sha.chars().take(7).collect::<String>(),
        summarize_checks(&names, 4)
    ))
}

/// Gate-integrity headline (`2 findings need you`, `accepted`), if the check found anything.
pub fn integrity_summary(ship: &KanbanShipState) -> Option<String> {
    if ship.integrity_flags.is_empty() {
        return None;
    }
    let open = ship.open_integrity_flags().len();
    Some(if open == 0 {
        "findings accepted by the operator".to_owned()
    } else {
        format!(
            "{open} finding{} need{} you",
            if open == 1 { "" } else { "s" },
            if open == 1 { "s" } else { "" }
        )
    })
}

/// Conflict-resolver state (`resolving conflict (round 2)`, `conflict rounds 1`), if any.
pub fn conflict_label(task: &KanbanTask) -> Option<String> {
    let rounds = task.ship.conflict_rounds;
    if task.ship.resolving {
        Some(format!("resolving conflict (round {})", rounds.max(1)))
    } else if rounds > 0 {
        Some(format!("conflict rounds {rounds}"))
    } else {
        None
    }
}

/// `stacked on <parent title>` (or the parent's short id when it is not loaded).
pub fn stack_label(task: &KanbanTask, tasks: &[KanbanTask]) -> Option<String> {
    let parent = task.ship.stack_parent?;
    let name = tasks.iter().find(|t| t.id == parent).map_or_else(
        || parent.to_string().chars().take(8).collect::<String>(),
        |t| t.title.clone(),
    );
    Some(format!("stacked on {name}"))
}

/// The operator can approve or request changes while the task waits in `Review`.
pub fn can_review(task: &KanbanTask) -> bool {
    task.status == KanbanStatus::Review
}

/// The task has a worktree and has not been shipped as a pull request yet.
pub fn can_ship(task: &KanbanTask) -> bool {
    let has_worktree = task.worktree_path.is_some()
        || matches!(task.workspace_mode, KanbanWorkspaceMode::Worktree);
    has_worktree
        && !task.ship.is_shipped()
        && task.status.is_open()
        && task.status != KanbanStatus::Planned
}

/// The shipped pull request's CI can be polled right away.
pub fn can_recheck_ci(task: &KanbanTask) -> bool {
    task.status == KanbanStatus::AwaitingCi
}

/// The shipped pull request can be (re-)added to the merge queue.
pub fn can_merge(task: &KanbanTask) -> bool {
    task.ship.is_shipped()
        && matches!(
            task.ship.merge,
            KanbanMergeState::None | KanbanMergeState::Failed
        )
}

/// Splits a "request changes" draft into findings (one per non-empty line).
pub fn findings_from_input(input: &str) -> Vec<String> {
    input
        .lines()
        .map(|l| l.trim().trim_start_matches(['-', '*']).trim())
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Builds the editable board settings form from stored settings.
pub fn board_settings_mode(settings: &KanbanBoardSettings) -> KanbanModalMode {
    KanbanModalMode::BoardSettings {
        board: settings.board.clone(),
        ship_idx: ship_choice_idx(settings.ship),
        auto_merge_idx: tri_bool_idx(settings.auto_merge),
        draft_idx: tri_bool_idx(settings.draft),
        labels: settings
            .labels
            .as_ref()
            .map(|l| l.join(", "))
            .unwrap_or_default(),
        max_review_rounds: settings
            .max_review_rounds
            .map(|n| n.to_string())
            .unwrap_or_default(),
        max_ci_fix_rounds: settings
            .max_ci_fix_rounds
            .map(|n| n.to_string())
            .unwrap_or_default(),
        auto_approve_plan_idx: tri_bool_idx(settings.auto_approve_plan),
        max_conflict_rounds: settings
            .max_conflict_rounds
            .map(|n| n.to_string())
            .unwrap_or_default(),
        integrity_idx: integrity_choice_idx(settings.gate_integrity),
        field: 0,
    }
}

fn parse_round_limit(raw: &str, what: &str) -> Result<Option<u32>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    trimmed
        .parse::<u32>()
        .map(Some)
        .map_err(|_| format!("{what} must be a whole number (blank = inherit)"))
}

/// Converts the board settings form back into wire settings (blank fields inherit).
pub fn board_settings_from_form(
    mode: &KanbanModalMode,
) -> Option<Result<KanbanBoardSettings, String>> {
    let KanbanModalMode::BoardSettings {
        board,
        ship_idx,
        auto_merge_idx,
        draft_idx,
        labels,
        max_review_rounds,
        max_ci_fix_rounds,
        auto_approve_plan_idx,
        max_conflict_rounds,
        integrity_idx,
        ..
    } = mode
    else {
        return None;
    };
    let build = || -> Result<KanbanBoardSettings, String> {
        let labels: Vec<String> = labels
            .split(',')
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_owned)
            .collect();
        Ok(KanbanBoardSettings {
            board: board.clone(),
            ship: ship_choice_at(*ship_idx),
            auto_merge: tri_bool_at(*auto_merge_idx),
            draft: tri_bool_at(*draft_idx),
            labels: (!labels.is_empty()).then_some(labels),
            max_review_rounds: parse_round_limit(max_review_rounds, "Max review rounds")?,
            max_ci_fix_rounds: parse_round_limit(max_ci_fix_rounds, "Max CI-fix rounds")?,
            auto_approve_plan: tri_bool_at(*auto_approve_plan_idx),
            max_conflict_rounds: parse_round_limit(max_conflict_rounds, "Max conflict rounds")?,
            gate_integrity: integrity_choice_at(*integrity_idx),
        })
    };
    Some(build())
}

fn attention_for(task: &KanbanTask) -> Option<String> {
    match task.status {
        KanbanStatus::Blocked => Some(
            task.last_error
                .as_deref()
                .and_then(|e| e.lines().next())
                .unwrap_or("blocked: needs a decision")
                .to_owned(),
        ),
        KanbanStatus::Review if !task.ship.open_integrity_flags().is_empty() => {
            Some("gate integrity: approve or send back".to_owned())
        }
        KanbanStatus::Review => Some("waiting for review verdict".to_owned()),
        KanbanStatus::AwaitingCi if task.ship.ci == KanbanCiState::Failing => Some(format!(
            "CI failing: {}",
            summarize_checks(&task.ship.failing_checks, 3)
        )),
        _ if task.ship.merge == KanbanMergeState::Failed => Some("merge failed".to_owned()),
        _ => None,
    }
}

/// Builds an epic report from locally known tasks (offline `--demo` mode only; the daemon
/// renders the real digest).
pub fn local_epic_report(
    tasks: &[KanbanTask],
    board: Option<&str>,
    now: DateTime<Utc>,
) -> EpicReport {
    let scoped: Vec<&KanbanTask> = tasks
        .iter()
        .filter(|t| t.status != KanbanStatus::Archived && board.is_none_or(|b| t.board == b))
        .collect();
    let counts: Vec<(KanbanStatus, u32)> = KanbanStatus::ALL
        .iter()
        .filter_map(|st| {
            let n = scoped.iter().filter(|t| t.status == *st).count();
            (n > 0).then(|| (*st, u32::try_from(n).unwrap_or(u32::MAX)))
        })
        .collect();
    let items: Vec<EpicReportItem> = scoped
        .iter()
        .map(|t| EpicReportItem {
            task_id: t.id,
            title: t.title.clone(),
            status: t.status,
            pr_url: t.pr_url.clone(),
            ci: t.ship.ci,
            failing_checks: t.ship.failing_checks.clone(),
            merge: t.ship.merge,
            review_rounds: t.ship.review_rounds,
            ci_fix_rounds: t.ship.ci_fix_rounds,
            attention: attention_for(t),
        })
        .collect();

    let mut md = String::new();
    let scope = board.map_or_else(|| "all boards".to_owned(), |b| format!("board `{b}`"));
    let _ = writeln!(md, "# Epic report: {scope}");
    let _ = writeln!(md, "Generated {}", now.format("%Y-%m-%d %H:%M UTC"));
    let _ = writeln!(md);
    let summary: Vec<String> = counts
        .iter()
        .map(|(st, n)| format!("{} {n}", st.as_str()))
        .collect();
    if summary.is_empty() {
        let _ = writeln!(md, "No tasks.");
    } else {
        let _ = writeln!(md, "Status: {}", summary.join(" · "));
    }
    let attention: Vec<&EpicReportItem> = items.iter().filter(|i| i.attention.is_some()).collect();
    if !attention.is_empty() {
        let _ = writeln!(md);
        let _ = writeln!(md, "## Needs attention");
        for item in &attention {
            let _ = writeln!(
                md,
                "- {}: {}",
                item.title,
                item.attention.as_deref().unwrap_or_default()
            );
        }
    }
    let shipped: Vec<&&KanbanTask> = scoped.iter().filter(|t| pr_label(t).is_some()).collect();
    if !shipped.is_empty() {
        let _ = writeln!(md);
        let _ = writeln!(md, "## Pull requests");
        for t in shipped {
            let summary = ship_summary(t, 3).unwrap_or_default();
            let _ = writeln!(md, "- {}: {summary}", t.title);
        }
    }
    EpicReport {
        board: board.map(str::to_owned),
        generated_at: now,
        counts,
        items,
        markdown: md,
    }
}

/// Operator ship-pipeline action triggered from the Kanban detail view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KanbanShipAction {
    Approve,
    Ship,
    RecheckCi,
    Merge,
}

fn next_demo_pr_number(tasks: &[KanbanTask]) -> u64 {
    tasks
        .iter()
        .filter_map(|t| t.ship.pr_number)
        .max()
        .map_or(101, |n| n + 1)
}

fn demo_open_pr(task: &mut KanbanTask, pr_number: u64, now: DateTime<Utc>) {
    task.status = KanbanStatus::AwaitingCi;
    task.ship.pr_number = Some(pr_number);
    task.ship
        .base_branch
        .get_or_insert_with(|| "main".to_owned());
    task.ship.ci = KanbanCiState::Pending;
    task.ship.failing_checks.clear();
    task.ship.pending_checks = vec!["build".to_owned(), "test".to_owned()];
    task.ship.checked_at = Some(now);
    task.ship.note = Some("Pushed branch and opened pull request (demo)".to_owned());
    task.updated_at = now;
}

/// Applies a ship action to local demo tasks (offline `--demo` mode) and returns the banner.
pub fn demo_apply_ship_action(
    tasks: &mut [KanbanTask],
    task_id: uuid::Uuid,
    action: KanbanShipAction,
    now: DateTime<Utc>,
) -> String {
    let pr_number = next_demo_pr_number(tasks);
    let Some(task) = tasks.iter_mut().find(|t| t.id == task_id) else {
        return "Task not found".to_owned();
    };
    match action {
        KanbanShipAction::Approve => {
            if can_ship(task) {
                demo_open_pr(task, pr_number, now);
                format!("Approved `{}` → PR #{pr_number} opened", task.title)
            } else {
                task.status = KanbanStatus::Done;
                task.updated_at = now;
                format!("Approved `{}` → done", task.title)
            }
        }
        KanbanShipAction::Ship => {
            demo_open_pr(task, pr_number, now);
            format!("Shipped `{}` as PR #{pr_number}", task.title)
        }
        KanbanShipAction::RecheckCi => {
            task.ship.checked_at = Some(now);
            if task.ship.ci == KanbanCiState::Pending {
                task.ship.ci = KanbanCiState::Passing;
                task.ship.pending_checks.clear();
                if matches!(
                    task.ship.merge,
                    KanbanMergeState::Queued | KanbanMergeState::AutoArmed
                ) {
                    task.ship.merge = KanbanMergeState::Merged;
                    task.status = KanbanStatus::Done;
                }
            }
            format!(
                "Rechecked CI for `{}`: {}",
                task.title,
                ci_state_label(task.ship.ci)
            )
        }
        KanbanShipAction::Merge => {
            if task.ship.ci == KanbanCiState::Passing {
                task.ship.merge = KanbanMergeState::Merged;
                task.status = KanbanStatus::Done;
                task.ship.note = Some("Merged (demo)".to_owned());
                format!("Merged `{}`", task.title)
            } else {
                task.ship.merge = KanbanMergeState::Queued;
                task.ship.note = Some("Queued; merges once CI is green (demo)".to_owned());
                format!("Queued `{}` for merge", task.title)
            }
        }
    }
}

/// Applies a `changes` review verdict to a local demo task and returns the banner.
pub fn demo_request_changes(task: &mut KanbanTask, now: DateTime<Utc>) -> String {
    task.ship.review_rounds = task.ship.review_rounds.saturating_add(1);
    task.status = if task.session_id.is_some() {
        KanbanStatus::Running
    } else {
        KanbanStatus::Ready
    };
    task.updated_at = now;
    format!(
        "Requested changes on `{}` (review round {})",
        task.title, task.ship.review_rounds
    )
}

/// Human label for an epic plan status.
pub const fn plan_status_label(status: KanbanPlanStatus) -> &'static str {
    match status {
        KanbanPlanStatus::Drafting => "drafting",
        KanbanPlanStatus::Pending => "pending approval",
        KanbanPlanStatus::Approved => "approved",
        KanbanPlanStatus::Rejected => "rejected",
    }
}

/// Plans in display order: open ones first (pending before drafting), then most recent.
pub fn sorted_plans(plans: &[KanbanPlan]) -> Vec<&KanbanPlan> {
    let rank = |p: &KanbanPlan| match p.status {
        KanbanPlanStatus::Pending => 0,
        KanbanPlanStatus::Drafting => 1,
        KanbanPlanStatus::Approved | KanbanPlanStatus::Rejected => 2,
    };
    let mut out: Vec<&KanbanPlan> = plans.iter().collect();
    out.sort_by(|a, b| {
        rank(a)
            .cmp(&rank(b))
            .then_with(|| b.updated_at.cmp(&a.updated_at))
    });
    out
}

/// Splits `/epic reject [board] [feedback]`: the first word is the board when an epic plan
/// with that name exists, otherwise everything is feedback for `fallback_board`.
pub fn split_reject_arg(
    rest: Option<&str>,
    plans: &[KanbanPlan],
    fallback_board: &str,
) -> (String, Option<String>) {
    let rest = rest.map(str::trim).unwrap_or_default();
    let mut parts = rest.splitn(2, char::is_whitespace);
    let first = parts.next().unwrap_or_default();
    if !first.is_empty() && plans.iter().any(|p| p.board == first) {
        let feedback = parts.next().map(str::trim).filter(|f| !f.is_empty());
        return (first.to_owned(), feedback.map(str::to_owned));
    }
    (
        fallback_board.to_owned(),
        (!rest.is_empty()).then(|| rest.to_owned()),
    )
}

/// Approves a board's plan locally (offline `--demo` mode): planned tasks are released,
/// those without unfinished parents become `Ready`. Returns the banner.
pub fn demo_approve_plan(
    plans: &mut [KanbanPlan],
    tasks: &mut [KanbanTask],
    board: &str,
    now: DateTime<Utc>,
) -> String {
    let Some(plan) = plans.iter_mut().find(|p| p.board == board) else {
        return format!("No epic plan on board `{board}`");
    };
    if plan.status != KanbanPlanStatus::Pending {
        return format!(
            "Plan `{board}` is {}, nothing to approve",
            plan_status_label(plan.status)
        );
    }
    plan.status = KanbanPlanStatus::Approved;
    plan.updated_at = now;
    let done: Vec<uuid::Uuid> = tasks
        .iter()
        .filter(|t| t.status == KanbanStatus::Done)
        .map(|t| t.id)
        .collect();
    for task in tasks
        .iter_mut()
        .filter(|t| t.board == board && t.status == KanbanStatus::Planned)
    {
        task.status = if task.parent_ids.iter().all(|p| done.contains(p)) {
            KanbanStatus::Ready
        } else {
            KanbanStatus::Todo
        };
        task.updated_at = now;
    }
    format!("Plan `{board}` approved; its tasks start as their dependencies finish")
}

/// Rejects a board's plan locally (offline `--demo` mode): planned tasks are removed; with
/// feedback the architect re-plans (`Drafting`), without it the plan is discarded.
pub fn demo_reject_plan(
    plans: &mut [KanbanPlan],
    tasks: &mut Vec<KanbanTask>,
    board: &str,
    feedback: Option<String>,
    now: DateTime<Utc>,
) -> String {
    let Some(plan) = plans.iter_mut().find(|p| p.board == board) else {
        return format!("No epic plan on board `{board}`");
    };
    tasks.retain(|t| !(t.board == board && t.status == KanbanStatus::Planned));
    plan.task_count = 0;
    plan.updated_at = now;
    if feedback.is_some() {
        plan.status = KanbanPlanStatus::Drafting;
        plan.feedback = feedback;
        format!("Plan `{board}` rejected; feedback sent, the architect re-plans")
    } else {
        plan.status = KanbanPlanStatus::Rejected;
        format!("Plan `{board}` rejected; the planned tasks were removed")
    }
}
