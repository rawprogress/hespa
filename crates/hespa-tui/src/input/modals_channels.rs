//! Keyboard handlers for `Modal::Channels`: live status of the channel bridges
//! (`/channels`).

use crossterm::event::{KeyCode, KeyEvent};
use hespa_proto::ClientFrame;
use tokio::sync::mpsc;

use crate::app::{AppState, Modal};

/// Opens the Channels dialog and asks the daemon for the current channel statuses.
pub(super) async fn open_channels(
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    state.open_channels_modal();
    refresh_channels(state, client_tx).await;
}

async fn refresh_channels(state: &mut AppState, client_tx: Option<&mpsc::Sender<ClientFrame>>) {
    if state.demo_mode {
        return;
    }
    if let Some(tx) = client_tx {
        let _ = tx.send(ClientFrame::ListChannels).await;
    }
}

/// Keyboard handler for `Modal::Channels` (Esc is handled by the shared modal dispatcher).
pub(super) async fn handle_channels_modal_key(
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let len = state.channel_statuses.len();
    match key.code {
        KeyCode::Up | KeyCode::Char('k') => {
            if let Modal::Channels { selected } = &mut state.modal {
                *selected = selected.saturating_sub(1);
            }
        }
        KeyCode::Down | KeyCode::Char('j') => {
            if let Modal::Channels { selected } = &mut state.modal {
                *selected = (*selected + 1).min(len.saturating_sub(1));
            }
        }
        KeyCode::Char('r') => {
            refresh_channels(state, client_tx).await;
            state.status_banner = Some(if state.demo_mode {
                "Demo: channel status refreshed".to_owned()
            } else {
                "Refreshing channel status…".to_owned()
            });
        }
        KeyCode::Char('p') => super::actions::open_pairing_requests(state, client_tx).await,
        KeyCode::Char('q') => state.modal = Modal::None,
        _ => {}
    }
}
