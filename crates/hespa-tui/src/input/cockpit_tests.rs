//! Keyboard flows of the Needs-You and Mission Control views.

use std::collections::BTreeMap;
use std::path::PathBuf;

use chrono::Utc;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use hespa_proto::{
    ClientFrame, GoalActionKind, GoalStatus, LoopActionKind, MissionGoal, MissionLoop,
    MissionSnapshot, MissionTurn, NeedsYouAction, NeedsYouActionKind, NeedsYouItem, NeedsYouKind,
    NeedsYouSnapshot, ParkAction, PendingPermission, ServerFrame, SessionGoal, SessionLoop,
    SessionStatus,
};
use serde_json::json;
use tokio::sync::mpsc;
use uuid::Uuid;

use super::handle_key;
use crate::app::{AppState, Modal, SlashCommand, parse_slash_command};
use crate::theme::Theme;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
}

fn live_state() -> AppState {
    let mut state = AppState::new(Theme::neutral(), false, PathBuf::from("/tmp/hespa/bots"));
    state.skip_intro();
    state.connected = true;
    state
}

fn item(id: &str, kind: NeedsYouKind, actions: Vec<NeedsYouActionKind>) -> NeedsYouItem {
    NeedsYouItem {
        id: id.to_owned(),
        kind,
        urgency: kind.urgency(),
        host: None,
        bot_id: None,
        bot_name: "backend".to_owned(),
        session_id: Some(Uuid::new_v4()),
        session_title: Some("Fix login".to_owned()),
        title: format!("{} item", kind.label()),
        detail: String::new(),
        created_at: Utc::now(),
        actions,
        permission: None,
        task_id: None,
        url: None,
    }
}

fn question_item() -> NeedsYouItem {
    let session_id = Uuid::new_v4();
    let mut it = item(
        &format!("perm:{session_id}:req-q"),
        NeedsYouKind::Question,
        vec![NeedsYouActionKind::Answer, NeedsYouActionKind::Deny],
    );
    it.host = Some("build-box".to_owned());
    it.session_id = Some(session_id);
    it.permission = Some(PendingPermission {
        session_id,
        request_id: "req-q".to_owned(),
        tool_name: "AskUserQuestion".to_owned(),
        input: json!({"questions": [{
            "question": "Which database?",
            "header": "DB",
            "options": [{"label": "SQLite", "description": "embedded"},
                        {"label": "Postgres", "description": "server"}],
            "multiSelect": false
        }]}),
        tool_use_id: None,
        description: None,
        suggestions: Vec::new(),
        created_at: Utc::now(),
    });
    it
}

fn seed(state: &mut AppState, items: Vec<NeedsYouItem>) {
    state.apply_server_frame(ServerFrame::NeedsYou {
        snapshot: NeedsYouSnapshot {
            items,
            hosts: Vec::new(),
            truncated: 0,
            generated_at: Utc::now(),
        },
    });
}

fn drain(rx: &mut mpsc::Receiver<ClientFrame>) -> Vec<ClientFrame> {
    let mut out = Vec::new();
    while let Ok(f) = rx.try_recv() {
        out.push(f);
    }
    out
}

#[test]
fn slash_commands_open_the_cockpit_views() {
    assert_eq!(parse_slash_command("/needs"), Some(SlashCommand::NeedsYou));
    assert_eq!(parse_slash_command("/ps"), Some(SlashCommand::Mission));
    assert_eq!(parse_slash_command("/running"), Some(SlashCommand::Mission));
}

#[tokio::test]
async fn ctrl_r_opens_needs_you_and_refreshes_including_remote_hosts() {
    let mut state = live_state();
    let (tx, mut rx) = mpsc::channel(16);
    handle_key(ctrl('r'), &mut state, Some(&tx)).await;
    assert!(matches!(state.modal, Modal::NeedsYou { .. }));
    assert!(matches!(
        drain(&mut rx).as_slice(),
        [ClientFrame::ListNeedsYou {
            include_remote: true
        }]
    ));
    // Esc closes the view.
    handle_key(key(KeyCode::Esc), &mut state, Some(&tx)).await;
    assert_eq!(state.modal, Modal::None);
}

#[tokio::test]
async fn permission_items_are_allowed_and_denied_with_a_reason_in_place() {
    let mut state = live_state();
    let perm = item(
        "perm:s:r1",
        NeedsYouKind::Permission,
        vec![
            NeedsYouActionKind::Allow,
            NeedsYouActionKind::AllowAlways,
            NeedsYouActionKind::Deny,
        ],
    );
    let inbox = item(
        "inbox:1",
        NeedsYouKind::InboxItem,
        vec![NeedsYouActionKind::Ack],
    );
    seed(&mut state, vec![perm, inbox]);
    let (tx, mut rx) = mpsc::channel(16);
    state.modal = Modal::NeedsYou {
        selected: 0,
        input: None,
    };

    handle_key(key(KeyCode::Char('y')), &mut state, Some(&tx)).await;
    assert!(matches!(
        drain(&mut rx).as_slice(),
        [ClientFrame::NeedsYouAct { item_id, host: None, action: NeedsYouAction::Allow }]
            if item_id == "perm:s:r1"
    ));

    // `n` opens a reason input; typing and Enter sends the denial.
    handle_key(key(KeyCode::Char('n')), &mut state, Some(&tx)).await;
    assert!(state.modal.is_text_input_submode());
    for c in "no prod".chars() {
        handle_key(key(KeyCode::Char(c)), &mut state, Some(&tx)).await;
    }
    handle_key(key(KeyCode::Enter), &mut state, Some(&tx)).await;
    assert!(matches!(
        drain(&mut rx).as_slice(),
        [ClientFrame::NeedsYouAct { action: NeedsYouAction::Deny { reason: Some(r) }, .. }]
            if r == "no prod"
    ));
    assert!(!state.modal.is_text_input_submode());

    // The daemon confirms: the item disappears and the result is shown.
    state.apply_server_frame(ServerFrame::NeedsYouActed {
        item_id: "perm:s:r1".to_owned(),
        host: None,
        detail: "Denied.".to_owned(),
    });
    assert_eq!(state.needs_you_count(), 1);
    assert_eq!(state.status_banner.as_deref(), Some("Denied."));

    // `x` acknowledges the Inbox item; unsupported keys explain the options.
    handle_key(key(KeyCode::Char('a')), &mut state, Some(&tx)).await;
    assert!(drain(&mut rx).is_empty());
    assert!(
        state
            .status_banner
            .as_deref()
            .is_some_and(|b| b.contains("Ack"))
    );
    handle_key(key(KeyCode::Char('x')), &mut state, Some(&tx)).await;
    assert!(matches!(
        drain(&mut rx).as_slice(),
        [ClientFrame::NeedsYouAct {
            action: NeedsYouAction::Ack,
            ..
        }]
    ));
}

#[tokio::test]
async fn kanban_reply_needs_text_and_goes_through_needs_you() {
    let mut state = live_state();
    seed(
        &mut state,
        vec![item(
            "kanban:1",
            NeedsYouKind::KanbanBlocked,
            vec![NeedsYouActionKind::Reply, NeedsYouActionKind::Ack],
        )],
    );
    let (tx, mut rx) = mpsc::channel(16);
    state.modal = Modal::NeedsYou {
        selected: 0,
        input: None,
    };
    handle_key(key(KeyCode::Char('r')), &mut state, Some(&tx)).await;
    handle_key(key(KeyCode::Enter), &mut state, Some(&tx)).await;
    assert!(drain(&mut rx).is_empty(), "empty replies are not sent");
    assert_eq!(state.status_banner.as_deref(), Some("Type a reply first"));
    crate::input::handle_paste("use staging", &mut state);
    handle_key(key(KeyCode::Enter), &mut state, Some(&tx)).await;
    assert!(matches!(
        drain(&mut rx).as_slice(),
        [ClientFrame::NeedsYouAct { action: NeedsYouAction::Reply { message }, .. }]
            if message == "use staging"
    ));
}

#[tokio::test]
async fn remote_question_is_answered_in_place_and_returns_to_the_queue() {
    let mut state = live_state();
    let q = question_item();
    let q_id = q.id.clone();
    seed(&mut state, vec![q]);
    let (tx, mut rx) = mpsc::channel(16);
    state.modal = Modal::NeedsYou {
        selected: 0,
        input: None,
    };
    handle_key(key(KeyCode::Enter), &mut state, Some(&tx)).await;
    assert!(matches!(&state.modal, Modal::Question(d) if d.via_needs_you.is_some()));

    // An unrelated replay must not close the card (the session is not followed here).
    state.reconcile_prompt_ui(None);
    assert!(matches!(state.modal, Modal::Question(_)));

    // Pick the first option, then submit.
    handle_key(key(KeyCode::Enter), &mut state, Some(&tx)).await;
    for _ in 0..4 {
        if !matches!(state.modal, Modal::Question(_)) {
            break;
        }
        handle_key(key(KeyCode::Enter), &mut state, Some(&tx)).await;
    }
    assert!(matches!(state.modal, Modal::NeedsYou { .. }));
    let frames = drain(&mut rx);
    let expected: BTreeMap<String, String> =
        [("Which database?".to_owned(), "SQLite".to_owned())].into();
    assert!(
        matches!(
            frames.as_slice(),
            [ClientFrame::NeedsYouAct { item_id, host: Some(h), action: NeedsYouAction::Answer { answers } }]
                if *item_id == q_id && h == "build-box" && *answers == expected
        ),
        "{frames:?}"
    );
}

#[tokio::test]
async fn question_card_closes_when_the_item_is_answered_elsewhere() {
    let mut state = live_state();
    seed(&mut state, vec![question_item()]);
    let (tx, _rx) = mpsc::channel(16);
    state.modal = Modal::NeedsYou {
        selected: 0,
        input: None,
    };
    handle_key(key(KeyCode::Enter), &mut state, Some(&tx)).await;
    assert!(matches!(state.modal, Modal::Question(_)));
    seed(&mut state, Vec::new());
    assert!(matches!(state.modal, Modal::NeedsYou { .. }));
    assert_eq!(
        state.status_banner.as_deref(),
        Some("Prompt answered elsewhere")
    );
}

#[test]
fn needs_you_pushes_keep_remote_items() {
    let mut state = live_state();
    let mut remote = item("goal:1", NeedsYouKind::GoalPaused, vec![]);
    remote.host = Some("nas".to_owned());
    seed(
        &mut state,
        vec![remote, item("inbox:1", NeedsYouKind::InboxItem, vec![])],
    );
    state.apply_server_frame(ServerFrame::NeedsYouUpdated {
        snapshot: NeedsYouSnapshot {
            items: vec![item("inbox:2", NeedsYouKind::InboxItem, vec![])],
            hosts: Vec::new(),
            truncated: 0,
            generated_at: Utc::now(),
        },
    });
    let ids: Vec<&str> = state
        .needs_you
        .items
        .iter()
        .map(|i| i.id.as_str())
        .collect();
    assert_eq!(ids, ["goal:1", "inbox:2"]);
}

fn mission_snapshot() -> (MissionSnapshot, Uuid, Uuid) {
    let turn_sid = Uuid::new_v4();
    let goal_sid = Uuid::new_v4();
    let now = Utc::now();
    let snapshot = MissionSnapshot {
        turns: vec![MissionTurn {
            session_id: turn_sid,
            session_title: "Fix login".to_owned(),
            bot_id: Uuid::new_v4(),
            bot_name: "backend".to_owned(),
            engine: hespa_proto::EngineKind::ClaudeCode,
            status: SessionStatus::Running,
            started_at: Some(now),
            last_tool: Some("Bash".to_owned()),
            tool_calls: 3,
            context: None,
            origin: "chat".to_owned(),
            queued: 0,
        }],
        goals: vec![MissionGoal {
            goal: SessionGoal {
                id: Uuid::new_v4(),
                session_id: goal_sid,
                objective: "Ship".to_owned(),
                contract: Default::default(),
                subgoals: Vec::new(),
                quality_gates: Vec::new(),
                staged_gates: Vec::new(),
                max_turns: 10,
                turns_used: 1,
                status: GoalStatus::Active,
                last_gate_summary: None,
                created_at: now,
                updated_at: now,
            },
            bot_name: "backend".to_owned(),
            session_title: "Ship".to_owned(),
        }],
        loops: vec![MissionLoop {
            session_loop: SessionLoop {
                id: Uuid::new_v4(),
                session_id: goal_sid,
                prompt: "check CI".to_owned(),
                interval_secs: Some(300),
                current_delay_secs: 300,
                max_ticks: 10,
                ticks_fired: 1,
                next_run_at: now,
                status: hespa_proto::LoopStatus::Active,
                last_reply_hash: None,
                created_at: now,
                updated_at: now,
            },
            bot_name: "backend".to_owned(),
            session_title: "Ship".to_owned(),
        }],
        generated_at: now,
        ..MissionSnapshot::default()
    };
    (snapshot, turn_sid, goal_sid)
}

#[tokio::test]
async fn mission_control_interrupts_turns_and_confirms_stopping_goals() {
    let mut state = live_state();
    let (tx, mut rx) = mpsc::channel(16);
    handle_key(ctrl('x'), &mut state, Some(&tx)).await;
    assert!(matches!(state.modal, Modal::Mission { .. }));
    assert!(matches!(
        drain(&mut rx).as_slice(),
        [ClientFrame::ListRunning]
    ));
    // Polling is throttled right after opening.
    assert!(!state.take_mission_refresh_due(std::time::Instant::now()));

    let (snapshot, turn_sid, goal_sid) = mission_snapshot();
    state.apply_server_frame(ServerFrame::MissionControl { snapshot });
    assert_eq!(state.running_count(), 3);

    handle_key(key(KeyCode::Char('x')), &mut state, Some(&tx)).await;
    let frames = drain(&mut rx);
    assert!(matches!(
        frames.first(),
        Some(ClientFrame::Interrupt { session_id }) if *session_id == turn_sid
    ));

    // Goal: first `x` asks for confirmation, the second one clears it.
    handle_key(key(KeyCode::Down), &mut state, Some(&tx)).await;
    handle_key(key(KeyCode::Char('x')), &mut state, Some(&tx)).await;
    assert!(drain(&mut rx).is_empty());
    handle_key(key(KeyCode::Char('x')), &mut state, Some(&tx)).await;
    assert!(matches!(
        drain(&mut rx).first(),
        Some(ClientFrame::GoalAction { session_id, action: GoalActionKind::Clear })
            if *session_id == goal_sid
    ));

    // Loop: `p` pauses.
    handle_key(key(KeyCode::Down), &mut state, Some(&tx)).await;
    handle_key(key(KeyCode::Char('p')), &mut state, Some(&tx)).await;
    assert!(matches!(
        drain(&mut rx).first(),
        Some(ClientFrame::LoopAction {
            action: LoopActionKind::Pause,
            ..
        })
    ));
}

#[tokio::test]
async fn demo_mode_answers_items_locally() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    state.skip_intro();
    let before = state.needs_you_count();
    assert!(before > 0);
    handle_key(ctrl('r'), &mut state, None).await;
    let first = state.needs_you.items[0].clone();
    let key_char = if first.supports(NeedsYouActionKind::Allow)
        || first.supports(NeedsYouActionKind::Approve)
    {
        'y'
    } else {
        'x'
    };
    handle_key(key(KeyCode::Char(key_char)), &mut state, None).await;
    assert_eq!(state.needs_you_count(), before - 1);
}

fn waiting_snapshot() -> (MissionSnapshot, Uuid) {
    let sid = Uuid::new_v4();
    let snapshot = MissionSnapshot {
        waiting: vec![hespa_proto::MissionParked {
            session_id: sid,
            session_title: "night".to_owned(),
            bot_id: Uuid::new_v4(),
            bot_name: "coder".to_owned(),
            origin: "kanban".to_owned(),
            title: "Overnight refactor".to_owned(),
            task_id: None,
            park: hespa_proto::SessionPark {
                kind: hespa_proto::ParkKind::RateLimit,
                until: Utc::now() + chrono::Duration::minutes(40),
                reason: "five_hour usage limit reached".to_owned(),
            },
        }],
        generated_at: Utc::now(),
        ..MissionSnapshot::default()
    };
    (snapshot, sid)
}

#[tokio::test]
async fn mission_control_resumes_waiting_runs_and_confirms_cancelling_them() {
    let mut state = live_state();
    let (tx, mut rx) = mpsc::channel(16);
    handle_key(ctrl('x'), &mut state, Some(&tx)).await;
    drain(&mut rx);
    let (snapshot, sid) = waiting_snapshot();
    state.apply_server_frame(ServerFrame::MissionControl { snapshot });
    assert_eq!(state.running_count(), 1);

    // `y` resumes now.
    handle_key(key(KeyCode::Char('y')), &mut state, Some(&tx)).await;
    assert!(matches!(
        drain(&mut rx).as_slice(),
        [ClientFrame::ParkAct { session_id, action: ParkAction::ResumeNow }] if *session_id == sid
    ));

    // `x` asks first, then cancels.
    handle_key(key(KeyCode::Char('x')), &mut state, Some(&tx)).await;
    assert!(drain(&mut rx).is_empty());
    assert!(
        state
            .status_banner
            .as_deref()
            .is_some_and(|b| b.contains("cancel the wait"))
    );
    handle_key(key(KeyCode::Char('x')), &mut state, Some(&tx)).await;
    assert!(matches!(
        drain(&mut rx).as_slice(),
        [ClientFrame::ParkAct { session_id, action: ParkAction::Cancel }] if *session_id == sid
    ));

    // The daemon's answer drops the row and shows its result.
    state.apply_server_frame(ServerFrame::ParkActed {
        session_id: sid,
        action: ParkAction::Cancel,
        detail: "Wait cancelled.".to_owned(),
    });
    assert!(state.mission.waiting.is_empty());
    assert_eq!(state.status_banner.as_deref(), Some("Wait cancelled."));
}

#[tokio::test]
async fn stalled_runs_resume_from_needs_you() {
    let mut state = live_state();
    let (tx, mut rx) = mpsc::channel(16);
    seed(
        &mut state,
        vec![item(
            "autopilot:1",
            NeedsYouKind::RunStalled,
            vec![
                NeedsYouActionKind::Resume,
                NeedsYouActionKind::Reply,
                NeedsYouActionKind::Ack,
            ],
        )],
    );
    state.modal = Modal::NeedsYou {
        selected: 0,
        input: None,
    };
    handle_key(key(KeyCode::Char('y')), &mut state, Some(&tx)).await;
    assert!(matches!(
        drain(&mut rx).as_slice(),
        [ClientFrame::NeedsYouAct { item_id, action: NeedsYouAction::Resume, .. }]
            if item_id == "autopilot:1"
    ));
}

#[tokio::test]
async fn demo_mode_resumes_the_waiting_run_locally() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    state.skip_intro();
    assert_eq!(state.mission.waiting.len(), 1, "demo seeds a waiting run");
    let sid = state.mission.waiting[0].session_id;
    handle_key(ctrl('x'), &mut state, None).await;
    let idx = state
        .mission_rows()
        .iter()
        .position(|r| matches!(r, crate::app::MissionRow::Waiting(_)))
        .unwrap();
    if let Modal::Mission { selected, .. } = &mut state.modal {
        *selected = idx;
    }
    handle_key(key(KeyCode::Char('y')), &mut state, None).await;
    assert!(state.mission.waiting.is_empty());
    assert!(state.find_session(sid).is_some_and(|s| s.parked.is_none()));
}

#[tokio::test]
async fn awaiting_ci_rows_open_their_card_and_never_interrupt() {
    let mut state = live_state();
    let (tx, mut rx) = mpsc::channel(16);
    handle_key(ctrl('x'), &mut state, Some(&tx)).await;
    drain(&mut rx);
    let task_id = Uuid::new_v4();
    let snapshot = MissionSnapshot {
        shipping: vec![hespa_proto::MissionShipping {
            task_id,
            board: "default".to_owned(),
            title: "Add OAuth login".to_owned(),
            bot_name: "coder".to_owned(),
            session_id: Some(Uuid::new_v4()),
            pr_url: Some("https://example.com/acme/app/pull/42".to_owned()),
            ship: hespa_proto::KanbanShipState {
                pr_number: Some(42),
                ci: hespa_proto::KanbanCiState::Pending,
                ..Default::default()
            },
            updated_at: Utc::now(),
        }],
        generated_at: Utc::now(),
        ..MissionSnapshot::default()
    };
    state.apply_server_frame(ServerFrame::MissionControl { snapshot });

    // `x` explains instead of interrupting the shipped card's session.
    handle_key(key(KeyCode::Char('x')), &mut state, Some(&tx)).await;
    assert!(drain(&mut rx).is_empty());
    assert!(
        state
            .status_banner
            .as_deref()
            .is_some_and(|b| b.contains("Waiting for CI"))
    );

    // Enter opens the Kanban card (PR, checks, re-check / merge).
    handle_key(key(KeyCode::Enter), &mut state, Some(&tx)).await;
    assert!(matches!(
        &state.modal,
        Modal::Kanban { mode: crate::app::KanbanModalMode::Detail { task_id: id, .. }, .. } if *id == task_id
    ));
    assert!(matches!(
        drain(&mut rx).as_slice(),
        [ClientFrame::ListKanban { board: None }]
    ));
}

#[tokio::test]
async fn demo_mode_lists_the_awaiting_ci_card_in_mission_control() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    state.skip_intro();
    assert_eq!(
        state.mission.shipping.len(),
        1,
        "demo seeds a card awaiting CI"
    );
    let task_id = state.mission.shipping[0].task_id;
    handle_key(ctrl('x'), &mut state, None).await;
    let idx = state
        .mission_rows()
        .iter()
        .position(|r| matches!(r, crate::app::MissionRow::Shipping(_)))
        .unwrap();
    if let Modal::Mission { selected, .. } = &mut state.modal {
        *selected = idx;
    }
    handle_key(key(KeyCode::Enter), &mut state, None).await;
    assert!(matches!(
        &state.modal,
        Modal::Kanban { mode: crate::app::KanbanModalMode::Detail { task_id: id, .. }, .. } if *id == task_id
    ));
}
