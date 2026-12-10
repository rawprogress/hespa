use super::*;

#[tokio::test]
async fn kanban_five_column_navigation_filter_keys_epic_and_inline_edit() {
    use crate::app::KanbanModalMode;
    use hespa_proto::{KanbanStatus, KanbanTask, KanbanWorkspaceMode};

    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    let now = chrono::Utc::now();
    let mk = |title: &str, status: KanbanStatus| KanbanTask {
        id: Uuid::new_v4(),
        board: state.kanban_board.clone(),
        title: title.to_owned(),
        body: "details".to_owned(),
        status,
        assignee_bot_id: None,
        reviewer_bot_id: None,
        workspace_mode: KanbanWorkspaceMode::BotCwd,
        worktree_path: None,
        session_id: None,
        pr_url: None,
        goal_mode: false,
        quality_gate_cmd: None,
        parent_ids: Vec::new(),
        artifacts: Vec::new(),
        retries: 0,
        max_retries: 3,
        last_error: None,
        ship: Default::default(),
        created_at: now,
        updated_at: now,
    };
    state.kanban_tasks = vec![
        mk("Todo A", KanbanStatus::Todo),
        mk("Todo B", KanbanStatus::Todo),
        mk("Ready A", KanbanStatus::Ready),
        mk("Running A", KanbanStatus::Running),
        mk("Review A", KanbanStatus::Review),
        mk("Done A", KanbanStatus::Done),
    ];

    let (tx, mut rx) = mpsc::channel::<ClientFrame>(32);
    // Start in 5-column All mode on Todo A.
    let todo_a_idx = state
        .visible_kanban_tasks(None)
        .iter()
        .position(|t| t.title == "Todo A")
        .unwrap();
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: todo_a_idx,
        mode: KanbanModalMode::Browse,
    };

    // Down stays inside Todo column -> moves from Todo A to Todo B!
    handle_key(
        KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    let cur_title = |st: &AppState| -> String {
        if let Modal::Kanban {
            status_filter,
            selected,
            ..
        } = st.modal
        {
            st.visible_kanban_tasks(status_filter)[selected]
                .title
                .clone()
        } else {
            String::new()
        }
    };
    assert_eq!(cur_title(&state), "Todo B");

    // Right moves across columns: Todo -> Ready -> Running -> Review -> Done.
    handle_key(
        KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(cur_title(&state), "Ready A");
    handle_key(
        KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(cur_title(&state), "Running A");
    handle_key(
        KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(cur_title(&state), "Review A");
    handle_key(
        KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(cur_title(&state), "Done A");

    // Left moves back to Review.
    handle_key(
        KeyEvent::new(KeyCode::Char('h'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(cur_title(&state), "Review A");

    // `1..7` jumps directly to status filters; `1` returns to All.
    handle_key(
        KeyEvent::new(KeyCode::Char('2'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        state.modal,
        Modal::Kanban {
            status_filter: Some(KanbanStatus::Todo),
            ..
        }
    ));
    handle_key(
        KeyEvent::new(KeyCode::Char('1'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        state.modal,
        Modal::Kanban {
            status_filter: None,
            ..
        }
    ));

    // Uppercase `'E'` opens PlanEpic just like lowercase `'e'`.
    handle_key(
        KeyEvent::new(KeyCode::Char('E'), KeyModifiers::SHIFT),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        state.modal,
        Modal::Kanban {
            mode: KanbanModalMode::PlanEpic { .. },
            ..
        }
    ));
    handle_key(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;

    // Inline Edit/Reassign via `'a'` emits `ClientFrame::UpdateKanbanTask`.
    handle_key(
        KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        state.modal,
        Modal::Kanban {
            mode: KanbanModalMode::Edit { .. },
            ..
        }
    ));
    handle_key(
        KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    handle_key(
        KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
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
        Ok(ClientFrame::UpdateKanbanTask {
            assignee_bot_id: Some(Some(_)),
            ..
        })
    ));
}

#[tokio::test]
async fn open_kanban_and_refresh_fetch_all_boards_and_b_cycles_board_filter() {
    use crate::app::KanbanModalMode;
    use hespa_proto::{KanbanStatus, KanbanTask, KanbanWorkspaceMode};

    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    state.focus = Focus::Composer;
    let now = chrono::Utc::now();
    state.kanban_tasks = vec![
        KanbanTask {
            id: Uuid::new_v4(),
            board: "default".to_owned(),
            title: "Default task".to_owned(),
            body: String::new(),
            status: KanbanStatus::Todo,
            assignee_bot_id: None,
            reviewer_bot_id: None,
            workspace_mode: KanbanWorkspaceMode::BotCwd,
            worktree_path: None,
            session_id: None,
            pr_url: None,
            goal_mode: false,
            quality_gate_cmd: None,
            parent_ids: Vec::new(),
            artifacts: Vec::new(),
            retries: 0,
            max_retries: 3,
            last_error: None,
            ship: Default::default(),
            created_at: now,
            updated_at: now,
        },
        KanbanTask {
            id: Uuid::new_v4(),
            board: "project-x".to_owned(),
            title: "Custom board task".to_owned(),
            body: String::new(),
            status: KanbanStatus::Ready,
            assignee_bot_id: None,
            reviewer_bot_id: None,
            workspace_mode: KanbanWorkspaceMode::BotCwd,
            worktree_path: None,
            session_id: None,
            pr_url: None,
            goal_mode: false,
            quality_gate_cmd: None,
            parent_ids: Vec::new(),
            artifacts: Vec::new(),
            retries: 0,
            max_retries: 3,
            last_error: None,
            ship: Default::default(),
            created_at: now,
            updated_at: now,
        },
    ];

    let (tx, mut rx) = mpsc::channel(16);

    // Opening `/kanban` sends ListKanban { board: None } so all boards load immediately.
    state.composer_set("/kanban");
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        state.modal,
        Modal::Kanban {
            mode: KanbanModalMode::Browse,
            ..
        }
    ));
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::ListKanban { board: None })
    ));
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::ListKanbanContracts)
    ));
    assert!(matches!(rx.try_recv(), Ok(ClientFrame::ListKanbanPlans)));
    assert_eq!(state.kanban_board_filter, None);
    assert_eq!(state.visible_kanban_tasks(None).len(), 2);

    // `r` refresh also sends ListKanban { board: None }.
    handle_key(
        KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::ListKanban { board: None })
    ));

    // `b` cycles None -> "default" -> "project-x" -> None.
    handle_key(
        KeyEvent::new(KeyCode::Char('b'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(state.kanban_board_filter.as_deref(), Some("default"));
    assert_eq!(state.visible_kanban_tasks(None).len(), 1);
    assert_eq!(state.visible_kanban_tasks(None)[0].title, "Default task");

    handle_key(
        KeyEvent::new(KeyCode::Char('b'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(state.kanban_board_filter.as_deref(), Some("project-x"));
    assert_eq!(state.active_kanban_target_board(), "project-x");
    assert_eq!(state.visible_kanban_tasks(None).len(), 1);
    assert_eq!(
        state.visible_kanban_tasks(None)[0].title,
        "Custom board task"
    );

    handle_key(
        KeyEvent::new(KeyCode::Char('b'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(state.kanban_board_filter, None);
    assert_eq!(state.active_kanban_target_board(), "default");
    assert_eq!(state.visible_kanban_tasks(None).len(), 2);
}

#[tokio::test]
async fn kanban_detail_reply_and_resume_paste_and_scroll() {
    use crate::app::{KanbanDetailInputMode, KanbanModalMode};

    let mut state = AppState::new(Theme::neutral(), false, PathBuf::from("/tmp/hespa/bots"));
    let (tx, mut rx) = mpsc::channel(16);
    let task_id = Uuid::new_v4();
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::Detail {
            task_id,
            comment_input: String::new(),
            input_mode: KanbanDetailInputMode::None,
            scroll: 0,
        },
    };

    // Scrolling with Down / PageDown / Up / PageUp / mouse wheel.
    handle_key(
        KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    handle_key(
        KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        state.modal,
        Modal::Kanban {
            mode: KanbanModalMode::Detail { scroll: 11, .. },
            ..
        }
    ));
    handle_key(
        KeyEvent::new(KeyCode::Up, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        state.modal,
        Modal::Kanban {
            mode: KanbanModalMode::Detail { scroll: 10, .. },
            ..
        }
    ));
    handle_mouse(
        MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 40,
            row: 10,
            modifiers: KeyModifiers::NONE,
        },
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        state.modal,
        Modal::Kanban {
            mode: KanbanModalMode::Detail { scroll: 13, .. },
            ..
        }
    ));

    // Press `r` -> enters ReplyAndResume mode, supports bracketed paste, Enter sends ReplyKanbanTask.
    handle_key(
        KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        state.modal,
        Modal::Kanban {
            mode: KanbanModalMode::Detail {
                input_mode: KanbanDetailInputMode::ReplyAndResume,
                scroll: 13,
                ..
            },
            ..
        }
    ));
    assert!(state.modal.is_text_input_submode());

    handle_paste("Approved: use WAL mode", &mut state);
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::ReplyKanbanTask {
            task_id: tid,
            ref message,
            resume: true,
        }) if tid == task_id && message == "Approved: use WAL mode"
    ));
    assert_eq!(
        state.status_banner.as_deref(),
        Some("Sent decision & resumed task")
    );
    assert!(matches!(
        state.modal,
        Modal::Kanban {
            mode: KanbanModalMode::Detail {
                input_mode: KanbanDetailInputMode::None,
                ..
            },
            ..
        }
    ));

    // Esc while in ReplyAndResume cancels input cleanly without leaving Detail.
    handle_key(
        KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    handle_paste("draft", &mut state);
    handle_key(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        state.modal,
        Modal::Kanban {
            mode: KanbanModalMode::Detail {
                input_mode: KanbanDetailInputMode::None,
                ref comment_input,
                ..
            },
            ..
        } if comment_input.is_empty()
    ));

    // Shift+Enter, Ctrl+J, and multi-line paste insert newlines without submitting in ReplyAndResume & Comment.
    handle_key(
        KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    handle_paste("First line\r\nSecond line", &mut state);
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT),
        &mut state,
        Some(&tx),
    )
    .await;
    handle_paste("Third line", &mut state);
    handle_key(
        KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL),
        &mut state,
        Some(&tx),
    )
    .await;
    handle_paste("Fourth line", &mut state);
    assert!(rx.try_recv().is_err(), "newlines must not submit early");
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::ReplyKanbanTask {
            task_id: tid,
            ref message,
            resume: true,
        }) if tid == task_id && message == "First line\nSecond line\nThird line\nFourth line"
    ));

    // Comment mode also supports Shift+Enter / Ctrl+J / multi-line paste and submits AddKanbanComment.
    handle_key(
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    handle_paste("Note A\nNote B", &mut state);
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT),
        &mut state,
        Some(&tx),
    )
    .await;
    handle_paste("Note C", &mut state);
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::AddKanbanComment {
            task_id: tid,
            ref body,
            ..
        }) if tid == task_id && body == "Note A\nNote B\nNote C"
    ));
}

fn ship_test_task(title: &str, status: hespa_proto::KanbanStatus) -> hespa_proto::KanbanTask {
    let now = chrono::Utc::now();
    hespa_proto::KanbanTask {
        id: Uuid::new_v4(),
        board: "default".to_owned(),
        title: title.to_owned(),
        body: String::new(),
        status,
        assignee_bot_id: None,
        reviewer_bot_id: None,
        workspace_mode: hespa_proto::KanbanWorkspaceMode::Worktree,
        worktree_path: Some("/tmp/wt".to_owned()),
        session_id: None,
        pr_url: None,
        goal_mode: false,
        quality_gate_cmd: None,
        parent_ids: Vec::new(),
        artifacts: Vec::new(),
        retries: 0,
        max_retries: 2,
        last_error: None,
        ship: hespa_proto::KanbanShipState::default(),
        created_at: now,
        updated_at: now,
    }
}

fn kanban_detail(task_id: Uuid) -> Modal {
    Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: crate::app::KanbanModalMode::Detail {
            task_id,
            comment_input: String::new(),
            input_mode: crate::app::KanbanDetailInputMode::None,
            scroll: 0,
        },
    }
}

#[tokio::test]
async fn kanban_detail_ship_actions_emit_verdict_ship_recheck_and_merge_frames() {
    use hespa_proto::{KanbanMergeState, KanbanReviewVerdict, KanbanStatus};

    let mut state = AppState::new(Theme::neutral(), false, PathBuf::from("/tmp/bots"));
    let review = ship_test_task("Review me", KanbanStatus::Review);
    let mut awaiting = ship_test_task("Awaiting", KanbanStatus::AwaitingCi);
    awaiting.ship.pr_number = Some(42);
    let mut queued = ship_test_task("Queued", KanbanStatus::AwaitingCi);
    queued.ship.pr_number = Some(43);
    queued.ship.merge = KanbanMergeState::Queued;
    let (review_id, awaiting_id, queued_id) = (review.id, awaiting.id, queued.id);
    state.kanban_tasks = vec![review, awaiting, queued];
    let (tx, mut rx) = mpsc::channel(16);

    // `y` approves a task in Review.
    state.modal = kanban_detail(review_id);
    handle_key(key(KeyCode::Char('y')), &mut state, Some(&tx)).await;
    match rx.try_recv() {
        Ok(ClientFrame::KanbanReviewVerdict {
            task_id,
            verdict: KanbanReviewVerdict::Approve,
            findings,
            summary: None,
        }) => {
            assert_eq!(task_id, review_id);
            assert!(findings.is_empty());
        }
        other => panic!("expected approve verdict, got {other:?}"),
    }

    // `n` opens the findings input; each non-empty line becomes one finding.
    handle_key(key(KeyCode::Char('n')), &mut state, Some(&tx)).await;
    assert!(state.modal.is_text_input_submode());
    for c in "Fix clippy lint".chars() {
        handle_key(key(KeyCode::Char(c)), &mut state, Some(&tx)).await;
    }
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT),
        &mut state,
        Some(&tx),
    )
    .await;
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT),
        &mut state,
        Some(&tx),
    )
    .await;
    for c in "- Add a regression test".chars() {
        handle_key(key(KeyCode::Char(c)), &mut state, Some(&tx)).await;
    }
    handle_key(key(KeyCode::Enter), &mut state, Some(&tx)).await;
    match rx.try_recv() {
        Ok(ClientFrame::KanbanReviewVerdict {
            task_id,
            verdict: KanbanReviewVerdict::Changes,
            findings,
            ..
        }) => {
            assert_eq!(task_id, review_id);
            assert_eq!(
                findings,
                vec![
                    "Fix clippy lint".to_owned(),
                    "Add a regression test".to_owned()
                ]
            );
        }
        other => panic!("expected changes verdict, got {other:?}"),
    }
    assert!(!state.modal.is_text_input_submode());
    assert_eq!(
        state.status_banner.as_deref(),
        Some("Requested changes (2 findings)")
    );

    // `p` ships a worktree task that has no PR yet.
    handle_key(key(KeyCode::Char('p')), &mut state, Some(&tx)).await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::ShipKanbanTask { task_id }) if task_id == review_id
    ));

    // `C` rechecks CI and `m` merges an awaiting-CI task.
    state.modal = kanban_detail(awaiting_id);
    handle_key(
        KeyEvent::new(KeyCode::Char('C'), KeyModifiers::SHIFT),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::RecheckKanbanCi { task_id }) if task_id == awaiting_id
    ));
    handle_key(key(KeyCode::Char('m')), &mut state, Some(&tx)).await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::MergeKanbanTask { task_id }) if task_id == awaiting_id
    ));

    // Unavailable actions send nothing and explain why.
    handle_key(key(KeyCode::Char('y')), &mut state, Some(&tx)).await;
    assert!(rx.try_recv().is_err());
    assert_eq!(
        state.status_banner.as_deref(),
        Some("Approve is only available in Review")
    );
    handle_key(key(KeyCode::Char('p')), &mut state, Some(&tx)).await;
    assert!(rx.try_recv().is_err());
    state.modal = kanban_detail(queued_id);
    handle_key(key(KeyCode::Char('m')), &mut state, Some(&tx)).await;
    assert!(rx.try_recv().is_err());
    assert_eq!(
        state.status_banner.as_deref(),
        Some("Merge needs a shipped PR that is not queued or merged yet")
    );
}

#[tokio::test]
async fn kanban_board_settings_modal_loads_edits_and_saves_settings() {
    use crate::app::KanbanModalMode;
    use hespa_proto::{KanbanBoardSettings, KanbanShipMode};

    let mut state = AppState::new(Theme::neutral(), false, PathBuf::from("/tmp/bots"));
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::Browse,
    };
    let (tx, mut rx) = mpsc::channel(16);

    // `S` opens the form for the active board and fetches its stored settings.
    handle_key(
        KeyEvent::new(KeyCode::Char('S'), KeyModifiers::SHIFT),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::GetKanbanBoardSettings { board }) if board == "default"
    ));
    assert!(matches!(
        state.modal,
        Modal::Kanban {
            mode: KanbanModalMode::BoardSettings { .. },
            ..
        }
    ));

    // The daemon reply fills the open form.
    state.apply_server_frame(ServerFrame::KanbanBoardSettings {
        settings: KanbanBoardSettings {
            board: "default".to_owned(),
            ship: Some(KanbanShipMode::Pr),
            auto_merge: None,
            draft: Some(true),
            labels: Some(vec!["bot".to_owned()]),
            max_review_rounds: Some(2),
            max_ci_fix_rounds: None,
            ..Default::default()
        },
    });
    match &state.modal {
        Modal::Kanban {
            mode:
                KanbanModalMode::BoardSettings {
                    ship_idx,
                    draft_idx,
                    labels,
                    max_review_rounds,
                    ..
                },
            ..
        } => {
            assert_eq!(*ship_idx, 1);
            assert_eq!(*draft_idx, 1);
            assert_eq!(labels, "bot");
            assert_eq!(max_review_rounds, "2");
        }
        other => panic!("expected board settings form, got {other:?}"),
    }

    // Ship → none, auto-merge → on, labels += ", nightly", max CI fixes = 0.
    handle_key(key(KeyCode::Right), &mut state, Some(&tx)).await;
    handle_key(key(KeyCode::Tab), &mut state, Some(&tx)).await;
    handle_key(key(KeyCode::Right), &mut state, Some(&tx)).await;
    handle_key(key(KeyCode::Tab), &mut state, Some(&tx)).await;
    handle_key(key(KeyCode::Tab), &mut state, Some(&tx)).await;
    for c in ", nightly".chars() {
        handle_key(key(KeyCode::Char(c)), &mut state, Some(&tx)).await;
    }
    handle_key(key(KeyCode::Tab), &mut state, Some(&tx)).await;
    handle_key(key(KeyCode::Tab), &mut state, Some(&tx)).await;
    // Non-digits are ignored in round-limit fields.
    handle_key(key(KeyCode::Char('x')), &mut state, Some(&tx)).await;
    handle_key(key(KeyCode::Char('0')), &mut state, Some(&tx)).await;
    handle_key(key(KeyCode::Enter), &mut state, Some(&tx)).await;
    match rx.try_recv() {
        Ok(ClientFrame::SetKanbanBoardSettings { settings }) => {
            assert_eq!(
                settings,
                KanbanBoardSettings {
                    board: "default".to_owned(),
                    ship: Some(KanbanShipMode::None),
                    auto_merge: Some(true),
                    draft: Some(true),
                    labels: Some(vec!["bot".to_owned(), "nightly".to_owned()]),
                    max_review_rounds: Some(2),
                    max_ci_fix_rounds: Some(0),
                    ..Default::default()
                }
            );
        }
        other => panic!("expected SetKanbanBoardSettings, got {other:?}"),
    }
    assert!(matches!(
        state.modal,
        Modal::Kanban {
            mode: KanbanModalMode::Browse,
            ..
        }
    ));

    // `/epic settings other` opens the form for an explicit board from the composer.
    state.modal = Modal::None;
    state.focus = Focus::Composer;
    state.composer_set("/epic settings other");
    handle_key(key(KeyCode::Enter), &mut state, Some(&tx)).await;
    let mut saw_get = false;
    while let Ok(frame) = rx.try_recv() {
        if let ClientFrame::GetKanbanBoardSettings { board } = frame {
            assert_eq!(board, "other");
            saw_get = true;
        }
    }
    assert!(saw_get);
    assert!(matches!(
        &state.modal,
        Modal::Kanban {
            mode: KanbanModalMode::BoardSettings { board, .. },
            ..
        } if board == "other"
    ));
    // Esc returns to the board.
    handle_key(key(KeyCode::Esc), &mut state, Some(&tx)).await;
    assert!(matches!(
        state.modal,
        Modal::Kanban {
            mode: KanbanModalMode::Browse,
            ..
        }
    ));
}

#[tokio::test]
async fn epic_report_key_and_slash_command_request_digest_and_show_markdown() {
    use crate::app::KanbanModalMode;
    use hespa_proto::EpicReport;

    let mut state = AppState::new(Theme::neutral(), false, PathBuf::from("/tmp/bots"));
    state.kanban_board_filter = Some("proj".to_owned());
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::Browse,
    };
    let (tx, mut rx) = mpsc::channel(16);

    // `R` requests the digest for the current board filter.
    handle_key(
        KeyEvent::new(KeyCode::Char('R'), KeyModifiers::SHIFT),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::GetEpicReport { board: Some(b) }) if b == "proj"
    ));
    assert!(draw_frame(140, 30, &state).contains("Loading epic report"));

    state.apply_server_frame(ServerFrame::EpicReport {
        report: EpicReport {
            board: Some("proj".to_owned()),
            generated_at: chrono::Utc::now(),
            counts: Vec::new(),
            items: Vec::new(),
            markdown: "# Epic report\n\n## Needs attention\n- Decide on cache TTL".to_owned(),
        },
    });
    let out = draw_frame(140, 30, &state);
    assert!(out.contains("Epic Report · board `proj`"));
    assert!(out.contains("Decide on cache TTL"));

    // Scroll keys move the read-only view; Esc returns to the board.
    handle_key(key(KeyCode::Down), &mut state, Some(&tx)).await;
    assert!(matches!(
        state.modal,
        Modal::Kanban {
            mode: KanbanModalMode::EpicReport { scroll: 1, .. },
            ..
        }
    ));
    handle_key(key(KeyCode::Esc), &mut state, Some(&tx)).await;
    assert!(matches!(
        state.modal,
        Modal::Kanban {
            mode: KanbanModalMode::Browse,
            ..
        }
    ));

    // `/epic report` from the composer opens the board and requests the digest.
    state.modal = Modal::None;
    state.focus = Focus::Composer;
    state.kanban_board_filter = None;
    state.composer_set("/epic report");
    handle_key(key(KeyCode::Enter), &mut state, Some(&tx)).await;
    let frames: Vec<ClientFrame> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    assert!(
        frames
            .iter()
            .any(|f| matches!(f, ClientFrame::GetEpicReport { board: None }))
    );
    assert!(matches!(
        state.modal,
        Modal::Kanban {
            mode: KanbanModalMode::EpicReport { board: None, .. },
            ..
        }
    ));
}

#[tokio::test]
async fn plan_epic_modal_sends_ship_and_auto_merge_overrides() {
    use crate::app::KanbanModalMode;
    use hespa_proto::KanbanShipMode;

    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::Browse,
    };
    let (tx, mut rx) = mpsc::channel(16);
    handle_key(key(KeyCode::Char('E')), &mut state, Some(&tx)).await;
    for c in "Ship OAuth".chars() {
        handle_key(key(KeyCode::Char(c)), &mut state, Some(&tx)).await;
    }
    // Field 3 = ship (inherit → pr), field 4 = auto-merge (inherit → off via ←).
    for _ in 0..3 {
        handle_key(key(KeyCode::Tab), &mut state, Some(&tx)).await;
    }
    handle_key(key(KeyCode::Right), &mut state, Some(&tx)).await;
    handle_key(key(KeyCode::Tab), &mut state, Some(&tx)).await;
    handle_key(key(KeyCode::Left), &mut state, Some(&tx)).await;
    handle_key(key(KeyCode::Enter), &mut state, Some(&tx)).await;
    match rx.try_recv() {
        Ok(ClientFrame::PlanEpic {
            spec,
            ship,
            auto_merge,
            ..
        }) => {
            assert_eq!(spec, "Ship OAuth");
            assert_eq!(ship, Some(KanbanShipMode::Pr));
            assert_eq!(auto_merge, Some(false));
        }
        other => panic!("expected PlanEpic, got {other:?}"),
    }
}

#[tokio::test]
async fn demo_mode_ship_actions_work_offline() {
    use crate::app::KanbanModalMode;
    use hespa_proto::{KanbanCiState, KanbanMergeState, KanbanStatus};

    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    let review_id = state
        .kanban_tasks
        .iter()
        .find(|t| t.status == KanbanStatus::Review)
        .map(|t| t.id)
        .unwrap();

    // Approve ships the worktree task as a PR awaiting CI.
    state.modal = kanban_detail(review_id);
    handle_key(key(KeyCode::Char('y')), &mut state, None).await;
    let task = state
        .kanban_tasks
        .iter()
        .find(|t| t.id == review_id)
        .unwrap();
    assert_eq!(task.status, KanbanStatus::AwaitingCi);
    assert_eq!(task.ship.pr_number, Some(129));
    assert_eq!(task.ship.ci, KanbanCiState::Pending);

    // Merge queues while pending; recheck turns CI green and merges.
    handle_key(key(KeyCode::Char('m')), &mut state, None).await;
    handle_key(
        KeyEvent::new(KeyCode::Char('C'), KeyModifiers::SHIFT),
        &mut state,
        None,
    )
    .await;
    let task = state
        .kanban_tasks
        .iter()
        .find(|t| t.id == review_id)
        .unwrap();
    assert_eq!(task.ship.merge, KanbanMergeState::Merged);
    assert_eq!(task.status, KanbanStatus::Done);

    // Board settings and epic report open from cached demo data without a daemon.
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::Browse,
    };
    handle_key(key(KeyCode::Char('S')), &mut state, None).await;
    assert!(matches!(
        &state.modal,
        Modal::Kanban {
            mode: KanbanModalMode::BoardSettings { ship_idx: 1, labels, .. },
            ..
        } if labels == "autopilot"
    ));
    handle_key(key(KeyCode::Esc), &mut state, None).await;
    handle_key(key(KeyCode::Char('R')), &mut state, None).await;
    let report = state.kanban_epic_report.as_ref().unwrap();
    assert!(report.markdown.contains("PR #129"));
    assert!(draw_frame(140, 30, &state).contains("Epic Report · all boards"));
}

#[tokio::test]
async fn kanban_plan_banner_keys_approve_and_reject_with_feedback() {
    use crate::app::KanbanModalMode;
    use hespa_proto::KanbanPlanStatus;

    // Demo fixtures (pending plan on `default`) wired to a daemon channel.
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::Browse,
    };
    let (tx, mut rx) = mpsc::channel(16);

    // `A` approves the banner plan.
    handle_key(
        KeyEvent::new(KeyCode::Char('A'), KeyModifiers::SHIFT),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::ApproveKanbanPlan { board }) if board == "default"
    ));

    // `X` opens the reject form; typed feedback goes to the architect.
    handle_key(
        KeyEvent::new(KeyCode::Char('X'), KeyModifiers::SHIFT),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        &state.modal,
        Modal::Kanban {
            mode: KanbanModalMode::RejectPlan { board, back_to_plans: false, .. },
            ..
        } if board == "default"
    ));
    assert!(state.modal.is_text_input_submode());
    for c in "Split the gateway task".chars() {
        handle_key(key(KeyCode::Char(c)), &mut state, Some(&tx)).await;
    }
    handle_key(key(KeyCode::Enter), &mut state, Some(&tx)).await;
    match rx.try_recv() {
        Ok(ClientFrame::RejectKanbanPlan { board, feedback }) => {
            assert_eq!(board, "default");
            assert_eq!(feedback.as_deref(), Some("Split the gateway task"));
        }
        other => panic!("expected RejectKanbanPlan, got {other:?}"),
    }
    assert!(matches!(
        state.modal,
        Modal::Kanban {
            mode: KanbanModalMode::Browse,
            ..
        }
    ));

    // A blank reject discards the plan (no feedback); Esc backs out without sending.
    handle_key(key(KeyCode::Char('X')), &mut state, Some(&tx)).await;
    handle_key(key(KeyCode::Esc), &mut state, Some(&tx)).await;
    assert!(rx.try_recv().is_err());
    handle_key(key(KeyCode::Char('X')), &mut state, Some(&tx)).await;
    handle_key(key(KeyCode::Enter), &mut state, Some(&tx)).await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::RejectKanbanPlan { feedback: None, .. })
    ));

    // A drafting plan cannot be approved yet.
    state.kanban_plans[0].status = KanbanPlanStatus::Drafting;
    handle_key(key(KeyCode::Char('A')), &mut state, Some(&tx)).await;
    assert!(rx.try_recv().is_err());
    assert!(
        state
            .status_banner
            .as_deref()
            .is_some_and(|b| b.contains("still being drafted"))
    );

    // Without open plans the keys only explain.
    state.kanban_plans.clear();
    handle_key(key(KeyCode::Char('X')), &mut state, Some(&tx)).await;
    assert!(rx.try_recv().is_err());
    assert_eq!(
        state.status_banner.as_deref(),
        Some("No epic plan waiting for approval")
    );
}

#[tokio::test]
async fn epic_plan_slash_commands_and_plans_list() {
    use crate::app::KanbanModalMode;

    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    let (tx, mut rx) = mpsc::channel(32);

    // `/plans` opens the board's plan list and fetches tasks + plans.
    state.focus = Focus::Composer;
    state.composer_set("/plans");
    handle_key(key(KeyCode::Enter), &mut state, Some(&tx)).await;
    assert!(matches!(
        state.modal,
        Modal::Kanban {
            mode: KanbanModalMode::Plans { selected: 0 },
            ..
        }
    ));
    let mut sent = Vec::new();
    while let Ok(frame) = rx.try_recv() {
        sent.push(frame);
    }
    assert!(
        sent.iter()
            .any(|f| matches!(f, ClientFrame::ListKanban { board: None }))
    );
    assert!(
        sent.iter()
            .any(|f| matches!(f, ClientFrame::ListKanbanPlans))
    );

    // `a` approves the selected plan; Enter jumps to its board.
    handle_key(key(KeyCode::Char('a')), &mut state, Some(&tx)).await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::ApproveKanbanPlan { board }) if board == "default"
    ));
    handle_key(key(KeyCode::Char('x')), &mut state, Some(&tx)).await;
    assert!(matches!(
        &state.modal,
        Modal::Kanban {
            mode: KanbanModalMode::RejectPlan {
                back_to_plans: true,
                ..
            },
            ..
        }
    ));
    handle_key(key(KeyCode::Esc), &mut state, Some(&tx)).await;
    assert!(matches!(
        state.modal,
        Modal::Kanban {
            mode: KanbanModalMode::Plans { .. },
            ..
        }
    ));
    handle_key(key(KeyCode::Enter), &mut state, Some(&tx)).await;
    assert_eq!(state.kanban_board_filter.as_deref(), Some("default"));
    assert!(matches!(
        state.modal,
        Modal::Kanban {
            mode: KanbanModalMode::Browse,
            ..
        }
    ));

    // `/epic approve` defaults to the current plan's board.
    state.modal = Modal::None;
    state.focus = Focus::Composer;
    state.composer_set("/epic approve");
    handle_key(key(KeyCode::Enter), &mut state, Some(&tx)).await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::ApproveKanbanPlan { board }) if board == "default"
    ));

    // `/epic reject <board> <feedback>` sends right away.
    state.focus = Focus::Composer;
    state.composer_set("/epic reject default fewer, larger tasks");
    handle_key(key(KeyCode::Enter), &mut state, Some(&tx)).await;
    match rx.try_recv() {
        Ok(ClientFrame::RejectKanbanPlan { board, feedback }) => {
            assert_eq!(board, "default");
            assert_eq!(feedback.as_deref(), Some("fewer, larger tasks"));
        }
        other => panic!("expected RejectKanbanPlan, got {other:?}"),
    }

    // `/epic reject` without feedback asks first (discarding needs an Enter).
    state.modal = Modal::None;
    state.focus = Focus::Composer;
    state.composer_set("/epic reject");
    handle_key(key(KeyCode::Enter), &mut state, Some(&tx)).await;
    assert!(matches!(
        &state.modal,
        Modal::Kanban {
            mode: KanbanModalMode::RejectPlan { board, .. },
            ..
        } if board == "default"
    ));
    while let Ok(frame) = rx.try_recv() {
        assert!(
            !matches!(frame, ClientFrame::RejectKanbanPlan { .. }),
            "reject must wait for confirmation"
        );
    }

    // Plans broadcasts replace the list and announce newly pending plans.
    let mut drafting = state.kanban_plans[0].clone();
    drafting.board = "web".to_owned();
    drafting.status = hespa_proto::KanbanPlanStatus::Drafting;
    let mut plans = state.kanban_plans.clone();
    plans.push(drafting.clone());
    state.apply_server_frame(ServerFrame::KanbanPlans {
        plans: plans.clone(),
    });
    assert_eq!(state.kanban_plans.len(), 2);
    drafting.status = hespa_proto::KanbanPlanStatus::Pending;
    drafting.task_count = 4;
    plans[1] = drafting;
    state.apply_server_frame(ServerFrame::KanbanPlans { plans });
    assert_eq!(
        state.status_banner.as_deref(),
        Some("Epic plan `web` is ready for approval (4 tasks)")
    );
}

#[tokio::test]
async fn plan_epic_auto_approve_and_board_settings_plan_fields() {
    use crate::app::KanbanModalMode;

    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::Browse,
    };
    let (tx, mut rx) = mpsc::channel(16);

    // Plan Epic field 5 = auto-approve (inherit → on).
    handle_key(key(KeyCode::Char('E')), &mut state, Some(&tx)).await;
    for c in "Overnight epic".chars() {
        handle_key(key(KeyCode::Char(c)), &mut state, Some(&tx)).await;
    }
    for _ in 0..5 {
        handle_key(key(KeyCode::Tab), &mut state, Some(&tx)).await;
    }
    handle_key(key(KeyCode::Right), &mut state, Some(&tx)).await;
    handle_key(key(KeyCode::Enter), &mut state, Some(&tx)).await;
    match rx.try_recv() {
        Ok(ClientFrame::PlanEpic {
            auto_approve,
            auto_merge,
            ..
        }) => {
            assert_eq!(auto_approve, Some(true));
            assert_eq!(auto_merge, None);
        }
        other => panic!("expected PlanEpic, got {other:?}"),
    }

    // Board settings: field 6 auto-approve plans (inherit → off), field 7 max conflict rounds.
    handle_key(key(KeyCode::Char('S')), &mut state, Some(&tx)).await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::GetKanbanBoardSettings { .. })
    ));
    for _ in 0..6 {
        handle_key(key(KeyCode::Tab), &mut state, Some(&tx)).await;
    }
    handle_key(key(KeyCode::Left), &mut state, Some(&tx)).await;
    handle_key(key(KeyCode::Tab), &mut state, Some(&tx)).await;
    // Demo fixture stores 2; replace it with 0 (never resolve automatically).
    handle_key(key(KeyCode::Backspace), &mut state, Some(&tx)).await;
    handle_key(key(KeyCode::Char('z')), &mut state, Some(&tx)).await;
    handle_paste("0", &mut state);
    handle_key(key(KeyCode::Enter), &mut state, Some(&tx)).await;
    match rx.try_recv() {
        Ok(ClientFrame::SetKanbanBoardSettings { settings }) => {
            assert_eq!(settings.auto_approve_plan, Some(false));
            assert_eq!(settings.max_conflict_rounds, Some(0));
            assert_eq!(settings.max_review_rounds, Some(3));
        }
        other => panic!("expected SetKanbanBoardSettings, got {other:?}"),
    }
}

#[tokio::test]
async fn planned_tasks_keep_their_status_on_edit_and_status_cycle() {
    use crate::app::KanbanModalMode;
    use hespa_proto::KanbanStatus;

    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    let (tx, mut rx) = mpsc::channel(16);
    let planned_idx = state
        .visible_kanban_tasks(Some(KanbanStatus::Planned))
        .len();
    assert_eq!(planned_idx, 2);
    state.modal = Modal::Kanban {
        status_filter: Some(KanbanStatus::Planned),
        selected: 0,
        mode: KanbanModalMode::Browse,
    };

    // `s` does not release a planned task.
    handle_key(key(KeyCode::Char('s')), &mut state, Some(&tx)).await;
    assert!(rx.try_recv().is_err());
    assert!(
        state
            .status_banner
            .as_deref()
            .is_some_and(|b| b.contains("wait for plan approval"))
    );

    // Editing the title leaves the status untouched (`status: None`).
    handle_key(key(KeyCode::Char('a')), &mut state, Some(&tx)).await;
    handle_key(key(KeyCode::Char('!')), &mut state, Some(&tx)).await;
    handle_key(key(KeyCode::Enter), &mut state, Some(&tx)).await;
    match rx.try_recv() {
        Ok(ClientFrame::UpdateKanbanTask { status, title, .. }) => {
            assert_eq!(status, None);
            assert!(title.is_some_and(|t| t.ends_with('!')));
        }
        other => panic!("expected UpdateKanbanTask, got {other:?}"),
    }

    // `9` filters the Planned column; the detail view's `A` approves the task's plan.
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::Browse,
    };
    handle_key(key(KeyCode::Char('9')), &mut state, Some(&tx)).await;
    assert!(matches!(
        state.modal,
        Modal::Kanban {
            status_filter: Some(KanbanStatus::Planned),
            ..
        }
    ));
    handle_key(key(KeyCode::Enter), &mut state, Some(&tx)).await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::GetKanbanTask { .. })
    ));
    handle_key(key(KeyCode::Char('A')), &mut state, Some(&tx)).await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::ApproveKanbanPlan { board }) if board == "default"
    ));
}

#[tokio::test]
async fn demo_plan_approve_releases_planned_tasks_offline() {
    use crate::app::KanbanModalMode;
    use hespa_proto::{KanbanPlanStatus, KanbanStatus};

    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::Browse,
    };
    handle_key(key(KeyCode::Char('A')), &mut state, None).await;
    assert_eq!(state.kanban_plans[0].status, KanbanPlanStatus::Approved);
    let released: Vec<KanbanStatus> = state
        .kanban_tasks
        .iter()
        .filter(|t| t.title.contains("rate"))
        .map(|t| t.status)
        .collect();
    // The root task is ready; its dependent waits in Todo.
    assert_eq!(released, vec![KanbanStatus::Ready, KanbanStatus::Todo]);
    assert!(state.banner_kanban_plan().is_none());
}
