//! Per-message actions: copy, fork from here, rewind files to here, edit & resend.

use super::*;
use crate::app::message_actions::MessageRole;
use hespa_proto::Checkpoint;

fn demo_chat_state() -> AppState {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.focus = Focus::Chat;
    state
}

#[tokio::test]
#[allow(clippy::unwrap_used)]
async fn m_opens_message_actions_and_fork_from_here_copies_history_in_demo() {
    let mut state = demo_chat_state();
    let parent = state.selected_session_id.unwrap();
    let messages = state.chat_messages();
    assert!(messages.len() >= 2, "demo thread has messages");
    let newest = messages.last().unwrap().seq;

    handle_key(press(KeyCode::Char('m')), &mut state, None).await;
    assert!(matches!(state.modal, Modal::MessageActions { seq, .. } if seq == newest));
    let screen = draw_frame(120, 36, &state);
    assert!(screen.contains("Fork from here"), "{screen}");
    assert!(screen.contains("Rewind files to here"));
    assert!(screen.contains(&format!("#{newest}")));

    // ← steps to the previous message.
    handle_key(press(KeyCode::Left), &mut state, None).await;
    let Modal::MessageActions { seq: at, .. } = state.modal else {
        panic!("message actions stay open");
    };
    assert!(at < newest);

    handle_key(press(KeyCode::Char('f')), &mut state, None).await;
    assert!(matches!(state.modal, Modal::None));
    let child = state.selected_session_id.unwrap();
    assert_ne!(child, parent);
    let events = state.events_by_session.get(&child).unwrap();
    assert!(!events.is_empty());
    assert!(events.iter().all(|e| e.seq <= at));
    assert!(
        state
            .find_session(child)
            .unwrap()
            .title
            .contains(&format!("#{at}"))
    );
}

#[tokio::test]
#[allow(clippy::unwrap_used)]
async fn edit_and_resend_is_offered_only_for_the_last_user_message() {
    let mut state = demo_chat_state();
    let messages = state.chat_messages();
    let last_user = messages
        .iter()
        .rev()
        .find(|m| m.role == MessageRole::User)
        .unwrap()
        .clone();
    let assistant = messages
        .iter()
        .find(|m| m.role == MessageRole::Assistant)
        .unwrap();
    assert!(
        !state
            .message_actions_for(assistant.seq)
            .contains(&crate::app::message_actions::MessageAction::EditResend)
    );

    state.composer_set(&format!("/msg #{}", last_user.seq));
    state.slash_popup_dismissed = true;
    state.focus = Focus::Composer;
    handle_key(press(KeyCode::Enter), &mut state, None).await;
    assert!(matches!(state.modal, Modal::MessageActions { seq, .. } if seq == last_user.seq));
    handle_key(press(KeyCode::Char('e')), &mut state, None).await;
    assert!(matches!(state.modal, Modal::None));
    assert_eq!(state.composer, last_user.text);
    assert_eq!(state.focus, Focus::Composer);
}

#[tokio::test]
#[allow(clippy::unwrap_used)]
async fn rewind_to_here_asks_first_then_restores_the_matching_checkpoint() {
    let mut state = demo_chat_state();
    state.demo_mode = false;
    let sid = state.selected_session_id.unwrap();
    let first = state.chat_messages().first().unwrap().seq;
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(16);

    handle_key(press(KeyCode::Char('m')), &mut state, Some(&tx)).await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::ListCheckpoints { session_id }) if session_id == sid
    ));
    let early = Checkpoint {
        id: Uuid::new_v4(),
        session_id: sid,
        seq: first,
        git_head: "abc".to_owned(),
        stash_ref: None,
        label: "Before turn".to_owned(),
        created_at: chrono::Utc::now(),
    };
    let late = Checkpoint {
        id: Uuid::new_v4(),
        seq: first + 100,
        label: "Later".to_owned(),
        ..early.clone()
    };
    state
        .checkpoints_by_session
        .insert(sid, vec![late, early.clone()]);
    state.modal = Modal::MessageActions {
        seq: first,
        selected: 0,
    };

    // The same confirmation as the Checkpoints list: the preview first, then the restore.
    handle_key(press(KeyCode::Char('r')), &mut state, Some(&tx)).await;
    assert!(matches!(
        state.modal,
        Modal::RewindConfirm { checkpoint_id, back_selected: None, .. } if checkpoint_id == early.id
    ));
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::PreviewRewind { session_id, checkpoint_id })
            if session_id == sid && checkpoint_id == early.id
    ));
    state.apply_server_frame(hespa_proto::ServerFrame::RewindPreview {
        session_id: sid,
        checkpoint_id: early.id,
        workspace: "/tmp/ws".to_owned(),
        files: Vec::new(),
    });
    handle_key(press(KeyCode::Char('y')), &mut state, Some(&tx)).await;
    assert!(matches!(state.modal, Modal::None));
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::RewindCheckpoint { session_id, checkpoint_id })
            if session_id == sid && checkpoint_id == early.id
    ));
}

#[tokio::test]
#[allow(clippy::unwrap_used)]
async fn fork_with_a_message_ref_sends_at_seq_and_opens_the_new_thread() {
    let mut state = demo_chat_state();
    state.demo_mode = false;
    let sid = state.selected_session_id.unwrap();
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(16);

    state.composer_set("/fork #2 try another way");
    state.slash_popup_dismissed = true;
    state.focus = Focus::Composer;
    handle_key(press(KeyCode::Enter), &mut state, Some(&tx)).await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::ForkSession { session_id, ref title, at_seq: Some(2) })
            if session_id == sid && title == "try another way"
    ));
    assert_eq!(state.pending_fork_parent, Some(sid));

    let mut child = state.find_session(sid).unwrap().clone();
    child.id = Uuid::new_v4();
    child.parent_id = Some(sid);
    child.kind = hespa_proto::SessionKind::Thread;
    child.title = "try another way".to_owned();
    state.apply_server_frame(ServerFrame::SessionUpdated {
        session: child.clone(),
    });
    assert_eq!(state.selected_session_id, Some(child.id));
    assert_eq!(state.pending_fork_parent, None);
}
