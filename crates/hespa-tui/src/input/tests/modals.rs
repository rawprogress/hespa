use super::*;

#[tokio::test]
async fn postfach_approval_and_jobs_toggle_work_via_modal_keys() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    assert_eq!(state.unread_inbox_count(), 3);

    state.modal = Modal::Postfach { selected: 0 };
    // First entry is pending pairing code; approve it, then approve proposal.
    let quit = handle_key(
        KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE),
        &mut state,
        None,
    )
    .await;
    assert!(!quit);
    assert_eq!(state.unread_inbox_count(), 2);

    let quit = handle_key(
        KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE),
        &mut state,
        None,
    )
    .await;
    assert!(!quit);
    assert_eq!(state.unread_inbox_count(), 1);

    state.modal = Modal::Jobs {
        selected: 0,
        mode: crate::app::JobsModalMode::Browse,
    };
    assert!(state.active_bot_jobs()[0].enabled);
    let _ = handle_key(
        KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE),
        &mut state,
        None,
    )
    .await;
    assert!(!state.active_bot_jobs()[0].enabled);

    let before_count = state.active_bot_jobs().len();
    let _ = handle_key(
        KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE),
        &mut state,
        None,
    )
    .await;
    assert_eq!(state.active_bot_jobs().len(), before_count - 1);
}

#[tokio::test]
async fn rooms_modal_creates_room_with_selected_bots_and_sends_mentions() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(16);

    state.modal = Modal::Rooms {
        selected: 0,
        input: String::new(),
        mode: RoomsModalMode::Chat,
    };

    handle_key(
        KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    handle_paste("perf-warroom", &mut state);
    handle_key(
        KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    handle_key(
        KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    handle_key(
        KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    handle_key(
        KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::CreateRoom { ref name, ref bot_ids })
            if name == "perf-warroom" && bot_ids.len() == 2
    ));

    handle_paste("@architect check latency", &mut state);
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::SendRoomMessage { ref text, .. })
            if text == "@architect check latency"
    ));
}

#[tokio::test]
async fn slash_clear_emits_clear_session_and_updates_demo_notice() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    state.focus = Focus::Composer;
    let active_sid = state.active_session_id().expect("demo session present");
    let (tx, mut rx) = mpsc::channel(16);

    state.composer_set("/clear");
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::ClearSession { session_id }) if session_id == active_sid
    ));
    assert!(state.composer.is_empty());
    assert!(state.pending_attachments.is_empty());
    assert_eq!(state.status_banner.as_deref(), Some("Context cleared"));

    // Demo mode appends SystemNotice and shows toast
    let mut demo = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    demo.focus = Focus::Composer;
    let demo_sid = demo.active_session_id().expect("demo session present");
    let before = demo.events_by_session.get(&demo_sid).map_or(0, Vec::len);
    demo.composer_set("/clear");
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut demo,
        None,
    )
    .await;
    let events = demo.events_by_session.get(&demo_sid).expect("demo events");
    assert_eq!(events.len(), before + 1);
    assert!(matches!(
        events.last().map(|e| &e.payload),
        Some(EventPayload::SystemNotice { message })
            if message == "Context cleared — next message starts a fresh session."
    ));
    assert_eq!(demo.status_banner.as_deref(), Some("Context cleared"));
}

#[tokio::test]
async fn routines_modal_run_now_edit_presets_toggle_and_run_history_loading() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    let (tx, mut rx) = mpsc::channel(32);

    let bot_jobs: Vec<_> = state.active_bot_jobs().into_iter().cloned().collect();
    assert!(bot_jobs.len() >= 2);
    let first_id = bot_jobs[0].id;
    let second_id = bot_jobs[1].id;

    // 1. `/routines` alias opens Modal::Jobs and emits ListJobs + ListJobRuns
    state.composer = "/routines".to_owned();
    state.composer_cursor = state.composer.len();
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(state.modal, Modal::Jobs { selected: 0, .. }));
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::ListJobs { bot_id: None })
    ));
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::ListJobRuns { job_id: Some(jid), limit: 20 }) if jid == first_id
    ));

    // 2. Pressing `r` triggers RunJobNow + immediate toast
    handle_key(
        KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::RunJobNow { job_id }) if job_id == first_id
    ));
    assert!(
        state
            .status_banner
            .as_deref()
            .is_some_and(|b| b.contains("Running routine"))
    );

    // 3. Pressing `Down` moves selection and loads ListJobRuns for the newly selected routine
    handle_key(
        KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::ListJobRuns { job_id: Some(jid), limit: 20 }) if jid == second_id
    ));

    // 4. Pressing `t` toggles enabled/paused
    handle_key(
        KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::ToggleJob { job_id, .. }) if job_id == second_id
    ));

    // 5. Pressing `e` opens Modal::CreateJob pre-filled with editing_job_id, Enter sends UpdateJob
    handle_key(
        KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        state.modal,
        Modal::CreateJob {
            editing_job_id: Some(jid),
            ..
        } if jid == second_id
    ));
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::UpdateJob { job_id, .. }) if job_id == second_id
    ));

    // 6. Pressing `n` then `1` (Nightly Skill Evolution) then `3` (Daily Auto-Backup) creates System Action without prompt
    handle_key(
        KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    handle_key(
        KeyEvent::new(KeyCode::Char('1'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        &state.modal,
        Modal::CreateJob { name, action_idx: 1, .. } if name == "nightly-skill-evolution"
    ));
    handle_key(
        KeyEvent::new(KeyCode::Char('3'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        &state.modal,
        Modal::CreateJob { name, action_idx: 3, .. } if name == "daily-auto-backup"
    ));
    // Tab to Timezone (field 7) and toggle to UTC
    for _ in 0..7 {
        handle_key(
            KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
            &mut state,
            Some(&tx),
        )
        .await;
    }
    handle_key(
        KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::CreateJob { ref spec })
            if spec.name == "daily-auto-backup"
                && matches!(spec.action, hespa_proto::JobAction::Backup { keep_last: Some(7), .. })
                && spec.prompt.is_empty()
                && !spec.use_local_tz
    ));
}

fn select_session_titled(state: &mut AppState, title: &str) {
    let sid = state
        .sessions_by_bot
        .values()
        .flatten()
        .find(|s| s.title == title)
        .map(|s| s.id)
        .unwrap();
    state.selected_session_id = Some(sid);
}

#[test]
fn tasks_slash_command_parses_and_is_listed_in_menu_and_popup() {
    use crate::app::{
        CommandAction, PALETTE_COMMANDS, SLASH_COMMANDS, SlashCommand, parse_slash_command,
    };
    assert_eq!(parse_slash_command("/tasks"), Some(SlashCommand::Tasks));
    assert_eq!(parse_slash_command("  /TASKS  "), Some(SlashCommand::Tasks));
    assert!(SLASH_COMMANDS.iter().any(|c| c.name == "/tasks"));
    assert!(
        PALETTE_COMMANDS
            .iter()
            .any(|c| c.action == CommandAction::OpenTasks && c.label == "Background Tasks")
    );
}

#[tokio::test]
async fn tasks_slash_command_opens_modal_and_enter_expands_subagent_card() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.motion.intro = None;
    select_session_titled(&mut state, "ws-auth-audit");
    state.focus = Focus::Composer;
    state.composer_set("/tasks");
    state.slash_popup_dismissed = true;
    handle_key(press(KeyCode::Enter), &mut state, None).await;
    assert_eq!(state.modal, Modal::Tasks { selected: 0 });
    // Nothing is sent to the engine for a built-in command.
    assert!(state.composer.is_empty());

    // Row 0 = running background agent; Enter expands its card in the timeline.
    assert!(!state.is_tool_expanded("toolu_demo_agent_notes"));
    handle_key(press(KeyCode::Enter), &mut state, None).await;
    assert_eq!(state.modal, Modal::None);
    assert!(state.is_tool_expanded("toolu_demo_agent_notes"));

    // Navigation clamps to the available rows (2 running + 3 finished).
    state.open_tasks_modal();
    for _ in 0..10 {
        handle_key(press(KeyCode::Down), &mut state, None).await;
    }
    assert_eq!(state.modal, Modal::Tasks { selected: 4 });
    handle_key(press(KeyCode::Up), &mut state, None).await;
    assert_eq!(state.modal, Modal::Tasks { selected: 3 });
    handle_key(press(KeyCode::Esc), &mut state, None).await;
    assert_eq!(state.modal, Modal::None);
}

#[tokio::test]
async fn clicking_status_strip_task_indicator_opens_tasks_modal() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.motion.intro = None;
    select_session_titled(&mut state, "ws-auth-audit");
    draw_frame(130, 40, &state);
    let strip = state.last_status_strip_area.get();
    let (start, end) = state.last_status_tasks_bounds.get();
    assert!(end > start, "task indicator should be rendered");
    handle_mouse(left_click(strip.x + start + 1, strip.y), &mut state, None).await;
    assert_eq!(state.modal, Modal::Tasks { selected: 0 });
}

#[tokio::test]
async fn tasks_menu_entry_requires_a_session() {
    let mut state = AppState::new(Theme::neutral(), false, PathBuf::from("/tmp/bots"));
    state.open_tasks_modal();
    assert_eq!(state.modal, Modal::None);
    assert_eq!(
        state.status_banner.as_deref(),
        Some("Select a session first")
    );
}

#[tokio::test]
#[allow(clippy::unwrap_used)]
async fn update_slash_command_menu_entry_and_modal_actions_send_frames() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    state.focus = Focus::Composer;
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(16);

    assert_eq!(
        crate::app::fuzzy_filter_commands("updates")
            .first()
            .map(|c| c.action),
        Some(crate::app::CommandAction::OpenUpdates)
    );

    state.composer_set("/update");
    state.slash_popup_dismissed = true;
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(
        state.modal,
        Modal::Updates {
            selected: 0,
            scroll: 0
        }
    );
    draw_frame(124, 44, &state);

    // Enter on the first row ("Update now") sends ApplyUpdate.
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(rx.try_recv(), Ok(ClientFrame::ApplyUpdate)));

    // Shortcuts: `a` toggles automatic updates, `c` checks again.
    handle_key(
        KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::SetAutoUpdate { enabled: false })
    ));
    assert!(state.update_status.as_ref().is_some_and(|s| !s.auto_update));
    handle_key(
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(rx.try_recv(), Ok(ClientFrame::CheckForUpdate)));

    // Mouse: clicking the "Check again" row runs it.
    draw_frame(124, 44, &state);
    let check_rect = state
        .last_update_action_hits
        .borrow()
        .iter()
        .find(|(_, a)| *a == crate::app::UpdateAction::CheckAgain)
        .map(|(r, _)| *r)
        .unwrap();
    handle_mouse(
        left_click(check_rect.x + 4, check_rect.y),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(rx.try_recv(), Ok(ClientFrame::CheckForUpdate)));
    assert!(matches!(state.modal, Modal::Updates { selected: 1, .. }));

    handle_key(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(state.modal, Modal::None);

    // Clicking the header badge reopens the dialog.
    draw_frame(124, 44, &state);
    let badge = state.last_header_update_rect.get();
    assert!(badge.width > 0);
    handle_mouse(left_click(badge.x + 1, badge.y), &mut state, Some(&tx)).await;
    assert!(matches!(state.modal, Modal::Updates { .. }));
}

#[tokio::test]
#[allow(clippy::unwrap_used)]
async fn whats_new_dismiss_acks_and_version_notice_click_dismisses() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(16);

    let mut status = state.update_status.clone().unwrap();
    status.current_version = "0.0.1".to_owned();
    status.just_updated = Some(hespa_proto::AppliedUpdate {
        from_version: "0.0.0".to_owned(),
        to_version: "0.0.1".to_owned(),
        release_notes: Some("- Notes".to_owned()),
        release_url: None,
    });
    state.apply_server_frame(ServerFrame::UpdateStatus { status });
    assert_eq!(state.modal, Modal::WhatsNew { scroll: 0 });

    handle_key(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(state.modal, Modal::None);
    assert!(matches!(rx.try_recv(), Ok(ClientFrame::AckUpdateNotes)));

    // Outside-click dismissal also acks.
    state.whats_new_seen = None;
    let mut again = state.update_status.clone().unwrap();
    again.just_updated = Some(hespa_proto::AppliedUpdate {
        from_version: "0.0.0".to_owned(),
        to_version: "0.0.1".to_owned(),
        release_notes: None,
        release_url: None,
    });
    state.apply_update_status(again);
    assert_eq!(state.modal, Modal::WhatsNew { scroll: 0 });
    draw_frame(120, 40, &state);
    handle_mouse(left_click(0, 0), &mut state, Some(&tx)).await;
    assert_eq!(state.modal, Modal::None);
    assert!(matches!(rx.try_recv(), Ok(ClientFrame::AckUpdateNotes)));

    // The daemon runs an older build: the notice strip shows and `×` hides it.
    draw_frame(120, 40, &state);
    let dismiss = state.last_version_notice_dismiss_rect.get();
    assert!(dismiss.width > 0);
    handle_mouse(left_click(dismiss.x + 1, dismiss.y), &mut state, Some(&tx)).await;
    assert!(state.visible_version_notice().is_none());
    assert!(state.version_mismatch().is_some());
}

#[tokio::test]
#[allow(clippy::unwrap_used)]
async fn opening_updates_modal_checks_once_when_never_checked() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    state.focus = Focus::Composer;
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(16);
    let open = |state: &mut AppState| {
        state.modal = Modal::None;
        state.composer_set("/update");
        state.slash_popup_dismissed = true;
    };

    // Never checked yet: opening the dialog sends exactly one CheckForUpdate.
    state.update_status.as_mut().unwrap().last_checked_at = None;
    open(&mut state);
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(state.modal, Modal::Updates { .. }));
    assert!(matches!(rx.try_recv(), Ok(ClientFrame::CheckForUpdate)));
    assert!(rx.try_recv().is_err());

    // Already checked, disabled, or a check in flight: no automatic check.
    for (checked, phase) in [
        (true, hespa_proto::UpdatePhase::Available),
        (false, hespa_proto::UpdatePhase::Disabled),
        (false, hespa_proto::UpdatePhase::Checking),
    ] {
        let status = state.update_status.as_mut().unwrap();
        status.last_checked_at = checked.then(chrono::Utc::now);
        status.phase = phase;
        open(&mut state);
        handle_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &mut state,
            Some(&tx),
        )
        .await;
        assert!(matches!(state.modal, Modal::Updates { .. }));
        assert!(rx.try_recv().is_err(), "{phase:?} must not auto-check");
    }

    // `/update check` sends a single check even when never checked.
    let status = state.update_status.as_mut().unwrap();
    status.last_checked_at = None;
    status.phase = hespa_proto::UpdatePhase::Idle;
    state.modal = Modal::None;
    state.composer_set("/update check");
    state.slash_popup_dismissed = true;
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(rx.try_recv(), Ok(ClientFrame::CheckForUpdate)));
    assert!(rx.try_recv().is_err());
}

#[test]
fn image_slash_command_opens_the_viewer_at_the_newest_image_of_the_demo_thread() {
    use crate::app::{SLASH_COMMANDS, SlashCommand, parse_slash_command};
    assert_eq!(parse_slash_command("/image"), Some(SlashCommand::OpenImage));
    assert!(SLASH_COMMANDS.iter().any(|c| c.name == "/image"));
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.motion.intro = None;
    select_session_titled(&mut state, "ws-auth-audit");
    assert!(super::super::modals_image::open_image_viewer(
        &mut state, None
    ));
    let Modal::ImageViewer(viewer) = &state.modal else {
        panic!("viewer expected, got {:?}", state.modal);
    };
    let names: Vec<&str> = viewer.images.iter().map(|i| i.filename.as_str()).collect();
    assert_eq!(names, ["auth-flow.png", "image-1a2b3c4d.png"]);
    assert_eq!(viewer.index, 1, "starts at the newest image");
}

#[tokio::test]
async fn channels_view_opens_from_slash_and_palette_refreshes_and_live_updates() {
    use hespa_proto::{ChannelKind, ChannelState, ChannelStatus};

    let mut state = AppState::new(Theme::neutral(), false, PathBuf::from("/tmp/bots"));
    state.focus = Focus::Composer;
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(16);

    assert_eq!(
        crate::app::fuzzy_filter_commands("channels")
            .first()
            .map(|c| c.action),
        Some(crate::app::CommandAction::OpenChannels)
    );

    state.composer_set("/channels");
    state.slash_popup_dismissed = true;
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(state.modal, Modal::Channels { selected: 0 });
    assert!(matches!(rx.try_recv(), Ok(ClientFrame::ListChannels)));

    // Reply, then a live push replaces the list.
    state.apply_server_frame(ServerFrame::ChannelStatuses {
        channels: vec![
            ChannelStatus::new(ChannelKind::Telegram, ChannelState::Connected),
            ChannelStatus::new(ChannelKind::Matrix, ChannelState::Starting),
        ],
    });
    assert_eq!(state.channel_statuses.len(), 2);
    let mut failed = ChannelStatus::new(ChannelKind::Matrix, ChannelState::Failed);
    failed.detail = Some("M_UNKNOWN_TOKEN".to_owned());
    state.apply_server_frame(ServerFrame::ChannelStatuses {
        channels: vec![
            ChannelStatus::new(ChannelKind::Telegram, ChannelState::Connected),
            failed,
        ],
    });

    // Down selects Matrix, and stays on the last row.
    for _ in 0..3 {
        handle_key(
            KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
            &mut state,
            Some(&tx),
        )
        .await;
    }
    assert_eq!(state.modal, Modal::Channels { selected: 1 });
    assert_eq!(
        state
            .selected_channel_status()
            .and_then(|s| s.detail.as_deref()),
        Some("M_UNKNOWN_TOKEN")
    );
    handle_key(
        KeyEvent::new(KeyCode::Up, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(state.modal, Modal::Channels { selected: 0 });

    // `r` re-lists.
    handle_key(
        KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(rx.try_recv(), Ok(ClientFrame::ListChannels)));

    // `p` jumps to the pairing requests (Inbox).
    handle_key(
        KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(state.modal, Modal::Postfach { .. }));
    let mut sent = Vec::new();
    while let Ok(frame) = rx.try_recv() {
        sent.push(frame);
    }
    assert!(
        sent.iter()
            .any(|f| matches!(f, ClientFrame::ListPairingCodes))
    );

    // Palette entry opens it too; Esc closes.
    state.modal = Modal::None;
    super::super::actions::execute_command_action(
        crate::app::CommandAction::OpenChannels,
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(state.modal, Modal::Channels { .. }));
    assert!(matches!(rx.try_recv(), Ok(ClientFrame::ListChannels)));
    handle_key(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(state.modal, Modal::None);
}

#[tokio::test]
async fn channels_view_in_demo_mode_sends_nothing() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.focus = Focus::Composer;
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(16);
    state.composer_set("/channels");
    state.slash_popup_dismissed = true;
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(state.modal, Modal::Channels { selected: 0 });
    assert_eq!(state.channel_statuses.len(), 6);
    handle_key(
        KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(rx.try_recv().is_err());
    assert_eq!(
        state.status_banner.as_deref(),
        Some("Demo: channel status refreshed")
    );
}

#[tokio::test]
#[allow(clippy::unwrap_used)]
async fn pair_and_devices_commands_open_the_modal_and_send_frames() {
    use hespa_proto::{RemoteNotifyStatus, WebSessionInfo, WebSessionOrigin};

    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    state.web_sessions.clear();
    state.focus = Focus::Composer;
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(16);

    assert_eq!(
        crate::app::fuzzy_filter_commands("pair a phone")
            .first()
            .map(|c| c.action),
        Some(crate::app::CommandAction::PairDevice)
    );

    state.composer_set("/pair");
    state.slash_popup_dismissed = true;
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(state.modal, Modal::Devices { selected: 0 });
    assert!(matches!(rx.try_recv(), Ok(ClientFrame::ListWebSessions)));
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::CreatePairing { ttl_secs: None })
    ));

    let now = chrono::Utc::now();
    let device = |id: &str, label: &str| WebSessionInfo {
        id: id.to_owned(),
        label: label.to_owned(),
        origin: WebSessionOrigin::Pairing,
        created_at: now,
        last_seen_at: now,
        expires_at: now + chrono::Duration::days(30),
        push_subscriptions: 0,
    };
    state.apply_server_frame(ServerFrame::WebSessions {
        sessions: vec![device("old1", "Mac · Firefox")],
        notify: RemoteNotifyStatus::default(),
    });
    let mut pairing = AppState::demo_pairing();
    pairing.code = "ABCDEFGH".to_owned();
    state.apply_server_frame(ServerFrame::PairingCreated { pairing });
    assert!(state.active_pairing().is_some());
    assert!(state.devices_poll_due(std::time::Instant::now() + std::time::Duration::from_secs(4)));

    // Same devices: the pairing code stays up. A new device clears it.
    state.apply_server_frame(ServerFrame::WebSessions {
        sessions: vec![device("old1", "Mac · Firefox")],
        notify: RemoteNotifyStatus::default(),
    });
    assert!(state.pairing.is_some());
    state.apply_server_frame(ServerFrame::WebSessions {
        sessions: vec![
            device("old1", "Mac · Firefox"),
            device("new2", "iPhone · Safari"),
        ],
        notify: RemoteNotifyStatus::default(),
    });
    assert!(state.pairing.is_none());
    assert_eq!(
        state.status_banner.as_deref(),
        Some("Paired: iPhone · Safari")
    );

    // Select the second device and sign it out: `d` needs a second press too.
    handle_key(
        KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    handle_key(
        KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(rx.try_recv().is_err());
    assert_eq!(state.devices_revoke_armed.as_deref(), Some("new2"));
    // Moving the selection disarms the confirmation.
    handle_key(
        KeyEvent::new(KeyCode::Up, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(state.devices_revoke_armed.is_none());
    handle_key(
        KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    for _ in 0..2 {
        handle_key(
            KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE),
            &mut state,
            Some(&tx),
        )
        .await;
    }
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::RevokeWebSession { id }) if id == "new2"
    ));

    // `A` needs a second press before signing out everything.
    handle_key(
        KeyEvent::new(KeyCode::Char('A'), KeyModifiers::SHIFT),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(rx.try_recv().is_err());
    handle_key(
        KeyEvent::new(KeyCode::Char('A'), KeyModifiers::SHIFT),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::RevokeWebSession { id }) if id == "all"
    ));

    handle_key(
        KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::SendTestNotification {
            priority: Some(hespa_proto::NotifyPriority::Default)
        })
    ));
    // `u` cycles the test priority (normal → high → urgent).
    for _ in 0..2 {
        handle_key(
            KeyEvent::new(KeyCode::Char('u'), KeyModifiers::NONE),
            &mut state,
            Some(&tx),
        )
        .await;
    }
    handle_key(
        KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::SendTestNotification {
            priority: Some(hespa_proto::NotifyPriority::Urgent)
        })
    ));
    state.apply_server_frame(ServerFrame::TestNotificationSent {
        channels: vec!["held".to_owned()],
    });
    assert!(
        state
            .status_banner
            .as_deref()
            .unwrap_or("")
            .contains("held")
    );
    state.apply_server_frame(ServerFrame::TestNotificationSent {
        channels: vec!["ntfy".to_owned()],
    });
    assert_eq!(
        state.status_banner.as_deref(),
        Some("Test notification sent via ntfy")
    );

    // Mouse: clicking the "Refresh" action row re-lists devices.
    draw_frame(124, 44, &state);
    let refresh = state
        .last_devices_action_hits
        .borrow()
        .iter()
        .find(|(_, a)| *a == crate::app::DevicesAction::Refresh)
        .map(|(r, _)| *r)
        .unwrap();
    handle_mouse(left_click(refresh.x + 1, refresh.y), &mut state, Some(&tx)).await;
    assert!(matches!(rx.try_recv(), Ok(ClientFrame::ListWebSessions)));

    handle_key(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(state.modal, Modal::None);
}
