use super::*;

#[tokio::test]
async fn hosts_modal_add_host_and_send_remote_message_emit_frames() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(16);

    state.modal = Modal::Hosts {
        selected: 0,
        mode: HostsModalMode::Browse,
    };
    handle_key(
        KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        state.modal,
        Modal::Hosts {
            mode: HostsModalMode::SendMessage { .. },
            ..
        }
    ));
    handle_paste("run benchmarks", &mut state);
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::SendRemoteMessage {
            ref host_name,
            ref bot_name,
            ref text,
        }) if host_name == "studio-m4" && bot_name == "builder" && text == "run benchmarks"
    ));
}

#[tokio::test]
async fn attach_worktree_and_fork_send_v02_client_frames() {
    let mut state = AppState::new(Theme::neutral(), false, PathBuf::from("/tmp/bots"));
    state.open_onboarding();
    for code in [KeyCode::Enter, KeyCode::Enter, KeyCode::Esc] {
        handle_key(KeyEvent::new(code, KeyModifiers::NONE), &mut state, None).await;
    }

    let (tx, mut rx) = mpsc::channel::<ClientFrame>(16);

    state.composer_set("/worktree parallel-fix");
    state.slash_popup_dismissed = true;
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::CreateThread {
            worktree: true,
            ref title,
            ..
        }) if title == "parallel-fix"
    ));

    state.composer_set("/fork experiment");
    state.slash_popup_dismissed = true;
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::ForkSession { ref title, .. }) if title == "experiment"
    ));

    state.composer_set("/attach /tmp/ui.png");
    state.slash_popup_dismissed = true;
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(state.pending_attachments.len(), 1);

    state.composer_set("Inspect this screenshot");
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(state.pending_attachments.is_empty());
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::SendMessage { ref attachments, .. }) if attachments.len() == 1
    ));
}

#[tokio::test]
async fn rewind_diff_create_job_and_library_starters_emit_v4_frames() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(32);

    state.composer_set("/rewind");
    state.slash_popup_dismissed = true;
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(state.modal, Modal::Checkpoints { .. }));
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::ListCheckpoints { .. })
    ));
    // Enter asks for the restore preview and shows the confirmation first.
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    let Ok(ClientFrame::PreviewRewind {
        session_id,
        checkpoint_id,
    }) = rx.try_recv()
    else {
        panic!("expected a preview_rewind frame");
    };
    assert!(matches!(state.modal, Modal::RewindConfirm { .. }));
    // Not confirmable before the preview arrived.
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(rx.try_recv().is_err());
    state.apply_server_frame(hespa_proto::ServerFrame::RewindPreview {
        session_id,
        checkpoint_id,
        workspace: "/tmp/ws".to_owned(),
        files: Vec::new(),
    });
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::RewindCheckpoint { checkpoint_id: c, .. }) if c == checkpoint_id
    ));
    state.apply_server_frame(hespa_proto::ServerFrame::RewindResult {
        session_id,
        checkpoint_id,
        message: "Rewound.".to_owned(),
        undo_ref: Some("refs/hespa/rewind-backups/x".to_owned()),
    });
    assert!(matches!(state.modal, Modal::None));

    // `/rewind undo` undoes it with the remembered snapshot ref.
    state.selected_session_id = Some(session_id);
    state.composer_set("/rewind undo");
    state.slash_popup_dismissed = true;
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::UndoRewind { backup_ref: Some(r), .. }) if r == "refs/hespa/rewind-backups/x"
    ));

    state.composer_set("/diff");
    state.slash_popup_dismissed = true;
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::WorktreeDiffFiles { .. })
    ));
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::GetReviewDraft { .. })
    ));
    let sid = state.selected_session_id.unwrap_or_else(Uuid::new_v4);
    state.apply_server_frame(ServerFrame::WorktreeActionResult {
        session_id: sid,
        action: WorktreeActionKind::Diff,
        output: "+added line\n-removed line".to_owned(),
    });
    assert!(matches!(state.modal, Modal::DiffView { .. }));
    handle_key(
        KeyEvent::new(KeyCode::Char('m'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::WorktreeAction {
            action: WorktreeActionKind::Merge,
            ..
        })
    ));

    state.modal = Modal::Jobs {
        selected: 0,
        mode: crate::app::JobsModalMode::Browse,
    };
    handle_key(
        KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(state.modal, Modal::CreateJob { .. }));
    handle_paste("ci-watch", &mut state);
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
        KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    handle_paste("900", &mut state);
    handle_key(
        KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    handle_paste("git diff --quiet", &mut state);
    handle_key(
        KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    handle_paste("Check CI failures", &mut state);
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::CreateJob { ref spec })
            if spec.name == "ci-watch"
                && spec.kind == hespa_proto::JobKind::Heartbeat
                && spec.pre_check_cmd.as_deref() == Some("git diff --quiet")
    ));

    state.modal = Modal::Library {
        selected: 0,
        mode: LibraryModalMode::Browse,
    };
    handle_key(
        KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::AssignLibraryItem {
            assigned: false,
            ..
        })
    ));
    // `c` opens the curated catalog and asks the daemon for live availability.
    handle_key(
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        state.modal,
        Modal::Library {
            mode: LibraryModalMode::Catalog { selected: 0 },
            ..
        }
    ));
    assert!(matches!(rx.try_recv(), Ok(ClientFrame::ListLibrary)));
    assert!(matches!(rx.try_recv(), Ok(ClientFrame::ListCatalog)));
    // Down + Enter adds the second recipe through the daemon.
    for code in [KeyCode::Down, KeyCode::Enter] {
        handle_key(
            KeyEvent::new(code, KeyModifiers::NONE),
            &mut state,
            Some(&tx),
        )
        .await;
    }
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::AddCatalogRecipe { ref recipe_id }) if recipe_id == "playwright"
    ));
    assert!(matches!(rx.try_recv(), Ok(ClientFrame::ListLibrary)));
    assert!(matches!(rx.try_recv(), Ok(ClientFrame::ListLibraryMeta)));
    // Esc returns to the library list.
    handle_key(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        state.modal,
        Modal::Library {
            mode: LibraryModalMode::Browse,
            ..
        }
    ));
}

#[tokio::test]
#[allow(clippy::unwrap_used)]
async fn live_remote_streaming_routes_messages_interrupt_permissions_and_returns_to_local() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(32);

    state.modal = Modal::Hosts {
        selected: 0,
        mode: HostsModalMode::Browse,
    };
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(state.modal, Modal::None);
    assert!(state.active_remote.is_some());
    let (host, bot, remote_sid) = state
        .active_remote
        .clone()
        .unwrap_or_else(|| (String::new(), String::new(), Uuid::nil()));
    assert_eq!(host, "studio-m4");
    assert_eq!(bot, "builder");
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::RemoteListSessions { ref host_name, .. }) if host_name == "studio-m4"
    ));
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::RemoteSubscribe { ref host_name, session_id, .. })
            if host_name == "studio-m4" && session_id == remote_sid
    ));

    state.composer_set("run cargo bench");
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::RemoteSendMessage { ref host_name, session_id, ref text, .. })
            if host_name == "studio-m4" && session_id == remote_sid && text == "run cargo bench"
    ));

    handle_key(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::RemoteInterrupt { ref host_name, session_id })
            if host_name == "studio-m4" && session_id == remote_sid
    ));

    // Remote permission prompt + plain `n` on empty composer opens Reject-with-Reason
    state.apply_server_frame(ServerFrame::RemoteReplay {
        host_name: "studio-m4".to_owned(),
        session_id: remote_sid,
        events: Vec::new(),
        pending_permissions: vec![hespa_proto::PendingPermission {
            request_id: "rem_perm_1".to_owned(),
            session_id: remote_sid,
            tool_use_id: None,
            tool_name: "Bash".to_owned(),
            description: Some("rm -rf target".to_owned()),
            input: serde_json::json!({}),
            suggestions: Vec::new(),
            created_at: chrono::Utc::now(),
        }],
        window: None,
    });
    state.focus_prompt();
    handle_key(
        KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(state.permission_reject.is_some());
    handle_paste("keep build cache", &mut state);
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(state.permission_reject.is_none());
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::RemoteRespondPermission {
            ref host_name,
            session_id,
            ref request_id,
            behavior: PermissionBehavior::Reject { reason: Some(ref r) },
        }) if host_name == "studio-m4"
            && session_id == remote_sid
            && request_id == "rem_perm_1"
            && r == "keep build cache"
    ));

    // Clicking local bot in sidebar switches cleanly back to local mode
    draw_frame(120, 40, &state);
    let area = state.last_sidebar_agents_area.get();
    handle_mouse(left_click(area.x + 4, area.y), &mut state, Some(&tx)).await;
    assert!(state.active_remote.is_none());
}

#[tokio::test]
async fn v5_power_commands_kanban_hooks_and_at_ref_popup_emit_protocol_v5_frames() {
    use hespa_proto::{
        ContextRefSuggestion, ExportFormat, GoalActionKind, HandoffTarget, HookAction,
        KanbanStatus, KanbanWorkspaceMode, LoopActionKind,
    };

    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    state.focus = Focus::Composer;
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(64);

    // /goal set + /goal pause
    state.composer_set("/goal Ship v0.4 verify: cargo test --workspace");
    state.slash_popup_dismissed = true;
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::SetGoal { ref objective, ref contract, .. })
            if objective == "Ship v0.4"
                && contract.verification.as_deref() == Some("cargo test --workspace")
    ));

    state.composer_set("/goal pause");
    state.slash_popup_dismissed = true;
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::GoalAction {
            action: GoalActionKind::Pause,
            ..
        })
    ));

    // /loop set + /loop stop
    state.composer_set("/loop 5m Check build status --times 6");
    state.slash_popup_dismissed = true;
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::SetLoop {
            ref prompt,
            interval_secs: Some(300),
            max_ticks: 6,
            ..
        }) if prompt == "Check build status"
    ));

    state.composer_set("/loop stop");
    state.slash_popup_dismissed = true;
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::LoopAction {
            action: LoopActionKind::Stop,
            ..
        })
    ));

    // /btw emits AskBtw, receives BtwReply, Esc dismisses overlay without interrupting
    state.composer_set("/btw what port?");
    state.slash_popup_dismissed = true;
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::AskBtw { ref question, .. }) if question == "what port?"
    ));
    let sid = state.active_session_id().unwrap();
    state.apply_server_frame(ServerFrame::BtwReply {
        session_id: sid,
        question: "what port?".to_owned(),
        answer: "7420".to_owned(),
        error: None,
    });
    assert!(state.btw_overlay.is_some());
    handle_key(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(state.btw_overlay.is_none());
    assert!(rx.try_recv().is_err());

    // /bg emits RunBackground
    state.composer_set("/bg run long benchmark");
    state.slash_popup_dismissed = true;
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::RunBackground { ref prompt, .. }) if prompt == "run long benchmark"
    ));

    // /handoff telegram emits HandoffSession
    state.composer_set("/handoff telegram");
    state.slash_popup_dismissed = true;
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::HandoffSession {
            target: HandoffTarget::Telegram,
            ..
        })
    ));

    // /send telegram:42 <text> emits SendToChannel; the answer becomes the banner
    state.composer_set("/send telegram:42 build is green");
    state.slash_popup_dismissed = true;
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::SendToChannel { ref target, ref text, file: None, .. })
            if target == "telegram:42" && text == "build is green"
    ));
    state.apply_server_frame(ServerFrame::ChannelSent {
        report: hespa_proto::ChannelSendReport {
            target: "telegram:42".to_owned(),
            delivered_to: vec!["telegram:42".to_owned()],
            files: 0,
            error: None,
        },
    });
    assert_eq!(state.status_banner.as_deref(), Some("Sent to telegram:42."));
    // `--file` attaches a file on the daemon host; the text is then optional.
    state.composer_set("/send slack --file \"/srv/out/my report.pdf\"");
    state.slash_popup_dismissed = true;
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::SendToChannel { ref target, ref text, file: Some(ref file), .. })
            if target == "slack" && text.is_empty() && file == "/srv/out/my report.pdf"
    ));
    assert_eq!(
        crate::input::actions::split_file_flag("--file /a/b.txt notes"),
        (Some("/a/b.txt".to_owned()), "notes")
    );
    assert_eq!(
        crate::input::actions::split_file_flag("--filed text"),
        (None, "--filed text")
    );
    // An unknown target is refused locally.
    state.composer_set("/send pigeon hello");
    state.slash_popup_dismissed = true;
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
            .is_some_and(|b| b.contains("unknown delivery target"))
    );

    // /save json <tmp> emits ExportSession { redact_secrets: true } and writes SessionExported
    let out_path = std::env::temp_dir().join(format!("hespa-export-{}.json", Uuid::new_v4()));
    let out_str = out_path.to_string_lossy().into_owned();
    state.composer_set(&format!("/save json {out_str}"));
    state.slash_popup_dismissed = true;
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::ExportSession {
            format: ExportFormat::Json,
            redact_secrets: true,
            ..
        })
    ));
    state.apply_server_frame(ServerFrame::SessionExported {
        session_id: sid,
        format: ExportFormat::Json,
        filename: "default.json".to_owned(),
        content: r#"{"ok":true}"#.to_owned(),
        redacted_count: 2,
    });
    assert_eq!(
        std::fs::read_to_string(&out_path).unwrap(),
        r#"{"ok":true}"#
    );
    assert!(
        state
            .status_banner
            .as_deref()
            .is_some_and(|b| b.contains("2 secrets redacted"))
    );
    let _ = std::fs::remove_file(&out_path);

    // Inline @-ContextRef autocomplete popup requests CompleteContextRef and Tab completes
    state.composer_clear();
    handle_key(
        KeyEvent::new(KeyCode::Char('@'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(state.context_ref_popup_active());
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::CompleteContextRef { ref prefix, .. }) if prefix == "@"
    ));
    state.apply_server_frame(ServerFrame::ContextRefCompletions {
        prefix: "@".to_owned(),
        items: vec![ContextRefSuggestion {
            token: "@file:Cargo.toml".to_owned(),
            label: "Cargo.toml".to_owned(),
            kind: "file".to_owned(),
        }],
    });
    handle_key(
        KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(state.composer, "@diff ");
    assert!(!state.context_ref_popup_active());

    // Kanban modal: create task with worktree + goal + quality gate, then dispatch
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: crate::app::KanbanModalMode::Browse,
    };
    handle_key(
        KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    handle_paste("Harden auth", &mut state);
    handle_key(
        KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    handle_paste("Add strict tests", &mut state);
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
        KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    handle_paste("cargo test", &mut state);
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::CreateKanbanTask {
            ref title,
            workspace_mode: KanbanWorkspaceMode::Worktree,
            goal_mode: true,
            ref quality_gate_cmd,
            ..
        }) if title == "Harden auth" && quality_gate_cmd.as_deref() == Some("cargo test")
    ));

    handle_key(
        KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::DispatchKanban { .. })
    ));
    handle_key(
        KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::UpdateKanbanTask {
            status: Some(KanbanStatus::Review),
            ..
        })
    ));

    // Hooks modal: Space toggles enabled, `t` tests hook, `n` creates Shell hook
    state.modal = Modal::Hooks {
        selected: 0,
        mode: crate::app::HooksModalMode::Browse,
    };
    handle_key(
        KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::UpsertHook { ref hook }) if !hook.enabled
    ));
    handle_key(
        KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::TestHook { ref id }) if id == "guard-rm"
    ));
    handle_key(
        KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    handle_paste("Lint Gate", &mut state);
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
    handle_paste("cargo clippy", &mut state);
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::UpsertHook { ref hook })
            if hook.name == "Lint Gate"
                && matches!(hook.action, HookAction::Shell { ref command, .. } if command == "cargo clippy")
    ));
}

#[tokio::test]
async fn playbooks_epic_and_diff_review_emit_protocol_v5_frames() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    state.focus = Focus::Composer;
    let (tx, mut rx) = mpsc::channel(64);

    // 1. `/playbooks` opens Playbooks modal & requests ListPlaybooks + GetPlaybook
    state.composer_set("/playbooks");
    state.slash_popup_dismissed = true;
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(state.modal, Modal::Playbooks { .. }));
    assert!(matches!(rx.try_recv(), Ok(ClientFrame::ListPlaybooks)));
    assert!(matches!(rx.try_recv(), Ok(ClientFrame::GetPlaybook { .. })));

    // 2. Inside Playbooks modal: `s` synthesizes, `i` + target + Enter ingests, `/` + query + Enter searches
    handle_key(
        KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::SynthesizePlaybook { ref playbook, .. }) if playbook == "rust"
    ));

    handle_key(
        KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    handle_paste("https://example.com/guide.pdf", &mut state);
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::IngestPlaybookSource { ref target, .. }) if target == "https://example.com/guide.pdf"
    ));

    // Close Playbooks modal
    handle_key(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert_eq!(state.modal, Modal::None);

    // 3. `/epic <spec>` emits ClientFrame::PlanEpic
    state.composer_set("/epic Build OAuth2 PKCE login");
    state.slash_popup_dismissed = true;
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::PlanEpic { ref spec, .. }) if spec == "Build OAuth2 PKCE login"
    ));

    // 4. DiffView modal supports inline review comments (`c` -> Enter -> `x`), Open PR (`p`), Rebase & Merge (`r`)
    let sid = state.selected_session_id.unwrap();
    state.diff_files = vec![hespa_proto::WorktreeDiffFile {
        path: "src/lib.rs".to_owned(),
        status: "M".to_owned(),
        additions: 2,
        deletions: 1,
        patch: "+pub fn ok() {}".to_owned(),
    }];
    state.modal = Modal::DiffView {
        session_id: sid,
        task_id: None,
        title: "Diff".to_owned(),
        diff: "+pub fn ok() {}".to_owned(),
        scroll: 0,
        selected_file: 0,
        typing_comment: false,
        comment_input: String::new(),
    };
    handle_key(
        KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::OpenWorktreePr { session_id, .. }) if session_id == sid
    ));
    handle_key(
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    handle_paste("Handle error explicitly", &mut state);
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    // The note is saved as a daemon-side draft right away (survives reloads, shared with the Web PWA).
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::SaveReviewDraft { session_id, ref draft })
            if session_id == sid && draft.comments.len() == 1
    ));
    // `v` marks the file as seen (stored with the patch fingerprint).
    handle_key(
        KeyEvent::new(KeyCode::Char('v'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::SaveReviewDraft { ref draft, .. })
            if draft.is_seen("src/lib.rs", &hespa_proto::review_patch_fingerprint("+pub fn ok() {}"))
    ));
    assert!(
        state
            .review_drafts
            .get(&sid)
            .is_some_and(|d| d.seen.len() == 1)
    );
    handle_key(
        KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::SubmitReviewComments { ref comments, .. })
            if comments.len() == 1 && comments[0].file == "src/lib.rs"
    ));
}

#[tokio::test]
async fn v04_parity_inputs_emit_exact_protocol_frames_and_update_state() {
    use hespa_proto::SandboxMode;

    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(64);

    // 1. `/sandbox podman net:off` + EditBot Sandbox & Network selectors
    state.composer_set("/sandbox podman net:off");
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::SetBotSandbox {
            mode: SandboxMode::Podman,
            network_none: true,
            ..
        })
    ));

    assert!(state.open_edit_bot_modal());
    // Move to field 5 (Sandbox: Podman -> Docker via Left) & field 6 (Network toggle)
    for _ in 0..5 {
        handle_key(
            KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
            &mut state,
            Some(&tx),
        )
        .await;
    }
    handle_key(
        KeyEvent::new(KeyCode::Left, KeyModifiers::NONE),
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
    assert!(matches!(rx.try_recv(), Ok(ClientFrame::UpdateBot { .. })));
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::SetBotSandbox {
            mode: SandboxMode::Docker,
            network_none: false,
            ..
        })
    ));

    // 2. `/pairing` opens Inbox + `[a]` approves / `[r]` rejects pairing code
    state.composer_set("/pairing");
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(state.modal, Modal::Postfach { .. }));
    while rx.try_recv().is_ok() {}
    handle_key(
        KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::ApprovePairingCode { ref code }) if code == "HESPA7K2"
    ));
    handle_key(
        KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::RejectPairingCode { ref code }) if code == "HESPA7K2"
    ));

    // 3. Library `[p]` pin toggle, `[x]` archive toggle, `[i]` install from URL + SHA
    state.modal = Modal::Library {
        selected: 0,
        mode: LibraryModalMode::Browse,
    };
    handle_key(
        KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::CurateLibraryItem {
            pinned: Some(false),
            archived: None,
            ..
        })
    ));
    handle_key(
        KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::CurateLibraryItem {
            pinned: None,
            archived: Some(true),
            ..
        })
    ));
    handle_key(
        KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    handle_paste("https://agentskills.io/skills/test/SKILL.md", &mut state);
    handle_key(
        KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    handle_paste("deadbeef", &mut state);
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::InstallLibrarySkill {
            ref source_url,
            ref pinned_sha,
        }) if source_url == "https://agentskills.io/skills/test/SKILL.md"
            && pinned_sha.as_deref() == Some("deadbeef")
    ));

    // 4. Kanban Detail `[g]` sets CI Completion Contract
    let task_id = state.kanban_tasks[0].id;
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: crate::app::KanbanModalMode::Detail {
            task_id,
            comment_input: String::new(),
            input_mode: crate::app::KanbanDetailInputMode::None,
            scroll: 0,
        },
    };
    handle_key(
        KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        state.modal,
        Modal::Kanban {
            mode: crate::app::KanbanModalMode::Contract { .. },
            ..
        }
    ));
    handle_paste("-v2", &mut state);
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::SetKanbanContract {
            task_id: tid,
            completion_contract: Some(ref repo),
        }) if tid == task_id && repo == "acme/hespa-harness-v2"
    ));

    // 5. Jobs `[s]` opens Scratchpad (emits GetJobScratch) and saves via UpdateJobScratch
    let job_id = state.jobs[0].id;
    state.modal = Modal::Jobs {
        selected: 0,
        mode: crate::app::JobsModalMode::Browse,
    };
    handle_key(
        KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::GetJobScratch { job_id: jid }) if jid == job_id
    ));
    handle_paste("\nchecked-v2", &mut state);
    handle_key(
        KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::UpdateJobScratch {
            job_id: jid,
            ref scratch,
        }) if jid == job_id && scratch.contains("checked-v2")
    ));

    // 6. Hosts `[t]` sets Remote Host Auth Env (SetHostAuth)
    let host_id = state.hosts[0].id;
    state.modal = Modal::Hosts {
        selected: 0,
        mode: HostsModalMode::Browse,
    };
    handle_key(
        KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        state.modal,
        Modal::Hosts {
            mode: HostsModalMode::SetAuth { .. },
            ..
        }
    ));
    handle_paste("_NEW", &mut state);
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::SetHostAuth {
            host_id: hid,
            auth_token_env: Some(ref env_var),
        }) if hid == host_id && env_var == "HESPA_STUDIO_TOKEN_NEW"
    ));
}

#[tokio::test]
async fn send_to_channel_in_demo_mode_and_from_the_command_menu() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    assert!(state.demo_mode);
    // Without text the active session's last reply is sent.
    assert!(state.latest_assistant_text().is_some());
    state.composer_set("/send telegram");
    state.slash_popup_dismissed = true;
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        None,
    )
    .await;
    assert_eq!(
        state.status_banner.as_deref(),
        Some("Sent to telegram (demo)")
    );
    // The command menu entry prefills the composer.
    super::super::actions::execute_command_action(
        crate::app::CommandAction::SendToChannel,
        &mut state,
        None,
    )
    .await;
    assert_eq!(state.composer, "/send ");
}
