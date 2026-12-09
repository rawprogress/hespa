//! Interactive engine prompts (TUI parity with the Web prompt cards): the regular
//! permission bar, the `AskUserQuestion` question modal and the `ExitPlanMode` plan
//! review card. Pure state + helpers; rendering lives in `ui::modals_prompts`, keys in
//! `input::modals_prompts`.

use std::collections::BTreeMap;

use hespa_proto::prompts::{
    PromptKind, QuestionSpec, describe_suggestions, join_answer, parse_questions, plan_markdown,
};
use hespa_proto::{PendingPermission, PermissionBehavior};
use uuid::Uuid;

use super::{AppState, Modal};

/// Reject reason sent when the user chooses "Keep planning" without typing feedback.
pub const PLAN_REJECT_DEFAULT_REASON: &str = "Keep planning: the user rejected the plan.";

/// Classifies a pending prompt (permission, question or plan review).
pub fn prompt_kind(perm: &PendingPermission) -> PromptKind {
    PromptKind::of(&perm.tool_name, &perm.input)
}

/// Label of the "always allow" rule the engine offered, `None` when it offered none
/// (then only "allow once" / "reject" are available).
pub fn always_allow_label(perm: &PendingPermission) -> Option<String> {
    describe_suggestions(&perm.suggestions)
}

/// One clickable action on the prompt bar above the composer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptBarAction {
    /// Permission: allow once. Plan: approve, review edits manually.
    AllowOnce,
    /// Permission: always allow the suggested rule. Plan: approve & auto-accept edits.
    AllowAlways,
    /// Permission: reject with reason. Question: decline. Plan: keep planning (feedback).
    Reject,
    /// Question / plan: open the full modal.
    Open,
}

/// Actions on the prompt bar for `perm`, in display order (←/→ walk this list while
/// the bar has focus; the renderer draws one button per entry).
pub fn prompt_bar_actions(perm: &PendingPermission) -> Vec<PromptBarAction> {
    match prompt_kind(perm) {
        PromptKind::Permission => {
            let mut out = vec![PromptBarAction::AllowOnce];
            if always_allow_label(perm).is_some() {
                out.push(PromptBarAction::AllowAlways);
            }
            out.push(PromptBarAction::Reject);
            out
        }
        PromptKind::Question => vec![PromptBarAction::Open, PromptBarAction::Reject],
        PromptKind::Plan => vec![
            PromptBarAction::Open,
            PromptBarAction::AllowAlways,
            PromptBarAction::AllowOnce,
            PromptBarAction::Reject,
        ],
    }
}

/// The three plan review actions, in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanAction {
    ApproveAutoAccept,
    ApproveManual,
    KeepPlanning,
}

pub const PLAN_ACTIONS: [PlanAction; 3] = [
    PlanAction::ApproveAutoAccept,
    PlanAction::ApproveManual,
    PlanAction::KeepPlanning,
];

impl PlanAction {
    pub const fn label(self) -> &'static str {
        match self {
            Self::ApproveAutoAccept => "Approve & auto-accept edits",
            Self::ApproveManual => "Approve, review edits manually",
            Self::KeepPlanning => "Keep planning…",
        }
    }

    /// Single-key shortcut (same letters as the permission bar: `a` / `y` / `n`).
    pub const fn key(self) -> char {
        match self {
            Self::ApproveAutoAccept => 'a',
            Self::ApproveManual => 'y',
            Self::KeepPlanning => 'n',
        }
    }
}

/// Clickable hit targets inside the question modal and plan review card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptModalHit {
    /// Question tab chip (index of the question).
    QuestionTab(usize),
    /// Row of the current question (options, then "Other…", then "Submit").
    QuestionRow(usize),
    /// Plan review action button.
    PlanAction(PlanAction),
}

/// Answer-in-progress for an `AskUserQuestion` prompt (`Modal::Question`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestionDraft {
    pub session_id: Uuid,
    pub request_id: String,
    pub questions: Vec<QuestionSpec>,
    /// Index of the question being shown.
    pub current: usize,
    /// Row of the current question: options, then "Other…", then "Submit".
    pub cursor: usize,
    /// Per question, per option: selected?
    pub selected: Vec<Vec<bool>>,
    /// Per question free-text answer ("Other…"); replaces the option selection.
    pub custom: Vec<String>,
    /// Typing into the current question's "Other…" row.
    pub editing: bool,
    /// Inline validation hint.
    pub error: Option<String>,
    /// Set when opened from the Needs-You view: answers route through `needs_you_act`
    /// and closing returns to that view.
    pub via_needs_you: Option<super::cockpit::NeedsYouReturn>,
}

impl QuestionDraft {
    /// Builds a fresh draft, `None` when the prompt carries no parseable questions.
    pub fn new(perm: &PendingPermission) -> Option<Self> {
        let questions = parse_questions(&perm.input);
        if questions.is_empty() {
            return None;
        }
        let selected = questions
            .iter()
            .map(|q| vec![false; q.options.len()])
            .collect();
        let custom = vec![String::new(); questions.len()];
        Some(Self {
            session_id: perm.session_id,
            request_id: perm.request_id.clone(),
            questions,
            current: 0,
            cursor: 0,
            selected,
            custom,
            editing: false,
            error: None,
            via_needs_you: None,
        })
    }

    pub fn current_question(&self) -> Option<&QuestionSpec> {
        self.questions.get(self.current)
    }

    fn option_count(&self) -> usize {
        self.current_question().map_or(0, |q| q.options.len())
    }

    /// Row index of the "Other…" free-text row of the current question.
    pub fn other_row(&self) -> usize {
        self.option_count()
    }

    /// Row index of the "Submit" row of the current question.
    pub fn submit_row(&self) -> usize {
        self.option_count() + 1
    }

    pub fn is_last_question(&self) -> bool {
        self.current + 1 >= self.questions.len()
    }

    /// The answer for question `idx`: free text when typed, otherwise the selected labels
    /// joined the way Claude Code expects.
    pub fn answer_for(&self, idx: usize) -> Option<String> {
        let q = self.questions.get(idx)?;
        let custom = self.custom.get(idx).map_or("", |s| s.trim());
        if !custom.is_empty() {
            return Some(custom.to_owned());
        }
        let picked: Vec<&str> = q
            .options
            .iter()
            .zip(self.selected.get(idx).map_or(&[][..], Vec::as_slice))
            .filter(|(_, on)| **on)
            .map(|(o, _)| o.label.as_str())
            .collect();
        let joined = join_answer(&picked);
        (!joined.is_empty()).then_some(joined)
    }

    /// Question text -> answer for every answered question.
    pub fn answers(&self) -> BTreeMap<String, String> {
        (0..self.questions.len())
            .filter_map(|i| {
                let q = self.questions.get(i)?;
                Some((q.question.clone(), self.answer_for(i)?))
            })
            .collect()
    }

    pub fn first_unanswered(&self) -> Option<usize> {
        (0..self.questions.len()).find(|i| self.answer_for(*i).is_none())
    }

    pub fn is_option_selected(&self, q_idx: usize, opt_idx: usize) -> bool {
        self.selected
            .get(q_idx)
            .and_then(|s| s.get(opt_idx))
            .copied()
            .unwrap_or(false)
    }

    /// Selects (single-select, radio) or toggles (multi-select) option `opt_idx` of the
    /// current question. Picking an option drops any typed "Other…" answer.
    pub fn activate_option(&mut self, opt_idx: usize) {
        let multi = self.current_question().is_some_and(|q| q.multi_select);
        let cur = self.current;
        if let Some(row) = self.selected.get_mut(cur) {
            if opt_idx >= row.len() {
                return;
            }
            if multi {
                if let Some(slot) = row.get_mut(opt_idx) {
                    *slot = !*slot;
                }
            } else {
                for (i, slot) in row.iter_mut().enumerate() {
                    *slot = i == opt_idx;
                }
            }
        }
        if let Some(text) = self.custom.get_mut(cur) {
            text.clear();
        }
        self.error = None;
    }

    /// Starts typing the current question's "Other…" answer.
    pub fn start_editing(&mut self) {
        self.cursor = self.other_row();
        self.editing = true;
        self.error = None;
    }

    /// Finishes typing; a non-empty free-text answer replaces the option selection.
    pub fn commit_custom(&mut self) {
        self.editing = false;
        let cur = self.current;
        let has_text = self.custom.get(cur).is_some_and(|s| !s.trim().is_empty());
        if has_text && let Some(row) = self.selected.get_mut(cur) {
            row.iter_mut().for_each(|s| *s = false);
        }
    }

    pub fn push_char(&mut self, c: char) {
        if let Some(text) = self.custom.get_mut(self.current) {
            text.push(c);
        }
        self.error = None;
    }

    pub fn push_str(&mut self, s: &str) {
        if let Some(text) = self.custom.get_mut(self.current) {
            text.push_str(s);
        }
        self.error = None;
    }

    pub fn pop_char(&mut self) {
        if let Some(text) = self.custom.get_mut(self.current) {
            text.pop();
        }
    }

    pub fn move_cursor(&mut self, down: bool) {
        let max = self.submit_row();
        self.cursor = if down {
            (self.cursor + 1).min(max)
        } else {
            self.cursor.saturating_sub(1)
        };
    }

    /// Shows question `idx` (clamped), placing the cursor on its first selected option.
    pub fn go_to(&mut self, idx: usize) {
        if self.editing {
            self.commit_custom();
        }
        self.current = idx.min(self.questions.len().saturating_sub(1));
        let has_custom = self
            .custom
            .get(self.current)
            .is_some_and(|s| !s.trim().is_empty());
        self.cursor = if has_custom {
            self.other_row()
        } else {
            self.selected
                .get(self.current)
                .and_then(|row| row.iter().position(|s| *s))
                .unwrap_or(0)
        };
    }

    /// Next (`forward`) or previous question, wrapping around.
    pub fn switch_question(&mut self, forward: bool) {
        let len = self.questions.len();
        if len <= 1 {
            return;
        }
        let next = if forward {
            (self.current + 1) % len
        } else {
            (self.current + len - 1) % len
        };
        self.go_to(next);
    }

    /// After answering a single-select question: next question, or "Submit" on the last.
    pub fn advance(&mut self) {
        if self.is_last_question() {
            self.cursor = self.submit_row();
        } else {
            self.go_to(self.current + 1);
        }
    }

    /// Validates the draft; on failure jumps to the first unanswered question and sets
    /// an inline hint.
    pub fn validated_answers(&mut self) -> Option<BTreeMap<String, String>> {
        if let Some(missing) = self.first_unanswered() {
            let name = self
                .questions
                .get(missing)
                .map(|q| {
                    if q.header.trim().is_empty() {
                        q.question.clone()
                    } else {
                        q.header.clone()
                    }
                })
                .unwrap_or_default();
            self.go_to(missing);
            self.error = Some(format!("Answer “{name}” before submitting"));
            return None;
        }
        Some(self.answers())
    }
}

/// Plan review in progress (`Modal::PlanReview`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanDraft {
    pub session_id: Uuid,
    pub request_id: String,
    pub plan: String,
    pub scroll: u16,
    /// Highlighted action (index into [`PLAN_ACTIONS`]).
    pub selected: usize,
    /// `Some` while typing "Keep planning" feedback.
    pub feedback: Option<String>,
    /// Set when opened from the Needs-You view (see [`QuestionDraft::via_needs_you`]).
    pub via_needs_you: Option<super::cockpit::NeedsYouReturn>,
}

impl PlanDraft {
    pub fn new(perm: &PendingPermission) -> Self {
        Self {
            session_id: perm.session_id,
            request_id: perm.request_id.clone(),
            plan: plan_markdown(&perm.input)
                .unwrap_or("_(The engine sent an empty plan.)_")
                .to_owned(),
            scroll: 0,
            selected: 0,
            feedback: None,
            via_needs_you: None,
        }
    }

    pub fn selected_action(&self) -> PlanAction {
        PLAN_ACTIONS
            .get(self.selected)
            .copied()
            .unwrap_or(PlanAction::ApproveAutoAccept)
    }
}

/// The permission behavior a plan action sends (`feedback` only for "Keep planning").
pub fn plan_behavior(action: PlanAction, feedback: &str) -> PermissionBehavior {
    match action {
        PlanAction::ApproveAutoAccept => PermissionBehavior::AllowAlways,
        PlanAction::ApproveManual => PermissionBehavior::AllowOnce,
        PlanAction::KeepPlanning => {
            let trimmed = feedback.trim();
            PermissionBehavior::Reject {
                reason: Some(if trimmed.is_empty() {
                    PLAN_REJECT_DEFAULT_REASON.to_owned()
                } else {
                    trimmed.to_owned()
                }),
            }
        }
    }
}

/// One-line summary of a plan for the prompt bar (first non-empty line, without `#`).
pub fn plan_summary(perm: &PendingPermission) -> String {
    plan_markdown(&perm.input)
        .and_then(|plan| {
            plan.lines()
                .map(|l| l.trim().trim_start_matches('#').trim())
                .find(|l| !l.is_empty())
        })
        .unwrap_or("The engine finished planning")
        .to_owned()
}

/// Status toast after answering a prompt, describing exactly what was decided.
pub fn decision_banner(perm: Option<&PendingPermission>, behavior: &PermissionBehavior) -> String {
    let kind = perm.map_or(PromptKind::Permission, prompt_kind);
    match (kind, behavior) {
        (PromptKind::Plan, PermissionBehavior::AllowAlways) => {
            "Plan approved · auto-accepting edits".to_owned()
        }
        (PromptKind::Plan, PermissionBehavior::AllowOnce) => {
            "Plan approved · reviewing edits manually".to_owned()
        }
        (PromptKind::Plan, PermissionBehavior::Reject { .. }) => {
            "Keep planning · feedback sent".to_owned()
        }
        (PromptKind::Question, PermissionBehavior::Reject { .. }) => "Question declined".to_owned(),
        (_, PermissionBehavior::AllowOnce) => match perm {
            Some(p) => format!("Allowed once · {}", p.tool_name),
            None => "Permission allowed once".to_owned(),
        },
        (_, PermissionBehavior::AllowAlways) => match perm.and_then(always_allow_label) {
            Some(label) => format!("Always allowed · {label}"),
            None => "Permission allowed".to_owned(),
        },
        (
            _,
            PermissionBehavior::Reject {
                reason: Some(reason),
            },
        ) => format!("Rejected: {reason}"),
        (_, PermissionBehavior::Reject { reason: None }) => "Permission rejected".to_owned(),
    }
}

impl AppState {
    /// Finds a pending prompt by session and request id.
    pub fn pending_prompt(&self, session_id: Uuid, request_id: &str) -> Option<&PendingPermission> {
        self.pending_permissions
            .get(&session_id)
            .and_then(|list| list.iter().find(|p| p.request_id == request_id))
    }

    /// Request id of the prompt shown in an open question / plan modal.
    pub fn open_prompt_request(&self) -> Option<(Uuid, &str)> {
        match &self.modal {
            Modal::Question(d) => Some((d.session_id, d.request_id.as_str())),
            Modal::PlanReview(d) => Some((d.session_id, d.request_id.as_str())),
            _ => None,
        }
    }

    /// Opens the question modal or plan review card for the active session's pending
    /// prompt. Returns `false` when it is a regular permission (or nothing is pending).
    pub fn open_active_prompt(&mut self) -> bool {
        let Some(perm) = self.active_pending_permission().cloned() else {
            return false;
        };
        match prompt_kind(&perm) {
            PromptKind::Question => {
                let draft = match self.stashed_question.take() {
                    Some(d) if d.request_id == perm.request_id => Some(d),
                    _ => QuestionDraft::new(&perm),
                };
                let Some(draft) = draft else {
                    return false;
                };
                self.modal = Modal::Question(draft);
            }
            PromptKind::Plan => {
                self.modal = Modal::PlanReview(PlanDraft::new(&perm));
            }
            PromptKind::Permission => return false,
        }
        self.permission_reject = None;
        self.trigger_modal_scrim();
        true
    }

    /// Closes an open question / plan modal without answering; the prompt stays pending
    /// and the question draft is kept so reopening resumes where the user left off.
    pub fn dismiss_prompt_modal(&mut self) {
        let back = match &self.modal {
            Modal::Question(d) => d.via_needs_you.clone(),
            Modal::PlanReview(d) => d.via_needs_you.clone(),
            _ => None,
        };
        if let Some(ret) = back {
            self.modal = Modal::NeedsYou {
                selected: ret.selected,
                input: None,
            };
            return;
        }
        match std::mem::replace(&mut self.modal, Modal::None) {
            Modal::Question(mut draft) => {
                draft.editing = false;
                draft.error = None;
                self.stashed_question = Some(draft);
                self.status_banner = Some("Question still pending · press o to answer".to_owned());
            }
            Modal::PlanReview(_) => {
                self.status_banner = Some("Plan still pending · press o to review".to_owned());
            }
            other => self.modal = other,
        }
    }

    /// Closes modals, drafts and stashes whose prompt is no longer pending (answered in
    /// another client, withdrawn by the engine, or dropped by a replay). `withdrawn` is
    /// the engine's reason when this follows a `PermissionCancelled` event.
    pub fn reconcile_prompt_ui(&mut self, withdrawn: Option<&str>) {
        // Prompts opened from the Needs-You view may belong to sessions this client
        // does not follow; they are reconciled against the Needs-You queue instead.
        let via_needs_you = match &self.modal {
            Modal::Question(d) => d.via_needs_you.is_some(),
            Modal::PlanReview(d) => d.via_needs_you.is_some(),
            _ => false,
        };
        let open = self
            .open_prompt_request()
            .filter(|_| !via_needs_you)
            .map(|(sid, rid)| (sid, rid.to_owned()));
        let mut closed = false;
        if let Some((sid, rid)) = open
            && self.pending_prompt(sid, &rid).is_none()
        {
            self.modal = Modal::None;
            closed = true;
        }
        if let Some(draft) = &self.permission_reject
            && self
                .pending_prompt(draft.session_id, &draft.request_id)
                .is_none()
        {
            self.permission_reject = None;
            closed = true;
        }
        if let Some(draft) = &self.stashed_question
            && self
                .pending_prompt(draft.session_id, &draft.request_id)
                .is_none()
        {
            self.stashed_question = None;
        }
        if closed {
            self.status_banner = Some(match withdrawn.map(str::trim) {
                Some(reason) if !reason.is_empty() => format!("Prompt withdrawn · {reason}"),
                Some(_) => "Prompt withdrawn".to_owned(),
                None => "Prompt answered elsewhere".to_owned(),
            });
        }
    }
}
