//! Keyboard handlers for `Modal::Hub` (`/hub`): `@bot@host` requests, peers, bridge
//! claims and peer tokens; plus composer `@bot@host` routing.

use crossterm::event::{KeyCode, KeyEvent};
use hespa_proto::{ClientFrame, HubTarget, PeerScope};
use tokio::sync::mpsc;

use crate::app::{AppState, HubModalMode, HubRow, Modal};

/// Opens the Hub dialog and asks the daemon (and its peers) for a fresh overview.
pub(super) async fn open_hub(state: &mut AppState, client_tx: Option<&mpsc::Sender<ClientFrame>>) {
    state.open_hub_modal();
    refresh(state, client_tx).await;
}

async fn refresh(state: &mut AppState, client_tx: Option<&mpsc::Sender<ClientFrame>>) {
    if state.demo_mode {
        return;
    }
    if let Some(tx) = client_tx {
        state.status_banner = Some("Asking the hub's peers…".to_owned());
        let _ = tx
            .send(ClientFrame::HubOverview {
                include_remote: true,
            })
            .await;
    }
}

/// `/hub [bot@host text]`: opens the dialog, or sends right away when an address and a
/// message are given.
pub(super) async fn run_hub_slash(
    arg: &str,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let arg = arg.trim();
    if arg.is_empty() {
        open_hub(state, client_tx).await;
        return;
    }
    let (head, body) = arg.split_once(char::is_whitespace).unwrap_or((arg, ""));
    match HubTarget::parse(head) {
        Some(target) if !body.trim().is_empty() => {
            send_hub(target, body.trim().to_owned(), state, client_tx).await;
        }
        Some(_) => state.status_banner = Some("Usage: /hub bot@host <message>".to_owned()),
        None => {
            state.status_banner = Some(format!(
                "`{head}` is not a hub address; use /hub bot@host <message>"
            ));
        }
    }
}

/// Sends `text` to `target` through the hub; the reply lands in `/hub` and a banner.
pub(super) async fn send_hub(
    target: HubTarget,
    text: String,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    if state.demo_mode {
        state.apply_demo_hub_send(&target, &text);
        return;
    }
    if let Some(tx) = client_tx {
        state.status_banner = Some(format!("Sending to @{target}…"));
        let _ = tx
            .send(ClientFrame::HubSend {
                target: target.to_string(),
                text,
                origin: None,
            })
            .await;
    }
}

async fn create_token(
    name: String,
    message: bool,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let mut scopes = vec![PeerScope::Read];
    if message {
        scopes.push(PeerScope::Message);
    }
    if state.demo_mode {
        state.apply_demo_peer_token(&name, scopes);
        return;
    }
    if let Some(tx) = client_tx {
        let _ = tx.send(ClientFrame::CreatePeerToken { name, scopes }).await;
    }
}

async fn revoke_selected_token(
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let Some((id, name)) = state
        .selected_peer_token()
        .map(|t| (t.id.clone(), t.name.clone()))
    else {
        state.status_banner = Some("Select a peer token to revoke".to_owned());
        return;
    };
    if state.hub_revoke_armed.as_deref() != Some(id.as_str()) {
        state.status_banner = Some(format!("Press d again to revoke the token for {name}"));
        state.hub_revoke_armed = Some(id);
        return;
    }
    state.hub_revoke_armed = None;
    if state.demo_mode {
        if let Some(hub) = state.hub.as_mut() {
            hub.tokens.retain(|t| t.id != id);
        }
        state.clamp_hub_selection();
        state.status_banner = Some(format!("Demo: revoked the token for {name}"));
        return;
    }
    if let Some(tx) = client_tx {
        state.status_banner = Some(format!("Revoking the token for {name}…"));
        let _ = tx.send(ClientFrame::RevokePeerToken { id }).await;
    }
}

/// Keyboard handler for `Modal::Hub` (Esc steps back / closes via the shared dispatcher).
pub(super) async fn handle_hub_modal_key(
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let Modal::Hub { mode, .. } = &state.modal else {
        return;
    };
    match mode.clone() {
        HubModalMode::Browse => handle_browse_key(key, state, client_tx).await,
        HubModalMode::Send { .. } => handle_send_key(key, state, client_tx).await,
        HubModalMode::NewToken { .. } => handle_new_token_key(key, state, client_tx).await,
        HubModalMode::Secret { .. } => {
            if matches!(key.code, KeyCode::Enter | KeyCode::Char('q')) {
                set_mode(state, HubModalMode::Browse);
            }
        }
    }
}

fn set_mode(state: &mut AppState, new_mode: HubModalMode) {
    if let Modal::Hub { mode, .. } = &mut state.modal {
        *mode = new_mode;
    }
}

async fn handle_browse_key(
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let len = state.hub_rows().len();
    match key.code {
        KeyCode::Up | KeyCode::Char('k') => {
            state.hub_revoke_armed = None;
            if let Modal::Hub { selected, .. } = &mut state.modal {
                *selected = selected.saturating_sub(1);
            }
        }
        KeyCode::Down | KeyCode::Char('j') => {
            state.hub_revoke_armed = None;
            if let Modal::Hub { selected, .. } = &mut state.modal {
                *selected = (*selected + 1).min(len.saturating_sub(1));
            }
        }
        KeyCode::Char('s') | KeyCode::Enter => {
            // Prefill the address of the selected request (reply to the same bot).
            let target = state
                .selected_hub_request()
                .map(hespa_proto::HubRequest::target)
                .unwrap_or_default();
            let field = usize::from(!target.is_empty());
            set_mode(
                state,
                HubModalMode::Send {
                    target,
                    text: String::new(),
                    field,
                },
            );
        }
        KeyCode::Char('n') => set_mode(
            state,
            HubModalMode::NewToken {
                name: String::new(),
                message: true,
            },
        ),
        KeyCode::Char('d') | KeyCode::Delete => {
            if matches!(state.selected_hub_row(), Some(HubRow::Token(_))) {
                revoke_selected_token(state, client_tx).await;
            } else {
                state.status_banner = Some("Select a peer token to revoke".to_owned());
            }
        }
        KeyCode::Char('c') => cancel_selected_request(state, client_tx).await,
        KeyCode::Char('r') => refresh(state, client_tx).await,
        KeyCode::Char('q') => state.modal = Modal::None,
        _ => {}
    }
}

/// `c`: gives up on the selected open request (it fails as cancelled).
async fn cancel_selected_request(
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let Some(req) = state.selected_hub_request() else {
        state.status_banner = Some("Select an open request to cancel".to_owned());
        return;
    };
    if req.status.is_final() {
        state.status_banner = Some(format!("The request to @{} is finished", req.target()));
        return;
    }
    let (correlation_id, target) = (req.correlation_id, req.target());
    if state.demo_mode {
        state.apply_demo_hub_cancel(correlation_id);
        state.status_banner = Some(format!("Cancelled the request to @{target}"));
    } else if let Some(tx) = client_tx {
        state.status_banner = Some(format!("Cancelling the request to @{target}…"));
        let _ = tx.send(ClientFrame::HubCancel { correlation_id }).await;
    }
}

async fn handle_send_key(
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let mut submit: Option<(String, String)> = None;
    if let Modal::Hub {
        mode:
            HubModalMode::Send {
                target,
                text,
                field,
            },
        ..
    } = &mut state.modal
    {
        match key.code {
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Up | KeyCode::Down => {
                *field = (*field + 1) % 2;
            }
            KeyCode::Backspace => {
                if *field == 0 {
                    target.pop();
                } else {
                    text.pop();
                }
            }
            KeyCode::Char(c) => {
                if *field == 0 {
                    target.push(c);
                } else {
                    text.push(c);
                }
            }
            KeyCode::Enter => submit = Some((target.clone(), text.clone())),
            _ => {}
        }
    }
    let Some((target, text)) = submit else {
        return;
    };
    let Some(parsed) = HubTarget::parse(&target) else {
        state.status_banner = Some("Address the bot as bot@host (e.g. coder@mini)".to_owned());
        return;
    };
    if text.trim().is_empty() {
        state.status_banner = Some("Type a message first".to_owned());
        return;
    }
    set_mode(state, HubModalMode::Browse);
    send_hub(parsed, text.trim().to_owned(), state, client_tx).await;
}

async fn handle_new_token_key(
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let mut submit: Option<(String, bool)> = None;
    if let Modal::Hub {
        mode: HubModalMode::NewToken { name, message },
        ..
    } = &mut state.modal
    {
        match key.code {
            KeyCode::Tab | KeyCode::BackTab => *message = !*message,
            KeyCode::Backspace => {
                name.pop();
            }
            KeyCode::Char(c) => name.push(c),
            KeyCode::Enter => submit = Some((name.trim().to_owned(), *message)),
            _ => {}
        }
    }
    let Some((name, message)) = submit else {
        return;
    };
    if name.is_empty() {
        state.status_banner =
            Some("Name the token after the peer that will use it (e.g. mini)".to_owned());
        return;
    }
    create_token(name, message, state, client_tx).await;
}

/// Pastes single-line text into the focused Hub field.
pub(super) fn paste_into_hub(state: &mut AppState, text: &str) {
    if let Modal::Hub { mode, .. } = &mut state.modal {
        match mode {
            HubModalMode::Send {
                target,
                text: body,
                field,
            } => {
                if *field == 0 {
                    target.push_str(text.trim());
                } else {
                    body.push_str(text);
                }
            }
            HubModalMode::NewToken { name, .. } => name.push_str(text.trim()),
            HubModalMode::Browse | HubModalMode::Secret { .. } => {}
        }
    }
}
