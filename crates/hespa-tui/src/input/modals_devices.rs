//! Keyboard and action handlers for `Modal::Devices`: signed-in Web PWA devices,
//! QR pairing (`/pair`), and test notifications (`/devices`).

use crossterm::event::{KeyCode, KeyEvent};
use hespa_proto::ClientFrame;
use tokio::sync::mpsc;

use crate::app::{AppState, DevicesAction, Modal};

/// Opens the Devices dialog and asks the daemon for the current device list.
pub(super) async fn open_devices(
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    state.open_devices_modal();
    if !state.demo_mode
        && let Some(tx) = client_tx
    {
        let _ = tx.send(ClientFrame::ListWebSessions).await;
    }
}

/// `/pair`: opens the Devices dialog and creates a fresh one-time pairing code.
pub(super) async fn open_pairing(
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    open_devices(state, client_tx).await;
    run_devices_action(DevicesAction::Pair, state, client_tx).await;
}

/// Executes one Devices action (keyboard or mouse).
pub(super) async fn run_devices_action(
    action: DevicesAction,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    // Signing out asks for a second press of the same key for the same target.
    let target = match action {
        DevicesAction::Revoke => state.selected_web_session().map(|d| d.id.clone()),
        DevicesAction::RevokeAll => (!state.web_sessions.is_empty()).then(|| "all".to_owned()),
        _ => None,
    };
    let armed = state.devices_revoke_armed.take();
    match (action, target) {
        (DevicesAction::Revoke, None) => {
            state.status_banner = Some("No device selected".to_owned());
            return;
        }
        (DevicesAction::RevokeAll, None) => {
            state.status_banner = Some("No signed-in devices".to_owned());
            return;
        }
        (DevicesAction::Revoke | DevicesAction::RevokeAll, Some(target))
            if armed.as_deref() != Some(target.as_str()) =>
        {
            state.status_banner = Some(if action == DevicesAction::RevokeAll {
                format!(
                    "Press A again to sign out all {} device(s)",
                    state.web_sessions.len()
                )
            } else {
                let label = state
                    .selected_web_session()
                    .map(|d| d.label.clone())
                    .unwrap_or_default();
                format!("Press d again to sign out {label}")
            });
            state.devices_revoke_armed = Some(target);
            return;
        }
        _ => {}
    }
    if state.demo_mode {
        state.apply_demo_devices_action(action);
        return;
    }
    let frame = match action {
        DevicesAction::Pair => {
            state.status_banner = Some("Creating a pairing code…".to_owned());
            ClientFrame::CreatePairing { ttl_secs: None }
        }
        DevicesAction::Revoke => {
            let Some((id, label)) = state
                .selected_web_session()
                .map(|d| (d.id.clone(), d.label.clone()))
            else {
                state.status_banner = Some("No device selected".to_owned());
                return;
            };
            state.status_banner = Some(format!("Signing out {label}…"));
            ClientFrame::RevokeWebSession { id }
        }
        DevicesAction::RevokeAll => {
            state.status_banner = Some("Signing out every device…".to_owned());
            ClientFrame::RevokeWebSession {
                id: "all".to_owned(),
            }
        }
        DevicesAction::Test => {
            state.status_banner = Some(format!(
                "Sending a {} test notification…",
                state.test_notify_priority.as_str()
            ));
            ClientFrame::SendTestNotification {
                priority: Some(state.test_notify_priority),
            }
        }
        DevicesAction::Refresh => ClientFrame::ListWebSessions,
    };
    if let Some(tx) = client_tx {
        let _ = tx.send(frame).await;
    }
}

/// Keyboard handler for `Modal::Devices` (Esc is handled by the shared modal dispatcher).
pub(super) async fn handle_devices_modal_key(
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let len = state.web_sessions.len();
    match key.code {
        KeyCode::Up | KeyCode::Char('k') => {
            state.devices_revoke_armed = None;
            if let Modal::Devices { selected } = &mut state.modal {
                *selected = selected.saturating_sub(1);
            }
        }
        KeyCode::Down | KeyCode::Char('j') => {
            state.devices_revoke_armed = None;
            if let Modal::Devices { selected } = &mut state.modal {
                *selected = (*selected + 1).min(len.saturating_sub(1));
            }
        }
        KeyCode::Char('p') => run_devices_action(DevicesAction::Pair, state, client_tx).await,
        KeyCode::Char('d') | KeyCode::Delete | KeyCode::Backspace => {
            run_devices_action(DevicesAction::Revoke, state, client_tx).await;
        }
        KeyCode::Char('A') => run_devices_action(DevicesAction::RevokeAll, state, client_tx).await,
        KeyCode::Char('t') => run_devices_action(DevicesAction::Test, state, client_tx).await,
        KeyCode::Char('u') => state.cycle_test_notify_priority(),
        KeyCode::Char('r') => run_devices_action(DevicesAction::Refresh, state, client_tx).await,
        KeyCode::Char('q') => state.modal = Modal::None,
        _ => {}
    }
}
