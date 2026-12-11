use super::*;

#[test]
fn reconnect_backoff_schedule_caps_at_10s() {
    assert_eq!(reconnect_delay_ms(0), 500);
    assert_eq!(reconnect_delay_ms(1), 1_000);
    assert_eq!(reconnect_delay_ms(2), 2_000);
    assert_eq!(reconnect_delay_ms(3), 5_000);
    assert_eq!(reconnect_delay_ms(4), 10_000);
    assert_eq!(reconnect_delay_ms(99), 10_000);
}

#[tokio::test]
#[allow(clippy::unwrap_used)]
async fn clickable_top_nav_pills_switch_views_and_return_to_chat() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    draw_frame(124, 34, &state);

    let find_pill_pos = |s: &AppState, tab: TopNavTab| -> (u16, u16) {
        s.last_nav_pills
            .borrow()
            .iter()
            .find(|p| p.tab == tab)
            .map(|p| (p.rect.x + 1, p.rect.y))
            .unwrap()
    };

    // Click Memory in the Sidebar Workspace Dock
    let (mx, my) = find_pill_pos(&state, TopNavTab::Memory);
    handle_mouse(left_click(mx, my), &mut state, None).await;
    assert!(matches!(state.modal, Modal::Memory { .. }));

    // Re-draw and click directly to Rooms while Memory is open
    draw_frame(124, 34, &state);
    let (rx, ry) = find_pill_pos(&state, TopNavTab::Rooms);
    handle_mouse(left_click(rx, ry), &mut state, None).await;
    assert!(matches!(state.modal, Modal::Rooms { .. }));

    // Click Playbooks -> Jobs -> Inbox -> Audit -> Hooks -> Kanban -> Hosts -> Chat
    for (tab, check) in [
        (TopNavTab::Playbooks, "Playbooks"),
        (TopNavTab::Jobs, "Jobs"),
        (TopNavTab::Inbox, "Postfach"),
        (TopNavTab::Audit, "Audit"),
        (TopNavTab::Hooks, "Hooks"),
        (TopNavTab::Kanban, "Kanban"),
        (TopNavTab::Hosts, "Hosts"),
        (TopNavTab::Evolution, "Evolution"),
        (TopNavTab::Chat, "None"),
    ] {
        draw_frame(124, 34, &state);
        let (px, py) = find_pill_pos(&state, tab);
        handle_mouse(left_click(px, py), &mut state, None).await;
        match check {
            "Playbooks" => assert!(matches!(state.modal, Modal::Playbooks { .. })),
            "Jobs" => assert!(matches!(state.modal, Modal::Jobs { .. })),
            "Postfach" => assert!(matches!(state.modal, Modal::Postfach { .. })),
            "Audit" => assert!(matches!(state.modal, Modal::Audit { .. })),
            "Hooks" => assert!(matches!(state.modal, Modal::Hooks { .. })),
            "Kanban" => assert!(matches!(state.modal, Modal::Kanban { .. })),
            "Hosts" => assert!(matches!(state.modal, Modal::Hosts { .. })),
            "Evolution" => assert!(matches!(state.modal, Modal::Evolution { .. })),
            "None" => assert_eq!(state.modal, Modal::None),
            _ => unreachable!(),
        }
    }
}

#[tokio::test]
#[allow(clippy::unwrap_used)]
async fn clicking_individual_tool_card_and_thought_block_toggles_only_that_item() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.expand_tools = false;
    draw_frame(120, 60, &state);

    let chat_area = state.last_chat_area.get();
    let find_row = |s: &AppState, target: &ChatRowTarget| -> u16 {
        let idx = s
            .last_chat_hit_rows
            .borrow()
            .iter()
            .position(|hit| hit.as_ref() == Some(target))
            .unwrap();
        chat_area.y + (idx as u16)
    };

    // Click the Edit tool card -> only Edit expands, Bash stays collapsed.
    let edit_row = find_row(
        &state,
        &ChatRowTarget::ToolCard("toolu_demo_edit".to_owned()),
    );
    handle_mouse(left_click(chat_area.x + 4, edit_row), &mut state, None).await;
    assert!(state.is_tool_expanded("toolu_demo_edit"));
    assert!(!state.is_tool_expanded("toolu_demo_1"));
    let rendered = draw_frame(120, 60, &state);
    assert!(rendered.contains("mcp_http_handler"));
    assert!(!rendered.contains("24 passed; 0 failed"));

    // Click the Thought block -> Thought expands.
    let thought_row = find_row(&state, &ChatRowTarget::ThoughtBlock(3));
    handle_mouse(left_click(chat_area.x + 4, thought_row), &mut state, None).await;
    assert!(state.is_thought_expanded(3));
    let rendered_thought = draw_frame(120, 60, &state);
    assert!(rendered_thought.contains("Checking workspace test results first"));

    // Click Edit again -> collapses back.
    let edit_row_2 = find_row(
        &state,
        &ChatRowTarget::ToolCard("toolu_demo_edit".to_owned()),
    );
    handle_mouse(left_click(chat_area.x + 4, edit_row_2), &mut state, None).await;
    assert!(!state.is_tool_expanded("toolu_demo_edit"));
}

#[tokio::test]
#[allow(clippy::unwrap_used)]
async fn clicking_empty_chat_quick_action_opens_target_modal() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    let sid = state.selected_session_id.unwrap();
    state.events_by_session.insert(sid, Vec::new());
    state.pending_permissions.remove(&sid);

    draw_frame(110, 32, &state);
    let chat_area = state.last_chat_area.get();
    let mem_idx = state
        .last_chat_hit_rows
        .borrow()
        .iter()
        .position(|hit| *hit == Some(ChatRowTarget::EmptyAction(EmptyChatAction::OpenMemory)))
        .unwrap();

    handle_mouse(
        left_click(chat_area.x + 4, chat_area.y + (mem_idx as u16)),
        &mut state,
        None,
    )
    .await;
    assert!(matches!(state.modal, Modal::Memory { .. }));
}

#[tokio::test]
#[allow(clippy::unwrap_used)]
async fn mouse_click_in_sidebar_selects_thread_and_bot() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    draw_frame(120, 40, &state);

    let area = state.last_sidebar_agents_area.get();
    assert!(area.width > 0);
    handle_mouse(left_click(area.x + 4, area.y + 2), &mut state, None).await;
    assert_eq!(
        state.active_session().map(|s| s.title.as_str()),
        Some("sqlite-fts5-bench")
    );

    handle_mouse(left_click(area.x + 4, area.y + 3), &mut state, None).await;
    assert_eq!(
        state.active_session().map(|s| s.title.as_str()),
        Some("ws-auth-audit")
    );

    handle_mouse(left_click(area.x + 4, area.y + 4), &mut state, None).await;
    assert_eq!(state.active_bot().map(|b| b.name.as_str()), Some("ops"));
}

#[tokio::test]
async fn mouse_wheel_and_clicks_route_across_views_permission_jump_pill_and_scrim() {
    use crate::app::KanbanModalMode;
    use hespa_proto::{KanbanStatus, PendingPermission, PermissionBehavior, WorktreeDiffFile};

    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    let backend = ratatui::backend::TestBackend::new(130, 34);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();

    // 1. DiffView mouse wheel scrolls diff (NOT hidden chat) & clicking file tree switches file.
    state.diff_files = vec![
        WorktreeDiffFile {
            path: "src/a.rs".to_owned(),
            status: "M".to_owned(),
            additions: 2,
            deletions: 0,
            patch: (0..40)
                .map(|i| format!("+line {i}"))
                .collect::<Vec<_>>()
                .join("\n"),
        },
        WorktreeDiffFile {
            path: "src/b.rs".to_owned(),
            status: "A".to_owned(),
            additions: 1,
            deletions: 0,
            patch: "+fn b() {}".to_owned(),
        },
    ];
    state.modal = Modal::DiffView {
        session_id: state.selected_session_id.unwrap(),
        task_id: None,
        title: "Diff".to_owned(),
        diff: String::new(),
        scroll: 0,
        selected_file: 0,
        typing_comment: false,
        comment_input: String::new(),
    };
    terminal.draw(|f| crate::ui::draw(f, &state)).unwrap();
    let prev_chat_scroll = state.scroll_offset;
    handle_mouse(
        MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 90,
            row: 12,
            modifiers: KeyModifiers::NONE,
        },
        &mut state,
        None,
    )
    .await;
    assert_eq!(
        state.scroll_offset, prev_chat_scroll,
        "hidden chat must not scroll"
    );
    assert!(matches!(state.modal, Modal::DiffView { scroll: 3, .. }));

    // Click second file in DiffView file tree.
    let second_file_rect = state.last_diff_file_hits.borrow()[1].0;
    handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: second_file_rect.x + 1,
            row: second_file_rect.y,
            modifiers: KeyModifiers::NONE,
        },
        &mut state,
        None,
    )
    .await;
    assert!(matches!(
        state.modal,
        Modal::DiffView {
            selected_file: 1,
            scroll: 0,
            ..
        }
    ));

    // 2. Playbooks left rail & 1-5 tab clicks.
    state.modal = Modal::Playbooks {
        tab: crate::app::PlaybookModalTab::Handbook,
        selected_row: 0,
        scroll: 0,
        mode: crate::app::PlaybookModalMode::Browse,
    };
    terminal.draw(|f| crate::ui::draw(f, &state)).unwrap();
    let guides_tab_rect = state
        .last_playbook_tab_hits
        .borrow()
        .iter()
        .find(|(_, tb)| *tb == crate::app::PlaybookModalTab::Guides)
        .unwrap()
        .0;
    handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: guides_tab_rect.x + 1,
            row: guides_tab_rect.y,
            modifiers: KeyModifiers::NONE,
        },
        &mut state,
        None,
    )
    .await;
    assert!(matches!(
        state.modal,
        Modal::Playbooks {
            tab: crate::app::PlaybookModalTab::Guides,
            ..
        }
    ));

    // 3. Kanban filter tab click & card click.
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::Browse,
    };
    terminal.draw(|f| crate::ui::draw(f, &state)).unwrap();
    let done_filter_rect = state
        .last_kanban_filter_hits
        .borrow()
        .iter()
        .find(|(_, st)| *st == Some(KanbanStatus::Done))
        .unwrap()
        .0;
    handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: done_filter_rect.x + 1,
            row: done_filter_rect.y,
            modifiers: KeyModifiers::NONE,
        },
        &mut state,
        None,
    )
    .await;
    assert!(matches!(
        state.modal,
        Modal::Kanban {
            status_filter: Some(KanbanStatus::Done),
            ..
        }
    ));

    // 4. Floating dialog scrim click dismisses CommandPalette.
    state.modal = Modal::CommandPalette {
        query: String::new(),
        selected: 0,
    };
    terminal.draw(|f| crate::ui::draw(f, &state)).unwrap();
    handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 0,
            row: 0,
            modifiers: KeyModifiers::NONE,
        },
        &mut state,
        None,
    )
    .await;
    assert_eq!(state.modal, Modal::None);

    // 5. Chat jump-to-bottom pill click & Permission bar `[y]` click.
    let sid = state.selected_session_id.unwrap();
    state.pending_permissions.insert(
        sid,
        vec![PendingPermission {
            session_id: sid,
            request_id: "perm-click-1".to_owned(),
            tool_use_id: Some("tu-1".to_owned()),
            tool_name: "Bash".to_owned(),
            input: serde_json::json!({"command": "cargo test"}),
            description: Some("Run tests".to_owned()),
            suggestions: Vec::new(),
            created_at: chrono::Utc::now(),
        }],
    );
    state.demo_mode = false;
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(16);
    state.scroll_offset = 5;
    terminal.draw(|f| crate::ui::draw(f, &state)).unwrap();

    let jump_rect = state.last_chat_jump_pill_rect.get();
    if jump_rect.width > 0 {
        handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: jump_rect.x + 1,
                row: jump_rect.y,
                modifiers: KeyModifiers::NONE,
            },
            &mut state,
            Some(&tx),
        )
        .await;
        assert_eq!(state.scroll_offset, 0);
    }

    let allow_once_rect = state
        .last_permission_action_hits
        .borrow()
        .iter()
        .find(|(_, a)| *a == crate::app::PromptBarAction::AllowOnce)
        .map(|(r, _)| *r)
        .unwrap();
    assert!(allow_once_rect.width > 0);
    handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: allow_once_rect.x + 1,
            row: allow_once_rect.y,
            modifiers: KeyModifiers::NONE,
        },
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::RespondPermission {
            request_id,
            behavior: PermissionBehavior::AllowOnce,
            ..
        }) if request_id == "perm-click-1"
    ));
}

#[tokio::test]
async fn global_shortcuts_in_full_canvas_narrow_bot_switcher_unsubscribe_rooms_delete_and_knowledge_save()
 {
    use crate::app::KanbanModalMode;
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(32);

    // 1. Global shortcuts work in Full-Canvas Views (Kanban Browse), ignored during text input.
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::Browse,
    };
    handle_key(
        KeyEvent::new(KeyCode::Char('\\'), KeyModifiers::CONTROL),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(!state.sidebar_visible);
    handle_key(
        KeyEvent::new(KeyCode::Char('\\'), KeyModifiers::CONTROL),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(state.sidebar_visible);
    handle_key(
        KeyEvent::new(KeyCode::F(1), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(state.modal, Modal::Help);
    handle_key(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;

    // 2. Narrow `<88` Bot Switcher via `Ctrl+T` switches bot & sends `Unsubscribe` for old session!
    let old_sid = state.selected_session_id.unwrap();
    let second_bot_name = state.bots[1].name.clone();
    handle_key(
        KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(state.modal, Modal::BotSwitcher { .. }));
    // Filter for second local bot and press Enter.
    handle_paste(&second_bot_name, &mut state);
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(state.modal, Modal::None);
    assert_eq!(state.active_bot().unwrap().name, second_bot_name);
    let mut saw_unsub = false;
    let mut saw_sub = false;
    while let Ok(frame) = rx.try_recv() {
        match frame {
            ClientFrame::Unsubscribe { session_id } if session_id == old_sid => saw_unsub = true,
            ClientFrame::Subscribe { .. } => saw_sub = true,
            _ => {}
        }
    }
    assert!(
        saw_unsub,
        "switching session must emit ClientFrame::Unsubscribe"
    );
    assert!(
        saw_sub,
        "switching session must emit ClientFrame::Subscribe"
    );

    // 3. Rooms `d` deletes room (`ClientFrame::DeleteRoom`).
    let room_id = state.rooms[0].id;
    state.modal = Modal::Rooms {
        selected: 0,
        input: String::new(),
        mode: RoomsModalMode::Chat,
    };
    handle_key(
        KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::DeleteRoom { room_id: rid }) if rid == room_id
    ));

    // 4. Knowledge `n` creates & saves note (`ClientFrame::SaveKnowledge`).
    state.modal = Modal::Knowledge {
        query: String::new(),
        selected: 0,
        scroll: 0,
        mode: crate::app::KnowledgeModalMode::Browse,
    };
    handle_key(
        KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    handle_paste("runbook", &mut state);
    handle_key(
        KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    handle_paste("# Runbook\nDeploy steps", &mut state);
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::SaveKnowledge { ref name, ref content, overwrite: false })
            if name == "runbook.md" && content.contains("Deploy steps")
    ));

    // 5. A new note over an existing doc asks first; the second save replaces it.
    state.knowledge_docs = vec![hespa_proto::KnowledgeDoc {
        name: "runbook".to_owned(),
        content: "old".to_owned(),
        updated_at: chrono::Utc::now(),
        source: hespa_proto::KnowledgeSource::Shared,
        truncated: false,
    }];
    state.modal = Modal::Knowledge {
        query: String::new(),
        selected: 0,
        scroll: 0,
        mode: crate::app::KnowledgeModalMode::Browse,
    };
    handle_key(
        KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    handle_paste("Runbook", &mut state);
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(rx.try_recv().is_err());
    assert!(
        state
            .status_banner
            .as_deref()
            .is_some_and(|b| b.contains("already exists"))
    );
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::SaveKnowledge {
            overwrite: true,
            ..
        })
    ));

    // 6. `d` twice deletes the selected doc.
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
        Ok(ClientFrame::DeleteKnowledge { ref name }) if name == "runbook"
    ));
}

#[tokio::test]
async fn sidebar_one_key_actions_group_toggles_and_slash_commands() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    let bot_id = state.bots[0].id;
    let now = chrono::Utc::now();

    let kanban_id = Uuid::new_v4();
    let thread_id = state.sessions_by_bot[&bot_id]
        .iter()
        .find(|s| s.kind == hespa_proto::SessionKind::Thread)
        .expect("demo thread")
        .id;
    state
        .sessions_by_bot
        .entry(bot_id)
        .or_default()
        .push(hespa_proto::Session {
            context: None,
            id: kanban_id,
            bot_id,
            kind: hespa_proto::SessionKind::Thread,
            engine_session_id: Uuid::new_v4(),
            title: "kanban: Fix sidebar".to_owned(),
            status: hespa_proto::SessionStatus::Idle,
            parent_id: None,
            worktree_path: None,
            unread_count: 1,
            parked: None,
            pinned: false,
            archived: false,
            last_seq: 0,
            created_at: now,
            updated_at: now,
        });

    let (tx, mut rx) = mpsc::channel(32);
    state.focus = Focus::Sidebar;

    // Locate KanbanGroup row and toggle expand/collapse with Enter (stays in Focus::Sidebar).
    let entries = state.sidebar_entries();
    let kanban_row = entries
        .iter()
        .position(|e| matches!(e, crate::app::SidebarEntry::KanbanGroup { .. }))
        .expect("KanbanGroup row present");
    state.sidebar_cursor = kanban_row;
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(state.expanded_kanban_groups.contains(&bot_id));
    assert_eq!(state.focus, Focus::Sidebar);

    // Left collapses it again.
    handle_key(
        KeyEvent::new(KeyCode::Left, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(!state.expanded_kanban_groups.contains(&bot_id));

    // Select the regular thread row in the sidebar and exercise p / a / r / x.
    let entries = state.sidebar_entries();
    let thread_row = entries
        .iter()
        .position(|e| {
            matches!(
                e,
                crate::app::SidebarEntry::SessionRow { session_id, .. } if *session_id == thread_id
            )
        })
        .expect("thread row present");
    state.sidebar_cursor = thread_row;

    handle_key(
        KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::PinSession {
            session_id,
            pinned: true
        }) if session_id == thread_id
    ));

    handle_key(
        KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::ArchiveSession {
            session_id,
            archived: true
        }) if session_id == thread_id
    ));

    // `r` opens RenameSession modal, typing + Enter emits RenameSession.
    handle_key(
        KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        state.modal,
        Modal::RenameSession { session_id, .. } if session_id == thread_id
    ));
    if let Modal::RenameSession { title, .. } = &mut state.modal {
        *title = "Clean thread".to_owned();
    }
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::RenameSession {
            session_id,
            ref title
        }) if session_id == thread_id && title == "Clean thread"
    ));

    // `x` opens ConfirmDeleteSession, `y` emits DeleteSession.
    handle_key(
        KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        state.modal,
        Modal::ConfirmDeleteSession { session_id, .. } if session_id == thread_id
    ));
    handle_key(
        KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::DeleteSession { session_id }) if session_id == thread_id
    ));

    // Slash commands `/rename`, `/pin`, `/archive` also dispatch cleanly from Composer.
    state.focus = Focus::Composer;
    state.selected_session_id = Some(thread_id);
    state.composer_set("/rename Sprint review");
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::RenameSession {
            session_id,
            ref title
        }) if session_id == thread_id && title == "Sprint review"
    ));
}

#[tokio::test]
async fn truncated_tool_card_shows_more_lines_and_opens_a_searchable_pager() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.expand_tools = true;
    let (tx, _rx) = mpsc::channel::<ClientFrame>(16);
    let rendered = draw_frame(140, 70, &state);
    // 27-line cargo test result previews 10 lines, then "+17 more lines".
    assert!(rendered.contains("… +17 more lines"), "{rendered}");
    assert!(!rendered.contains("finished in 0.42s"));

    // Clicking the "+N more lines" row opens the pager on that tool.
    let chat_area = state.last_chat_area.get();
    let row = state
        .last_chat_hit_rows
        .borrow()
        .iter()
        .position(|hit| hit.as_ref() == Some(&ChatRowTarget::ToolOutput("toolu_demo_1".to_owned())))
        .unwrap();
    handle_mouse(
        left_click(chat_area.x + 8, chat_area.y + row as u16),
        &mut state,
        Some(&tx),
    )
    .await;
    let Modal::OutputPager(pager) = &state.modal else {
        panic!("pager did not open: {:?}", state.modal);
    };
    assert!(pager.title.starts_with("Bash"));
    assert!(
        pager
            .lines
            .iter()
            .any(|l| l.text.contains("finished in 0.42s"))
    );

    // G jumps to the end: the last line is visible.
    press_key(&mut state, &tx, KeyCode::Char('G')).await;
    let out = draw_frame(140, 40, &state);
    assert!(out.contains("finished in 0.42s"));
    assert!(out.contains("Full output"));

    // `/` + query + Enter searches (case-insensitive); n / N wrap through matches.
    press_key(&mut state, &tx, KeyCode::Char('g')).await;
    press_key(&mut state, &tx, KeyCode::Char('/')).await;
    assert!(state.modal.is_text_input_submode());
    type_text(&mut state, &tx, "WORKTREE").await;
    press_key(&mut state, &tx, KeyCode::Enter).await;
    let Modal::OutputPager(pager) = &state.modal else {
        panic!("pager closed");
    };
    assert_eq!(pager.matches.len(), 2);
    let first = pager.scroll;
    assert!(pager.lines[first].text.contains("worktree::tests::creates"));
    press_key(&mut state, &tx, KeyCode::Char('n')).await;
    press_key(&mut state, &tx, KeyCode::Char('n')).await;
    let Modal::OutputPager(pager) = &state.modal else {
        panic!("pager closed");
    };
    assert_eq!(pager.scroll, first, "n wraps around");
    press_key(&mut state, &tx, KeyCode::Char('N')).await;
    let out = draw_frame(140, 40, &state);
    assert!(out.contains("\"WORKTREE\" 2/2"), "{out}");
    assert_clean_ui_labels(&out);

    // Esc while typing a search cancels only the search; the next Esc closes.
    press_key(&mut state, &tx, KeyCode::Char('/')).await;
    press_key(&mut state, &tx, KeyCode::Esc).await;
    assert!(matches!(state.modal, Modal::OutputPager(_)));
    press_key(&mut state, &tx, KeyCode::Esc).await;
    assert_eq!(state.modal, Modal::None);
}

fn assert_clean_ui_labels(rendered: &str) {
    let forbidden = ["Al", "t+"].concat();
    assert!(!rendered.contains(&forbidden));
}

#[tokio::test]
async fn chat_keys_select_tool_cards_and_slash_output_opens_the_pager() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    let (tx, _rx) = mpsc::channel::<ClientFrame>(16);
    let ids = state.tool_use_ids();
    assert!(ids.len() >= 2, "{ids:?}");

    // `[` from nothing selects the latest card, `[` again the previous one.
    state.focus = Focus::Chat;
    press_key(&mut state, &tx, KeyCode::Char('[')).await;
    assert_eq!(state.selected_tool_id.as_ref(), ids.last());
    press_key(&mut state, &tx, KeyCode::Char('[')).await;
    assert_eq!(state.selected_tool_id.as_ref(), ids.get(ids.len() - 2));
    let rendered = draw_frame(140, 60, &state);
    assert!(rendered.contains("▶"), "selected card is marked");
    press_key(&mut state, &tx, KeyCode::Char(']')).await;
    assert_eq!(state.selected_tool_id.as_ref(), ids.last());

    // `o` opens the selected card.
    press_key(&mut state, &tx, KeyCode::Char('o')).await;
    assert!(matches!(state.modal, Modal::OutputPager(_)));
    press_key(&mut state, &tx, KeyCode::Char('q')).await;
    assert_eq!(state.modal, Modal::None);

    // `/output` from the composer opens it too.
    state.focus = Focus::Composer;
    state.composer_set("/output");
    press_key(&mut state, &tx, KeyCode::Enter).await;
    assert!(matches!(state.modal, Modal::OutputPager(_)));
}

#[tokio::test]
#[allow(clippy::unwrap_used)]
async fn search_hit_opens_the_session_and_jumps_to_the_message_after_replay() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(16);

    // The longest demo transcript, whose events are not loaded yet.
    let (bot_id, session_id) = state
        .sessions_by_bot
        .iter()
        .flat_map(|(bot, list)| list.iter().map(move |s| (*bot, s.id)))
        .max_by_key(|(_, sid)| state.events_by_session.get(sid).map_or(0, Vec::len))
        .unwrap();
    let events = state.events_by_session.remove(&session_id).unwrap();
    let target = events
        .iter()
        .find(|e| matches!(e.payload, EventPayload::UserMessage { .. }))
        .unwrap()
        .seq;
    state.search_hits = vec![hespa_proto::SearchHit {
        session_id,
        bot_id,
        seq: target,
        ts: chrono::Utc::now(),
        snippet: "hit".to_owned(),
    }];
    state.modal = Modal::Search {
        query: "hit".to_owned(),
        selected: 0,
    };

    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(state.modal, Modal::None);
    assert_eq!(state.active_session_id(), Some(session_id));
    let mut subscribed = false;
    while let Ok(frame) = rx.try_recv() {
        subscribed |=
            matches!(frame, ClientFrame::Subscribe { session_id: s, .. } if s == session_id);
    }
    assert!(subscribed);
    assert_eq!(state.pending_chat_jump.get().map(|j| j.seq), Some(target));

    // Before the replay arrives the jump waits.
    draw_frame(100, 24, &state);
    state.apply_chat_jump_results();
    assert!(state.pending_chat_jump.get().is_some());
    assert!(state.chat_highlight.get().is_none());

    state.apply_server_frame(ServerFrame::Replay {
        session_id,
        events,
        pending_permissions: Vec::new(),
        window: None,
    });
    draw_frame(100, 24, &state);
    state.apply_chat_jump_results();
    assert!(state.pending_chat_jump.get().is_none());
    let hl = state.chat_highlight.get().unwrap();
    assert_eq!((hl.session_id, hl.seq), (session_id, target));
    assert_eq!(
        state.status_banner.as_deref(),
        Some(format!("Jumped to message #{target}").as_str())
    );
    // The first prompt of a long transcript is above the bottom: the view scrolled up
    // and the highlight bar is drawn next to it.
    assert!(state.scroll_offset > 0);
    assert!(draw_frame(100, 24, &state).contains('▎'));
}

#[tokio::test]
#[allow(clippy::unwrap_used)]
async fn clicking_a_demo_search_result_jumps_to_it() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    let listed: Vec<Uuid> = state
        .sessions_by_bot
        .values()
        .flat_map(|list| list.iter().map(|s| s.id))
        .collect();
    let (sid, seq, needle) = listed
        .iter()
        .filter_map(|sid| state.events_by_session.get(sid).map(|evs| (sid, evs)))
        .find_map(|(sid, evs)| {
            evs.iter().find_map(|e| match &e.payload {
                EventPayload::UserMessage { text, .. } if text.len() > 12 => {
                    Some((*sid, e.seq, text[..12].to_owned()))
                }
                _ => None,
            })
        })
        .unwrap();
    state.run_demo_search(&needle);
    let idx = state
        .search_hits
        .iter()
        .position(|h| h.session_id == sid && h.seq == seq)
        .unwrap();
    assert!(idx < 12);
    state.modal = Modal::Search {
        query: needle,
        selected: 0,
    };
    draw_frame(120, 40, &state);
    let rect = state.last_floating_modal_rect.get();
    handle_mouse(
        left_click(rect.x + 4, rect.y + 3 + idx as u16),
        &mut state,
        None,
    )
    .await;
    assert_eq!(state.active_session_id(), Some(sid));
    draw_frame(120, 40, &state);
    state.apply_chat_jump_results();
    assert_eq!(state.chat_highlight.get().map(|h| h.seq), Some(seq));
}

#[tokio::test]
#[allow(clippy::unwrap_used)]
async fn page_up_at_the_top_of_a_paged_transcript_loads_the_older_page_in_place() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    let (tx, _rx) = mpsc::channel::<ClientFrame>(16);
    let session_id = state.selected_session_id.unwrap();
    state.events_by_session.remove(&session_id);
    let reply = |seq: i64| hespa_proto::SessionEvent {
        seq,
        session_id,
        ts: chrono::Utc::now(),
        payload: EventPayload::AssistantText {
            text: format!("reply number {seq}"),
            thinking_duration_ms: None,
        },
    };
    // A tail window of seqs 101..=140 with older history on the daemon.
    state.apply_server_frame(ServerFrame::Replay {
        session_id,
        events: (101..=140).map(reply).collect(),
        pending_permissions: Vec::new(),
        window: Some(hespa_proto::ReplayWindow {
            start_seq: 101,
            has_older: true,
            reset: true,
            context: Vec::new(),
        }),
    });
    state.focus = Focus::Chat;
    draw_frame(100, 24, &state);
    assert_eq!(
        state.take_history_request(),
        None,
        "at the bottom nothing loads"
    );

    // Page up until the top: the hint shows and the older page is requested.
    for _ in 0..40 {
        press_key(&mut state, &tx, KeyCode::PageUp).await;
        draw_frame(100, 24, &state);
    }
    let rendered = draw_frame(100, 24, &state);
    assert!(
        rendered.contains("Scroll up or PgUp for older messages"),
        "{rendered}"
    );
    assert_eq!(
        state.take_history_request(),
        Some(ClientFrame::LoadOlderEvents {
            session_id,
            before_seq: 101,
            limit: hespa_proto::DEFAULT_HISTORY_PAGE,
            down_to_seq: None,
        })
    );
    assert!(draw_frame(100, 24, &state).contains("Loading older messages"));

    // The page arrives: prepended above, the rows on screen stay where they were.
    let top_before = state.last_max_scroll.get() - state.scroll_offset;
    assert_eq!(top_before, 0);
    state.apply_server_frame(ServerFrame::OlderEvents {
        session_id,
        before_seq: 101,
        events: (61..=100).map(reply).collect(),
        has_older: false,
    });
    let rendered = draw_frame(100, 24, &state);
    assert!(
        state.last_max_scroll.get() > state.scroll_offset,
        "older rows are above"
    );
    assert!(rendered.contains("reply number 101"), "{rendered}");
    assert!(!rendered.contains("older messages"), "history fully loaded");
    assert_eq!(state.events_by_session[&session_id].len(), 80);
}
