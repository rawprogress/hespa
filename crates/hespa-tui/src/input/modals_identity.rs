//! `/identity` command and keyboard handler for `Modal::Identities`.

use crossterm::event::{KeyCode, KeyEvent};
use hespa_proto::ClientFrame;
use tokio::sync::mpsc;

use crate::app::identity::{IdentityCommand, parse_identity_arg};
use crate::app::{AppState, Modal};

/// Runs `/identity [link …|unlink …]` (empty = open the dialog).
pub(super) async fn run_identity_command(
    arg: &str,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let cmd = match parse_identity_arg(arg) {
        Ok(cmd) => cmd,
        Err(msg) => {
            state.status_banner = Some(msg);
            return;
        }
    };
    match cmd {
        IdentityCommand::Open => {
            state.open_identities();
            state.trigger_modal_scrim();
            if let Some(tx) = client_tx {
                let _ = tx.send(ClientFrame::ListIdentityLinks).await;
            }
        }
        IdentityCommand::Link(identities) => {
            let names: Vec<String> = identities.iter().map(ToString::to_string).collect();
            if let Some(tx) = client_tx {
                let _ = tx.send(ClientFrame::LinkIdentities { identities }).await;
                state.status_banner = Some(format!("Linking {}", names.join(" ↔ ")));
            } else {
                state.status_banner = Some(match state.demo_link_identities(&identities) {
                    Ok(()) => format!("Linked {}", names.join(" ↔ ")),
                    Err(err) => err,
                });
            }
        }
        IdentityCommand::Unlink(identity) => unlink(identity, state, client_tx).await,
    }
}

async fn unlink(
    identity: hespa_proto::IdentityRef,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let name = identity.to_string();
    if let Some(tx) = client_tx {
        let _ = tx.send(ClientFrame::UnlinkIdentity { identity }).await;
        state.status_banner = Some(format!("Unlinking {name}"));
    } else if state.demo_unlink_identity(&identity) {
        state.status_banner = Some(format!("Unlinked {name}"));
    } else {
        state.status_banner = Some(format!("{name} is not linked"));
    }
}

/// Keyboard handler for `Modal::Identities` (Esc is handled by the shared dispatcher).
pub(super) async fn handle_identities_modal_key(
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let len = state.identity_rows().len();
    match key.code {
        KeyCode::Up | KeyCode::Char('k') => {
            if let Modal::Identities { selected } = &mut state.modal {
                *selected = selected.saturating_sub(1);
            }
        }
        KeyCode::Down | KeyCode::Char('j') => {
            if let Modal::Identities { selected } = &mut state.modal {
                *selected = (*selected + 1).min(len.saturating_sub(1));
            }
        }
        KeyCode::Char('u' | 'd') | KeyCode::Delete | KeyCode::Backspace => {
            if let Some(identity) = state.selected_identity() {
                unlink(identity, state, client_tx).await;
            }
        }
        KeyCode::Char('r') => {
            if let Some(tx) = client_tx {
                let _ = tx.send(ClientFrame::ListIdentityLinks).await;
            }
        }
        KeyCode::Char('q') | KeyCode::Enter => state.modal = Modal::None,
        _ => {}
    }
}
