//! Reminders (`/remind`) and delivery targets in the routine form.

use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use hespa_proto::{ChannelKind, ClientFrame, DeliveryTarget, JobAction, JobKind};
use tokio::sync::mpsc;

use super::actions::execute_slash_command;
use super::{handle_key, handle_paste};
use crate::app::{AppState, Modal, SlashCommand, parse_remind_arg, parse_slash_command};
use crate::theme::Theme;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

/// A live (non-demo) state with the demo bots loaded.
fn live_state_with_bots() -> AppState {
    let demo = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let mut state = AppState::new(Theme::neutral(), false, PathBuf::from("/tmp/hespa/bots"));
    state.skip_intro();
    state.connected = true;
    state.bots = demo.bots.clone();
    state.selected_bot_idx = 0;
    state
}

#[test]
fn remind_command_parses_when_and_text() {
    assert_eq!(
        parse_slash_command("/remind +2h | Stretch"),
        Some(SlashCommand::Remind("+2h | Stretch".to_owned()))
    );
    assert_eq!(
        parse_slash_command("/reminder"),
        Some(SlashCommand::Remind(String::new()))
    );
    assert_eq!(
        parse_remind_arg("tomorrow 09:00 | Call the bank "),
        Some(("tomorrow 09:00".to_owned(), "Call the bank".to_owned()))
    );
    assert_eq!(parse_remind_arg("just text"), None);
}

#[tokio::test]
async fn remind_with_separator_creates_a_reminder_job() {
    let mut state = live_state_with_bots();
    let (tx, mut rx) = mpsc::channel(8);
    execute_slash_command(
        SlashCommand::Remind("fri 18:00 | Weekly review".to_owned()),
        &mut state,
        Some(&tx),
    )
    .await;
    match rx.try_recv() {
        Ok(ClientFrame::CreateJob { spec }) => {
            assert_eq!(spec.kind, JobKind::At);
            assert_eq!(spec.spec, "fri 18:00");
            assert_eq!(spec.prompt, "Weekly review");
            assert_eq!(spec.action, JobAction::Reminder);
            assert_eq!(spec.name, "remind: Weekly review");
        }
        other => panic!("expected CreateJob, got {other:?}"),
    }
}

#[tokio::test]
async fn remind_without_separator_opens_the_prefilled_form_with_targets() {
    let mut state = live_state_with_bots();
    let (tx, mut rx) = mpsc::channel(8);
    execute_slash_command(
        SlashCommand::Remind("Water the plants".to_owned()),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        state.modal,
        Modal::CreateJob { field: 2, ref prompt, .. } if prompt == "Water the plants"
    ));
    // When (field 2), then jump to Deliver To (field 9) and Time Zone (field 10).
    handle_paste("+30m", &mut state);
    for _ in 0..7 {
        handle_key(key(KeyCode::Tab), &mut state, Some(&tx)).await;
    }
    handle_paste("inbox, telegram:42", &mut state);
    handle_key(key(KeyCode::Tab), &mut state, Some(&tx)).await;
    handle_paste("Europe/Berlin", &mut state);
    handle_key(key(KeyCode::Enter), &mut state, Some(&tx)).await;
    match rx.try_recv() {
        Ok(ClientFrame::CreateJob { spec }) => {
            assert_eq!(spec.spec, "+30m");
            assert_eq!(spec.kind, JobKind::At);
            assert_eq!(spec.action, JobAction::Reminder);
            assert_eq!(spec.prompt, "Water the plants");
            assert_eq!(
                spec.deliver_to,
                vec![
                    DeliveryTarget::Inbox,
                    DeliveryTarget::channel(ChannelKind::Telegram, "42")
                ]
            );
            assert_eq!(spec.timezone.as_deref(), Some("Europe/Berlin"));
        }
        other => panic!("expected CreateJob, got {other:?}"),
    }
}

#[tokio::test]
async fn invalid_delivery_targets_keep_the_form_open() {
    let mut state = live_state_with_bots();
    let (tx, mut rx) = mpsc::channel(8);
    state.modal = state.open_remind_modal("Ping");
    handle_paste("+1h", &mut state);
    for _ in 0..7 {
        handle_key(key(KeyCode::Tab), &mut state, Some(&tx)).await;
    }
    handle_paste("carrier-pigeon:1", &mut state);
    handle_key(key(KeyCode::Enter), &mut state, Some(&tx)).await;
    assert!(rx.try_recv().is_err());
    assert!(matches!(state.modal, Modal::CreateJob { .. }));
}

#[tokio::test]
async fn demo_mode_remind_adds_a_local_reminder() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    state.skip_intro();
    let before = state.jobs.len();
    assert!(
        state
            .jobs
            .iter()
            .any(|j| matches!(j.action, JobAction::Digest { .. }) && !j.deliver_to.is_empty()),
        "demo shows a digest job with a delivery target"
    );
    execute_slash_command(
        SlashCommand::Remind("+2h | Stand up".to_owned()),
        &mut state,
        None,
    )
    .await;
    assert_eq!(state.jobs.len(), before + 1);
    assert!(state.jobs.iter().any(|j| j.prompt == "Stand up"));
}
