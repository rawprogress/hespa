//! Modal keyboard handlers for Hespa v0.4 overlays: Multi-Agent Kanban Board and Event-Hooks.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use hespa_proto::{
    ClientFrame, DEFAULT_HOOK_TIMEOUT_SECS, DEFAULT_KANBAN_MAX_RETRIES, HookAction, HookConfig,
    HookEvent, KanbanComment, KanbanStatus, KanbanTask, KanbanWorkspaceMode,
};
use tokio::sync::mpsc;
use uuid::Uuid;

use super::actions::{slugify_folder, unsubscribe_if_leaving};
use crate::app::{AppState, HooksModalMode, KanbanDetailInputMode, KanbanModalMode, Modal};

const KANBAN_FILTER_CYCLE: &[Option<KanbanStatus>] = &[
    None,
    Some(KanbanStatus::Todo),
    Some(KanbanStatus::Ready),
    Some(KanbanStatus::Running),
    Some(KanbanStatus::Review),
    Some(KanbanStatus::Blocked),
    Some(KanbanStatus::Done),
];

const KANBAN_STATUS_CYCLE: &[KanbanStatus] = &[
    KanbanStatus::Todo,
    KanbanStatus::Ready,
    KanbanStatus::Running,
    KanbanStatus::Review,
    KanbanStatus::Blocked,
    KanbanStatus::Done,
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

/// Moves Kanban selection horizontally between columns (`Todo` ↔ `Ready` ↔ `Running` ↔ `Review` ↔ `Done`)
/// in 5-column `All` mode, keeping vertical row index clamped to the target column's length.
fn kanban_move_horizontal(state: &AppState, selected: usize, dir: isize) -> usize {
    let tasks = state.visible_kanban_tasks(None);
    if tasks.is_empty() {
        return 0;
    }
    let clamped = selected.min(tasks.len() - 1);
    let mut cols: [Vec<usize>; 5] = Default::default();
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
        ((cur_col + 1)..5).find(|&c| !cols[c].is_empty())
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
    let status_idx = KANBAN_STATUS_CYCLE
        .iter()
        .position(|s| *s == task.status)
        .unwrap_or(0);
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
                KeyCode::Char(d @ '1'..='7') => {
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
                            field: 0,
                        },
                    };
                }
                KeyCode::Char('s') => {
                    if let Some((task_id, cur_status, title)) = tasks_snap.get(clamped).cloned() {
                        let next = next_kanban_status(cur_status);
                        update_kanban_status(task_id, &title, next, state, client_tx).await;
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
                    KeyCode::Enter if key.modifiers.contains(KeyModifiers::SHIFT) => {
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
                    KeyCode::Char('s') => {
                        if let Some(task) = state.kanban_tasks.iter().find(|t| t.id == task_id) {
                            let next = next_kanban_status(task.status);
                            let title = task.title.clone();
                            update_kanban_status(task_id, &title, next, state, client_tx).await;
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
            let bot_choices_len = state.bots.len() + 1;
            let mut launch: Option<(String, Option<Uuid>, Option<Uuid>)> = None;
            if let Modal::Kanban {
                mode:
                    KanbanModalMode::PlanEpic {
                        spec,
                        coder_idx,
                        reviewer_idx,
                        field,
                    },
                ..
            } = &mut state.modal
            {
                match key.code {
                    KeyCode::Tab | KeyCode::Down => *field = (*field + 1) % 3,
                    KeyCode::BackTab | KeyCode::Up => *field = (*field + 2) % 3,
                    KeyCode::Left => match *field {
                        1 => *coder_idx = (*coder_idx + bot_choices_len - 1) % bot_choices_len,
                        2 => {
                            *reviewer_idx = (*reviewer_idx + bot_choices_len - 1) % bot_choices_len;
                        }
                        _ => {}
                    },
                    KeyCode::Right | KeyCode::Char(' ') if matches!(*field, 1 | 2) => {
                        match *field {
                            1 => *coder_idx = (*coder_idx + 1) % bot_choices_len,
                            2 => *reviewer_idx = (*reviewer_idx + 1) % bot_choices_len,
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
                            launch = Some((s, coder, reviewer));
                        }
                    }
                    _ => {}
                }
            }
            if let Some((spec, coder_bot_id, reviewer_bot_id)) = launch {
                if let Some(bot_id) = state.active_bot().map(|b| b.id) {
                    if state.demo_mode {
                        state.status_banner = Some(format!("Epic DAG planner started: `{spec}`"));
                    } else if let Some(tx) = client_tx {
                        let _ = tx
                            .send(ClientFrame::PlanEpic {
                                bot_id,
                                coder_bot_id,
                                reviewer_bot_id,
                                board: Some(state.active_kanban_target_board()),
                                spec,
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
        KanbanModalMode::Edit { .. } => {
            struct EditKanbanSubmit {
                task_id: Uuid,
                title: String,
                body: String,
                assignee_bot_id: Option<Uuid>,
                reviewer_bot_id: Option<Uuid>,
                status: KanbanStatus,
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
                            let status = KANBAN_STATUS_CYCLE
                                .get(*status_idx)
                                .copied()
                                .unwrap_or(KanbanStatus::Todo);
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
                        t.status = sub.status;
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
                            status: Some(sub.status),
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
                    },
                ..
            } = &mut state.modal
            {
                let next_field = |cur: usize, webhook: bool| -> usize {
                    let mut n = (cur + 1) % 5;
                    if n == 3 && !webhook {
                        n = 4;
                    }
                    n
                };
                let prev_field = |cur: usize, webhook: bool| -> usize {
                    let mut n = (cur + 4) % 5;
                    if n == 3 && !webhook {
                        n = 2;
                    }
                    n
                };

                match key.code {
                    KeyCode::Tab | KeyCode::Down => {
                        *field = next_field(*field, *is_webhook);
                    }
                    KeyCode::BackTab | KeyCode::Up => {
                        *field = prev_field(*field, *is_webhook);
                    }
                    KeyCode::Left => match *field {
                        1 => *is_webhook = !*is_webhook,
                        4 => {
                            *event_cursor =
                                (*event_cursor + HookEvent::ALL.len() - 1) % HookEvent::ALL.len();
                        }
                        _ => {}
                    },
                    KeyCode::Right => match *field {
                        1 => *is_webhook = !*is_webhook,
                        4 => *event_cursor = (*event_cursor + 1) % HookEvent::ALL.len(),
                        _ => {}
                    },
                    KeyCode::Char(' ') if *field == 1 => {
                        *is_webhook = !*is_webhook;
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
