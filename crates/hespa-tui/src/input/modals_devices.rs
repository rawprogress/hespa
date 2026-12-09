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
    if action != DevicesAction::RevokeAll {
        state.devices_revoke_all_armed = false;
    }
    if action == DevicesAction::RevokeAll && !state.devices_revoke_all_armed {
        if state.web_sessions.is_empty() {
            state.status_banner = Some("No signed-in devices".to_owned());
        } else {
            state.devices_revoke_all_armed = true;
            state.status_banner = Some(format!(
                "Press A again to sign out all {} device(s)",
                state.web_sessions.len()
            ));
        }
        return;
    }
    if state.demo_mode {
        state.devices_revoke_all_armed = false;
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
            state.devices_revoke_all_armed = false;
            state.status_banner = Some("Signing out every device…".to_owned());
            ClientFrame::RevokeWebSession {
                id: "all".to_owned(),
            }
        }
        DevicesAction::Test => {
            state.status_banner = Some("Sending a test notification…".to_owned());
            ClientFrame::SendTestNotification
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
            if let Modal::Devices { selected } = &mut state.modal {
                *selected = selected.saturating_sub(1);
            }
        }
        KeyCode::Down | KeyCode::Char('j') => {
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
        KeyCode::Char('r') => run_devices_action(DevicesAction::Refresh, state, client_tx).await,
        KeyCode::Char('q') => state.modal = Modal::None,
        _ => {}
    }
}
