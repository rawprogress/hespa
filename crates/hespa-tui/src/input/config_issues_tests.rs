use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use hespa_proto::{ClientFrame, ConfigIssue, ConfigIssueKind, ServerFrame};
use tokio::sync::mpsc;

use super::handle_key;
use crate::app::{AppState, Modal};
use crate::theme::Theme;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn issue(key: &str) -> ConfigIssue {
    ConfigIssue {
        kind: ConfigIssueKind::UnknownKey,
        file: "/tmp/hespa/config.toml".to_owned(),
        line: Some(3),
        column: Some(1),
        key: key.to_owned(),
        message: format!("unknown key `{key}` is ignored"),
        suggestion: Some("theme".to_owned()),
    }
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
async fn hello_ack_issues_show_a_banner_and_the_view_rechecks() {
    let mut state = live_state();
    state.apply_server_frame(ServerFrame::HelloAck {
        protocol_version: hespa_proto::PROTOCOL_VERSION,
        min_protocol_version: hespa_proto::MIN_PROTOCOL_VERSION,
        daemon_version: "0.0.0".to_owned(),
        claude_version: None,
        host_name: "host".to_owned(),
        engines: Vec::new(),
        active_goals: Vec::new(),
        active_loops: Vec::new(),
        kanban_open_count: 0,
        hooks_count: 0,
        config_issues: vec![issue("thme"), issue("colr")],
        features: Vec::new(),
    });
    assert_eq!(state.config_issues.len(), 2);
    assert!(
        state
            .status_banner
            .as_deref()
            .is_some_and(|b| b.contains("2 config problems") && b.contains("/config-issues"))
    );

    let (tx, mut rx) = mpsc::channel(16);
    type_command(&mut state, &tx, "/config-issues").await;
    assert!(matches!(state.modal, Modal::ConfigIssues { selected: 0 }));
    let mut sent = Vec::new();
    while let Ok(f) = rx.try_recv() {
        sent.push(f);
    }
    assert!(
        sent.iter()
            .any(|f| matches!(f, ClientFrame::ListConfigIssues))
    );

    handle_key(key(KeyCode::Down), &mut state, Some(&tx)).await;
    assert!(matches!(state.modal, Modal::ConfigIssues { selected: 1 }));
    handle_key(key(KeyCode::Char('R')), &mut state, Some(&tx)).await;
    assert!(matches!(rx.try_recv(), Ok(ClientFrame::ListConfigIssues)));

    // A re-check that comes back clean clears the list and clamps the selection.
    state.apply_server_frame(ServerFrame::ConfigIssues { issues: Vec::new() });
    assert!(state.config_issues.is_empty());
    assert!(matches!(state.modal, Modal::ConfigIssues { selected: 0 }));
    handle_key(key(KeyCode::Esc), &mut state, Some(&tx)).await;
    assert!(matches!(state.modal, Modal::None));
}

#[tokio::test]
async fn demo_mode_seeds_a_config_problem_without_a_daemon() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    state.skip_intro();
    assert_eq!(state.config_issues.len(), 1);
    assert!(state.config_issues[0].suggestion.is_some());
    super::modals_config::open_config_issues(&mut state, None).await;
    assert!(matches!(state.modal, Modal::ConfigIssues { .. }));
}
