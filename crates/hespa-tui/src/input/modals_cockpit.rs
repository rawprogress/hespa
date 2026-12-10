//! Keyboard handling for the cockpit views: the cross-bot **Needs-You** queue
//! (`Ctrl+R` / `/needs`) and **Mission Control** (`Ctrl+X` / `/ps`).

use std::collections::BTreeMap;
use std::time::Instant;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use hespa_proto::{
    ClientFrame, GoalActionKind, GoalStatus, LoopActionKind, LoopStatus, NeedsYouAction,
    NeedsYouActionKind, NeedsYouItem, NeedsYouKind, ParkAction, PermissionBehavior,
};
use tokio::sync::mpsc;
use uuid::Uuid;

use super::actions::{send_permission_decision, send_question_answers, unsubscribe_if_leaving};
use crate::app::{
    AppState, Focus, KanbanDetailInputMode, KanbanModalMode, MissionRow, Modal, NeedsYouInput,
    NeedsYouReturn, PlanDraft, QuestionDraft, needs_you_action_for_key,
};

/// Opens the Needs-You view and refreshes it including mesh hosts.
pub(super) async fn open_needs_you(
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    state.modal = Modal::NeedsYou {
        selected: 0,
        input: None,
    };
    request_needs_you(state, client_tx).await;
}

async fn request_needs_you(state: &AppState, client_tx: Option<&mpsc::Sender<ClientFrame>>) {
    if !state.demo_mode
        && let Some(tx) = client_tx
    {
        let _ = tx
            .send(ClientFrame::ListNeedsYou {
                include_remote: true,
            })
            .await;
    }
}

/// Opens Mission Control (it re-polls every [`crate::app::MISSION_REFRESH_INTERVAL`]
/// while visible).
pub(super) async fn open_mission(
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    state.modal = Modal::Mission {
        selected: 0,
        confirm_stop: None,
    };
    request_mission(state, client_tx).await;
}

async fn request_mission(state: &mut AppState, client_tx: Option<&mpsc::Sender<ClientFrame>>) {
    if !state.demo_mode
        && let Some(tx) = client_tx
    {
        state.mission_refreshed_at = Some(Instant::now());
        let _ = tx.send(ClientFrame::ListRunning).await;
    }
}

/// Sends a Needs-You action (applied locally in demo mode).
pub(super) async fn act_on_item(
    state: &mut AppState,
    item_id: String,
    host: Option<String>,
    action: NeedsYouAction,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    if state.demo_mode {
        state.demo_needs_you_act(&item_id, &action);
        return;
    }
    if let Some(tx) = client_tx {
        state.status_banner = Some(format!("{}…", action.kind().label()));
        let _ = tx
            .send(ClientFrame::NeedsYouAct {
                item_id,
                host,
                action,
            })
            .await;
    }
}

/// Sends a plan decision from the plan review card: through `needs_you_act` (and back
/// to the Needs-You view) when the card was opened there, as a plain permission answer
/// otherwise.
pub(super) async fn decide_modal_prompt(
    state: &mut AppState,
    via: Option<NeedsYouReturn>,
    session_id: Uuid,
    request_id: String,
    behavior: PermissionBehavior,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let Some(ret) = via else {
        state.modal = Modal::None;
        send_permission_decision(state, session_id, request_id, behavior, client_tx).await;
        return;
    };
    state.modal = Modal::NeedsYou {
        selected: ret.selected,
        input: None,
    };
    let action = match behavior {
        PermissionBehavior::AllowOnce => NeedsYouAction::Approve { auto_accept: false },
        PermissionBehavior::AllowAlways => NeedsYouAction::Approve { auto_accept: true },
        PermissionBehavior::Reject { reason } => NeedsYouAction::Reject { reason },
    };
    act_on_item(state, ret.item_id, ret.host, action, client_tx).await;
}

/// Sends question answers from the question modal (see [`decide_modal_prompt`]).
pub(super) async fn answer_modal_prompt(
    state: &mut AppState,
    via: Option<NeedsYouReturn>,
    session_id: Uuid,
    request_id: String,
    answers: BTreeMap<String, String>,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let Some(ret) = via else {
        state.modal = Modal::None;
        send_question_answers(state, session_id, request_id, answers, client_tx).await;
        return;
    };
    if state
        .stashed_question
        .as_ref()
        .is_some_and(|d| d.request_id == request_id)
    {
        state.stashed_question = None;
    }
    state.modal = Modal::NeedsYou {
        selected: ret.selected,
        input: None,
    };
    act_on_item(
        state,
        ret.item_id,
        ret.host,
        NeedsYouAction::Answer { answers },
        client_tx,
    )
    .await;
}

pub(super) async fn handle_cockpit_key(
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    match state.modal.clone() {
        Modal::NeedsYou { selected, input } => {
            handle_needs_you_key(key, selected, input, state, client_tx).await;
        }
        Modal::Mission {
            selected,
            confirm_stop,
        } => handle_mission_key(key, selected, confirm_stop, state, client_tx).await,
        _ => {}
    }
}

fn move_selection(code: KeyCode, selected: usize, len: usize) -> Option<usize> {
    let last = len.saturating_sub(1);
    let current = selected.min(last);
    Some(match code {
        KeyCode::Up | KeyCode::Char('k') => current.saturating_sub(1),
        KeyCode::Down | KeyCode::Char('j') => (current + 1).min(last),
        KeyCode::PageUp => current.saturating_sub(10),
        KeyCode::PageDown => (current + 10).min(last),
        KeyCode::Home | KeyCode::Char('g') => 0,
        KeyCode::End | KeyCode::Char('G') => last,
        _ => return None,
    })
}

async fn handle_needs_you_key(
    key: KeyEvent,
    selected: usize,
    input: Option<NeedsYouInput>,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    if let Some(mut draft) = input {
        match key.code {
            KeyCode::Esc => {}
            KeyCode::Enter => match draft.to_action() {
                Some(action) => {
                    state.modal = Modal::NeedsYou {
                        selected,
                        input: None,
                    };
                    act_on_item(state, draft.item_id, draft.host, action, client_tx).await;
                    return;
                }
                None => {
                    state.status_banner = Some("Type a reply first".to_owned());
                    state.modal = Modal::NeedsYou {
                        selected,
                        input: Some(draft),
                    };
                    return;
                }
            },
            KeyCode::Backspace => {
                draft.text.pop();
                state.modal = Modal::NeedsYou {
                    selected,
                    input: Some(draft),
                };
                return;
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                draft.text.push(c);
                state.modal = Modal::NeedsYou {
                    selected,
                    input: Some(draft),
                };
                return;
            }
            _ => {
                state.modal = Modal::NeedsYou {
                    selected,
                    input: Some(draft),
                };
                return;
            }
        }
        // Esc: cancel the input, stay in the view.
        state.modal = Modal::NeedsYou {
            selected,
            input: None,
        };
        return;
    }

    let len = state.needs_you.items.len();
    if let Some(next) = move_selection(key.code, selected, len) {
        state.modal = Modal::NeedsYou {
            selected: next,
            input: None,
        };
        return;
    }
    let idx = selected.min(len.saturating_sub(1));
    let item = state.needs_you.items.get(idx).cloned();
    match key.code {
        KeyCode::Esc => state.modal = Modal::None,
        KeyCode::Char('R') | KeyCode::F(5) => {
            state.status_banner = Some("Refreshing…".to_owned());
            request_needs_you(state, client_tx).await;
        }
        KeyCode::Enter => {
            if let Some(item) = item {
                activate_item(&item, idx, state, client_tx).await;
            }
        }
        KeyCode::Char('o') => {
            if let Some(item) = item {
                open_item_session(&item, state, client_tx).await;
            }
        }
        KeyCode::Char(c @ ('y' | 'a' | 'n' | 'r' | 'x')) => {
            let Some(item) = item else {
                return;
            };
            // `a` on a plan approves it and auto-accepts edits.
            if c == 'a' && item.kind == NeedsYouKind::PlanReview {
                act_on_item(
                    state,
                    item.id,
                    item.host,
                    NeedsYouAction::Approve { auto_accept: true },
                    client_tx,
                )
                .await;
                return;
            }
            let Some(kind) = needs_you_action_for_key(&item, c) else {
                state.status_banner = Some(format!(
                    "{} items support: {}",
                    item.kind.label(),
                    item.actions
                        .iter()
                        .map(|a| a.label())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
                return;
            };
            run_item_action(kind, item, idx, state, client_tx).await;
        }
        _ => {}
    }
}

async fn run_item_action(
    kind: NeedsYouActionKind,
    item: NeedsYouItem,
    selected: usize,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let action = match kind {
        NeedsYouActionKind::Allow => NeedsYouAction::Allow,
        NeedsYouActionKind::AllowAlways => NeedsYouAction::AllowAlways,
        NeedsYouActionKind::Approve => NeedsYouAction::Approve { auto_accept: false },
        NeedsYouActionKind::Resume => NeedsYouAction::Resume,
        NeedsYouActionKind::Ack => NeedsYouAction::Ack,
        NeedsYouActionKind::Deny | NeedsYouActionKind::Reject | NeedsYouActionKind::Reply => {
            state.modal = Modal::NeedsYou {
                selected,
                input: Some(NeedsYouInput {
                    item_id: item.id,
                    host: item.host,
                    action: kind,
                    text: String::new(),
                }),
            };
            return;
        }
        NeedsYouActionKind::Answer => {
            activate_item(&item, selected, state, client_tx).await;
            return;
        }
    };
    act_on_item(state, item.id, item.host, action, client_tx).await;
}

/// Enter: answer a question / review a plan in place, open the session otherwise.
async fn activate_item(
    item: &NeedsYouItem,
    selected: usize,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let via = NeedsYouReturn {
        item_id: item.id.clone(),
        host: item.host.clone(),
        selected,
    };
    match (item.kind, &item.permission) {
        (NeedsYouKind::Question, Some(perm)) => {
            if let Some(mut draft) = QuestionDraft::new(perm) {
                draft.via_needs_you = Some(via);
                state.modal = Modal::Question(draft);
                state.trigger_modal_scrim();
            } else {
                state.status_banner = Some("The question carries no options".to_owned());
            }
        }
        (NeedsYouKind::PlanReview, Some(perm)) => {
            let mut draft = PlanDraft::new(perm);
            draft.via_needs_you = Some(via);
            state.modal = Modal::PlanReview(draft);
            state.trigger_modal_scrim();
        }
        (NeedsYouKind::KanbanPlan, _) if item.host.is_none() => {
            if let Some(board) = item.id.strip_prefix("plan:") {
                state.kanban_board_filter = Some(board.to_owned());
            }
            super::actions::open_kanban(state, client_tx).await;
        }
        _ => open_item_session(item, state, client_tx).await,
    }
}

async fn open_item_session(
    item: &NeedsYouItem,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    if let Some(host) = &item.host {
        state.status_banner = Some(format!(
            "Lives on {host}: open it from Remote Hosts (/hosts)"
        ));
        return;
    }
    match item.session_id {
        Some(sid) => open_session(item.bot_id, sid, state, client_tx).await,
        None => state.status_banner = Some("This item has no session".to_owned()),
    }
}

/// Switches the chat to `session_id` (of `bot_id`, looked up when unknown).
async fn open_session(
    bot_id: Option<Uuid>,
    session_id: Uuid,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let bot_id = bot_id.or_else(|| {
        state
            .sessions_by_bot
            .iter()
            .find(|(_, sessions)| sessions.iter().any(|s| s.id == session_id))
            .map(|(bot_id, _)| *bot_id)
    });
    let prev_sid = if state.active_remote.is_none() {
        state.selected_session_id
    } else {
        None
    };
    state.active_remote = None;
    state.pending_remote_connect = None;
    if let Some(pos) = bot_id.and_then(|id| state.bots.iter().position(|b| b.id == id)) {
        state.selected_bot_idx = pos;
    }
    state.selected_session_id = Some(session_id);
    state.scroll_offset = 0;
    state.modal = Modal::None;
    state.focus = Focus::Composer;
    if let Some(bot_id) = bot_id {
        state.reveal_session_in_sidebar(bot_id, session_id);
    }
    unsubscribe_if_leaving(prev_sid, Some(session_id), client_tx).await;
    if !state.demo_mode
        && let Some(tx) = client_tx
    {
        let after_seq = state.last_seq_for_session(session_id);
        let _ = tx
            .send(ClientFrame::Subscribe {
                session_id,
                after_seq,
                tail: Some(hespa_proto::DEFAULT_HISTORY_TAIL),
            })
            .await;
        let _ = tx.send(ClientFrame::MarkRead { session_id }).await;
    }
}

async fn handle_mission_key(
    key: KeyEvent,
    selected: usize,
    confirm_stop: Option<MissionRow>,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let rows = state.mission_rows();
    if let Some(next) = move_selection(key.code, selected, rows.len()) {
        state.modal = Modal::Mission {
            selected: next,
            confirm_stop: None,
        };
        return;
    }
    let idx = selected.min(rows.len().saturating_sub(1));
    let row = rows.get(idx).copied();
    match key.code {
        KeyCode::Esc => state.modal = Modal::None,
        KeyCode::Char('R') | KeyCode::F(5) => {
            state.status_banner = Some("Refreshing…".to_owned());
            request_mission(state, client_tx).await;
        }
        KeyCode::Enter | KeyCode::Char('o') => {
            let Some(row) = row else { return };
            if let MissionRow::Shipping(i) = row {
                open_shipping_card(i, state, client_tx).await;
                return;
            }
            match row.session_id(&state.mission) {
                Some(sid) => open_session(None, sid, state, client_tx).await,
                None => state.status_banner = Some("Not tied to a session".to_owned()),
            }
        }
        KeyCode::Char('p') => {
            if let Some(row) = row {
                toggle_pause(row, state, client_tx).await;
            }
        }
        KeyCode::Char('y') => match row {
            Some(MissionRow::Waiting(i)) => {
                park_act(i, ParkAction::ResumeNow, state, client_tx).await;
            }
            _ => state.status_banner = Some("Only waiting runs can be resumed now".to_owned()),
        },
        KeyCode::Char('x') => {
            let Some(row) = row else { return };
            if matches!(row, MissionRow::Shipping(_)) {
                state.status_banner = Some(
                    "Waiting for CI: nothing to interrupt (Enter opens the card to re-check or merge)"
                        .to_owned(),
                );
                return;
            }
            let needs_confirm = matches!(
                row,
                MissionRow::Goal(_) | MissionRow::Loop(_) | MissionRow::Waiting(_)
            );
            if needs_confirm && confirm_stop != Some(row) {
                state.modal = Modal::Mission {
                    selected: idx,
                    confirm_stop: Some(row),
                };
                state.status_banner = Some(match row {
                    MissionRow::Goal(_) => "Press x again to stop (clear) this goal".to_owned(),
                    MissionRow::Waiting(_) => {
                        "Press x again to cancel the wait (blocks the card / pauses the goal)"
                            .to_owned()
                    }
                    _ => "Press x again to stop this loop".to_owned(),
                });
                return;
            }
            state.modal = Modal::Mission {
                selected: idx,
                confirm_stop: None,
            };
            if let MissionRow::Waiting(i) = row {
                park_act(i, ParkAction::Cancel, state, client_tx).await;
            } else {
                stop_row(row, state, client_tx).await;
            }
        }
        _ => {}
    }
}

/// Opens the Kanban card of an awaiting-CI row (PR, CI checks, re-check / merge actions).
async fn open_shipping_card(
    idx: usize,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let Some(task_id) = state.mission.shipping.get(idx).map(|s| s.task_id) else {
        return;
    };
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::Detail {
            task_id,
            comment_input: String::new(),
            input_mode: KanbanDetailInputMode::None,
            scroll: 0,
        },
    };
    if !state.demo_mode
        && let Some(tx) = client_tx
    {
        let _ = tx.send(ClientFrame::ListKanban { board: None }).await;
    }
}

/// Resumes a waiting run now or cancels its wait.
async fn park_act(
    idx: usize,
    action: ParkAction,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let Some(session_id) = state.mission.waiting.get(idx).map(|w| w.session_id) else {
        return;
    };
    if state.demo_mode {
        state.demo_park_act(session_id, action);
        return;
    }
    state.status_banner = Some(format!("{}…", action.label()));
    if let Some(tx) = client_tx {
        let _ = tx.send(ClientFrame::ParkAct { session_id, action }).await;
    }
}

/// Pauses or resumes the goal / loop of a row.
async fn toggle_pause(
    row: MissionRow,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let frame = match row {
        MissionRow::Goal(i) => state.mission.goals.get(i).map(|g| {
            let action = if g.goal.status == GoalStatus::Paused {
                GoalActionKind::Resume
            } else {
                GoalActionKind::Pause
            };
            ClientFrame::GoalAction {
                session_id: g.goal.session_id,
                action,
            }
        }),
        MissionRow::Loop(i) => state.mission.loops.get(i).map(|l| {
            let action = if l.session_loop.status == LoopStatus::Paused {
                LoopActionKind::Resume
            } else {
                LoopActionKind::Pause
            };
            ClientFrame::LoopAction {
                session_id: l.session_loop.session_id,
                action,
            }
        }),
        _ => None,
    };
    let Some(frame) = frame else {
        state.status_banner = Some("Only goals and loops can be paused".to_owned());
        return;
    };
    if state.demo_mode {
        match row {
            MissionRow::Goal(i) => {
                if let Some(g) = state.mission.goals.get_mut(i) {
                    g.goal.status = if g.goal.status == GoalStatus::Paused {
                        GoalStatus::Active
                    } else {
                        GoalStatus::Paused
                    };
                }
            }
            MissionRow::Loop(i) => {
                if let Some(l) = state.mission.loops.get_mut(i) {
                    l.session_loop.status = if l.session_loop.status == LoopStatus::Paused {
                        LoopStatus::Active
                    } else {
                        LoopStatus::Paused
                    };
                }
            }
            _ => {}
        }
        state.status_banner = Some("Toggled pause".to_owned());
        return;
    }
    if let Some(tx) = client_tx {
        let _ = tx.send(frame).await;
        request_mission(state, client_tx).await;
    }
}

/// Stops a row: interrupts its turn, clears a goal or stops a loop.
async fn stop_row(
    row: MissionRow,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let (frame, banner) = match row {
        MissionRow::Goal(i) => match state.mission.goals.get(i) {
            Some(g) => (
                ClientFrame::GoalAction {
                    session_id: g.goal.session_id,
                    action: GoalActionKind::Clear,
                },
                "Goal stopped",
            ),
            None => return,
        },
        MissionRow::Loop(i) => match state.mission.loops.get(i) {
            Some(l) => (
                ClientFrame::LoopAction {
                    session_id: l.session_loop.session_id,
                    action: LoopActionKind::Stop,
                },
                "Loop stopped",
            ),
            None => return,
        },
        other => match other.session_id(&state.mission) {
            Some(session_id) => (ClientFrame::Interrupt { session_id }, "Interrupt requested"),
            None => {
                state.status_banner = Some("Nothing to interrupt: no session yet".to_owned());
                return;
            }
        },
    };
    state.status_banner = Some(banner.to_owned());
    if state.demo_mode {
        match row {
            MissionRow::Turn(i) => remove_at(&mut state.mission.turns, i),
            MissionRow::Waiting(i) => remove_at(&mut state.mission.waiting, i),
            MissionRow::Goal(i) => remove_at(&mut state.mission.goals, i),
            MissionRow::Loop(i) => remove_at(&mut state.mission.loops, i),
            MissionRow::Job(i) => remove_at(&mut state.mission.jobs, i),
            MissionRow::Kanban(i) => remove_at(&mut state.mission.kanban, i),
            MissionRow::Shipping(i) => remove_at(&mut state.mission.shipping, i),
            MissionRow::Background(i) => remove_at(&mut state.mission.background, i),
        }
        return;
    }
    if let Some(tx) = client_tx {
        let _ = tx.send(frame).await;
        request_mission(state, client_tx).await;
    }
}

fn remove_at<T>(items: &mut Vec<T>, idx: usize) {
    if idx < items.len() {
        items.remove(idx);
    }
}
