//! Modal keyboard handlers for Hespa v0.4 overlays: Multi-Agent Kanban Board and Event-Hooks.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use hespa_proto::{
    ClientFrame, DEFAULT_HOOK_TIMEOUT_SECS, DEFAULT_KANBAN_MAX_RETRIES, HookAction, HookConfig,
    HookEvent, KanbanComment, KanbanStatus, KanbanTask, KanbanWorkspaceMode,
};
use tokio::sync::mpsc;
use uuid::Uuid;

use super::actions::{slugify_folder, unsubscribe_if_leaving};
use crate::app::kanban_ship::{
    self, BOARD_SETTINGS_FIELDS, KANBAN_INTEGRITY_CHOICES, KANBAN_SHIP_CHOICES,
    KANBAN_STATUS_CYCLE, KANBAN_TRI_BOOL_CHOICES, KanbanShipAction, PLAN_EPIC_FIELDS,
};
use crate::app::{AppState, HooksModalMode, KanbanDetailInputMode, KanbanModalMode, Modal};

const KANBAN_FILTER_CYCLE: &[Option<KanbanStatus>] = &[
    None,
    Some(KanbanStatus::Todo),
    Some(KanbanStatus::Ready),
    Some(KanbanStatus::Running),
    Some(KanbanStatus::Review),
    Some(KanbanStatus::AwaitingCi),
    Some(KanbanStatus::Blocked),
    Some(KanbanStatus::Done),
    Some(KanbanStatus::Planned),
];

fn next_kanban_status(current: KanbanStatus) -> KanbanStatus {
    let idx = KANBAN_STATUS_CYCLE
        .iter()
        .position(|s| *s == current)
        .unwrap_or(0);
    KANBAN_STATUS_CYCLE[(idx + 1) % KANBAN_STATUS_CYCLE.len()]
}

/// Moves Kanban selection vertically within the active board column (in 5-column `All` mode)
/// or linearly in filtered list mode. Shared by keyboard (`↑`/`↓`/`j`/`k`) and mouse wheel.
pub(super) fn kanban_move_vertical(
    state: &AppState,
    status_filter: Option<KanbanStatus>,
    selected: usize,
    delta: isize,
) -> usize {
    let tasks = state.visible_kanban_tasks(status_filter);
    if tasks.is_empty() {
        return 0;
    }
    let clamped = selected.min(tasks.len() - 1);
    if status_filter.is_some() {
        return if delta < 0 {
            clamped.saturating_sub(delta.unsigned_abs())
        } else {
            (clamped + delta as usize).min(tasks.len() - 1)
        };
    }
    let cur_col = AppState::kanban_board_col(tasks[clamped].status);
    let col_indices: Vec<usize> = tasks
        .iter()
        .enumerate()
        .filter(|(_, t)| AppState::kanban_board_col(t.status) == cur_col)
        .map(|(i, _)| i)
        .collect();
    if col_indices.is_empty() {
        return clamped;
    }
    let pos = col_indices.iter().position(|&i| i == clamped).unwrap_or(0);
    let next_pos = if delta < 0 {
        pos.saturating_sub(delta.unsigned_abs())
    } else {
        (pos + delta as usize).min(col_indices.len() - 1)
    };
    col_indices[next_pos]
}

/// Moves Kanban selection horizontally between columns (`Planned` ↔ `Todo` ↔ `Ready` ↔ `Running` ↔
/// `Review` ↔ `Done`) in `All` mode, keeping vertical row index clamped to the target column's length.
fn kanban_move_horizontal(state: &AppState, selected: usize, dir: isize) -> usize {
    let tasks = state.visible_kanban_tasks(None);
    if tasks.is_empty() {
        return 0;
    }
    let clamped = selected.min(tasks.len() - 1);
    let mut cols: [Vec<usize>; AppState::KANBAN_BOARD_COLS] = Default::default();
    for (idx, t) in tasks.iter().enumerate() {
        let c = AppState::kanban_board_col(t.status);
        cols[c].push(idx);
    }
    let cur_col = AppState::kanban_board_col(tasks[clamped].status);
    let pos_in_col = cols[cur_col]
        .iter()
        .position(|&i| i == clamped)
        .unwrap_or(0);

    let target_col = if dir > 0 {
        ((cur_col + 1)..AppState::KANBAN_BOARD_COLS).find(|&c| !cols[c].is_empty())
    } else {
        (0..cur_col).rev().find(|&c| !cols[c].is_empty())
    };
    match target_col {
        Some(c) => {
            let target_pos = pos_in_col.min(cols[c].len() - 1);
            cols[c][target_pos]
        }
        None => clamped,
    }
}

fn build_edit_mode_for_task(state: &AppState, task_id: Uuid) -> Option<KanbanModalMode> {
    let task = state.kanban_tasks.iter().find(|t| t.id == task_id)?;
    let assignee_idx = task
        .assignee_bot_id
        .and_then(|bid| state.bots.iter().position(|b| b.id == bid).map(|i| i + 1))
        .unwrap_or(0);
    let reviewer_idx = task
        .reviewer_bot_id
        .and_then(|bid| state.bots.iter().position(|b| b.id == bid).map(|i| i + 1))
        .unwrap_or(0);
    // Statuses outside the cycle (`Planned`, `Archived`) keep an out-of-range index: saving
    // leaves the status unchanged instead of silently releasing a planned task.
    let status_idx = KANBAN_STATUS_CYCLE
        .iter()
        .position(|s| *s == task.status)
        .unwrap_or(KANBAN_STATUS_CYCLE.len());
    Some(KanbanModalMode::Edit {
        task_id,
        title: task.title.clone(),
        body: task.body.clone(),
        assignee_idx,
        reviewer_idx,
        status_idx,
        field: 0,
    })
}

pub(super) async fn handle_v04_modal_key(
    modal_snapshot: Modal,
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    match modal_snapshot {
        Modal::Kanban {
            status_filter,
            selected,
            mode,
        } => {
            handle_kanban_modal_key(status_filter, selected, mode, key, state, client_tx).await;
        }
        Modal::Hooks { selected, mode } => {
            handle_hooks_modal_key(selected, mode, key, state, client_tx).await;
        }
        _ => {}
    }
}

struct NewKanbanDraft {
    title: String,
    body: String,
    assignee_bot_id: Option<Uuid>,
    reviewer_bot_id: Option<Uuid>,
    worktree: bool,
    goal_mode: bool,
    quality_gate_cmd: Option<String>,
}

async fn handle_kanban_modal_key(
    status_filter: Option<KanbanStatus>,
    selected: usize,
    mode: KanbanModalMode,
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    match mode {
        KanbanModalMode::Browse => {
            let tasks_snap: Vec<(Uuid, KanbanStatus, String)> = state
                .visible_kanban_tasks(status_filter)
                .into_iter()
                .map(|t| (t.id, t.status, t.title.clone()))
                .collect();
            let clamped = if tasks_snap.is_empty() {
                0
            } else {
                selected.min(tasks_snap.len() - 1)
            };

            match key.code {
                KeyCode::Up | KeyCode::Char('k') => {
                    let next = kanban_move_vertical(state, status_filter, clamped, -1);
                    state.modal = Modal::Kanban {
                        status_filter,
                        selected: next,
                        mode: KanbanModalMode::Browse,
                    };
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    let next = kanban_move_vertical(state, status_filter, clamped, 1);
                    state.modal = Modal::Kanban {
                        status_filter,
                        selected: next,
                        mode: KanbanModalMode::Browse,
                    };
                }
                KeyCode::Right | KeyCode::Char('l') => {
                    if status_filter.is_none() {
                        let next = kanban_move_horizontal(state, clamped, 1);
                        state.modal = Modal::Kanban {
                            status_filter,
                            selected: next,
                            mode: KanbanModalMode::Browse,
                        };
                    } else {
                        let cur_idx = KANBAN_FILTER_CYCLE
                            .iter()
                            .position(|f| *f == status_filter)
                            .unwrap_or(0);
                        let next_filter =
                            KANBAN_FILTER_CYCLE[(cur_idx + 1) % KANBAN_FILTER_CYCLE.len()];
                        state.modal = Modal::Kanban {
                            status_filter: next_filter,
                            selected: 0,
                            mode: KanbanModalMode::Browse,
                        };
                    }
                }
                KeyCode::Left | KeyCode::Char('h') => {
                    if status_filter.is_none() {
                        let next = kanban_move_horizontal(state, clamped, -1);
                        state.modal = Modal::Kanban {
                            status_filter,
                            selected: next,
                            mode: KanbanModalMode::Browse,
                        };
                    } else {
                        let cur_idx = KANBAN_FILTER_CYCLE
                            .iter()
                            .position(|f| *f == status_filter)
                            .unwrap_or(0);
                        let next_filter = KANBAN_FILTER_CYCLE
                            [(cur_idx + KANBAN_FILTER_CYCLE.len() - 1) % KANBAN_FILTER_CYCLE.len()];
                        state.modal = Modal::Kanban {
                            status_filter: next_filter,
                            selected: 0,
                            mode: KanbanModalMode::Browse,
                        };
                    }
                }
                KeyCode::Tab => {
                    let cur_idx = KANBAN_FILTER_CYCLE
                        .iter()
                        .position(|f| *f == status_filter)
                        .unwrap_or(0);
                    let next_filter =
                        KANBAN_FILTER_CYCLE[(cur_idx + 1) % KANBAN_FILTER_CYCLE.len()];
                    state.modal = Modal::Kanban {
                        status_filter: next_filter,
                        selected: 0,
                        mode: KanbanModalMode::Browse,
                    };
                }
                KeyCode::BackTab => {
                    let cur_idx = KANBAN_FILTER_CYCLE
                        .iter()
                        .position(|f| *f == status_filter)
                        .unwrap_or(0);
                    let next_filter = KANBAN_FILTER_CYCLE
                        [(cur_idx + KANBAN_FILTER_CYCLE.len() - 1) % KANBAN_FILTER_CYCLE.len()];
                    state.modal = Modal::Kanban {
                        status_filter: next_filter,
                        selected: 0,
                        mode: KanbanModalMode::Browse,
                    };
                }
                KeyCode::Char(d @ '1'..='9') => {
                    let idx = (d as usize) - ('1' as usize);
                    if let Some(&target_filter) = KANBAN_FILTER_CYCLE.get(idx) {
                        state.modal = Modal::Kanban {
                            status_filter: target_filter,
                            selected: 0,
                            mode: KanbanModalMode::Browse,
                        };
                    }
                }
                KeyCode::Enter => {
                    if let Some((task_id, _, _)) = tasks_snap.get(clamped) {
                        let task_id = *task_id;
                        if let Some(tx) = client_tx {
                            let _ = tx.send(ClientFrame::GetKanbanTask { task_id }).await;
                        }
                        state.modal = Modal::Kanban {
                            status_filter,
                            selected: clamped,
                            mode: KanbanModalMode::Detail {
                                task_id,
                                comment_input: String::new(),
                                input_mode: KanbanDetailInputMode::None,
                                scroll: 0,
                            },
                        };
                    }
                }
                KeyCode::Char('a') => {
                    if let Some((task_id, _, _)) = tasks_snap.get(clamped)
                        && let Some(edit_mode) = build_edit_mode_for_task(state, *task_id)
                    {
                        state.modal = Modal::Kanban {
                            status_filter,
                            selected: clamped,
                            mode: edit_mode,
                        };
                    }
                }
                KeyCode::Char('n') => {
                    let default_assignee = if state.bots.is_empty() {
                        0
                    } else {
                        state.selected_bot_idx + 1
                    };
                    state.modal = Modal::Kanban {
                        status_filter,
                        selected: clamped,
                        mode: KanbanModalMode::Create {
                            title: String::new(),
                            body: String::new(),
                            assignee_idx: default_assignee,
                            reviewer_idx: 0,
                            worktree: false,
                            goal_mode: false,
                            quality_gate_cmd: String::new(),
                            field: 0,
                        },
                    };
                }
                KeyCode::Char('e' | 'E') => {
                    let default_coder = if state.bots.is_empty() {
                        0
                    } else {
                        state.selected_bot_idx + 1
                    };
                    state.modal = Modal::Kanban {
                        status_filter,
                        selected: clamped,
                        mode: KanbanModalMode::PlanEpic {
                            spec: String::new(),
                            coder_idx: default_coder,
                            reviewer_idx: 0,
                            ship_idx: 0,
                            auto_merge_idx: 0,
                            auto_approve_idx: 0,
                            field: 0,
                        },
                    };
                }
                KeyCode::Char('A') => {
                    approve_banner_plan(state, client_tx).await;
                }
                KeyCode::Char('X') => match state.banner_kanban_plan().map(|p| p.board.clone()) {
                    Some(board) => open_reject_plan(board, false, state),
                    None => {
                        state.status_banner = Some("No epic plan waiting for approval".to_owned());
                    }
                },
                KeyCode::Char('P') => {
                    open_kanban_plans(state, client_tx).await;
                }
                KeyCode::Char('S') => {
                    let board = state.active_kanban_target_board();
                    open_kanban_board_settings(board, state, client_tx).await;
                }
                KeyCode::Char('R') => {
                    let board = state.kanban_board_filter.clone();
                    open_epic_report(board, state, client_tx).await;
                }
                KeyCode::Char('s') => {
                    if let Some((task_id, cur_status, title)) = tasks_snap.get(clamped).cloned() {
                        if cur_status == KanbanStatus::Planned {
                            state.status_banner = Some(PLANNED_STATUS_HINT.to_owned());
                        } else {
                            let next = next_kanban_status(cur_status);
                            update_kanban_status(task_id, &title, next, state, client_tx).await;
                        }
                    }
                }
                KeyCode::Char('b') => {
                    state.cycle_kanban_board_filter();
                    state.modal = Modal::Kanban {
                        status_filter,
                        selected: 0,
                        mode: KanbanModalMode::Browse,
                    };
                    let label = state.kanban_board_filter.as_deref().unwrap_or("all boards");
                    state.status_banner = Some(format!("Kanban board: {label}"));
                }
                KeyCode::Char('d') => {
                    if state.demo_mode {
                        for t in &mut state.kanban_tasks {
                            if t.status == KanbanStatus::Ready
                                && state
                                    .kanban_board_filter
                                    .as_deref()
                                    .is_none_or(|b| t.board == b)
                            {
                                t.status = KanbanStatus::Running;
                            }
                        }
                        state.status_banner = Some("Dispatched ready Kanban tasks".to_owned());
                    } else if let Some(tx) = client_tx {
                        let _ = tx
                            .send(ClientFrame::DispatchKanban {
                                board: state.kanban_board_filter.clone(),
                            })
                            .await;
                        state.status_banner = Some("Dispatching ready Kanban tasks…".to_owned());
                    }
                }
                KeyCode::Char('x') | KeyCode::Delete => {
                    if let Some((task_id, _, title)) = tasks_snap.get(clamped).cloned() {
                        delete_kanban_task(task_id, &title, state, client_tx).await;
                    }
                }
                KeyCode::Char('r') => {
                    if let Some(tx) = client_tx {
                        let _ = tx.send(ClientFrame::ListKanban { board: None }).await;
                        let _ = tx.send(ClientFrame::ListKanbanPlans).await;
                    }
                    state.status_banner = Some("Refreshed Kanban board".to_owned());
                }
                _ => {}
            }
        }
        KanbanModalMode::Detail {
            task_id,
            mut comment_input,
            input_mode,
            scroll,
        } => {
            if input_mode != KanbanDetailInputMode::None {
                match key.code {
                    KeyCode::Enter if super::is_newline_enter(&key) => {
                        comment_input.push('\n');
                        state.modal = Modal::Kanban {
                            status_filter,
                            selected,
                            mode: KanbanModalMode::Detail {
                                task_id,
                                comment_input,
                                input_mode,
                                scroll,
                            },
                        };
                    }
                    KeyCode::Char('j' | 'J') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        comment_input.push('\n');
                        state.modal = Modal::Kanban {
                            status_filter,
                            selected,
                            mode: KanbanModalMode::Detail {
                                task_id,
                                comment_input,
                                input_mode,
                                scroll,
                            },
                        };
                    }
                    KeyCode::Char('u' | 'U') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        comment_input.clear();
                        state.modal = Modal::Kanban {
                            status_filter,
                            selected,
                            mode: KanbanModalMode::Detail {
                                task_id,
                                comment_input,
                                input_mode,
                                scroll,
                            },
                        };
                    }
                    KeyCode::Enter => {
                        let body = comment_input.trim().to_owned();
                        if !body.is_empty() {
                            match input_mode {
                                KanbanDetailInputMode::Comment => {
                                    if state.demo_mode {
                                        let list =
                                            state.kanban_comments.entry(task_id).or_default();
                                        let next_id =
                                            list.iter().map(|c| c.id).max().unwrap_or(0) + 1;
                                        list.push(KanbanComment {
                                            id: next_id,
                                            task_id,
                                            author: "user".to_owned(),
                                            body,
                                            created_at: chrono::Utc::now(),
                                        });
                                        state.status_banner = Some("Comment posted".to_owned());
                                    } else if let Some(tx) = client_tx {
                                        let _ = tx
                                            .send(ClientFrame::AddKanbanComment {
                                                task_id,
                                                author: "user".to_owned(),
                                                body,
                                            })
                                            .await;
                                    }
                                }
                                KanbanDetailInputMode::ReplyAndResume => {
                                    if state.demo_mode {
                                        let list =
                                            state.kanban_comments.entry(task_id).or_default();
                                        let next_id =
                                            list.iter().map(|c| c.id).max().unwrap_or(0) + 1;
                                        list.push(KanbanComment {
                                            id: next_id,
                                            task_id,
                                            author: "human".to_owned(),
                                            body,
                                            created_at: chrono::Utc::now(),
                                        });
                                        if let Some(task) =
                                            state.kanban_tasks.iter_mut().find(|t| t.id == task_id)
                                        {
                                            task.status = if task.session_id.is_some() {
                                                KanbanStatus::Running
                                            } else {
                                                KanbanStatus::Ready
                                            };
                                            task.last_error = None;
                                        }
                                        state.kanban_open_count = state
                                            .kanban_tasks
                                            .iter()
                                            .filter(|t| t.status.is_open())
                                            .count();
                                    } else if let Some(tx) = client_tx {
                                        let _ = tx
                                            .send(ClientFrame::ReplyKanbanTask {
                                                task_id,
                                                message: body,
                                                resume: true,
                                            })
                                            .await;
                                    }
                                    state.status_banner =
                                        Some("Sent decision & resumed task".to_owned());
                                }
                                KanbanDetailInputMode::RequestChanges => {
                                    request_kanban_changes(task_id, &body, state, client_tx).await;
                                }
                                KanbanDetailInputMode::None => {}
                            }
                        }
                        state.modal = Modal::Kanban {
                            status_filter,
                            selected,
                            mode: KanbanModalMode::Detail {
                                task_id,
                                comment_input: String::new(),
                                input_mode: KanbanDetailInputMode::None,
                                scroll,
                            },
                        };
                    }
                    KeyCode::Backspace => {
                        comment_input.pop();
                        state.modal = Modal::Kanban {
                            status_filter,
                            selected,
                            mode: KanbanModalMode::Detail {
                                task_id,
                                comment_input,
                                input_mode,
                                scroll,
                            },
                        };
                    }
                    KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                        comment_input.push(c);
                        state.modal = Modal::Kanban {
                            status_filter,
                            selected,
                            mode: KanbanModalMode::Detail {
                                task_id,
                                comment_input,
                                input_mode,
                                scroll,
                            },
                        };
                    }
                    _ => {}
                }
            } else {
                match key.code {
                    KeyCode::Up | KeyCode::Char('k') => {
                        state.modal = Modal::Kanban {
                            status_filter,
                            selected,
                            mode: KanbanModalMode::Detail {
                                task_id,
                                comment_input,
                                input_mode: KanbanDetailInputMode::None,
                                scroll: scroll.saturating_sub(1),
                            },
                        };
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        state.modal = Modal::Kanban {
                            status_filter,
                            selected,
                            mode: KanbanModalMode::Detail {
                                task_id,
                                comment_input,
                                input_mode: KanbanDetailInputMode::None,
                                scroll: scroll.saturating_add(1),
                            },
                        };
                    }
                    KeyCode::PageUp => {
                        state.modal = Modal::Kanban {
                            status_filter,
                            selected,
                            mode: KanbanModalMode::Detail {
                                task_id,
                                comment_input,
                                input_mode: KanbanDetailInputMode::None,
                                scroll: scroll.saturating_sub(10),
                            },
                        };
                    }
                    KeyCode::PageDown => {
                        state.modal = Modal::Kanban {
                            status_filter,
                            selected,
                            mode: KanbanModalMode::Detail {
                                task_id,
                                comment_input,
                                input_mode: KanbanDetailInputMode::None,
                                scroll: scroll.saturating_add(10),
                            },
                        };
                    }
                    KeyCode::Home => {
                        state.modal = Modal::Kanban {
                            status_filter,
                            selected,
                            mode: KanbanModalMode::Detail {
                                task_id,
                                comment_input,
                                input_mode: KanbanDetailInputMode::None,
                                scroll: 0,
                            },
                        };
                    }
                    KeyCode::Char('r') => {
                        state.modal = Modal::Kanban {
                            status_filter,
                            selected,
                            mode: KanbanModalMode::Detail {
                                task_id,
                                comment_input: String::new(),
                                input_mode: KanbanDetailInputMode::ReplyAndResume,
                                scroll,
                            },
                        };
                    }
                    KeyCode::Char('a') => {
                        if let Some(edit_mode) = build_edit_mode_for_task(state, task_id) {
                            state.modal = Modal::Kanban {
                                status_filter,
                                selected,
                                mode: edit_mode,
                            };
                        }
                    }
                    KeyCode::Char('c') => {
                        state.modal = Modal::Kanban {
                            status_filter,
                            selected,
                            mode: KanbanModalMode::Detail {
                                task_id,
                                comment_input: String::new(),
                                input_mode: KanbanDetailInputMode::Comment,
                                scroll,
                            },
                        };
                    }
                    KeyCode::Char('y') => {
                        run_kanban_ship_action(
                            task_id,
                            KanbanShipAction::Approve,
                            state,
                            client_tx,
                        )
                        .await;
                    }
                    KeyCode::Char('n') => {
                        let reviewable = state
                            .kanban_tasks
                            .iter()
                            .find(|t| t.id == task_id)
                            .is_some_and(kanban_ship::can_review);
                        if reviewable {
                            state.modal = Modal::Kanban {
                                status_filter,
                                selected,
                                mode: KanbanModalMode::Detail {
                                    task_id,
                                    comment_input: String::new(),
                                    input_mode: KanbanDetailInputMode::RequestChanges,
                                    scroll,
                                },
                            };
                        } else {
                            state.status_banner =
                                Some("Request changes is only available in Review".to_owned());
                        }
                    }
                    KeyCode::Char('p') => {
                        run_kanban_ship_action(task_id, KanbanShipAction::Ship, state, client_tx)
                            .await;
                    }
                    KeyCode::Char('C') => {
                        run_kanban_ship_action(
                            task_id,
                            KanbanShipAction::RecheckCi,
                            state,
                            client_tx,
                        )
                        .await;
                    }
                    KeyCode::Char('m') => {
                        run_kanban_ship_action(task_id, KanbanShipAction::Merge, state, client_tx)
                            .await;
                    }
                    KeyCode::Char('s') => {
                        if let Some(task) = state.kanban_tasks.iter().find(|t| t.id == task_id) {
                            if task.status == KanbanStatus::Planned {
                                state.status_banner = Some(PLANNED_STATUS_HINT.to_owned());
                            } else {
                                let next = next_kanban_status(task.status);
                                let title = task.title.clone();
                                update_kanban_status(task_id, &title, next, state, client_tx).await;
                            }
                        }
                    }
                    KeyCode::Char(c @ ('A' | 'X')) => {
                        let planned_board = state
                            .kanban_tasks
                            .iter()
                            .find(|t| t.id == task_id && t.status == KanbanStatus::Planned)
                            .map(|t| t.board.clone());
                        match planned_board {
                            Some(board) if c == 'A' => {
                                approve_kanban_plan(board, state, client_tx).await;
                            }
                            Some(board) => open_reject_plan(board, false, state),
                            None => {
                                state.status_banner =
                                    Some("Only planned tasks belong to an epic plan".to_owned());
                            }
                        }
                    }
                    KeyCode::Char('g') => {
                        let existing = state
                            .kanban_contracts
                            .get(&task_id)
                            .cloned()
                            .unwrap_or_default();
                        state.modal = Modal::Kanban {
                            status_filter,
                            selected,
                            mode: KanbanModalMode::Contract {
                                task_id,
                                input: existing,
                            },
                        };
                    }
                    KeyCode::Char('v') => {
                        if let Some(sid) = state
                            .kanban_tasks
                            .iter()
                            .find(|t| t.id == task_id)
                            .and_then(|t| t.session_id)
                            && let Some(tx) = client_tx
                        {
                            let _ = tx
                                .send(ClientFrame::WorktreeDiffFiles { session_id: sid })
                                .await;
                            let _ = tx
                                .send(ClientFrame::GetReviewDraft { session_id: sid })
                                .await;
                            state.status_banner = Some("Loading file-by-file diff…".to_owned());
                        }
                    }
                    KeyCode::Char('o') => {
                        if let Some((bid, sid)) = state
                            .kanban_tasks
                            .iter()
                            .find(|t| t.id == task_id)
                            .and_then(|t| t.assignee_bot_id.zip(t.session_id))
                        {
                            let prev_sid = if state.active_remote.is_none() {
                                state.selected_session_id
                            } else {
                                None
                            };
                            if let Some(b_idx) = state.bots.iter().position(|b| b.id == bid) {
                                state.selected_bot_idx = b_idx;
                            }
                            state.selected_session_id = Some(sid);
                            state.active_remote = None;
                            state.modal = Modal::None;
                            unsubscribe_if_leaving(prev_sid, Some(sid), client_tx).await;
                            if let Some(tx) = client_tx {
                                let _ = tx
                                    .send(ClientFrame::Subscribe {
                                        session_id: sid,
                                        after_seq: 0,
                                        tail: Some(hespa_proto::DEFAULT_HISTORY_TAIL),
                                    })
                                    .await;
                            }
                            state.status_banner =
                                Some("Opened live Kanban task session".to_owned());
                        }
                    }
                    KeyCode::Char('x') | KeyCode::Delete => {
                        let title = state
                            .kanban_tasks
                            .iter()
                            .find(|t| t.id == task_id)
                            .map_or_else(|| "task".to_owned(), |t| t.title.clone());
                        delete_kanban_task(task_id, &title, state, client_tx).await;
                        state.modal = Modal::Kanban {
                            status_filter,
                            selected: 0,
                            mode: KanbanModalMode::Browse,
                        };
                    }
                    _ => {}
                }
            }
        }
        KanbanModalMode::Contract { task_id, mut input } => match key.code {
            KeyCode::Enter => {
                let trimmed = input.trim().to_owned();
                let contract_opt = (!trimmed.is_empty()).then_some(trimmed.clone());
                if let Some(repo) = contract_opt.clone() {
                    state.kanban_contracts.insert(task_id, repo.clone());
                    state.status_banner = Some(format!("CI contract → {repo}"));
                } else {
                    state.kanban_contracts.remove(&task_id);
                    state.status_banner = Some("CI contract cleared".to_owned());
                }
                if !state.demo_mode
                    && let Some(tx) = client_tx
                {
                    let _ = tx
                        .send(ClientFrame::SetKanbanContract {
                            task_id,
                            completion_contract: contract_opt,
                        })
                        .await;
                }
                state.modal = Modal::Kanban {
                    status_filter,
                    selected,
                    mode: KanbanModalMode::Detail {
                        task_id,
                        comment_input: String::new(),
                        input_mode: KanbanDetailInputMode::None,
                        scroll: 0,
                    },
                };
            }
            KeyCode::Backspace => {
                input.pop();
                state.modal = Modal::Kanban {
                    status_filter,
                    selected,
                    mode: KanbanModalMode::Contract { task_id, input },
                };
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                input.push(c);
                state.modal = Modal::Kanban {
                    status_filter,
                    selected,
                    mode: KanbanModalMode::Contract { task_id, input },
                };
            }
            _ => {}
        },
        KanbanModalMode::Create { .. } => {
            let bot_choices_len = state.bots.len() + 1; // 0 = unassigned/none, 1..=len = bots
            let mut submitted: Option<NewKanbanDraft> = None;
            if let Modal::Kanban {
                mode:
                    KanbanModalMode::Create {
                        title,
                        body,
                        assignee_idx,
                        reviewer_idx,
                        worktree,
                        goal_mode,
                        quality_gate_cmd,
                        field,
                    },
                ..
            } = &mut state.modal
            {
                match key.code {
                    KeyCode::Tab | KeyCode::Down => *field = (*field + 1) % 7,
                    KeyCode::BackTab | KeyCode::Up => *field = (*field + 6) % 7,
                    KeyCode::Left => match *field {
                        2 => {
                            *assignee_idx = (*assignee_idx + bot_choices_len - 1) % bot_choices_len;
                        }
                        3 => {
                            *reviewer_idx = (*reviewer_idx + bot_choices_len - 1) % bot_choices_len;
                        }
                        4 => *worktree = !*worktree,
                        5 => *goal_mode = !*goal_mode,
                        _ => {}
                    },
                    KeyCode::Right | KeyCode::Char(' ') if matches!(*field, 2..=5) => {
                        match *field {
                            2 => *assignee_idx = (*assignee_idx + 1) % bot_choices_len,
                            3 => *reviewer_idx = (*reviewer_idx + 1) % bot_choices_len,
                            4 => *worktree = !*worktree,
                            5 => *goal_mode = !*goal_mode,
                            _ => {}
                        }
                    }
                    KeyCode::Enter => {
                        let t = title.trim().to_owned();
                        if !t.is_empty() {
                            let assignee_bot_id = if *assignee_idx == 0 {
                                None
                            } else {
                                state.bots.get(*assignee_idx - 1).map(|b| b.id)
                            };
                            let reviewer_bot_id = if *reviewer_idx == 0 {
                                None
                            } else {
                                state.bots.get(*reviewer_idx - 1).map(|b| b.id)
                            };
                            let gate = {
                                let g = quality_gate_cmd.trim();
                                (!g.is_empty()).then(|| g.to_owned())
                            };
                            submitted = Some(NewKanbanDraft {
                                title: t,
                                body: body.trim().to_owned(),
                                assignee_bot_id,
                                reviewer_bot_id,
                                worktree: *worktree,
                                goal_mode: *goal_mode,
                                quality_gate_cmd: gate,
                            });
                        }
                    }
                    KeyCode::Backspace => match *field {
                        0 => {
                            title.pop();
                        }
                        1 => {
                            body.pop();
                        }
                        6 => {
                            quality_gate_cmd.pop();
                        }
                        _ => {}
                    },
                    KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                        match *field {
                            0 => title.push(c),
                            1 => body.push(c),
                            6 => quality_gate_cmd.push(c),
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }

            if let Some(NewKanbanDraft {
                title,
                body,
                assignee_bot_id,
                reviewer_bot_id,
                worktree,
                goal_mode,
                quality_gate_cmd,
            }) = submitted
            {
                let workspace_mode = if worktree {
                    KanbanWorkspaceMode::Worktree
                } else {
                    KanbanWorkspaceMode::BotCwd
                };
                let target_board = state.active_kanban_target_board();
                if state.demo_mode {
                    let now = chrono::Utc::now();
                    state.kanban_tasks.push(KanbanTask {
                        id: Uuid::new_v4(),
                        board: target_board,
                        title: title.clone(),
                        body,
                        status: KanbanStatus::Todo,
                        assignee_bot_id,
                        reviewer_bot_id,
                        workspace_mode,
                        worktree_path: None,
                        session_id: None,
                        pr_url: None,
                        goal_mode,
                        quality_gate_cmd,
                        parent_ids: Vec::new(),
                        artifacts: Vec::new(),
                        retries: 0,
                        max_retries: DEFAULT_KANBAN_MAX_RETRIES,
                        last_error: None,
                        ship: Default::default(),
                        created_at: now,
                        updated_at: now,
                    });
                    state.kanban_open_count = state
                        .kanban_tasks
                        .iter()
                        .filter(|t| t.status.is_open())
                        .count();
                    state.status_banner = Some(format!("Created Kanban task `{title}`"));
                } else if let Some(tx) = client_tx {
                    let _ = tx
                        .send(ClientFrame::CreateKanbanTask {
                            board: Some(target_board),
                            title: title.clone(),
                            body,
                            assignee_bot_id,
                            reviewer_bot_id,
                            workspace_mode,
                            parent_ids: Vec::new(),
                            goal_mode,
                            quality_gate_cmd,
                        })
                        .await;
                    state.status_banner = Some(format!("Creating Kanban task `{title}`…"));
                }
                state.modal = Modal::Kanban {
                    status_filter,
                    selected: 0,
                    mode: KanbanModalMode::Browse,
                };
            }
        }
        KanbanModalMode::PlanEpic { .. } => {
            struct EpicLaunch {
                spec: String,
                coder_bot_id: Option<Uuid>,
                reviewer_bot_id: Option<Uuid>,
                ship: Option<hespa_proto::KanbanShipMode>,
                auto_merge: Option<bool>,
                auto_approve: Option<bool>,
            }
            let bot_choices_len = state.bots.len() + 1;
            let ship_len = KANBAN_SHIP_CHOICES.len();
            let tri_len = KANBAN_TRI_BOOL_CHOICES.len();
            let mut launch: Option<EpicLaunch> = None;
            if let Modal::Kanban {
                mode:
                    KanbanModalMode::PlanEpic {
                        spec,
                        coder_idx,
                        reviewer_idx,
                        ship_idx,
                        auto_merge_idx,
                        auto_approve_idx,
                        field,
                    },
                ..
            } = &mut state.modal
            {
                match key.code {
                    KeyCode::Tab | KeyCode::Down => *field = (*field + 1) % PLAN_EPIC_FIELDS,
                    KeyCode::BackTab | KeyCode::Up => {
                        *field = (*field + PLAN_EPIC_FIELDS - 1) % PLAN_EPIC_FIELDS;
                    }
                    KeyCode::Left => match *field {
                        1 => *coder_idx = (*coder_idx + bot_choices_len - 1) % bot_choices_len,
                        2 => {
                            *reviewer_idx = (*reviewer_idx + bot_choices_len - 1) % bot_choices_len;
                        }
                        3 => *ship_idx = (*ship_idx + ship_len - 1) % ship_len,
                        4 => *auto_merge_idx = (*auto_merge_idx + tri_len - 1) % tri_len,
                        5 => *auto_approve_idx = (*auto_approve_idx + tri_len - 1) % tri_len,
                        _ => {}
                    },
                    KeyCode::Right | KeyCode::Char(' ') if matches!(*field, 1..=5) => {
                        match *field {
                            1 => *coder_idx = (*coder_idx + 1) % bot_choices_len,
                            2 => *reviewer_idx = (*reviewer_idx + 1) % bot_choices_len,
                            3 => *ship_idx = (*ship_idx + 1) % ship_len,
                            4 => *auto_merge_idx = (*auto_merge_idx + 1) % tri_len,
                            5 => *auto_approve_idx = (*auto_approve_idx + 1) % tri_len,
                            _ => {}
                        }
                    }
                    KeyCode::Backspace if *field == 0 => {
                        spec.pop();
                    }
                    KeyCode::Char(c)
                        if *field == 0 && !key.modifiers.contains(KeyModifiers::CONTROL) =>
                    {
                        spec.push(c);
                    }
                    KeyCode::Enter => {
                        let s = spec.trim().to_owned();
                        if !s.is_empty() {
                            let coder = if *coder_idx == 0 {
                                None
                            } else {
                                state.bots.get(*coder_idx - 1).map(|b| b.id)
                            };
                            let reviewer = if *reviewer_idx == 0 {
                                None
                            } else {
                                state.bots.get(*reviewer_idx - 1).map(|b| b.id)
                            };
                            launch = Some(EpicLaunch {
                                spec: s,
                                coder_bot_id: coder,
                                reviewer_bot_id: reviewer,
                                ship: kanban_ship::ship_choice_at(*ship_idx),
                                auto_merge: kanban_ship::tri_bool_at(*auto_merge_idx),
                                auto_approve: kanban_ship::tri_bool_at(*auto_approve_idx),
                            });
                        }
                    }
                    _ => {}
                }
            }
            if let Some(epic) = launch {
                if let Some(bot_id) = state.active_bot().map(|b| b.id) {
                    if state.demo_mode {
                        let board = state.active_kanban_target_board();
                        if epic.ship.is_some()
                            || epic.auto_merge.is_some()
                            || epic.auto_approve.is_some()
                        {
                            let entry = state
                                .kanban_board_settings
                                .entry(board.clone())
                                .or_insert_with(|| hespa_proto::KanbanBoardSettings {
                                    board,
                                    ..Default::default()
                                });
                            if epic.ship.is_some() {
                                entry.ship = epic.ship;
                            }
                            if epic.auto_merge.is_some() {
                                entry.auto_merge = epic.auto_merge;
                            }
                            if epic.auto_approve.is_some() {
                                entry.auto_approve_plan = epic.auto_approve;
                            }
                        }
                        state.status_banner =
                            Some(format!("Epic DAG planner started: `{}`", epic.spec));
                    } else if let Some(tx) = client_tx {
                        let _ = tx
                            .send(ClientFrame::PlanEpic {
                                bot_id,
                                coder_bot_id: epic.coder_bot_id,
                                reviewer_bot_id: epic.reviewer_bot_id,
                                board: Some(state.active_kanban_target_board()),
                                spec: epic.spec,
                                ship: epic.ship,
                                auto_merge: epic.auto_merge,
                                auto_approve: epic.auto_approve,
                            })
                            .await;
                        state.status_banner = Some("Epic DAG planner started…".to_owned());
                    }
                }
                state.modal = Modal::Kanban {
                    status_filter,
                    selected: 0,
                    mode: KanbanModalMode::Browse,
                };
            }
        }
        KanbanModalMode::BoardSettings { .. } => {
            handle_board_settings_key(status_filter, selected, key, state, client_tx).await;
        }
        KanbanModalMode::EpicReport { board, scroll } => {
            let next_scroll = match key.code {
                KeyCode::Up | KeyCode::Char('k') => Some(scroll.saturating_sub(1)),
                KeyCode::Down | KeyCode::Char('j') => Some(scroll.saturating_add(1)),
                KeyCode::PageUp => Some(scroll.saturating_sub(10)),
                KeyCode::PageDown | KeyCode::Char(' ') => Some(scroll.saturating_add(10)),
                KeyCode::Home | KeyCode::Char('g') => Some(0),
                KeyCode::Char('r') => {
                    open_epic_report(board.clone(), state, client_tx).await;
                    None
                }
                KeyCode::Char('q') | KeyCode::Enter => {
                    state.modal = Modal::Kanban {
                        status_filter,
                        selected,
                        mode: KanbanModalMode::Browse,
                    };
                    None
                }
                _ => None,
            };
            if let Some(next) = next_scroll {
                state.modal = Modal::Kanban {
                    status_filter,
                    selected,
                    mode: KanbanModalMode::EpicReport {
                        board,
                        scroll: next,
                    },
                };
            }
        }
        KanbanModalMode::Plans { selected: plan_sel } => {
            handle_kanban_plans_key(status_filter, plan_sel, key, state, client_tx).await;
        }
        KanbanModalMode::RejectPlan {
            board,
            mut feedback,
            back_to_plans,
        } => match key.code {
            KeyCode::Enter => {
                let trimmed = feedback.trim();
                let fb = (!trimmed.is_empty()).then(|| trimmed.to_owned());
                reject_kanban_plan(board, fb, state, client_tx).await;
                state.modal = Modal::Kanban {
                    status_filter,
                    selected,
                    mode: if back_to_plans {
                        KanbanModalMode::Plans { selected: 0 }
                    } else {
                        KanbanModalMode::Browse
                    },
                };
            }
            KeyCode::Backspace => {
                feedback.pop();
                state.modal = Modal::Kanban {
                    status_filter,
                    selected,
                    mode: KanbanModalMode::RejectPlan {
                        board,
                        feedback,
                        back_to_plans,
                    },
                };
            }
            KeyCode::Char('u' | 'U') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                state.modal = Modal::Kanban {
                    status_filter,
                    selected,
                    mode: KanbanModalMode::RejectPlan {
                        board,
                        feedback: String::new(),
                        back_to_plans,
                    },
                };
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                feedback.push(c);
                state.modal = Modal::Kanban {
                    status_filter,
                    selected,
                    mode: KanbanModalMode::RejectPlan {
                        board,
                        feedback,
                        back_to_plans,
                    },
                };
            }
            _ => {}
        },
        KanbanModalMode::Edit { .. } => {
            struct EditKanbanSubmit {
                task_id: Uuid,
                title: String,
                body: String,
                assignee_bot_id: Option<Uuid>,
                reviewer_bot_id: Option<Uuid>,
                /// `None` keeps the current status (planned / archived tasks).
                status: Option<KanbanStatus>,
            }
            let bot_choices_len = state.bots.len() + 1;
            let status_len = KANBAN_STATUS_CYCLE.len();
            let mut submitted: Option<EditKanbanSubmit> = None;
            if let Modal::Kanban {
                mode:
                    KanbanModalMode::Edit {
                        task_id,
                        title,
                        body,
                        assignee_idx,
                        reviewer_idx,
                        status_idx,
                        field,
                    },
                ..
            } = &mut state.modal
            {
                match key.code {
                    KeyCode::Tab | KeyCode::Down => *field = (*field + 1) % 5,
                    KeyCode::BackTab | KeyCode::Up => *field = (*field + 4) % 5,
                    KeyCode::Left => match *field {
                        2 => {
                            *assignee_idx = (*assignee_idx + bot_choices_len - 1) % bot_choices_len;
                        }
                        3 => {
                            *reviewer_idx = (*reviewer_idx + bot_choices_len - 1) % bot_choices_len;
                        }
                        4 => *status_idx = (*status_idx + status_len - 1) % status_len,
                        _ => {}
                    },
                    KeyCode::Right | KeyCode::Char(' ') if matches!(*field, 2..=4) => {
                        match *field {
                            2 => *assignee_idx = (*assignee_idx + 1) % bot_choices_len,
                            3 => *reviewer_idx = (*reviewer_idx + 1) % bot_choices_len,
                            4 => *status_idx = (*status_idx + 1) % status_len,
                            _ => {}
                        }
                    }
                    KeyCode::Backspace => match *field {
                        0 => {
                            title.pop();
                        }
                        1 => {
                            body.pop();
                        }
                        _ => {}
                    },
                    KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                        match *field {
                            0 => title.push(c),
                            1 => body.push(c),
                            _ => {}
                        }
                    }
                    KeyCode::Enter => {
                        let t = title.trim().to_owned();
                        if !t.is_empty() {
                            let assignee_bot_id = if *assignee_idx == 0 {
                                None
                            } else {
                                state.bots.get(*assignee_idx - 1).map(|b| b.id)
                            };
                            let reviewer_bot_id = if *reviewer_idx == 0 {
                                None
                            } else {
                                state.bots.get(*reviewer_idx - 1).map(|b| b.id)
                            };
                            let status = KANBAN_STATUS_CYCLE.get(*status_idx).copied();
                            submitted = Some(EditKanbanSubmit {
                                task_id: *task_id,
                                title: t,
                                body: body.trim().to_owned(),
                                assignee_bot_id,
                                reviewer_bot_id,
                                status,
                            });
                        }
                    }
                    _ => {}
                }
            }
            if let Some(sub) = submitted {
                if state.demo_mode {
                    if let Some(t) = state.kanban_tasks.iter_mut().find(|t| t.id == sub.task_id) {
                        t.title = sub.title.clone();
                        t.body = sub.body;
                        t.assignee_bot_id = sub.assignee_bot_id;
                        t.reviewer_bot_id = sub.reviewer_bot_id;
                        if let Some(status) = sub.status {
                            t.status = status;
                        }
                    }
                    state.kanban_open_count = state
                        .kanban_tasks
                        .iter()
                        .filter(|t| t.status.is_open())
                        .count();
                    state.status_banner = Some(format!("Updated Kanban task `{}`", sub.title));
                } else if let Some(tx) = client_tx {
                    let _ = tx
                        .send(ClientFrame::UpdateKanbanTask {
                            task_id: sub.task_id,
                            status: sub.status,
                            assignee_bot_id: Some(sub.assignee_bot_id),
                            reviewer_bot_id: Some(sub.reviewer_bot_id),
                            title: Some(sub.title.clone()),
                            body: Some(sub.body),
                            comment: None,
                        })
                        .await;
                    state.status_banner = Some(format!("Updating `{}`…", sub.title));
                }
                state.modal = Modal::Kanban {
                    status_filter,
                    selected,
                    mode: KanbanModalMode::Browse,
                };
            }
        }
    }
}

/// Opens the per-board ship settings form (from the cache when known) and fetches the
/// stored settings from the daemon.
pub(super) async fn open_kanban_board_settings(
    board: String,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let settings = state
        .kanban_board_settings
        .get(&board)
        .cloned()
        .unwrap_or_else(|| hespa_proto::KanbanBoardSettings {
            board: board.clone(),
            ..Default::default()
        });
    let (status_filter, selected) = match &state.modal {
        Modal::Kanban {
            status_filter,
            selected,
            ..
        } => (*status_filter, *selected),
        _ => (None, 0),
    };
    state.modal = Modal::Kanban {
        status_filter,
        selected,
        mode: kanban_ship::board_settings_mode(&settings),
    };
    if !state.demo_mode
        && let Some(tx) = client_tx
    {
        let _ = tx.send(ClientFrame::GetKanbanBoardSettings { board }).await;
    }
}

/// Opens the read-only epic report view and requests a fresh digest (`None` = all boards).
pub(super) async fn open_epic_report(
    board: Option<String>,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let (status_filter, selected) = match &state.modal {
        Modal::Kanban {
            status_filter,
            selected,
            ..
        } => (*status_filter, *selected),
        _ => (None, 0),
    };
    if state.demo_mode {
        state.kanban_epic_report = Some(kanban_ship::local_epic_report(
            &state.kanban_tasks,
            board.as_deref(),
            chrono::Utc::now(),
        ));
        state.status_banner = Some("Epic report ready".to_owned());
    } else if let Some(tx) = client_tx {
        state.kanban_epic_report = None;
        let _ = tx
            .send(ClientFrame::GetEpicReport {
                board: board.clone(),
            })
            .await;
        state.status_banner = Some("Loading epic report…".to_owned());
    }
    state.modal = Modal::Kanban {
        status_filter,
        selected,
        mode: KanbanModalMode::EpicReport { board, scroll: 0 },
    };
}

/// Banner for `s` on a planned task: planned tasks are released by approving their plan.
const PLANNED_STATUS_HINT: &str =
    "Planned tasks wait for plan approval: A approve plan · X reject plan";

/// Opens the epic plans list (`/epic plans`, `P` on the board) and refreshes it.
pub(super) async fn open_kanban_plans(
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let status_filter = match &state.modal {
        Modal::Kanban { status_filter, .. } => *status_filter,
        _ => None,
    };
    state.modal = Modal::Kanban {
        status_filter,
        selected: 0,
        mode: KanbanModalMode::Plans { selected: 0 },
    };
    if !state.demo_mode
        && let Some(tx) = client_tx
    {
        let _ = tx.send(ClientFrame::ListKanbanPlans).await;
    }
}

/// Opens the reject form for `board`'s plan (feedback optional).
pub(super) fn open_reject_plan(board: String, back_to_plans: bool, state: &mut AppState) {
    let (status_filter, selected) = match &state.modal {
        Modal::Kanban {
            status_filter,
            selected,
            ..
        } => (*status_filter, *selected),
        _ => (None, 0),
    };
    state.modal = Modal::Kanban {
        status_filter,
        selected,
        mode: KanbanModalMode::RejectPlan {
            board,
            feedback: String::new(),
            back_to_plans,
        },
    };
}

/// `A` on the board: approves the banner plan when it waits for approval.
async fn approve_banner_plan(state: &mut AppState, client_tx: Option<&mpsc::Sender<ClientFrame>>) {
    match state.banner_kanban_plan().map(|p| p.board.clone()) {
        Some(board) => approve_kanban_plan(board, state, client_tx).await,
        None => state.status_banner = Some("No epic plan waiting for approval".to_owned()),
    }
}

/// Approves `board`'s pending plan (sends `ApproveKanbanPlan`, or applies it in `--demo`).
pub(super) async fn approve_kanban_plan(
    board: String,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    if let Some(plan) = state.kanban_plans.iter().find(|p| p.board == board)
        && plan.status != hespa_proto::KanbanPlanStatus::Pending
    {
        state.status_banner = Some(match plan.status {
            hespa_proto::KanbanPlanStatus::Drafting => {
                format!("Plan `{board}` is still being drafted; approve it once it is pending")
            }
            other => format!(
                "Plan `{board}` is already {}",
                kanban_ship::plan_status_label(other)
            ),
        });
        return;
    }
    if state.demo_mode {
        state.status_banner = Some(kanban_ship::demo_approve_plan(
            &mut state.kanban_plans,
            &mut state.kanban_tasks,
            &board,
            chrono::Utc::now(),
        ));
    } else if let Some(tx) = client_tx {
        let _ = tx
            .send(ClientFrame::ApproveKanbanPlan {
                board: board.clone(),
            })
            .await;
        state.status_banner = Some(format!("Approving plan `{board}`…"));
    }
}

/// Rejects `board`'s plan: feedback goes to the architect, `None` discards the plan.
pub(super) async fn reject_kanban_plan(
    board: String,
    feedback: Option<String>,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    if state.demo_mode {
        state.status_banner = Some(kanban_ship::demo_reject_plan(
            &mut state.kanban_plans,
            &mut state.kanban_tasks,
            &board,
            feedback,
            chrono::Utc::now(),
        ));
        state.kanban_open_count = state
            .kanban_tasks
            .iter()
            .filter(|t| t.status.is_open())
            .count();
    } else if let Some(tx) = client_tx {
        let banner = if feedback.is_some() {
            format!("Rejecting plan `{board}`; the architect re-plans…")
        } else {
            format!("Discarding plan `{board}`…")
        };
        let _ = tx
            .send(ClientFrame::RejectKanbanPlan { board, feedback })
            .await;
        state.status_banner = Some(banner);
    }
}

async fn handle_kanban_plans_key(
    status_filter: Option<KanbanStatus>,
    selected: usize,
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let boards: Vec<(String, bool)> = kanban_ship::sorted_plans(&state.kanban_plans)
        .into_iter()
        .map(|p| (p.board.clone(), p.status.is_open()))
        .collect();
    let clamped = selected.min(boards.len().saturating_sub(1));
    let set_sel = |state: &mut AppState, sel: usize| {
        state.modal = Modal::Kanban {
            status_filter,
            selected: 0,
            mode: KanbanModalMode::Plans { selected: sel },
        };
    };
    match key.code {
        KeyCode::Up | KeyCode::Char('k') => set_sel(state, clamped.saturating_sub(1)),
        KeyCode::Down | KeyCode::Char('j') => {
            set_sel(state, (clamped + 1).min(boards.len().saturating_sub(1)));
        }
        KeyCode::Char('a' | 'A' | 'y') => {
            if let Some((board, _)) = boards.get(clamped) {
                approve_kanban_plan(board.clone(), state, client_tx).await;
            }
        }
        KeyCode::Char('x' | 'X') => match boards.get(clamped) {
            Some((board, true)) => open_reject_plan(board.clone(), true, state),
            Some((board, false)) => {
                state.status_banner = Some(format!("Plan `{board}` is already decided"));
            }
            None => {}
        },
        KeyCode::Enter => {
            if let Some((board, _)) = boards.get(clamped) {
                state.kanban_board_filter = Some(board.clone());
                state.status_banner = Some(format!("Kanban board: {board}"));
                state.modal = Modal::Kanban {
                    status_filter,
                    selected: 0,
                    mode: KanbanModalMode::Browse,
                };
            }
        }
        KeyCode::Char('r') => {
            if !state.demo_mode
                && let Some(tx) = client_tx
            {
                let _ = tx.send(ClientFrame::ListKanbanPlans).await;
            }
            state.status_banner = Some("Refreshed epic plans".to_owned());
        }
        KeyCode::Char('q') => {
            state.modal = Modal::Kanban {
                status_filter,
                selected: 0,
                mode: KanbanModalMode::Browse,
            };
        }
        _ => {}
    }
}

async fn handle_board_settings_key(
    status_filter: Option<KanbanStatus>,
    selected: usize,
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let ship_len = KANBAN_SHIP_CHOICES.len();
    let tri_len = KANBAN_TRI_BOOL_CHOICES.len();
    let integrity_len = KANBAN_INTEGRITY_CHOICES.len();
    let mut submit = false;
    if let Modal::Kanban {
        mode:
            KanbanModalMode::BoardSettings {
                ship_idx,
                auto_merge_idx,
                draft_idx,
                labels,
                max_review_rounds,
                max_ci_fix_rounds,
                auto_approve_plan_idx,
                max_conflict_rounds,
                integrity_idx,
                field,
                ..
            },
        ..
    } = &mut state.modal
    {
        let cycle = |idx: &mut usize, len: usize, forward: bool| {
            *idx = if forward {
                (*idx + 1) % len
            } else {
                (*idx + len - 1) % len
            };
        };
        match key.code {
            KeyCode::Tab | KeyCode::Down => *field = (*field + 1) % BOARD_SETTINGS_FIELDS,
            KeyCode::BackTab | KeyCode::Up => {
                *field = (*field + BOARD_SETTINGS_FIELDS - 1) % BOARD_SETTINGS_FIELDS;
            }
            KeyCode::Left | KeyCode::Right => {
                let forward = key.code == KeyCode::Right;
                match *field {
                    0 => cycle(ship_idx, ship_len, forward),
                    1 => cycle(auto_merge_idx, tri_len, forward),
                    2 => cycle(draft_idx, tri_len, forward),
                    6 => cycle(auto_approve_plan_idx, tri_len, forward),
                    8 => cycle(integrity_idx, integrity_len, forward),
                    _ => {}
                }
            }
            KeyCode::Char(' ') if *field <= 2 || *field == 6 || *field == 8 => match *field {
                0 => cycle(ship_idx, ship_len, true),
                1 => cycle(auto_merge_idx, tri_len, true),
                2 => cycle(draft_idx, tri_len, true),
                8 => cycle(integrity_idx, integrity_len, true),
                _ => cycle(auto_approve_plan_idx, tri_len, true),
            },
            KeyCode::Backspace => match *field {
                3 => {
                    labels.pop();
                }
                4 => {
                    max_review_rounds.pop();
                }
                5 => {
                    max_ci_fix_rounds.pop();
                }
                7 => {
                    max_conflict_rounds.pop();
                }
                _ => {}
            },
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => match *field {
                3 => labels.push(c),
                4 if c.is_ascii_digit() => max_review_rounds.push(c),
                5 if c.is_ascii_digit() => max_ci_fix_rounds.push(c),
                7 if c.is_ascii_digit() => max_conflict_rounds.push(c),
                _ => {}
            },
            KeyCode::Enter => submit = true,
            _ => {}
        }
    }
    if !submit {
        return;
    }
    let Modal::Kanban { mode, .. } = &state.modal else {
        return;
    };
    match kanban_ship::board_settings_from_form(mode) {
        Some(Ok(settings)) => {
            let board = settings.board.clone();
            if state.demo_mode {
                state.kanban_board_settings.insert(board.clone(), settings);
                state.status_banner = Some(format!("Board `{board}` ship settings saved"));
            } else if let Some(tx) = client_tx {
                let _ = tx
                    .send(ClientFrame::SetKanbanBoardSettings { settings })
                    .await;
                state.status_banner = Some(format!("Saving board `{board}` ship settings…"));
            }
            state.modal = Modal::Kanban {
                status_filter,
                selected,
                mode: KanbanModalMode::Browse,
            };
        }
        Some(Err(err)) => state.status_banner = Some(err),
        None => {}
    }
}

/// Sends a ship-pipeline action for the task (approve / ship / recheck CI / merge), or applies it
/// locally in `--demo` mode. Unavailable actions only explain why in the status banner.
async fn run_kanban_ship_action(
    task_id: Uuid,
    action: KanbanShipAction,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let Some(task) = state.kanban_tasks.iter().find(|t| t.id == task_id) else {
        return;
    };
    let title = task.title.clone();
    let (allowed, why_not) = match action {
        KanbanShipAction::Approve => (
            kanban_ship::can_review(task),
            "Approve is only available in Review",
        ),
        KanbanShipAction::Ship => (
            kanban_ship::can_ship(task),
            "Ship needs an open task with a worktree that has no PR yet",
        ),
        KanbanShipAction::RecheckCi => (
            kanban_ship::can_recheck_ci(task),
            "Recheck CI is only available while awaiting CI",
        ),
        KanbanShipAction::Merge => (
            kanban_ship::can_merge(task),
            "Merge needs a shipped PR that is not queued or merged yet",
        ),
    };
    if !allowed {
        state.status_banner = Some(why_not.to_owned());
        return;
    }
    if state.demo_mode {
        let banner = kanban_ship::demo_apply_ship_action(
            &mut state.kanban_tasks,
            task_id,
            action,
            chrono::Utc::now(),
        );
        state.kanban_open_count = state
            .kanban_tasks
            .iter()
            .filter(|t| t.status.is_open())
            .count();
        state.status_banner = Some(banner);
        return;
    }
    let Some(tx) = client_tx else {
        return;
    };
    let (frame, banner) = match action {
        KanbanShipAction::Approve => (
            ClientFrame::KanbanReviewVerdict {
                task_id,
                verdict: hespa_proto::KanbanReviewVerdict::Approve,
                findings: Vec::new(),
                summary: None,
            },
            format!("Approved `{title}`"),
        ),
        KanbanShipAction::Ship => (
            ClientFrame::ShipKanbanTask { task_id },
            format!("Shipping `{title}`: pushing branch and opening PR…"),
        ),
        KanbanShipAction::RecheckCi => (
            ClientFrame::RecheckKanbanCi { task_id },
            format!("Rechecking CI for `{title}`…"),
        ),
        KanbanShipAction::Merge => (
            ClientFrame::MergeKanbanTask { task_id },
            format!("Queued `{title}` for merge"),
        ),
    };
    let _ = tx.send(frame).await;
    state.status_banner = Some(banner);
}

/// Sends a `changes` review verdict whose findings are the draft's non-empty lines.
async fn request_kanban_changes(
    task_id: Uuid,
    draft: &str,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let findings = kanban_ship::findings_from_input(draft);
    if findings.is_empty() {
        state.status_banner = Some("No findings entered".to_owned());
        return;
    }
    if state.demo_mode {
        let now = chrono::Utc::now();
        let body = findings
            .iter()
            .map(|f| format!("- {f}"))
            .collect::<Vec<_>>()
            .join("\n");
        let banner = state
            .kanban_tasks
            .iter_mut()
            .find(|t| t.id == task_id)
            .map(|t| kanban_ship::demo_request_changes(t, now));
        let list = state.kanban_comments.entry(task_id).or_default();
        let next_id = list.iter().map(|c| c.id).max().unwrap_or(0) + 1;
        list.push(KanbanComment {
            id: next_id,
            task_id,
            author: "reviewer".to_owned(),
            body: format!("Changes requested:\n{body}"),
            created_at: now,
        });
        state.kanban_open_count = state
            .kanban_tasks
            .iter()
            .filter(|t| t.status.is_open())
            .count();
        state.status_banner = banner;
    } else if let Some(tx) = client_tx {
        let count = findings.len();
        let _ = tx
            .send(ClientFrame::KanbanReviewVerdict {
                task_id,
                verdict: hespa_proto::KanbanReviewVerdict::Changes,
                findings,
                summary: None,
            })
            .await;
        state.status_banner = Some(format!(
            "Requested changes ({count} finding{})",
            if count == 1 { "" } else { "s" }
        ));
    }
}

async fn update_kanban_status(
    task_id: Uuid,
    title: &str,
    next: KanbanStatus,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    if state.demo_mode {
        if let Some(t) = state.kanban_tasks.iter_mut().find(|t| t.id == task_id) {
            t.status = next;
        }
        state.kanban_open_count = state
            .kanban_tasks
            .iter()
            .filter(|t| t.status.is_open())
            .count();
        state.status_banner = Some(format!("Kanban `{title}` → {}", next.as_str()));
    } else if let Some(tx) = client_tx {
        let _ = tx
            .send(ClientFrame::UpdateKanbanTask {
                task_id,
                status: Some(next),
                assignee_bot_id: None,
                reviewer_bot_id: None,
                title: None,
                body: None,
                comment: None,
            })
            .await;
    }
}

async fn delete_kanban_task(
    task_id: Uuid,
    title: &str,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    if state.demo_mode {
        state.kanban_tasks.retain(|t| t.id != task_id);
        state.kanban_comments.remove(&task_id);
        state.kanban_open_count = state
            .kanban_tasks
            .iter()
            .filter(|t| t.status.is_open())
            .count();
        state.status_banner = Some(format!("Deleted `{title}`"));
    } else if let Some(tx) = client_tx {
        let _ = tx.send(ClientFrame::DeleteKanbanTask { task_id }).await;
    }
}

async fn handle_hooks_modal_key(
    selected: usize,
    mode: HooksModalMode,
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    match mode {
        HooksModalMode::Browse => {
            let len = state.hooks.len();
            let clamped = if len == 0 { 0 } else { selected.min(len - 1) };
            match key.code {
                KeyCode::Up | KeyCode::Char('k') => {
                    state.modal = Modal::Hooks {
                        selected: clamped.saturating_sub(1),
                        mode: HooksModalMode::Browse,
                    };
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    let next = if clamped + 1 < len {
                        clamped + 1
                    } else {
                        clamped
                    };
                    state.modal = Modal::Hooks {
                        selected: next,
                        mode: HooksModalMode::Browse,
                    };
                }
                KeyCode::Char('n') => {
                    state.modal = Modal::Hooks {
                        selected: clamped,
                        mode: HooksModalMode::Create {
                            name: String::new(),
                            is_webhook: false,
                            command_or_url: String::new(),
                            secret_env: String::new(),
                            events: vec![HookEvent::TurnEnd],
                            event_cursor: 0,
                            field: 0,
                            fail_open: false,
                        },
                    };
                }
                KeyCode::Char(' ') => {
                    if let Some(mut hook) = state.hooks.get(clamped).cloned() {
                        hook.enabled = !hook.enabled;
                        let state_lbl = if hook.enabled { "enabled" } else { "paused" };
                        let name = hook.name.clone();
                        if state.demo_mode {
                            if let Some(existing) = state.hooks.iter_mut().find(|h| h.id == hook.id)
                            {
                                existing.enabled = hook.enabled;
                            }
                            state.status_banner = Some(format!("Hook `{name}` {state_lbl}"));
                        } else if let Some(tx) = client_tx {
                            let _ = tx.send(ClientFrame::UpsertHook { hook }).await;
                            state.status_banner = Some(format!("Hook `{name}` {state_lbl}"));
                        }
                    }
                }
                KeyCode::Char('t') => {
                    if let Some(hook) = state.hooks.get(clamped).cloned() {
                        if state.demo_mode {
                            let detail = "dry-run succeeded (0ms)".to_owned();
                            state.last_hook_test = Some((hook.id.clone(), true, detail.clone()));
                            state.status_banner = Some(format!("Hook `{}` ok: {detail}", hook.id));
                        } else if let Some(tx) = client_tx {
                            let _ = tx
                                .send(ClientFrame::TestHook {
                                    id: hook.id.clone(),
                                })
                                .await;
                            state.status_banner = Some(format!("Testing hook `{}`…", hook.name));
                        }
                    }
                }
                KeyCode::Char('x') | KeyCode::Delete => {
                    if let Some(hook) = state.hooks.get(clamped).cloned() {
                        if state.demo_mode {
                            state.hooks.retain(|h| h.id != hook.id);
                            state.hooks_count = state.hooks.len();
                            state.status_banner = Some(format!("Deleted hook `{}`", hook.name));
                        } else if let Some(tx) = client_tx {
                            let _ = tx.send(ClientFrame::DeleteHook { id: hook.id }).await;
                        }
                    }
                }
                KeyCode::Char('r') => {
                    if let Some(tx) = client_tx {
                        let _ = tx.send(ClientFrame::ListHooks).await;
                    }
                    state.status_banner = Some("Refreshed hooks".to_owned());
                }
                _ => {}
            }
        }
        HooksModalMode::Create { .. } => {
            let mut submitted: Option<HookConfig> = None;
            if let Modal::Hooks {
                mode:
                    HooksModalMode::Create {
                        name,
                        is_webhook,
                        command_or_url,
                        secret_env,
                        events,
                        event_cursor,
                        field,
                        fail_open,
                    },
                ..
            } = &mut state.modal
            {
                // Field 3 is `Secret Env` for webhooks and `On hook error` for shell hooks.
                match key.code {
                    KeyCode::Tab | KeyCode::Down => {
                        *field = (*field + 1) % 5;
                    }
                    KeyCode::BackTab | KeyCode::Up => {
                        *field = (*field + 4) % 5;
                    }
                    KeyCode::Left => match *field {
                        1 => *is_webhook = !*is_webhook,
                        3 if !*is_webhook => *fail_open = !*fail_open,
                        4 => {
                            *event_cursor =
                                (*event_cursor + HookEvent::ALL.len() - 1) % HookEvent::ALL.len();
                        }
                        _ => {}
                    },
                    KeyCode::Right => match *field {
                        1 => *is_webhook = !*is_webhook,
                        3 if !*is_webhook => *fail_open = !*fail_open,
                        4 => *event_cursor = (*event_cursor + 1) % HookEvent::ALL.len(),
                        _ => {}
                    },
                    KeyCode::Char(' ') if *field == 1 => {
                        *is_webhook = !*is_webhook;
                    }
                    KeyCode::Char(' ') if *field == 3 && !*is_webhook => {
                        *fail_open = !*fail_open;
                    }
                    KeyCode::Char(' ') if *field == 4 => {
                        if let Some(&ev) = HookEvent::ALL.get(*event_cursor) {
                            if let Some(pos) = events.iter().position(|e| *e == ev) {
                                events.remove(pos);
                            } else {
                                events.push(ev);
                            }
                        }
                    }
                    KeyCode::Enter => {
                        let n = name.trim().to_owned();
                        let target = command_or_url.trim().to_owned();
                        if !n.is_empty() && !target.is_empty() {
                            let evs = if events.is_empty() {
                                vec![HookEvent::TurnEnd]
                            } else {
                                events.clone()
                            };
                            let action = if *is_webhook {
                                let sec = {
                                    let s = secret_env.trim();
                                    (!s.is_empty()).then(|| s.to_owned())
                                };
                                HookAction::Webhook {
                                    url: target,
                                    secret_env: sec,
                                    timeout_secs: DEFAULT_HOOK_TIMEOUT_SECS,
                                }
                            } else {
                                HookAction::Shell {
                                    fail_open: *fail_open,
                                    command: target,
                                    timeout_secs: DEFAULT_HOOK_TIMEOUT_SECS,
                                }
                            };
                            let id = slugify_folder(&n);
                            submitted = Some(HookConfig {
                                id,
                                name: n,
                                enabled: true,
                                events: evs,
                                action,
                            });
                        }
                    }
                    KeyCode::Backspace => match *field {
                        0 => {
                            name.pop();
                        }
                        2 => {
                            command_or_url.pop();
                        }
                        3 if *is_webhook => {
                            secret_env.pop();
                        }
                        _ => {}
                    },
                    KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                        match *field {
                            0 => name.push(c),
                            2 => command_or_url.push(c),
                            3 if *is_webhook => secret_env.push(c),
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }

            if let Some(hook) = submitted {
                let label = hook.name.clone();
                if state.demo_mode {
                    if let Some(existing) = state.hooks.iter_mut().find(|h| h.id == hook.id) {
                        *existing = hook;
                    } else {
                        state.hooks.push(hook);
                    }
                    state.hooks_count = state.hooks.len();
                    state.status_banner = Some(format!("Saved hook `{label}`"));
                } else if let Some(tx) = client_tx {
                    let _ = tx.send(ClientFrame::UpsertHook { hook }).await;
                    state.status_banner = Some(format!("Saving hook `{label}`…"));
                }
                state.modal = Modal::Hooks {
                    selected: 0,
                    mode: HooksModalMode::Browse,
                };
            }
        }
    }
}
