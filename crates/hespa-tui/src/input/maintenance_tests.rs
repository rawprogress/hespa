use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use hespa_proto::{ClientFrame, MaintenanceReport, MaintenanceStatus, ServerFrame};
use tokio::sync::mpsc;

use super::handle_key;
use crate::app::{AppState, Modal};
use crate::theme::Theme;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn live_state() -> AppState {
    let mut state = AppState::new(Theme::neutral(), false, PathBuf::from("/tmp/hespa/bots"));
    state.skip_intro();
    state
}

async fn type_command(state: &mut AppState, tx: &mpsc::Sender<ClientFrame>, cmd: &str) {
    for c in cmd.chars() {
        handle_key(key(KeyCode::Char(c)), state, Some(tx)).await;
    }
    handle_key(key(KeyCode::Enter), state, Some(tx)).await;
}

#[tokio::test]
async fn slash_command_opens_the_view_and_runs_dry_and_real() {
    let mut state = live_state();
    let (tx, mut rx) = mpsc::channel(16);
    type_command(&mut state, &tx, "/maintenance").await;
    assert!(matches!(state.modal, Modal::Maintenance { .. }));
    let mut frames = Vec::new();
    while let Ok(f) = rx.try_recv() {
        frames.push(f);
    }
    assert!(frames.contains(&ClientFrame::GetMaintenanceStatus));

    handle_key(key(KeyCode::Char('d')), &mut state, Some(&tx)).await;
    assert_eq!(
        rx.try_recv().ok(),
        Some(ClientFrame::RunMaintenance {
            dry_run: true,
            vacuum: false,
        })
    );
    // A second request while one is in flight is refused locally.
    handle_key(key(KeyCode::Char('r')), &mut state, Some(&tx)).await;
    assert!(rx.try_recv().is_err());

    let report = MaintenanceReport {
        dry_run: true,
        events_deleted: 5,
        ..MaintenanceReport::default()
    };
    state.apply_server_frame(ServerFrame::MaintenanceStatus {
        status: MaintenanceStatus {
            report: Some(report),
            ..MaintenanceStatus::default()
        },
    });
    assert!(!state.maintenance_busy);
    assert!(
        state
            .status_banner
            .as_deref()
            .is_some_and(|b| b.contains("would delete 5 events"))
    );

    // Full vacuum needs a second `V`.
    handle_key(key(KeyCode::Char('v')), &mut state, Some(&tx)).await;
    assert!(rx.try_recv().is_err());
    assert_eq!(
        state.modal,
        Modal::Maintenance {
            confirm_vacuum: true
        }
    );
    handle_key(key(KeyCode::Char('v')), &mut state, Some(&tx)).await;
    assert_eq!(
        rx.try_recv().ok(),
        Some(ClientFrame::RunMaintenance {
            dry_run: false,
            vacuum: true,
        })
    );
}

#[tokio::test]
async fn demo_mode_shows_seeded_status_without_a_daemon() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    state.skip_intro();
    assert!(
        state
            .maintenance
            .as_ref()
            .is_some_and(|s| s.last_run.is_some())
    );
    super::modals_maintenance::open_maintenance(&mut state, None).await;
    handle_key(key(KeyCode::Char('d')), &mut state, None).await;
    assert!(
        state
            .maintenance
            .as_ref()
            .and_then(|s| s.report.as_ref())
            .is_some_and(|r| r.dry_run && r.total_deleted() > 0)
    );
}
