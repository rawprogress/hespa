use super::*;

#[tokio::test]
async fn reject_with_reason_empty_enter_copy_code_and_ctrl_m_work() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(16);

    // Local plain `n` on empty composer then empty Enter sends Reject { reason: None }
    state.focus_prompt();
    handle_key(
        KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(state.permission_reject.is_some());
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::RespondPermission {
            behavior: PermissionBehavior::Reject { reason: None },
            ..
        })
    ));

    let extracted = state.latest_assistant_code_block();
    assert!(
        extracted
            .as_deref()
            .is_some_and(|c| c.contains("let store = Store::open(&data_dir)?;"))
    );

    assert!(state.mouse_capture_enabled);
    handle_key(
        KeyEvent::new(KeyCode::Char('m'), KeyModifiers::CONTROL),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(!state.mouse_capture_enabled);
    handle_key(
        KeyEvent::new(KeyCode::Char('m'), KeyModifiers::CONTROL),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(state.mouse_capture_enabled);
}

// ---- Interactive prompts: question modal, plan review card, always-allow, cancel ----

fn prompt_perm(
    sid: Uuid,
    request_id: &str,
    tool_name: &str,
    input: serde_json::Value,
    suggestions: Vec<serde_json::Value>,
) -> hespa_proto::PendingPermission {
    hespa_proto::PendingPermission {
        request_id: request_id.to_owned(),
        session_id: sid,
        tool_use_id: None,
        tool_name: tool_name.to_owned(),
        description: Some(format!("{tool_name} prompt")),
        input,
        suggestions,
        created_at: chrono::Utc::now(),
    }
}

fn two_questions_input() -> serde_json::Value {
    serde_json::json!({"questions": [
        {"question": "Which color?", "header": "Color", "multiSelect": false, "options": [
            {"label": "Red", "description": "Warm"},
            {"label": "Blue", "description": "Cool"}
        ]},
        {"question": "Which toppings?", "header": "Toppings", "multiSelect": true, "options": [
            {"label": "Cheese", "description": ""},
            {"label": "Ham", "description": ""},
            {"label": "Olives", "description": ""}
        ]}
    ]})
}

/// Focuses the active prompt bar (as Tab would) and presses `code` on it.
async fn bar_key(state: &mut AppState, tx: &mpsc::Sender<ClientFrame>, code: KeyCode) {
    assert!(state.focus_prompt(), "no pending prompt to focus");
    press_key(state, tx, code).await;
}

#[tokio::test]
async fn question_modal_single_and_multi_select_send_exact_answer_question_frame() {
    let nil = Uuid::nil();
    let (mut state, sid) = live_prompt_state(vec![prompt_perm(
        nil,
        "q-1",
        "AskUserQuestion",
        two_questions_input(),
        Vec::new(),
    )]);
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(16);

    // `o` on the prompt bar opens the question modal.
    bar_key(&mut state, &tx, KeyCode::Char('o')).await;
    assert!(matches!(state.modal, Modal::Question(_)));

    // Q1 (single-select): ↓ + Enter selects "Blue" and advances to Q2.
    press_key(&mut state, &tx, KeyCode::Down).await;
    press_key(&mut state, &tx, KeyCode::Enter).await;
    let Modal::Question(draft) = &state.modal else {
        panic!("question modal closed");
    };
    assert_eq!(draft.current, 1);
    assert_eq!(draft.answer_for(0).as_deref(), Some("Blue"));

    // Submitting with Q2 unanswered shows an inline hint and sends nothing.
    for _ in 0..4 {
        press_key(&mut state, &tx, KeyCode::Down).await;
    }
    press_key(&mut state, &tx, KeyCode::Enter).await;
    let Modal::Question(draft) = &state.modal else {
        panic!("question modal closed on invalid submit");
    };
    assert_eq!(draft.current, 1);
    assert!(
        draft
            .error
            .as_deref()
            .is_some_and(|e| e.contains("Toppings"))
    );
    assert!(rx.try_recv().is_err());

    // Q2 (multi-select): Space toggles Cheese, j j + Enter toggles Olives, then Submit.
    press_key(&mut state, &tx, KeyCode::Char(' ')).await;
    press_key(&mut state, &tx, KeyCode::Char('j')).await;
    press_key(&mut state, &tx, KeyCode::Char('j')).await;
    press_key(&mut state, &tx, KeyCode::Enter).await;
    let Modal::Question(draft) = &state.modal else {
        panic!("question modal closed while toggling");
    };
    assert_eq!(
        draft.current, 1,
        "multi-select Enter toggles, never advances"
    );
    press_key(&mut state, &tx, KeyCode::Down).await;
    press_key(&mut state, &tx, KeyCode::Down).await;
    press_key(&mut state, &tx, KeyCode::Enter).await;

    assert_eq!(state.modal, Modal::None);
    let expected: std::collections::BTreeMap<String, String> = [
        ("Which color?".to_owned(), "Blue".to_owned()),
        ("Which toppings?".to_owned(), "Cheese, Olives".to_owned()),
    ]
    .into_iter()
    .collect();
    match rx.try_recv() {
        Ok(ClientFrame::AnswerQuestion {
            session_id,
            request_id,
            answers,
        }) => {
            assert_eq!(session_id, sid);
            assert_eq!(request_id, "q-1");
            assert_eq!(answers, expected);
        }
        other => panic!("expected AnswerQuestion, got {other:?}"),
    }
}

#[tokio::test]
async fn question_free_text_replaces_selection_survives_esc_and_routes_remote() {
    let nil = Uuid::nil();
    let (mut state, _sid) = live_prompt_state(vec![prompt_perm(
        nil,
        "q-2",
        "AskUserQuestion",
        two_questions_input(),
        Vec::new(),
    )]);
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(16);

    bar_key(&mut state, &tx, KeyCode::Enter).await;
    assert!(matches!(state.modal, Modal::Question(_)));
    // Select Red first, then type an "Other…" answer that replaces it.
    press_key(&mut state, &tx, KeyCode::Char(' ')).await;
    press_key(&mut state, &tx, KeyCode::Down).await;
    press_key(&mut state, &tx, KeyCode::Down).await;
    press_key(&mut state, &tx, KeyCode::Enter).await;
    assert!(state.modal.is_text_input_submode());
    type_text(&mut state, &tx, "Green").await;
    handle_paste(" please", &mut state);
    press_key(&mut state, &tx, KeyCode::Enter).await;
    let Modal::Question(draft) = &state.modal else {
        panic!("question modal closed");
    };
    assert_eq!(draft.answer_for(0).as_deref(), Some("Green please"));
    assert!(
        !draft.is_option_selected(0, 0),
        "free text clears the radio"
    );
    assert_eq!(draft.current, 1);

    // Toggle Ham, then Esc: the prompt stays pending and the draft survives reopening.
    press_key(&mut state, &tx, KeyCode::Down).await;
    press_key(&mut state, &tx, KeyCode::Char(' ')).await;
    press_key(&mut state, &tx, KeyCode::Esc).await;
    assert_eq!(state.modal, Modal::None);
    assert!(state.active_pending_permission().is_some());
    assert!(rx.try_recv().is_err());
    bar_key(&mut state, &tx, KeyCode::Char('o')).await;
    let Modal::Question(draft) = &state.modal else {
        panic!("question modal did not reopen");
    };
    assert_eq!(draft.answer_for(0).as_deref(), Some("Green please"));
    assert_eq!(draft.answer_for(1).as_deref(), Some("Ham"));

    // Remote-host sessions answer via RemoteAnswerQuestion.
    let remote_sid = state
        .remote_sessions
        .values()
        .flat_map(|l| l.iter())
        .next()
        .unwrap()
        .id;
    state.active_remote = Some(("studio-m4".to_owned(), "builder".to_owned(), remote_sid));
    state.modal = Modal::None;
    state.stashed_question = None;
    state.pending_permissions.insert(
        remote_sid,
        vec![prompt_perm(
            remote_sid,
            "rq-1",
            "AskUserQuestion",
            serde_json::json!({"questions": [{"question": "Deploy now?", "header": "Deploy",
                "options": [{"label": "Yes"}, {"label": "No"}]}]}),
            Vec::new(),
        )],
    );
    bar_key(&mut state, &tx, KeyCode::Char('o')).await;
    press_key(&mut state, &tx, KeyCode::Enter).await; // select "Yes" -> cursor jumps to Submit
    press_key(&mut state, &tx, KeyCode::Enter).await; // submit
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::RemoteAnswerQuestion { ref host_name, session_id, ref request_id, ref answers })
            if host_name == "studio-m4"
                && session_id == remote_sid
                && request_id == "rq-1"
                && answers.get("Deploy now?").map(String::as_str) == Some("Yes")
    ));
}

#[tokio::test]
async fn plan_review_actions_send_allow_always_allow_once_and_feedback_reject() {
    let nil = Uuid::nil();
    let plan = serde_json::json!({"plan": "# Ship the cache\n\n1. Add module\n2. Test it"});
    let (mut state, sid) = live_prompt_state(vec![prompt_perm(
        nil,
        "plan-1",
        "ExitPlanMode",
        plan.clone(),
        Vec::new(),
    )]);
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(16);
    let reset = |state: &mut AppState, rid: &str| {
        state.pending_permissions.insert(
            sid,
            vec![prompt_perm(
                sid,
                rid,
                "ExitPlanMode",
                plan.clone(),
                Vec::new(),
            )],
        );
    };

    // `a` inside the card = approve & auto-accept edits.
    bar_key(&mut state, &tx, KeyCode::Char('o')).await;
    assert!(matches!(state.modal, Modal::PlanReview(_)));
    press_key(&mut state, &tx, KeyCode::Char('a')).await;
    assert_eq!(state.modal, Modal::None);
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::RespondPermission { ref request_id, behavior: PermissionBehavior::AllowAlways, .. })
            if request_id == "plan-1"
    ));
    assert_eq!(
        state.status_banner.as_deref(),
        Some("Plan approved · auto-accepting edits")
    );

    // → + Enter = approve, review edits manually.
    reset(&mut state, "plan-2");
    bar_key(&mut state, &tx, KeyCode::Char('o')).await;
    press_key(&mut state, &tx, KeyCode::Right).await;
    press_key(&mut state, &tx, KeyCode::Enter).await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::RespondPermission { ref request_id, behavior: PermissionBehavior::AllowOnce, .. })
            if request_id == "plan-2"
    ));

    // `n` = keep planning with typed feedback as the reject reason.
    reset(&mut state, "plan-3");
    bar_key(&mut state, &tx, KeyCode::Char('o')).await;
    press_key(&mut state, &tx, KeyCode::Char('n')).await;
    assert!(state.modal.is_text_input_submode());
    type_text(&mut state, &tx, "split step 2").await;
    press_key(&mut state, &tx, KeyCode::Enter).await;
    assert_eq!(state.modal, Modal::None);
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::RespondPermission {
            ref request_id,
            behavior: PermissionBehavior::Reject { reason: Some(ref r) },
            ..
        }) if request_id == "plan-3" && r == "split step 2"
    ));

    // `n` straight from the prompt bar + empty feedback sends the default reason.
    reset(&mut state, "plan-4");
    bar_key(&mut state, &tx, KeyCode::Char('n')).await;
    assert!(matches!(&state.modal, Modal::PlanReview(d) if d.feedback.is_some()));
    press_key(&mut state, &tx, KeyCode::Enter).await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::RespondPermission {
            behavior: PermissionBehavior::Reject { reason: Some(ref r) },
            ..
        }) if r == crate::app::PLAN_REJECT_DEFAULT_REASON
    ));

    // `y` straight from the prompt bar approves with manual edit review.
    reset(&mut state, "plan-5");
    bar_key(&mut state, &tx, KeyCode::Char('y')).await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::RespondPermission { ref request_id, behavior: PermissionBehavior::AllowOnce, .. })
            if request_id == "plan-5"
    ));

    // Esc dismisses the card without answering.
    reset(&mut state, "plan-6");
    bar_key(&mut state, &tx, KeyCode::Char('o')).await;
    press_key(&mut state, &tx, KeyCode::Esc).await;
    assert_eq!(state.modal, Modal::None);
    assert!(rx.try_recv().is_err());
    assert!(state.active_pending_permission().is_some());
}

#[tokio::test]
async fn always_allow_is_offered_only_with_engine_suggestions_and_names_the_rule() {
    let nil = Uuid::nil();
    let (mut state, sid) = live_prompt_state(vec![prompt_perm(
        nil,
        "p-plain",
        "Bash",
        serde_json::json!({"command": "rm -rf target"}),
        Vec::new(),
    )]);
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(16);

    let out = draw_frame(140, 40, &state);
    assert!(out.contains("[y] Allow once"));
    assert!(out.contains("[n] Reject"));
    assert!(!out.contains("[a]"));
    assert!(
        !state
            .last_permission_action_hits
            .borrow()
            .iter()
            .any(|(_, a)| *a == crate::app::PromptBarAction::AllowAlways)
    );
    bar_key(&mut state, &tx, KeyCode::Char('a')).await;
    assert!(rx.try_recv().is_err());
    assert!(
        state
            .status_banner
            .as_deref()
            .is_some_and(|b| b.contains("No always-allow rule"))
    );
    assert!(
        state.composer.is_empty(),
        "`a` must not leak into the composer"
    );

    state.pending_permissions.insert(
        sid,
        vec![prompt_perm(
            sid,
            "p-rule",
            "Bash",
            serde_json::json!({"command": "npm test"}),
            vec![serde_json::json!({
                "type": "addRules",
                "rules": [{"toolName": "Bash", "ruleContent": "npm test:*"}],
                "behavior": "allow",
                "destination": "localSettings"
            })],
        )],
    );
    let out = draw_frame(140, 40, &state);
    assert!(out.contains("[a] Always: Bash(npm test:*)"));
    let always_rect = state
        .last_permission_action_hits
        .borrow()
        .iter()
        .find(|(_, a)| *a == crate::app::PromptBarAction::AllowAlways)
        .map(|(r, _)| *r)
        .unwrap();
    handle_mouse(
        left_click(always_rect.x + 1, always_rect.y),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::RespondPermission { ref request_id, behavior: PermissionBehavior::AllowAlways, .. })
            if request_id == "p-rule"
    ));
    assert_eq!(
        state.status_banner.as_deref(),
        Some("Always allowed · Bash(npm test:*)")
    );
}

#[tokio::test]
async fn permission_cancelled_closes_open_prompt_ui_and_stops_keys_answering() {
    let nil = Uuid::nil();
    let (mut state, sid) = live_prompt_state(vec![prompt_perm(
        nil,
        "q-cancel",
        "AskUserQuestion",
        two_questions_input(),
        Vec::new(),
    )]);
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(16);
    let cancel = |state: &mut AppState, rid: &str| {
        state.apply_server_frame(ServerFrame::Event {
            event: hespa_proto::SessionEvent {
                seq: 0,
                session_id: sid,
                ts: chrono::Utc::now(),
                payload: EventPayload::PermissionCancelled {
                    request_id: rid.to_owned(),
                    reason: "Turn interrupted".to_owned(),
                },
            },
        });
    };

    bar_key(&mut state, &tx, KeyCode::Char('o')).await;
    assert!(matches!(state.modal, Modal::Question(_)));
    cancel(&mut state, "q-cancel");
    assert_eq!(state.modal, Modal::None);
    assert!(state.active_pending_permission().is_none());
    assert_eq!(
        state.status_banner.as_deref(),
        Some("Prompt withdrawn · Turn interrupted")
    );
    press_key(&mut state, &tx, KeyCode::Char('o')).await;
    assert_eq!(state.modal, Modal::None);
    assert!(rx.try_recv().is_err());
    assert_eq!(
        state.composer, "o",
        "nothing pending: keys type into the composer"
    );
    state.composer_set("");

    // A half-typed reject reason for a withdrawn permission is dropped too.
    state.pending_permissions.insert(
        sid,
        vec![prompt_perm(
            sid,
            "p-cancel",
            "Bash",
            serde_json::json!({}),
            Vec::new(),
        )],
    );
    bar_key(&mut state, &tx, KeyCode::Char('n')).await;
    assert!(state.permission_reject.is_some());
    cancel(&mut state, "p-cancel");
    assert!(state.permission_reject.is_none());
    press_key(&mut state, &tx, KeyCode::Char('x')).await;
    press_key(&mut state, &tx, KeyCode::Enter).await;
    assert!(
        !matches!(rx.try_recv(), Ok(ClientFrame::RespondPermission { .. })),
        "keystrokes must not answer a withdrawn prompt"
    );

    // An open plan card closes when another client answers it.
    state.pending_permissions.insert(
        sid,
        vec![prompt_perm(
            sid,
            "plan-x",
            "ExitPlanMode",
            serde_json::json!({"plan": "do it"}),
            Vec::new(),
        )],
    );
    state.composer_set("");
    bar_key(&mut state, &tx, KeyCode::Char('o')).await;
    assert!(matches!(state.modal, Modal::PlanReview(_)));
    state.apply_server_frame(ServerFrame::Event {
        event: hespa_proto::SessionEvent {
            seq: 0,
            session_id: sid,
            ts: chrono::Utc::now(),
            payload: EventPayload::PermissionDecision {
                request_id: "plan-x".to_owned(),
                behavior: PermissionBehavior::AllowOnce,
            },
        },
    });
    assert_eq!(state.modal, Modal::None);
}

#[tokio::test]
async fn question_modal_and_plan_card_respond_to_mouse_clicks() {
    let nil = Uuid::nil();
    let (mut state, sid) = live_prompt_state(vec![prompt_perm(
        nil,
        "q-mouse",
        "AskUserQuestion",
        two_questions_input(),
        Vec::new(),
    )]);
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(16);
    let hit = |state: &AppState, target: crate::app::PromptModalHit| {
        state
            .last_prompt_modal_hits
            .borrow()
            .iter()
            .find(|(_, h)| *h == target)
            .map(|(r, _)| *r)
            .unwrap()
    };

    // Click `[o] Answer` on the prompt bar.
    draw_frame(140, 44, &state);
    let open = state
        .last_permission_action_hits
        .borrow()
        .iter()
        .find(|(_, a)| *a == crate::app::PromptBarAction::Open)
        .map(|(r, _)| *r)
        .unwrap();
    handle_mouse(left_click(open.x, open.y), &mut state, Some(&tx)).await;
    assert!(matches!(state.modal, Modal::Question(_)));

    // Q1: click "Red"; switch to Q2 via its tab; click Ham; click Submit.
    draw_frame(140, 44, &state);
    let r = hit(&state, crate::app::PromptModalHit::QuestionRow(0));
    handle_mouse(left_click(r.x + 4, r.y), &mut state, Some(&tx)).await;
    let r = hit(&state, crate::app::PromptModalHit::QuestionTab(1));
    handle_mouse(left_click(r.x, r.y), &mut state, Some(&tx)).await;
    draw_frame(140, 44, &state);
    let r = hit(&state, crate::app::PromptModalHit::QuestionRow(1));
    handle_mouse(left_click(r.x + 4, r.y), &mut state, Some(&tx)).await;
    draw_frame(140, 44, &state);
    let r = hit(&state, crate::app::PromptModalHit::QuestionRow(4));
    handle_mouse(left_click(r.x + 4, r.y), &mut state, Some(&tx)).await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::AnswerQuestion { ref answers, .. })
            if answers.get("Which color?").map(String::as_str) == Some("Red")
                && answers.get("Which toppings?").map(String::as_str) == Some("Ham")
    ));

    // Plan card: click the "Approve, review edits manually" row.
    state.pending_permissions.insert(
        sid,
        vec![prompt_perm(
            sid,
            "plan-mouse",
            "ExitPlanMode",
            serde_json::json!({"plan": "# Plan\n\nStep one"}),
            Vec::new(),
        )],
    );
    bar_key(&mut state, &tx, KeyCode::Char('o')).await;
    draw_frame(140, 44, &state);
    let r = hit(
        &state,
        crate::app::PromptModalHit::PlanAction(crate::app::PlanAction::ApproveManual),
    );
    handle_mouse(left_click(r.x + 4, r.y), &mut state, Some(&tx)).await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::RespondPermission { ref request_id, behavior: PermissionBehavior::AllowOnce, .. })
            if request_id == "plan-mouse"
    ));
    assert_eq!(state.modal, Modal::None);
}

#[tokio::test]
async fn demo_prompts_answer_locally_without_a_daemon() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.focus = Focus::Composer;
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(16);

    // Demo queue: Write (auto-accept edits) -> Bash (npm test) -> question -> plan.
    bar_key(&mut state, &tx, KeyCode::Char('a')).await;
    assert_eq!(
        state.status_banner.as_deref(),
        Some("Always allowed · auto-accept edits")
    );
    bar_key(&mut state, &tx, KeyCode::Char('a')).await;
    assert_eq!(
        state.status_banner.as_deref(),
        Some("Always allowed · Bash(npm test:*)")
    );
    bar_key(&mut state, &tx, KeyCode::Char('o')).await;
    assert!(matches!(state.modal, Modal::Question(_)));
    press_key(&mut state, &tx, KeyCode::Enter).await; // SQLite -> Q2
    press_key(&mut state, &tx, KeyCode::Char(' ')).await; // cargo fmt
    for _ in 0..4 {
        press_key(&mut state, &tx, KeyCode::Down).await;
    }
    press_key(&mut state, &tx, KeyCode::Enter).await;
    assert_eq!(state.modal, Modal::None);
    assert_eq!(state.status_banner.as_deref(), Some("2 answers sent"));
    bar_key(&mut state, &tx, KeyCode::Char('o')).await;
    assert!(matches!(state.modal, Modal::PlanReview(_)));
    press_key(&mut state, &tx, KeyCode::Char('a')).await;
    assert!(state.active_pending_permission().is_none());
    assert!(rx.try_recv().is_err(), "demo mode never talks to a daemon");
}

#[tokio::test]
async fn typing_in_the_composer_never_answers_a_pending_prompt() {
    let nil = Uuid::nil();
    for (tool, input) in [
        ("Bash", serde_json::json!({"command": "rm -rf target"})),
        ("AskUserQuestion", two_questions_input()),
        (
            "ExitPlanMode",
            serde_json::json!({"plan": "# Plan\n\n1. Do it"}),
        ),
    ] {
        let suggestions = vec![serde_json::json!({
            "type": "addRules", "behavior": "allow", "destination": "session",
            "rules": [{"toolName": "Bash", "ruleContent": "rm:*"}]
        })];
        let (mut state, _sid) =
            live_prompt_state(vec![prompt_perm(nil, "p-safe", tool, input, suggestions)]);
        let (tx, mut rx) = mpsc::channel::<ClientFrame>(16);
        // Enter on the empty composer must not open or answer the prompt either.
        press_key(&mut state, &tx, KeyCode::Enter).await;
        type_text(&mut state, &tx, "yes, but also allow nothing").await;
        assert_eq!(state.composer, "yes, but also allow nothing", "{tool}");
        assert_eq!(state.modal, Modal::None, "{tool}");
        assert!(state.permission_reject.is_none(), "{tool}");
        assert!(rx.try_recv().is_err(), "{tool}: no frame may be sent");
        assert!(state.active_pending_permission().is_some(), "{tool}");

        // Chat focus does not answer either (`o` there opens the tool output pager).
        state.composer_clear();
        state.focus = Focus::Chat;
        for c in ['y', 'a', 'n', 'o'] {
            press_key(&mut state, &tx, KeyCode::Char(c)).await;
        }
        assert!(
            !matches!(state.modal, Modal::Question(_) | Modal::PlanReview(_)),
            "{tool}"
        );
        state.modal = Modal::None;
        assert!(state.permission_reject.is_none(), "{tool}");
        assert!(rx.try_recv().is_err(), "{tool}");
    }
}

#[tokio::test]
async fn tab_and_arrows_focus_the_prompt_bar_and_enter_runs_the_selected_button() {
    let nil = Uuid::nil();
    let (mut state, sid) = live_prompt_state(vec![prompt_perm(
        nil,
        "p-focus",
        "Bash",
        serde_json::json!({"command": "cargo test"}),
        Vec::new(),
    )]);
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(16);

    let out = draw_frame(140, 40, &state);
    assert!(out.contains("Tab to focus"));

    // Tab: composer -> prompt bar. Esc returns to the composer without answering.
    press_key(&mut state, &tx, KeyCode::Tab).await;
    assert_eq!(state.focus, Focus::Prompt);
    let out = draw_frame(140, 40, &state);
    assert!(out.contains("Esc back"));
    press_key(&mut state, &tx, KeyCode::Esc).await;
    assert_eq!(state.focus, Focus::Composer);
    assert!(rx.try_recv().is_err());

    // ↓ from the bottom of the chat reaches the bar; → selects Reject; ← back to Allow.
    state.focus = Focus::Chat;
    state.scroll_offset = 0;
    press_key(&mut state, &tx, KeyCode::Down).await;
    assert_eq!(state.focus, Focus::Prompt);
    press_key(&mut state, &tx, KeyCode::Right).await;
    assert_eq!(state.prompt_bar_selected, 1);
    press_key(&mut state, &tx, KeyCode::Right).await;
    assert_eq!(state.prompt_bar_selected, 1, "clamped to the last button");
    press_key(&mut state, &tx, KeyCode::Left).await;
    // Unrelated letters are swallowed with a hint, never typed or answered.
    press_key(&mut state, &tx, KeyCode::Char('x')).await;
    assert!(state.composer.is_empty());
    assert!(rx.try_recv().is_err());
    press_key(&mut state, &tx, KeyCode::Enter).await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::RespondPermission { ref request_id, behavior: PermissionBehavior::AllowOnce, .. })
            if request_id == "p-focus"
    ));
    state.pending_permissions.remove(&sid);
    press_key(&mut state, &tx, KeyCode::Char('h')).await;
    assert_eq!(state.focus, Focus::Composer);
    assert_eq!(state.composer, "h");
}

#[tokio::test]
async fn prompt_focus_never_carries_over_to_a_newly_arrived_prompt() {
    let nil = Uuid::nil();
    let (mut state, sid) = live_prompt_state(vec![prompt_perm(
        nil,
        "p-old",
        "Bash",
        serde_json::json!({"command": "ls"}),
        Vec::new(),
    )]);
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(16);
    assert!(state.focus_prompt());
    // The prompt is answered elsewhere and a new one arrives before the next key.
    state.pending_permissions.insert(
        sid,
        vec![prompt_perm(
            sid,
            "p-new",
            "Bash",
            serde_json::json!({"command": "rm -rf /"}),
            Vec::new(),
        )],
    );
    assert_eq!(state.effective_focus(), Focus::Composer);
    press_key(&mut state, &tx, KeyCode::Char('y')).await;
    assert!(rx.try_recv().is_err());
    assert_eq!(state.composer, "y");
}

#[tokio::test]
async fn clicking_the_prompt_bar_focuses_it() {
    let nil = Uuid::nil();
    let (mut state, _sid) = live_prompt_state(vec![prompt_perm(
        nil,
        "p-click",
        "Bash",
        serde_json::json!({"command": "ls"}),
        Vec::new(),
    )]);
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(16);
    draw_frame(140, 40, &state);
    let bar = state.last_prompt_bar_area.get();
    assert!(bar.width > 0);
    // Summary row (above the buttons) focuses without answering.
    handle_mouse(left_click(bar.x + 3, bar.y + 1), &mut state, Some(&tx)).await;
    assert_eq!(state.focus, Focus::Prompt);
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn new_prompt_auto_focuses_only_when_the_user_is_not_typing() {
    let nil = Uuid::nil();
    let perm = |rid: &str| {
        prompt_perm(
            nil,
            rid,
            "Bash",
            serde_json::json!({"command": "cargo test"}),
            Vec::new(),
        )
    };
    let quiet = AppState::PROMPT_AUTOFOCUS_QUIET;

    // Idle user, empty composer: the new prompt takes focus, exactly once.
    let (mut state, sid) = live_prompt_state(vec![perm("p-idle")]);
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(16);
    let t0 = std::time::Instant::now();
    state.last_key_at = Some(t0);
    assert!(state.auto_focus_new_prompt(t0 + quiet));
    assert_eq!(state.focus, Focus::Prompt);
    press_key(&mut state, &tx, KeyCode::Esc).await;
    assert_eq!(state.focus, Focus::Composer);
    assert!(
        !state.auto_focus_new_prompt(std::time::Instant::now() + quiet),
        "a prompt is considered only once"
    );
    assert_eq!(state.focus, Focus::Composer);
    assert!(rx.try_recv().is_err());

    // A key 500 ms before the prompt arrived: it stays unfocused (even later on), and
    // the typed text lands in the composer.
    state
        .pending_permissions
        .insert(sid, vec![perm("p-typing")]);
    let t1 = std::time::Instant::now();
    state.last_key_at = Some(t1);
    assert!(!state.auto_focus_new_prompt(t1 + std::time::Duration::from_millis(500)));
    assert!(!state.auto_focus_new_prompt(t1 + quiet * 2));
    assert_eq!(state.effective_focus(), Focus::Composer);
    let out = draw_frame(140, 40, &state);
    assert!(out.contains("Tab to focus"));
    type_text(&mut state, &tx, "yes, but").await;
    assert_eq!(state.composer, "yes, but");
    assert!(rx.try_recv().is_err());

    // A non-empty composer blocks auto-focus even after a long pause.
    state.pending_permissions.insert(sid, vec![perm("p-draft")]);
    let t2 = std::time::Instant::now();
    assert!(!state.auto_focus_new_prompt(t2 + quiet * 3));
    assert_eq!(state.effective_focus(), Focus::Composer);

    // Never typed at all (fresh start), composer empty: focuses.
    state.composer_clear();
    state.pending_permissions.insert(sid, vec![perm("p-fresh")]);
    state.last_key_at = None;
    assert!(state.auto_focus_new_prompt(std::time::Instant::now()));
    assert_eq!(state.focus, Focus::Prompt);
}

#[tokio::test]
async fn chained_prompts_auto_focus_one_after_another_but_composer_typing_blocks_it() {
    let nil = Uuid::nil();
    let perm = |rid: &str| {
        prompt_perm(
            nil,
            rid,
            "Bash",
            serde_json::json!({"command": "ls"}),
            Vec::new(),
        )
    };
    let (mut state, sid) = live_prompt_state(vec![perm("chain-1")]);
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(16);
    assert!(state.auto_focus_new_prompt(std::time::Instant::now()));

    // Answering with `y` on the focused bar does not count as typing: the next prompt,
    // arriving right away, takes focus too and `y` answers it.
    press_key(&mut state, &tx, KeyCode::Char('y')).await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::RespondPermission { ref request_id, .. }) if request_id == "chain-1"
    ));
    state.pending_permissions.insert(sid, vec![perm("chain-2")]);
    assert!(state.auto_focus_new_prompt(std::time::Instant::now()));
    press_key(&mut state, &tx, KeyCode::Char('y')).await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::RespondPermission { ref request_id, .. }) if request_id == "chain-2"
    ));

    // A key typed into the composer (even if deleted again) blocks the next one.
    state.pending_permissions.remove(&sid);
    press_key(&mut state, &tx, KeyCode::Char('h')).await;
    press_key(&mut state, &tx, KeyCode::Backspace).await;
    assert!(state.composer.is_empty());
    state.pending_permissions.insert(sid, vec![perm("chain-3")]);
    assert!(!state.auto_focus_new_prompt(std::time::Instant::now()));
    assert_eq!(state.effective_focus(), Focus::Composer);

    // So does a paste into the composer.
    state.composer_clear();
    state.pending_permissions.insert(sid, vec![perm("chain-4")]);
    state.last_key_at = None;
    handle_paste("x", &mut state);
    state.composer_clear();
    assert!(!state.auto_focus_new_prompt(std::time::Instant::now()));
    assert!(rx.try_recv().is_err());
}
