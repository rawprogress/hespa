use super::*;

#[test]
fn renders_two_step_guided_onboarding_flow() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    state.open_onboarding();

    let step1 = render_to_string(100, 30, &state);
    assert!(step1.contains("Onboarding"));
    assert!(step1.contains("Step 1 of 3 · Engines"));
    assert!(step1.contains("4 ready"));
    assert!(step1.contains("ACP agent"));
    assert!(step1.contains("Claude Code"));
    assert!(step1.contains("Codex CLI"));
    assert!(!step1.contains("Gemini CLI"));
    assert!(step1.contains("Antigravity CLI"));
    assert!(step1.contains("● ready"));
    assert!(step1.contains("t cycle theme"));
    assert!(step1.contains("hespa onboard"));
    assert!(step1.contains("OpenAI-compatible"));
    assert!(step1.contains("endpoint via OpenCode"));
    assert_clean_macos_ui(&step1);

    if let Modal::Onboarding { step, .. } = &mut state.modal {
        *step = 1;
    }
    let step2 = render_to_string(100, 30, &state);
    assert!(step2.contains("Onboarding"));
    assert!(step2.contains("Step 2 of 3 · First Bot"));
    assert!(step2.contains("main"));
    assert!(step2.contains("Claude Code"));
    assert!(step2.contains("Autonomous (bypass) · default"));
    assert!(step2.contains("edits files and uses the network"));
    assert!(step2.contains("✓ ready"));
    assert_clean_macos_ui(&step2);

    // An engine that is not installed is flagged with its install command.
    for e in &mut state.engines {
        if e.engine == hespa_proto::EngineKind::ClaudeCode {
            e.available = false;
            e.logged_in = false;
        }
    }
    let step2 = render_to_string(100, 34, &state);
    assert!(step2.contains("not installed"));
    assert!(step2.contains("claude.ai/install.sh"));
}

#[test]
fn renders_structured_main_menu_with_categories_and_filter() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    state.modal = Modal::CommandPalette {
        query: String::new(),
        selected: 0,
    };
    let menu_out = render_to_string(110, 32, &state);
    assert!(menu_out.contains("Menu"));
    assert!(menu_out.contains("WORKSPACE"));
    assert!(menu_out.contains("AUTOMATION"));
    assert!(menu_out.contains("NETWORK"));
    assert!(menu_out.contains("SYSTEM"));
    assert!(menu_out.contains("Parallel Worktree Thread"));
    assert_clean_macos_ui(&menu_out);

    // Entries below the fold (the popup is at most 28 rows) are one filter away.
    state.modal = Modal::CommandPalette {
        query: "tailscale".to_owned(),
        selected: 0,
    };
    assert!(render_to_string(110, 32, &state).contains("Remote Tailscale Hosts"));
    state.modal = Modal::CommandPalette {
        query: "venice".to_owned(),
        selected: 0,
    };
    assert!(render_to_string(110, 32, &state).contains("New Endpoint Bot"));

    state.modal = Modal::CommandPalette {
        query: "quota".to_owned(),
        selected: 0,
    };
    let filtered = render_to_string(110, 32, &state);
    assert!(filtered.contains("Quota & Spend"));
    assert_clean_macos_ui(&filtered);
}

#[test]
fn hides_sidebar_automatically_below_88_columns() {
    let state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let narrow = render_to_string(80, 30, &state);
    assert!(!narrow.contains("AGENTS"));
    assert_eq!(state.last_sidebar_area.get().width, 0);

    let wide = render_to_string(100, 30, &state);
    assert!(wide.contains("AGENTS"));
    assert!(wide.contains("WORKSPACE"));
    assert!(state.last_sidebar_area.get().width > 0);
}

#[test]
fn bot_created_and_session_updated_sync_sidebar_live_without_stealing_active_chat() {
    use hespa_proto::{
        Attachment, AuthMode, Bot, EngineKind, PermissionMode, ReasoningEffort, ServerFrame,
        Session, SessionKind, SessionStatus,
    };

    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    let orig_bot_id = state.active_bot().unwrap().id;
    let orig_session_id = state.selected_session_id.unwrap();
    let orig_bot_count = state.bots.len();

    // Receive live MCP `bot_create` broadcast while viewing existing chat
    let now = Utc::now();
    let echo_id = Uuid::new_v4();
    let echo_main_id = Uuid::new_v4();
    let echo_bot = Bot {
        acp: None,
        id: echo_id,
        name: "echo".to_owned(),
        workspace_path: "/tmp/echo".to_owned(),
        engine: EngineKind::ClaudeCode,
        model: Some("claude-sonnet-4-6".to_owned()),
        effort: ReasoningEffort::Default,
        persona: "Echo helper".to_owned(),
        permissions: PermissionMode::BypassPermissions,
        auth_mode: AuthMode::default(),
        created_at: now,
        isolated_profile: None,
    };
    let echo_main = Session {
        context: None,
        id: echo_main_id,
        bot_id: echo_id,
        kind: SessionKind::Main,
        engine_session_id: Uuid::new_v4(),
        title: "main".to_owned(),
        status: SessionStatus::Idle,
        parent_id: None,
        worktree_path: None,
        unread_count: 0,
        parked: None,
        pinned: false,
        archived: false,
        last_seq: 0,
        created_at: now,
        updated_at: now,
    };
    state.apply_server_frame(ServerFrame::BotCreated {
        bot: echo_bot.clone(),
        main_session: echo_main.clone(),
    });
    // Duplicate delivery must deduplicate cleanly
    state.apply_server_frame(ServerFrame::BotCreated {
        bot: echo_bot,
        main_session: echo_main,
    });

    assert_eq!(state.bots.len(), orig_bot_count + 1);
    assert_eq!(state.active_bot().unwrap().id, orig_bot_id);
    assert_eq!(state.selected_session_id, Some(orig_session_id));
    assert_eq!(
        state.status_banner.as_deref(),
        Some("New bot `echo` created")
    );

    // Live MCP `thread_open` broadcast appears under its bot without stealing focus
    let bg_thread_id = Uuid::new_v4();
    state.apply_server_frame(ServerFrame::SessionUpdated {
        session: Session {
            context: None,
            id: bg_thread_id,
            bot_id: orig_bot_id,
            kind: SessionKind::Thread,
            engine_session_id: Uuid::new_v4(),
            title: "mcp-worker".to_owned(),
            status: SessionStatus::Idle,
            parent_id: Some(orig_session_id),
            worktree_path: None,
            unread_count: 0,
            parked: None,
            pinned: false,
            archived: false,
            last_seq: 0,
            created_at: now,
            updated_at: now,
        },
    });
    assert_eq!(state.selected_session_id, Some(orig_session_id));

    // Also attach both image + file chips and add a UserMessage with both attachment kinds
    state.pending_attachments.push(Attachment::File {
        path: "/tmp/spec.pdf".to_owned(),
        filename: "spec.pdf".to_owned(),
        media_type: "application/pdf".to_owned(),
        size_bytes: 1_536,
    });
    let next_seq = state.last_seq_for_session(orig_session_id) + 1;
    state
        .events_by_session
        .entry(orig_session_id)
        .or_default()
        .push(SessionEvent {
            seq: next_seq,
            session_id: orig_session_id,
            ts: now,
            payload: EventPayload::UserMessage {
                steered: false,
                delivery_id: Uuid::new_v4(),
                text: "Review these attachments".to_owned(),
                attachments: vec![
                    Attachment::Image {
                        path: "/tmp/shot.png".to_owned(),
                        media_type: "image/png".to_owned(),
                    },
                    Attachment::File {
                        path: "/tmp/report.pdf".to_owned(),
                        filename: "report.pdf".to_owned(),
                        media_type: "application/pdf".to_owned(),
                        size_bytes: 2_048,
                    },
                ],
                origin: None,
            },
        });

    let out = render_to_string(124, 38, &state);
    assert!(
        out.contains("echo"),
        "new MCP bot must appear in sidebar:\n{out}"
    );
    assert!(
        out.contains("mcp-worker"),
        "new MCP thread must appear in sidebar:\n{out}"
    );
    assert!(out.contains("spec.pdf · 1.5 KB"));
    assert!(out.contains("[×]"));
    assert!(out.contains("shot.png"));
    assert!(out.contains("report.pdf · 2.0 KB"));
    assert_clean_macos_ui(&out);
}

#[test]
fn renders_narrow_bot_pill_rooms_multiline_markdown_and_kanban_column_overflow() {
    use crate::app::KanbanModalMode;
    use hespa_proto::{KanbanStatus, KanbanTask, KanbanWorkspaceMode, RoomMessage};
    use uuid::Uuid;

    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    // Narrow <88 header shows clickable active bot pill.
    let narrow = render_to_string(76, 24, &state);
    assert!(
        narrow.contains("@architect ▾"),
        "narrow header must display active bot switcher pill:\n{narrow}"
    );
    assert!(state.last_header_bot_pill_rect.get().width > 0);

    // Rooms renders multi-line Markdown without truncating to 1 line.
    if let Some(room) = state.rooms.first().cloned() {
        state.room_messages.entry(room.id).or_default().push(RoomMessage {
            id: 99,
            room_id: room.id,
            sender: "architect".to_owned(),
            sender_bot_id: state.bots.first().map(|b| b.id),
            text: "Line one of multi-line markdown\n\n- [x] Verified wrapped room message\n- Second bullet line".to_owned(),
            ts: chrono::Utc::now(),
        });
    }
    state.modal = Modal::Rooms {
        selected: 0,
        input: String::new(),
        mode: RoomsModalMode::Chat,
    };
    let rooms_view = render_to_string(110, 32, &state);
    assert!(rooms_view.contains("Line one of multi-line markdown"));
    assert!(rooms_view.contains("Verified wrapped room message"));
    assert!(rooms_view.contains("Second bullet line"));
    assert!(rooms_view.contains("d delete"));

    // Kanban 5-column overflow shows `+N more` indicator when a column has many tasks.
    let now = chrono::Utc::now();
    for i in 0..8 {
        state.kanban_tasks.push(KanbanTask {
            id: Uuid::new_v4(),
            board: state.kanban_board.clone(),
            title: format!("Overflow Todo Task {i}"),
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
        });
    }
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::Browse,
    };
    let kanban_view = render_to_string(130, 22, &state);
    assert!(
        kanban_view.contains("more"),
        "5-column Kanban must show +N more overflow indicator:\n{kanban_view}"
    );
    assert!(!state.last_kanban_filter_hits.borrow().is_empty());
    assert!(!state.last_kanban_card_hits.borrow().is_empty());

    // Slash command popup uses active bot's real engine tag (not hardcoded `claude`).
    state.modal = Modal::None;
    if let Some(bot) = state.bots.get_mut(state.selected_bot_idx) {
        bot.engine = hespa_proto::EngineKind::Codex;
    }
    state.composer_set("/comp");
    let slash_view = render_to_string(110, 30, &state);
    assert!(
        slash_view.contains("codex"),
        "slash popup must show active bot's engine tag:\n{slash_view}"
    );
}

#[test]
fn sidebar_groups_kanban_and_archive_strips_prefix_and_shows_contextual_footer() {
    use hespa_proto::{Session, SessionKind, SessionStatus};

    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let bot_id = state.bots[0].id;
    let now = Utc::now();

    let sessions = state.sessions_by_bot.entry(bot_id).or_default();
    if let Some(t) = sessions.iter_mut().find(|s| s.kind == SessionKind::Thread) {
        t.pinned = true;
    }
    sessions.push(Session {
        context: None,
        id: Uuid::new_v4(),
        bot_id,
        kind: SessionKind::Thread,
        engine_session_id: Uuid::new_v4(),
        title: "kanban: Security audit S5".to_owned(),
        status: SessionStatus::Idle,
        parent_id: None,
        worktree_path: None,
        unread_count: 2,
        parked: None,
        pinned: false,
        archived: false,
        last_seq: 0,
        created_at: now,
        updated_at: now,
    });
    sessions.push(Session {
        context: None,
        id: Uuid::new_v4(),
        bot_id,
        kind: SessionKind::Thread,
        engine_session_id: Uuid::new_v4(),
        title: "kanban: Old finished task".to_owned(),
        status: SessionStatus::Done,
        parent_id: None,
        worktree_path: None,
        unread_count: 0,
        parked: None,
        pinned: false,
        archived: true,
        last_seq: 0,
        created_at: now,
        updated_at: now,
    });

    // Collapsed by default: shows `▸ Kanban (1) 2`, `▸ Archive (1)`, and `★ ` on pinned thread.
    state.focus = Focus::Sidebar;
    let collapsed = render_to_string(120, 32, &state);
    assert!(collapsed.contains("▸ Kanban (1) 2"));
    assert!(collapsed.contains("▸ Archive (1)"));
    assert!(collapsed.contains("★ "));
    assert!(!collapsed.contains("Security audit"));
    // Contextual 1-line sidebar hints appear in footer when sidebar is focused.
    assert!(collapsed.contains("p pin"));
    assert!(collapsed.contains("a archive"));
    assert!(collapsed.contains("r rename"));

    // Expanding Kanban strips the redundant `kanban: ` prefix so the real task title is readable!
    state.expanded_kanban_groups.insert(bot_id);
    let expanded = render_to_string(120, 32, &state);
    assert!(expanded.contains("▾ Kanban (1) 2"));
    assert!(expanded.contains("▪ Security audit"));
    assert!(!expanded.contains("kanban: Security"));
}
