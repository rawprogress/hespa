//! Keys of the config problems view (`/config-issues`).

use crossterm::event::{KeyCode, KeyEvent};
use hespa_proto::ClientFrame;
use tokio::sync::mpsc;

use crate::app::{AppState, Modal};

/// Opens the config problems view and asks the daemon to re-check `config.toml`.
pub(super) async fn open_config_issues(
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    state.modal = Modal::ConfigIssues { selected: 0 };
    recheck(state, client_tx).await;
}

async fn recheck(state: &mut AppState, client_tx: Option<&mpsc::Sender<ClientFrame>>) {
    if state.demo_mode {
        state.status_banner = Some("Demo: config re-checked".to_owned());
        return;
    }
    if let Some(tx) = client_tx {
        let _ = tx.send(ClientFrame::ListConfigIssues).await;
    }
}

pub(super) async fn handle_config_issues_key(
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let Modal::ConfigIssues { selected } = state.modal else {
        return;
    };
    let len = state.config_issues.len();
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => state.modal = Modal::None,
        KeyCode::Up | KeyCode::Char('k') => {
            state.modal = Modal::ConfigIssues {
                selected: selected.saturating_sub(1),
            };
        }
        KeyCode::Down | KeyCode::Char('j') => {
            state.modal = Modal::ConfigIssues {
                selected: (selected + 1).min(len.saturating_sub(1)),
            };
        }
        KeyCode::Char('R' | 'r') | KeyCode::F(5) => {
            state.status_banner = Some("Re-checking config…".to_owned());
            recheck(state, client_tx).await;
        }
        _ => {}
    }
}
