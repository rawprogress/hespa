//! Keys of the maintenance view (`/maintenance`): run now, dry run, full vacuum.

use crossterm::event::{KeyCode, KeyEvent};
use hespa_proto::{ClientFrame, MaintenanceReport};
use tokio::sync::mpsc;

use crate::app::{AppState, Modal};

/// Opens the maintenance view and asks the daemon for its current state.
pub(super) async fn open_maintenance(
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    state.modal = Modal::Maintenance {
        confirm_vacuum: false,
    };
    if state.demo_mode {
        return;
    }
    if let Some(tx) = client_tx {
        let _ = tx.send(ClientFrame::GetMaintenanceStatus).await;
    }
}

async fn run(
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
    dry_run: bool,
    vacuum: bool,
) {
    if state.maintenance_busy {
        state.status_banner = Some("Maintenance is already running…".to_owned());
        return;
    }
    if state.demo_mode {
        let now = chrono::Utc::now();
        let report = if dry_run {
            crate::app::maintenance::demo_dry_run(now)
        } else {
            MaintenanceReport {
                started_at: now,
                finished_at: now,
                trigger: hespa_proto::MaintenanceTrigger::Manual,
                vacuumed: vacuum,
                db_size_bytes: 48 * 1024 * 1024,
                ..MaintenanceReport::default()
            }
        };
        state.status_banner = Some(format!("Demo maintenance: {}", report.summary()));
        if let Some(status) = state.maintenance.as_mut() {
            if !dry_run {
                status.last_run = Some(report.clone());
            }
            status.report = Some(report);
        }
        return;
    }
    let Some(tx) = client_tx else {
        return;
    };
    state.maintenance_busy = true;
    state.status_banner = Some(if dry_run {
        "Maintenance dry run…".to_owned()
    } else if vacuum {
        "Maintenance with full VACUUM…".to_owned()
    } else {
        "Running maintenance…".to_owned()
    });
    let _ = tx
        .send(ClientFrame::RunMaintenance { dry_run, vacuum })
        .await;
}

pub(super) async fn handle_maintenance_key(
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let Modal::Maintenance { confirm_vacuum } = state.modal else {
        return;
    };
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => {
            if confirm_vacuum {
                state.modal = Modal::Maintenance {
                    confirm_vacuum: false,
                };
            } else {
                state.modal = Modal::None;
            }
        }
        KeyCode::Char('d' | 'D') => run(state, client_tx, true, false).await,
        KeyCode::Char('r' | 'R') => run(state, client_tx, false, false).await,
        KeyCode::Char('v' | 'V') => {
            if confirm_vacuum {
                state.modal = Modal::Maintenance {
                    confirm_vacuum: false,
                };
                run(state, client_tx, false, true).await;
            } else {
                state.modal = Modal::Maintenance {
                    confirm_vacuum: true,
                };
                state.status_banner =
                    Some("Press V again to rewrite the database (VACUUM)".to_owned());
            }
        }
        KeyCode::F(5) => open_maintenance(state, client_tx).await,
        _ => {}
    }
}
