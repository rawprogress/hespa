use super::*;

#[test]
fn base64_encoder_matches_rfc4648() {
    assert_eq!(base64_encode(b""), "");
    assert_eq!(base64_encode(b"f"), "Zg==");
    assert_eq!(base64_encode(b"fo"), "Zm8=");
    assert_eq!(base64_encode(b"foo"), "Zm9v");
    assert_eq!(base64_encode(b"hespa"), "aGVzcGE=");
}

#[test]
fn bracketed_paste_inserts_into_composer_without_sending() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.focus = Focus::Chat;
    state.composer_insert_str("prefix ");
    handle_paste("line A\r\nline B", &mut state);
    assert_eq!(state.focus, Focus::Composer);
    assert_eq!(state.composer, "prefix line A\nline B");
    assert_eq!(state.modal, Modal::None);
}

#[tokio::test]
#[allow(clippy::unwrap_used)]
async fn clickable_composer_status_strip_pills_open_pickers_and_cycle_mode() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(16);

    draw_frame(120, 34, &state);
    let strip = state.last_status_strip_area.get();
    let [(m_s, _), (e_s, _), (p_s, _), (i_s, _)] = state.last_status_pill_bounds.get();

    // Click Model pill -> ModelPicker
    handle_mouse(
        left_click(strip.x + m_s + 1, strip.y),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(state.modal, Modal::ModelPicker { .. }));
    state.modal = Modal::None;

    // Click Effort pill -> EffortPicker
    handle_mouse(
        left_click(strip.x + e_s + 1, strip.y),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(state.modal, Modal::EffortPicker { .. }));
    state.modal = Modal::None;

    // Click Mode pill -> cycles permission mode (Manual -> BypassPermissions)
    handle_mouse(
        left_click(strip.x + p_s + 1, strip.y),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(
        state.active_bot().map(|b| b.permissions),
        Some(PermissionMode::BypassPermissions)
    );
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::UpdateBot { ref spec, .. })
            if spec.permissions == Some(PermissionMode::BypassPermissions)
    ));

    // Click 4th pill -> toggles inbox_mode Queue -> Steer -> Queue
    assert_eq!(state.inbox_mode, InboxMode::Queue);
    handle_mouse(
        left_click(strip.x + i_s + 1, strip.y),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(state.inbox_mode, InboxMode::Steer);
    assert_eq!(
        state.status_banner.as_deref(),
        Some("Send mode → steer (mid-turn on Claude Code and Codex)")
    );
}

#[tokio::test]
async fn slash_popup_supports_navigation_tab_complete_enter_esc_and_claude_commands() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    state.focus = Focus::Composer;
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(16);

    // Typing `/` opens the live popup; Down/Up moves selection and Tab completes into composer.
    handle_key(
        KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(state.slash_popup_active());
    assert_eq!(state.slash_selected, 0);

    handle_key(
        KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(state.slash_selected, 1);
    handle_key(
        KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(state.composer, "/effort");
    assert!(!state.slash_popup_active());
    assert_eq!(state.focus, Focus::Composer);

    // Live SessionInit Claude command executes directly via SendMessage on Enter.
    state.engine_slash_commands = vec![SlashCommandInfo {
        name: "compact".to_owned(),
        description: "Compact context".to_owned(),
        argument_hint: String::new(),
    }];
    state.composer_set("/comp");
    state.slash_popup_dismissed = false;
    assert!(state.slash_popup_active());
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::SendMessage { ref text, .. }) if text == "/compact"
    ));

    // Typing `/wo` filters to `/worktree`.
    state.composer_clear();
    for ch in ['/', 'w', 'o'] {
        handle_key(
            KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
            &mut state,
            Some(&tx),
        )
        .await;
    }
    assert_eq!(
        state
            .slash_popup_matches()
            .iter()
            .map(|c| c.name.clone())
            .collect::<Vec<_>>(),
        vec!["/worktree".to_owned()]
    );

    // Enter inserts argument prefix `/worktree ` without sending.
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(state.composer, "/worktree ");
    assert!(!state.slash_popup_active());

    // Esc closes popup cleanly without losing composer text.
    state.composer_set("/ho");
    assert!(state.slash_popup_active());
    handle_key(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(!state.slash_popup_active());
    assert_eq!(state.composer, "/ho");

    // Enter on no-arg command `/quota` opens Quota modal immediately.
    state.composer_set("/quo");
    state.slash_popup_dismissed = false;
    assert!(state.slash_popup_active());
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(state.modal, Modal::Quota);
}

#[tokio::test]
#[allow(clippy::unwrap_used)]
async fn model_effort_mode_pickers_slash_args_and_shift_tab_emit_update_bot_and_render() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    state.focus = Focus::Composer;
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(32);

    state.composer_set("/model opus");
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::UpdateBot { ref spec, .. })
            if spec.model == Some(Some("opus".to_owned()))
    ));
    assert_eq!(state.status_banner.as_deref(), Some("Model → opus"));
    assert_eq!(
        state.active_bot().and_then(|b| b.model.as_deref()),
        Some("opus")
    );

    state.composer_set("/effort high");
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::UpdateBot { ref spec, .. })
            if spec.effort == Some(ReasoningEffort::High)
    ));
    assert_eq!(state.status_banner.as_deref(), Some("Effort → high"));

    state.composer_set("/mode plan");
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::UpdateBot { ref spec, .. })
            if spec.permissions == Some(PermissionMode::Plan)
    ));
    assert_eq!(state.status_banner.as_deref(), Some("Mode → plan"));

    let strip = draw_frame(120, 34, &state);
    assert!(strip.contains("opus"));
    assert!(strip.contains("effort: high"));
    assert!(strip.contains("plan"));

    // Ctrl+L opens Modal::ModelPicker; Down selects `sonnet` (index 2 after `opus` index 1); Enter applies
    handle_key(
        KeyEvent::new(KeyCode::Char('l'), KeyModifiers::CONTROL),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        state.modal,
        Modal::ModelPicker { selected: 1, .. }
    ));
    assert!(draw_frame(120, 34, &state).contains("Switch Model"));
    handle_key(
        KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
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
    assert_eq!(state.modal, Modal::None);
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::UpdateBot { ref spec, .. })
            if spec.model == Some(Some("sonnet".to_owned()))
    ));
    assert_eq!(state.status_banner.as_deref(), Some("Model → sonnet"));

    // Custom model typing inside Modal::ModelPicker
    handle_key(
        KeyEvent::new(KeyCode::Char('l'), KeyModifiers::CONTROL),
        &mut state,
        Some(&tx),
    )
    .await;
    handle_paste("claude-opus-4-6", &mut state);
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::UpdateBot { ref spec, .. })
            if spec.model == Some(Some("claude-opus-4-6".to_owned()))
    ));

    // Direct `/model default` clears model back to None
    state.composer_set("/model default");
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::UpdateBot { ref spec, .. }) if spec.model == Some(None)
    ));
    assert_eq!(state.status_banner.as_deref(), Some("Model → default"));

    // Ctrl+G opens Modal::EffortPicker (pre-selected on High = index 3); Down x2 -> Max; Enter applies
    handle_key(
        KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(state.modal, Modal::EffortPicker { selected: 3 }));
    assert!(draw_frame(120, 34, &state).contains("Reasoning Effort"));
    handle_key(
        KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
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
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(state.modal, Modal::None);
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::UpdateBot { ref spec, .. })
            if spec.effort == Some(ReasoningEffort::Max)
    ));
    assert_eq!(state.status_banner.as_deref(), Some("Effort → max"));

    // Shift+Tab in Composer cycles: Plan -> Manual -> BypassPermissions -> AcceptEdits -> Plan
    for expected in [
        PermissionMode::Manual,
        PermissionMode::BypassPermissions,
        PermissionMode::AcceptEdits,
        PermissionMode::Plan,
    ] {
        handle_key(
            KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT),
            &mut state,
            Some(&tx),
        )
        .await;
        assert_eq!(state.focus, Focus::Composer);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientFrame::UpdateBot { ref spec, .. }) if spec.permissions == Some(expected)
        ));
        assert_eq!(state.active_bot().map(|b| b.permissions), Some(expected));
    }
}

#[tokio::test]
async fn composer_long_single_line_wraps_scrolls_5_line_viewport_and_moves_up_down_across_visual_lines()
 {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.focus = Focus::Composer;
    state.last_composer_inner_width.set(24);

    // Seed one history entry so we can verify Up falls back to history only from visual row 0.
    state.composer_push_history("previous command in history");

    // 8 distinct segments, no newlines: wraps cleanly across >6 visual lines at width 24.
    let long_line = (1..=8)
        .map(|i| format!("chunk{i:02}_abcdefghijkl"))
        .collect::<Vec<_>>()
        .join(" ");
    handle_paste(&long_line, &mut state);

    let layout = crate::app::layout_composer(&state.composer, state.composer_cursor, 24);
    assert!(
        layout.lines.len() >= 7,
        "expected >= 7 wrapped visual lines, got {}",
        layout.lines.len()
    );
    assert_eq!(layout.cursor_row, layout.lines.len() - 1);
    let expected_initial_scroll = layout.lines.len() - crate::app::COMPOSER_MAX_VISIBLE_LINES;
    assert_eq!(state.composer_scroll, expected_initial_scroll);

    // Move Up across every wrapped visual line down to row 0; scroll must follow all the way to 0.
    let mut prev_row = layout.cursor_row;
    while prev_row > 0 {
        handle_key(
            KeyEvent::new(KeyCode::Up, KeyModifiers::NONE),
            &mut state,
            None,
        )
        .await;
        let next = crate::app::layout_composer(&state.composer, state.composer_cursor, 24);
        assert_eq!(next.cursor_row, prev_row - 1);
        assert!(
            next.cursor_row >= state.composer_scroll
                && next.cursor_row < state.composer_scroll + crate::app::COMPOSER_MAX_VISIBLE_LINES,
            "cursor row {} must stay within viewport {}..{}",
            next.cursor_row,
            state.composer_scroll,
            state.composer_scroll + crate::app::COMPOSER_MAX_VISIBLE_LINES
        );
        prev_row = next.cursor_row;
    }
    assert_eq!(state.composer_scroll, 0);

    // Move Down across wrapped visual lines back to the bottom; scroll must advance back up.
    for expected_row in 1..layout.lines.len() {
        handle_key(
            KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
            &mut state,
            None,
        )
        .await;
        let next = crate::app::layout_composer(&state.composer, state.composer_cursor, 24);
        assert_eq!(next.cursor_row, expected_row);
        assert!(
            next.cursor_row >= state.composer_scroll
                && next.cursor_row < state.composer_scroll + crate::app::COMPOSER_MAX_VISIBLE_LINES
        );
    }
    assert_eq!(state.composer_scroll, expected_initial_scroll);

    // Move back to visual row 0 and press Up one more time -> recalls history entry.
    for _ in 0..layout.lines.len() {
        handle_key(
            KeyEvent::new(KeyCode::Up, KeyModifiers::NONE),
            &mut state,
            None,
        )
        .await;
    }
    assert_eq!(state.composer, "previous command in history");
    assert_eq!(state.composer_scroll, 0);

    // Pressing Down on the single-row history entry restores the draft.
    handle_key(
        KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
        &mut state,
        None,
    )
    .await;
    assert_eq!(state.composer, long_line);
}

#[tokio::test]
#[allow(clippy::unwrap_used)]
async fn universal_attachments_drag_drop_chip_remove_backspace_and_empty_text_send() {
    let dir = std::env::temp_dir().join(format!("hespa-tui-attach-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let png = dir.join("Mockup 1.png");
    let pdf = dir.join("Design Spec.pdf");
    let csv = dir.join("metrics.csv");
    std::fs::write(&png, b"\x89PNG\r\n\x1a\nxxxx").unwrap();
    std::fs::write(&pdf, vec![b'A'; 2048]).unwrap();
    std::fs::write(&csv, b"a,b\n1,2\n").unwrap();

    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(16);

    // 1. Finder drag-and-drop via bracketed paste auto-attaches files instead of inserting raw paths
    let drop_payload = format!(
        "{} {}",
        png.to_string_lossy().replace(' ', "\\ "),
        pdf.to_string_lossy().replace(' ', "\\ ")
    );
    handle_paste(&drop_payload, &mut state);
    assert!(
        state.composer.is_empty(),
        "drag-and-drop file paths should not dump raw paths into composer"
    );
    assert_eq!(state.pending_attachments.len(), 2);
    assert!(state.pending_attachments[0].is_image());
    assert!(!state.pending_attachments[1].is_image());
    assert_eq!(state.pending_attachments[1].media_type(), "application/pdf");

    // 2. Render frame and click `[×]` on the first chip -> removes only the PNG
    draw_frame(124, 34, &state);
    let att_strip = state.last_attachment_strip_area.get();
    let (close_s, close_e, idx) = state.last_attachment_remove_bounds.borrow()[0];
    assert_eq!(idx, 0);
    assert!(close_e > close_s);
    handle_mouse(
        left_click(att_strip.x + close_s, att_strip.y),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(state.pending_attachments.len(), 1);
    assert_eq!(state.pending_attachments[0].filename(), "Design Spec.pdf");

    // 3. `/attach <quoted path>` adds CSV, then Backspace on empty composer pops the last chip
    state.composer_set(&format!("/attach '{}'", csv.to_string_lossy()));
    state.slash_popup_dismissed = true;
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(state.pending_attachments.len(), 2);
    assert_eq!(state.pending_attachments[1].filename(), "metrics.csv");

    handle_key(
        KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(state.pending_attachments.len(), 1);
    assert_eq!(state.pending_attachments[0].filename(), "Design Spec.pdf");

    // 4. Sending with EMPTY text when attachments are queued emits SendMessage with Attachment::File
    assert!(state.composer.is_empty());
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(state.pending_attachments.is_empty());
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::SendMessage { ref text, ref attachments, .. })
            if text.is_empty()
                && attachments.len() == 1
                && matches!(
                    &attachments[0],
                    hespa_proto::Attachment::File { filename, media_type, size_bytes, .. }
                        if filename == "Design Spec.pdf"
                            && media_type == "application/pdf"
                            && *size_bytes == 2048
                )
    ));

    // 5. `/clear-attachments` empties queued chips
    state.attach_path(&csv.to_string_lossy()).unwrap();
    assert_eq!(state.pending_attachments.len(), 1);
    state.composer_set("/clear-attachments");
    state.slash_popup_dismissed = true;
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(state.pending_attachments.is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn slash_intro_starts_animation_and_any_key_skips_immediately() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    assert!(state.motion.intro.is_none());

    state.composer_set("/intro");
    let quit = handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        None,
    )
    .await;
    assert!(!quit);
    assert!(state.motion.intro.is_some());
    assert!(state.needs_high_fps());

    // Any keypress immediately skips the intro straight into the workspace.
    let quit = handle_key(
        KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE),
        &mut state,
        None,
    )
    .await;
    assert!(!quit);
    assert!(state.motion.intro.is_none());
}

#[tokio::test]
#[allow(clippy::unwrap_used)]
async fn queue_steer_pill_click_slash_commands_and_running_toasts() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    state.focus = Focus::Composer;
    let sid = state.selected_session_id.unwrap();
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(16);

    // Mark active session as Running on a ClaudeCode bot.
    state.bots[0].engine = EngineKind::ClaudeCode;
    for sessions in state.sessions_by_bot.values_mut() {
        for s in sessions {
            if s.id == sid {
                s.status = SessionStatus::Running;
            }
        }
    }

    // 1. Clicking the 4th pill toggles Queue -> Steer -> Queue with crisp toast.
    draw_frame(120, 34, &state);
    let strip = state.last_status_strip_area.get();
    let [_, _, _, (i_s, i_e)] = state.last_status_pill_bounds.get();
    assert!(i_s < i_e);

    handle_mouse(
        left_click(strip.x + i_s + 1, strip.y),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(state.inbox_mode, InboxMode::Steer);
    assert_eq!(
        state.status_banner.as_deref(),
        Some("Send mode → steer (mid-turn on Claude Code and Codex)")
    );

    // 2. Sending while Running in Steer mode emits InboxMode::Steer; the toast follows the
    // daemon's recorded outcome, not a guess from the engine kind.
    state.composer_set("pivot to unit tests");
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    let Ok(ClientFrame::SendMessage {
        session_id,
        delivery_id,
        ref text,
        mode: InboxMode::Steer,
        ..
    }) = rx.try_recv()
    else {
        panic!("steer frame expected");
    };
    assert!(session_id == sid && text == "pivot to unit tests");
    assert!(state.pending_steers.contains(&delivery_id));
    assert_ne!(state.status_banner.as_deref(), Some("Steered active turn"));
    record_user_message(&mut state, sid, delivery_id, true);
    assert_eq!(state.status_banner.as_deref(), Some("Steered active turn"));
    assert!(state.pending_steers.is_empty());

    // 3. When the daemon queued it (no running turn to join, per-turn engine or the
    // Codex `exec` fallback), the toast says so.
    state.bots[0].engine = EngineKind::Codex;
    state.composer_set("follow-up for codex");
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    let Ok(ClientFrame::SendMessage {
        delivery_id,
        mode: InboxMode::Steer,
        ..
    }) = rx.try_recv()
    else {
        panic!("steer frame expected");
    };
    record_user_message(&mut state, sid, delivery_id, false);
    assert_eq!(state.status_banner.as_deref(), Some("Queued for next turn"));
    // Other clients' messages never touch this client's toast.
    state.status_banner = None;
    record_user_message(&mut state, sid, Uuid::new_v4(), true);
    assert_eq!(state.status_banner, None);

    // 4. Bare `/queue` switches persistent mode to Queue; sending emits InboxMode::Queue + toast.
    state.bots[0].engine = EngineKind::ClaudeCode;
    state.composer_set("/queue");
    state.slash_popup_dismissed = true;
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(state.inbox_mode, InboxMode::Queue);
    assert_eq!(state.status_banner.as_deref(), Some("Send mode → queue"));

    state.composer_set("run clippy next");
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::SendMessage {
            session_id,
            ref text,
            mode: InboxMode::Queue,
            ..
        }) if session_id == sid && text == "run clippy next"
    ));
    assert_eq!(state.status_banner.as_deref(), Some("Queued for next turn"));

    // 5. `/steer <message>` sends one-shot Steer without mutating persistent `inbox_mode`.
    state.composer_set("/steer check edge cases");
    state.slash_popup_dismissed = true;
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(state.inbox_mode, InboxMode::Queue);
    let Ok(ClientFrame::SendMessage {
        session_id,
        delivery_id,
        ref text,
        mode: InboxMode::Steer,
        ..
    }) = rx.try_recv()
    else {
        panic!("steer frame expected");
    };
    assert!(session_id == sid && text == "check edge cases");
    record_user_message(&mut state, sid, delivery_id, true);
    assert_eq!(state.status_banner.as_deref(), Some("Steered active turn"));

    // 6. Bare `/steer` switches mode to Steer; `/queue <message>` sends one-shot Queue without changing mode.
    state.composer_set("/steer");
    state.slash_popup_dismissed = true;
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(state.inbox_mode, InboxMode::Steer);

    state.composer_set("/queue summarize later");
    state.slash_popup_dismissed = true;
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(state.inbox_mode, InboxMode::Steer);
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::SendMessage {
            session_id,
            ref text,
            mode: InboxMode::Queue,
            ..
        }) if session_id == sid && text == "summarize later"
    ));
    assert_eq!(state.status_banner.as_deref(), Some("Queued for next turn"));
}

/// Simulates the daemon recording a user message of `sid`.
fn record_user_message(state: &mut AppState, sid: Uuid, delivery_id: Uuid, steered: bool) {
    let seq = state.last_seq_for_session(sid) + 1;
    state.apply_server_frame(ServerFrame::Event {
        event: hespa_proto::SessionEvent {
            seq,
            session_id: sid,
            ts: chrono::Utc::now(),
            payload: EventPayload::UserMessage {
                delivery_id,
                text: "msg".to_owned(),
                attachments: Vec::new(),
                steered,
                origin: None,
            },
        },
    });
}

#[test]
fn mode_picker_and_slash_arg_offer_auto_permission_mode() {
    use crate::app::{MODE_PICKER_CHOICES, PERMISSION_CHOICES, parse_permission_mode_arg};
    assert_eq!(
        parse_permission_mode_arg("auto"),
        Some(PermissionMode::Auto)
    );
    assert!(MODE_PICKER_CHOICES.contains(&PermissionMode::Auto));
    assert!(PERMISSION_CHOICES.contains(&PermissionMode::Auto));
}

#[tokio::test]
async fn composer_newline_chords_do_not_submit_and_backslash_enter_inserts_newline() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    state.focus = Focus::Composer;
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(16);
    let key = |code, mods| KeyEvent::new(code, mods);

    handle_paste("one", &mut state);
    // Shift+Enter (keyboard-enhanced terminals) and Alt/Option+Enter (everywhere) insert newlines.
    handle_key(
        key(KeyCode::Enter, KeyModifiers::SHIFT),
        &mut state,
        Some(&tx),
    )
    .await;
    handle_paste("two", &mut state);
    handle_key(
        key(KeyCode::Enter, KeyModifiers::ALT),
        &mut state,
        Some(&tx),
    )
    .await;
    handle_paste("three", &mut state);
    handle_key(
        key(KeyCode::Char('j'), KeyModifiers::CONTROL),
        &mut state,
        Some(&tx),
    )
    .await;
    // A trailing backslash turns a bare Enter into a newline (terminals without modifier reporting).
    handle_paste("four\\", &mut state);
    handle_key(
        key(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    handle_paste("five", &mut state);
    assert!(rx.try_recv().is_err(), "newline chords must not submit");
    assert_eq!(state.composer, "one\ntwo\nthree\nfour\nfive");

    // A backslash that is not directly before the cursor does not change Enter: it submits.
    state.composer_set("path C:\\dir and more");
    handle_key(
        key(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::SendMessage { ref text, .. }) if text == "path C:\\dir and more"
    ));
}

fn set_active_status(state: &mut AppState, sid: Uuid, status: hespa_proto::SessionStatus) {
    for list in state.sessions_by_bot.values_mut() {
        for s in list.iter_mut().filter(|s| s.id == sid) {
            s.status = status;
        }
    }
}

async fn ctrl(state: &mut AppState, tx: &mpsc::Sender<ClientFrame>, c: char) -> bool {
    handle_key(
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL),
        state,
        Some(tx),
    )
    .await
}

#[tokio::test]
async fn ctrl_c_clears_then_interrupts_then_arms_exit_like_claude_code() {
    let (mut state, sid) = live_prompt_state(Vec::new());
    state.pending_permissions.clear();
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(16);
    let t0 = std::time::Instant::now();

    // 1. Non-empty composer: Ctrl+C clears it (↑ restores it), no quit, no exit armed.
    type_text(&mut state, &tx, "half a thought").await;
    assert!(!crate::input::handle_ctrl_c(&mut state, Some(&tx), t0).await);
    assert!(state.composer.is_empty());
    assert!(!state.exit_armed(t0));
    press_key(&mut state, &tx, KeyCode::Up).await;
    assert_eq!(state.composer, "half a thought");
    state.composer_clear();

    // 2. Empty composer + running turn: Ctrl+C interrupts.
    set_active_status(&mut state, sid, hespa_proto::SessionStatus::Running);
    assert!(state.active_turn_running());
    assert!(!crate::input::handle_ctrl_c(&mut state, Some(&tx), t0).await);
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::Interrupt { session_id }) if session_id == sid
    ));
    set_active_status(&mut state, sid, hespa_proto::SessionStatus::Idle);
    state.exit_armed_until = None;

    // 3. Idle: first Ctrl+C arms and shows the hint, the second within 1.5 s exits.
    assert!(!crate::input::handle_ctrl_c(&mut state, Some(&tx), t0).await);
    assert!(state.exit_armed(t0));
    let out = draw_frame(140, 40, &state);
    assert!(out.contains("Press Ctrl+C again to exit"));
    let late = t0 + std::time::Duration::from_millis(1600);
    assert!(!state.exit_armed(late), "window expires");
    assert!(!crate::input::handle_ctrl_c(&mut state, Some(&tx), late).await);
    assert!(
        crate::input::handle_ctrl_c(
            &mut state,
            Some(&tx),
            late + std::time::Duration::from_millis(200)
        )
        .await
    );
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn ctrl_d_exits_only_on_an_empty_composer() {
    let (mut state, _sid) = live_prompt_state(Vec::new());
    let (tx, _rx) = mpsc::channel::<ClientFrame>(16);
    type_text(&mut state, &tx, "ab").await;
    press_key(&mut state, &tx, KeyCode::Left).await;
    assert!(!ctrl(&mut state, &tx, 'd').await);
    assert_eq!(state.composer, "a");
    state.composer_clear();
    assert!(ctrl(&mut state, &tx, 'd').await);
    // Ctrl+C through the real key path arms first, never quits straight away.
    let (mut state, _sid) = live_prompt_state(Vec::new());
    assert!(!ctrl(&mut state, &tx, 'c').await);
    assert!(ctrl(&mut state, &tx, 'c').await);
}
