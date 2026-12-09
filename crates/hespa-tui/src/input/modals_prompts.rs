//! Keyboard and mouse handling for interactive engine prompts: the prompt bar above
//! the composer, the `AskUserQuestion` question modal and the `ExitPlanMode` plan card.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use hespa_proto::prompts::PromptKind;
use hespa_proto::{ClientFrame, PermissionBehavior};
use tokio::sync::mpsc;

use super::actions::send_permission_decision;
use super::modals_cockpit::{answer_modal_prompt, decide_modal_prompt};
use super::rect_contains;
use crate::app::{
    AppState, Focus, Modal, PermissionRejectDraft, PlanAction, PromptBarAction, PromptModalHit,
    always_allow_label, plan_behavior, prompt_bar_actions, prompt_kind,
};

/// Maps a plain key on the prompt bar to an action valid for the active prompt's kind.
pub(super) fn bar_action_for_key(state: &AppState, code: KeyCode) -> Option<PromptBarAction> {
    let perm = state.active_pending_permission()?;
    let action = match code {
        KeyCode::Char('y' | 'Y') => PromptBarAction::AllowOnce,
        KeyCode::Char('a' | 'A') => PromptBarAction::AllowAlways,
        KeyCode::Char('n' | 'N') => PromptBarAction::Reject,
        KeyCode::Char('o' | 'O') | KeyCode::Enter => PromptBarAction::Open,
        _ => return None,
    };
    let valid = match prompt_kind(perm) {
        PromptKind::Permission => action != PromptBarAction::Open,
        PromptKind::Question => {
            matches!(action, PromptBarAction::Open | PromptBarAction::Reject)
        }
        PromptKind::Plan => true,
    };
    valid.then_some(action)
}

/// Keys while the prompt bar has focus (`Focus::Prompt`): ←/→ pick a button, Enter or
/// Space runs it, the letter shortcuts run theirs, ↑ goes back to the chat and ↓ / Esc
/// back to the composer. Other keys are swallowed with a hint so nothing typed here can
/// end up in the draft or answer something else.
pub(super) async fn handle_prompt_bar_key(
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let Some(perm) = state.active_pending_permission() else {
        state.focus = Focus::Composer;
        return;
    };
    let actions = prompt_bar_actions(perm);
    let last = actions.len().saturating_sub(1);
    state.prompt_bar_selected = state.prompt_bar_selected.min(last);
    let plain = key.modifiers.difference(KeyModifiers::SHIFT).is_empty();
    match key.code {
        KeyCode::Left => {
            state.prompt_bar_selected = state.prompt_bar_selected.saturating_sub(1);
        }
        KeyCode::Right => {
            state.prompt_bar_selected = (state.prompt_bar_selected + 1).min(last);
        }
        KeyCode::Home => state.prompt_bar_selected = 0,
        KeyCode::End => state.prompt_bar_selected = last,
        KeyCode::Enter | KeyCode::Char(' ') if plain => {
            if let Some(action) = actions.get(state.prompt_bar_selected).copied() {
                run_bar_action(action, state, client_tx).await;
            }
        }
        KeyCode::Esc | KeyCode::Down => state.focus = Focus::Composer,
        KeyCode::Up => state.focus = Focus::Chat,
        KeyCode::Char(_) if plain => {
            if let Some(action) = bar_action_for_key(state, key.code) {
                if let Some(idx) = actions.iter().position(|a| *a == action) {
                    state.prompt_bar_selected = idx;
                }
                run_bar_action(action, state, client_tx).await;
            } else {
                state.status_banner =
                    Some("Prompt focused · Esc back to the composer to type".to_owned());
            }
        }
        _ => {}
    }
}

/// Runs a prompt bar action (key or click) against the active session's pending prompt.
pub(super) async fn run_bar_action(
    action: PromptBarAction,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let Some(perm) = state.active_pending_permission().cloned() else {
        return;
    };
    let reject_draft = PermissionRejectDraft {
        session_id: perm.session_id,
        request_id: perm.request_id.clone(),
        reason: String::new(),
    };
    match (prompt_kind(&perm), action) {
        (PromptKind::Permission, PromptBarAction::AllowOnce)
        | (PromptKind::Plan, PromptBarAction::AllowOnce) => {
            send_permission_decision(
                state,
                perm.session_id,
                perm.request_id,
                PermissionBehavior::AllowOnce,
                client_tx,
            )
            .await;
        }
        (PromptKind::Permission, PromptBarAction::AllowAlways) => {
            if always_allow_label(&perm).is_some() {
                send_permission_decision(
                    state,
                    perm.session_id,
                    perm.request_id,
                    PermissionBehavior::AllowAlways,
                    client_tx,
                )
                .await;
            } else {
                state.status_banner = Some(
                    "No always-allow rule offered for this prompt · y allow once · n reject"
                        .to_owned(),
                );
            }
        }
        (PromptKind::Plan, PromptBarAction::AllowAlways) => {
            send_permission_decision(
                state,
                perm.session_id,
                perm.request_id,
                PermissionBehavior::AllowAlways,
                client_tx,
            )
            .await;
        }
        (PromptKind::Permission | PromptKind::Question, PromptBarAction::Reject) => {
            state.permission_reject = Some(reject_draft);
        }
        (PromptKind::Plan, PromptBarAction::Reject) => {
            if state.open_active_prompt()
                && let Modal::PlanReview(draft) = &mut state.modal
            {
                draft.selected = 2;
                draft.feedback = Some(String::new());
            }
        }
        (PromptKind::Permission, PromptBarAction::Open) => {}
        (PromptKind::Question | PromptKind::Plan, _) => {
            state.open_active_prompt();
        }
    }
}

/// Keyboard handler for `Modal::Question` and `Modal::PlanReview` (owns Esc).
pub(super) async fn handle_prompt_modal_key(
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    match &state.modal {
        Modal::Question(_) => handle_question_key(key, state, client_tx).await,
        Modal::PlanReview(_) => handle_plan_key(key, state, client_tx).await,
        _ => {}
    }
}

/// Space / Enter on the current question row: select or toggle an option, start typing
/// "Other…", or submit.
async fn activate_question_row(
    row: usize,
    enter: bool,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let Modal::Question(draft) = &mut state.modal else {
        return;
    };
    draft.cursor = row.min(draft.submit_row());
    if draft.cursor == draft.submit_row() {
        submit_question(state, client_tx).await;
    } else if draft.cursor == draft.other_row() {
        draft.start_editing();
    } else {
        draft.activate_option(draft.cursor);
        let single = draft.current_question().is_some_and(|q| !q.multi_select);
        if enter && single {
            draft.advance();
        }
    }
}

async fn submit_question(state: &mut AppState, client_tx: Option<&mpsc::Sender<ClientFrame>>) {
    let Modal::Question(draft) = &mut state.modal else {
        return;
    };
    let Some(answers) = draft.validated_answers() else {
        return;
    };
    let session_id = draft.session_id;
    let request_id = draft.request_id.clone();
    let via = draft.via_needs_you.clone();
    answer_modal_prompt(state, via, session_id, request_id, answers, client_tx).await;
}

async fn handle_question_key(
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let Modal::Question(draft) = &mut state.modal else {
        return;
    };
    if draft.editing {
        match key.code {
            KeyCode::Esc => draft.commit_custom(),
            KeyCode::Enter => {
                draft.commit_custom();
                let answered = draft
                    .custom
                    .get(draft.current)
                    .is_some_and(|s| !s.trim().is_empty());
                let single = draft.current_question().is_some_and(|q| !q.multi_select);
                if answered && single {
                    draft.advance();
                }
            }
            KeyCode::Backspace => draft.pop_char(),
            KeyCode::Tab => draft.switch_question(true),
            KeyCode::BackTab => draft.switch_question(false),
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                draft.push_char(c);
            }
            _ => {}
        }
        return;
    }
    match key.code {
        KeyCode::Esc => state.dismiss_prompt_modal(),
        KeyCode::Up | KeyCode::Char('k') => draft.move_cursor(false),
        KeyCode::Down | KeyCode::Char('j') => draft.move_cursor(true),
        KeyCode::Tab | KeyCode::Right => draft.switch_question(true),
        KeyCode::BackTab | KeyCode::Left => draft.switch_question(false),
        KeyCode::Char(' ') => {
            let row = draft.cursor;
            activate_question_row(row, false, state, client_tx).await;
        }
        KeyCode::Enter => {
            let row = draft.cursor;
            activate_question_row(row, true, state, client_tx).await;
        }
        _ => {}
    }
}

/// Runs a plan review action: approvals send immediately, "Keep planning" opens the
/// feedback input.
async fn run_plan_action(
    action: PlanAction,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let Modal::PlanReview(draft) = &mut state.modal else {
        return;
    };
    if action == PlanAction::KeepPlanning {
        draft.selected = 2;
        draft.feedback = Some(String::new());
        return;
    }
    let session_id = draft.session_id;
    let request_id = draft.request_id.clone();
    let via = draft.via_needs_you.clone();
    decide_modal_prompt(
        state,
        via,
        session_id,
        request_id,
        plan_behavior(action, ""),
        client_tx,
    )
    .await;
}

fn scroll_plan(state: &mut AppState, delta: i32) {
    let max = state.last_plan_max_scroll.get();
    if let Modal::PlanReview(draft) = &mut state.modal {
        draft.scroll = if delta < 0 {
            draft.scroll.saturating_sub(delta.unsigned_abs() as u16)
        } else {
            draft.scroll.saturating_add(delta as u16).min(max)
        };
    }
}

/// Mouse-wheel scrolling of the plan inside the plan review card.
pub(super) fn scroll_plan_wheel(state: &mut AppState, scroll_up: bool) {
    scroll_plan(state, if scroll_up { -3 } else { 3 });
}

async fn handle_plan_key(
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let Modal::PlanReview(draft) = &mut state.modal else {
        return;
    };
    if let Some(feedback) = &mut draft.feedback {
        match key.code {
            KeyCode::Esc => draft.feedback = None,
            KeyCode::Enter => {
                let behavior = plan_behavior(PlanAction::KeepPlanning, feedback);
                let session_id = draft.session_id;
                let request_id = draft.request_id.clone();
                let via = draft.via_needs_you.clone();
                decide_modal_prompt(state, via, session_id, request_id, behavior, client_tx).await;
            }
            KeyCode::Backspace => {
                feedback.pop();
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                feedback.push(c);
            }
            _ => {}
        }
        return;
    }
    match key.code {
        KeyCode::Esc => state.dismiss_prompt_modal(),
        KeyCode::Up | KeyCode::Char('k') => scroll_plan(state, -1),
        KeyCode::Down | KeyCode::Char('j') => scroll_plan(state, 1),
        KeyCode::PageUp => scroll_plan(state, -10),
        KeyCode::PageDown => scroll_plan(state, 10),
        KeyCode::Home => draft.scroll = 0,
        KeyCode::End => draft.scroll = state.last_plan_max_scroll.get(),
        KeyCode::Left | KeyCode::BackTab => {
            draft.selected = draft.selected.checked_sub(1).unwrap_or(2);
        }
        KeyCode::Right | KeyCode::Tab => draft.selected = (draft.selected + 1) % 3,
        KeyCode::Enter => {
            let action = draft.selected_action();
            run_plan_action(action, state, client_tx).await;
        }
        KeyCode::Char('a' | 'A') => {
            run_plan_action(PlanAction::ApproveAutoAccept, state, client_tx).await;
        }
        KeyCode::Char('y' | 'Y') => {
            run_plan_action(PlanAction::ApproveManual, state, client_tx).await;
        }
        KeyCode::Char('n' | 'N') => {
            run_plan_action(PlanAction::KeepPlanning, state, client_tx).await;
        }
        _ => {}
    }
}

/// Click inside the question modal / plan card. Returns `true` when consumed.
pub(super) async fn handle_prompt_modal_click(
    col: u16,
    row: u16,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) -> bool {
    if !matches!(state.modal, Modal::Question(_) | Modal::PlanReview(_)) {
        return false;
    }
    let hit = state
        .last_prompt_modal_hits
        .borrow()
        .iter()
        .find(|(r, _)| rect_contains(*r, col, row))
        .map(|(_, h)| *h);
    match (hit, &mut state.modal) {
        (Some(PromptModalHit::QuestionTab(idx)), Modal::Question(draft)) => draft.go_to(idx),
        (Some(PromptModalHit::QuestionRow(r)), Modal::Question(draft)) => {
            if draft.editing && r != draft.other_row() {
                draft.commit_custom();
            }
            if !(draft.editing && r == draft.other_row()) {
                activate_question_row(r, false, state, client_tx).await;
            }
        }
        (Some(PromptModalHit::PlanAction(action)), Modal::PlanReview(draft)) => {
            if draft.feedback.is_some() && action == PlanAction::KeepPlanning {
                // Clicking "Keep planning" again while typing sends the feedback.
                let behavior = plan_behavior(
                    PlanAction::KeepPlanning,
                    draft.feedback.as_deref().unwrap_or(""),
                );
                let session_id = draft.session_id;
                let request_id = draft.request_id.clone();
                let via = draft.via_needs_you.clone();
                decide_modal_prompt(state, via, session_id, request_id, behavior, client_tx).await;
            } else {
                draft.feedback = None;
                run_plan_action(action, state, client_tx).await;
            }
        }
        _ => {}
    }
    true
}
