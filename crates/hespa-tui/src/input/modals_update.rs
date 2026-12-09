//! Keyboard and action handlers for the self-update UI: `Modal::Updates`,
//! the one-time `Modal::WhatsNew` notice, `/update`, and the version-mismatch notice.

use crossterm::event::{KeyCode, KeyEvent};
use hespa_proto::{ClientFrame, UpdatePhase};
use tokio::sync::mpsc;

use super::actions::copy_to_clipboard;
use crate::app::{AppState, Modal, UpdateAction, phase_is_updating};

/// Opens the Updates modal with the first action selected (no automatic check).
fn show_updates_modal(state: &mut AppState) {
    state.modal = Modal::Updates {
        selected: 0,
        scroll: 0,
    };
    state.trigger_modal_scrim();
}

/// Opens the Updates modal and, like the Web PWA, triggers a first check when the
/// daemon has never checked yet (`last_checked_at` is `None`, phase not Disabled/Checking).
pub(super) async fn open_updates(
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    show_updates_modal(state);
    let never_checked = state.update_status.as_ref().is_some_and(|s| {
        s.last_checked_at.is_none()
            && !matches!(s.phase, UpdatePhase::Disabled | UpdatePhase::Checking)
    });
    if never_checked && !state.demo_mode {
        run_update_action(UpdateAction::CheckAgain, state, client_tx).await;
    }
}

/// Handles `/update [check|now]`.
pub(super) async fn run_update_slash(
    arg: &str,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    match arg.trim().to_ascii_lowercase().as_str() {
        "check" => {
            show_updates_modal(state);
            run_update_action(UpdateAction::CheckAgain, state, client_tx).await;
        }
        "now" | "apply" | "install" => {
            if state.update_actions().contains(&UpdateAction::UpdateNow) {
                run_update_action(UpdateAction::UpdateNow, state, client_tx).await;
            } else {
                open_updates(state, client_tx).await;
                state.status_banner = Some("No update ready to install".to_owned());
            }
        }
        _ => open_updates(state, client_tx).await,
    }
}

/// Executes one Updates modal action (keyboard, mouse, or `/update` shortcut).
pub(super) async fn run_update_action(
    action: UpdateAction,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    match action {
        UpdateAction::CopyCommand => {
            let cmd = state
                .update_status
                .as_ref()
                .and_then(|s| s.manual_command.clone());
            match cmd {
                Some(cmd) if !cmd.trim().is_empty() => {
                    copy_to_clipboard(&cmd);
                    state.status_banner = Some(format!("Copied `{cmd}`"));
                }
                _ => state.status_banner = Some("No update command to copy".to_owned()),
            }
        }
        UpdateAction::DismissNotice => {
            if state.dismiss_version_notice() {
                state.status_banner = Some("Version notice dismissed".to_owned());
            }
        }
        UpdateAction::UpdateNow | UpdateAction::CheckAgain | UpdateAction::ToggleAuto
            if state.demo_mode =>
        {
            state.apply_demo_update_action(action);
        }
        UpdateAction::UpdateNow => {
            if let Some(tx) = client_tx {
                let _ = tx.send(ClientFrame::ApplyUpdate).await;
            }
            state.status_banner =
                Some("Updating — the daemon restarts once agents are idle".to_owned());
        }
        UpdateAction::CheckAgain => {
            let busy = state
                .update_status
                .as_ref()
                .is_some_and(|s| phase_is_updating(s.phase) || s.phase == UpdatePhase::Checking);
            if busy {
                state.status_banner = Some("Update check already in progress".to_owned());
                return;
            }
            if let Some(tx) = client_tx {
                let _ = tx.send(ClientFrame::CheckForUpdate).await;
            }
            state.status_banner = Some("Checking for updates…".to_owned());
        }
        UpdateAction::ToggleAuto => {
            let enabled = !state.update_status.as_ref().is_some_and(|s| s.auto_update);
            if let Some(tx) = client_tx {
                let _ = tx.send(ClientFrame::SetAutoUpdate { enabled }).await;
            }
            // Optimistic local flip; the daemon confirms with a fresh `UpdateStatus`.
            if let Some(status) = state.update_status.as_mut() {
                status.auto_update = enabled;
            }
            state.status_banner = Some(format!(
                "Automatic updates {}",
                if enabled { "enabled" } else { "disabled" }
            ));
        }
    }
    clamp_update_selection(state);
}

/// Closes the "What's new" notice and acknowledges it to the daemon.
pub(super) async fn dismiss_whats_new(
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    if state.ack_whats_new_local()
        && let Some(tx) = client_tx
    {
        let _ = tx.send(ClientFrame::AckUpdateNotes).await;
    }
}

fn clamp_update_selection(state: &mut AppState) {
    let len = state.update_actions().len();
    if let Modal::Updates { selected, .. } = &mut state.modal {
        *selected = (*selected).min(len.saturating_sub(1));
    }
}

fn scroll_notes(state: &mut AppState, delta: i32) {
    let max = state.last_update_notes_max_scroll.get();
    let apply = |scroll: &mut u16| {
        *scroll = if delta < 0 {
            scroll.saturating_sub(delta.unsigned_abs() as u16)
        } else {
            scroll.saturating_add(delta as u16).min(max)
        };
    };
    match &mut state.modal {
        Modal::Updates { scroll, .. } | Modal::WhatsNew { scroll } => apply(scroll),
        _ => {}
    }
}

/// Mouse-wheel scrolling of release notes inside the update modals.
pub(super) fn scroll_update_notes(state: &mut AppState, scroll_up: bool) {
    scroll_notes(state, if scroll_up { -3 } else { 3 });
}

/// Keyboard handler for `Modal::Updates` (Esc is handled by the shared modal dispatcher).
pub(super) async fn handle_updates_modal_key(
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let actions = state.update_actions();
    let selected = match state.modal {
        Modal::Updates { selected, .. } => selected.min(actions.len().saturating_sub(1)),
        _ => return,
    };
    let shortcut = |c: char| {
        actions
            .iter()
            .copied()
            .find(|a| a.shortcut().starts_with(c))
    };
    match key.code {
        KeyCode::Up | KeyCode::Char('k') => {
            if let Modal::Updates { selected: sel, .. } = &mut state.modal {
                *sel = selected.saturating_sub(1);
            }
        }
        KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => {
            if let Modal::Updates { selected: sel, .. } = &mut state.modal {
                *sel = (selected + 1).min(actions.len().saturating_sub(1));
            }
        }
        KeyCode::PageUp => scroll_notes(state, -8),
        KeyCode::PageDown | KeyCode::Char(' ') => scroll_notes(state, 8),
        KeyCode::Enter => {
            if let Some(action) = actions.get(selected).copied() {
                run_update_action(action, state, client_tx).await;
            }
        }
        KeyCode::Char('q') => state.modal = Modal::None,
        KeyCode::Char(c) => {
            if let Some(action) = shortcut(c.to_ascii_lowercase()) {
                if let Some(idx) = actions.iter().position(|a| *a == action)
                    && let Modal::Updates { selected: sel, .. } = &mut state.modal
                {
                    *sel = idx;
                }
                run_update_action(action, state, client_tx).await;
            }
        }
        _ => {}
    }
}

/// Keyboard handler for the one-time `Modal::WhatsNew` notice.
pub(super) async fn handle_whats_new_key(
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    match key.code {
        KeyCode::Up | KeyCode::Char('k') => scroll_notes(state, -1),
        KeyCode::Down | KeyCode::Char('j') => scroll_notes(state, 1),
        KeyCode::PageUp => scroll_notes(state, -8),
        KeyCode::PageDown | KeyCode::Char(' ') => scroll_notes(state, 8),
        KeyCode::Enter | KeyCode::Esc | KeyCode::Char('q') => {
            dismiss_whats_new(state, client_tx).await;
        }
        _ => {}
    }
}
