use super::*;

#[tokio::test]
async fn memory_modal_confirm_invalidate_history_recall_and_remember_emit_v4_frames() {
    let mut demo = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    assert_eq!(demo.memory_stats.active_facts, 3);
    assert_eq!(demo.memory_stats.inferred_facts, 1);
    assert_eq!(demo.memory_stats.invalidated_facts, 1);

    demo.modal = Modal::Memory {
        query: String::new(),
        selected: 2,
        include_invalidated: false,
        mode: MemoryModalMode::Browse,
    };
    handle_key(
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE),
        &mut demo,
        None,
    )
    .await;
    assert_eq!(demo.memory_stats.confirmed_facts, 3);
    assert_eq!(demo.memory_stats.inferred_facts, 0);

    handle_key(
        KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE),
        &mut demo,
        None,
    )
    .await;
    assert_eq!(demo.memory_stats.active_facts, 2);
    assert_eq!(demo.memory_stats.invalidated_facts, 2);

    let mut live = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    live.demo_mode = false;
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(32);

    live.modal = Modal::Memory {
        query: String::new(),
        selected: 0,
        include_invalidated: false,
        mode: MemoryModalMode::Browse,
    };
    handle_key(
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE),
        &mut live,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::ConfirmMemory { .. })
    ));

    handle_key(
        KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE),
        &mut live,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::InvalidateMemory { .. })
    ));

    handle_key(
        KeyEvent::new(KeyCode::Char('h'), KeyModifiers::NONE),
        &mut live,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::MemoryHistory { .. })
    ));
    assert!(matches!(
        live.modal,
        Modal::Memory {
            mode: MemoryModalMode::History { .. },
            ..
        }
    ));
    // Close history drawer with Esc back to Browse, then toggle all-invalidated with `i`.
    handle_key(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        &mut live,
        Some(&tx),
    )
    .await;
    handle_key(
        KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE),
        &mut live,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::ListMemory {
            include_invalidated: true,
            ..
        })
    ));

    handle_key(
        KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE),
        &mut live,
        Some(&tx),
    )
    .await;
    handle_paste("user", &mut live);
    handle_key(
        KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
        &mut live,
        Some(&tx),
    )
    .await;
    handle_paste("editor", &mut live);
    handle_key(
        KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
        &mut live,
        Some(&tx),
    )
    .await;
    handle_paste("Zed", &mut live);
    // The scope field starts at "shared"; → picks the first bot.
    let first_bot = live.bots.first().map(|b| b.id);
    assert!(first_bot.is_some());
    for code in [KeyCode::Tab, KeyCode::Right, KeyCode::Enter] {
        handle_key(
            KeyEvent::new(code, KeyModifiers::NONE),
            &mut live,
            Some(&tx),
        )
        .await;
    }
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::RememberMemory { ref spec })
            if spec.subject == "user"
                && spec.predicate == "editor"
                && spec.object == "Zed"
                && spec.bot_id == first_bot
    ));

    handle_key(
        KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE),
        &mut live,
        Some(&tx),
    )
    .await;
    handle_key(
        KeyEvent::new(KeyCode::Char('v'), KeyModifiers::NONE),
        &mut live,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::RecallMemory { ref query, .. }) if query == "v"
    ));
}

#[tokio::test]
async fn remember_slash_command_emits_remember_memory_frame_and_works_in_demo() {
    // Live mode: structured triple + natural note
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    state.focus = Focus::Composer;
    let active_bot_id = state.active_bot().map(|b| b.id);
    let (tx, mut rx) = mpsc::channel(16);

    state.composer = "/remember rust | prefers | cargo nextest".to_owned();
    state.composer_cursor = state.composer.len();
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::RememberMemory { ref spec })
            if spec.bot_id == active_bot_id
                && spec.subject == "rust"
                && spec.predicate == "prefers"
                && spec.object == "cargo nextest"
                && spec.base_salience == Some(0.9)
                && spec.valid_from.is_none()
    ));
    assert!(
        state
            .status_banner
            .as_deref()
            .is_some_and(|b| b.contains("Saving memory: rust prefers"))
    );

    state.composer = "/remember Always keep functions small".to_owned();
    state.composer_cursor = state.composer.len();
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::RememberMemory { ref spec })
            if spec.bot_id == active_bot_id
                && spec.subject == "user"
                && spec.predicate == "note"
                && spec.object == "Always keep functions small"
                && spec.base_salience == Some(0.9)
    ));

    // Demo mode updates local facts directly
    let mut demo = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    demo.focus = Focus::Composer;
    let before = demo.memory_facts.len();
    demo.composer = "/remember Prefer Linear Neutral dark".to_owned();
    demo.composer_cursor = demo.composer.len();
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut demo,
        None,
    )
    .await;
    assert_eq!(demo.memory_facts.len(), before + 1);
    assert_eq!(demo.memory_facts[0].subject, "user");
    assert_eq!(demo.memory_facts[0].predicate, "note");
    assert_eq!(demo.memory_facts[0].object, "Prefer Linear Neutral dark");
    assert_eq!(demo.status_banner.as_deref(), Some("Remembered: user note"));
}

#[tokio::test]
async fn auto_confirm_settings_frame_and_modal_toggles_emit_set_auto_confirm() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    assert!(state.auto_confirm_memory);
    assert!(state.auto_confirm_evolution);

    // ServerFrame::AutoConfirmSettings updates AppState cleanly.
    state.apply_server_frame(ServerFrame::AutoConfirmSettings {
        memory: false,
        evolution: true,
    });
    assert!(!state.auto_confirm_memory);
    assert!(state.auto_confirm_evolution);

    let (tx, mut rx) = mpsc::channel(16);

    // Opening `/memory` requests ListMemory + GetAutoConfirm.
    state.focus = Focus::Composer;
    state.composer_set("/memory");
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(rx.try_recv(), Ok(ClientFrame::ListMemory { .. })));
    assert!(matches!(rx.try_recv(), Ok(ClientFrame::GetAutoConfirm)));

    // Pressing `t` in Modal::Memory toggles auto_confirm_memory and sends SetAutoConfirm.
    handle_key(
        KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(state.auto_confirm_memory);
    assert_eq!(
        state.status_banner.as_deref(),
        Some("Memory auto-confirm: ON")
    );
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::SetAutoConfirm {
            memory: true,
            evolution: true
        })
    ));

    // Pressing `c` in Modal::Evolution toggles auto_confirm_evolution and sends SetAutoConfirm.
    state.modal = Modal::Evolution {
        tab: crate::app::EvolutionTab::Skills,
        selected: 0,
        creating: false,
        name: String::new(),
        objective: String::new(),
        eval_cmd: String::new(),
        protected_paths: String::new(),
        focus: 0,
    };
    handle_key(
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(!state.auto_confirm_evolution);
    assert_eq!(
        state.status_banner.as_deref(),
        Some("Evolution auto-confirm: OFF")
    );
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::SetAutoConfirm {
            memory: true,
            evolution: false
        })
    ));
}

#[tokio::test]
async fn memory_modal_review_export_and_hard_delete_need_confirmation() {
    let key = |c: char| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
    let mut live = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    live.demo_mode = false;
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(32);
    live.modal = Modal::Memory {
        query: String::new(),
        selected: 0,
        include_invalidated: false,
        mode: MemoryModalMode::Browse,
    };
    let first = live.visible_memory_facts("", false)[0].id;

    // `e` / `E` export Markdown / JSON.
    handle_key(key('e'), &mut live, Some(&tx)).await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::ExportMemory {
            format: hespa_proto::MemoryExportFormat::Markdown,
            include_invalidated: true,
            ..
        })
    ));
    handle_key(key('E'), &mut live, Some(&tx)).await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::ExportMemory {
            format: hespa_proto::MemoryExportFormat::Json,
            ..
        })
    ));

    // `D` asks first; anything but `y` keeps the fact.
    handle_key(key('D'), &mut live, Some(&tx)).await;
    assert!(matches!(
        live.modal,
        Modal::Memory {
            mode: MemoryModalMode::ConfirmForget { .. },
            ..
        }
    ));
    handle_key(key('n'), &mut live, Some(&tx)).await;
    assert!(rx.try_recv().is_err(), "cancel sends nothing");
    handle_key(key('D'), &mut live, Some(&tx)).await;
    handle_key(key('y'), &mut live, Some(&tx)).await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::ForgetMemory { fact_id, confirm: true }) if fact_id == first
    ));
    live.apply_server_frame(ServerFrame::MemoryForgotten {
        fact_ids: vec![first],
    });
    assert!(!live.memory_facts.iter().any(|f| f.id == first));

    // `R` opens the review and asks the daemon for it; `x` resolves an item.
    handle_key(key('R'), &mut live, Some(&tx)).await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::ReviewMemory { bot_id: None })
    ));
    let report = live.demo_memory_review();
    assert!(!report.items.is_empty());
    let flagged = report.items[0].fact.id;
    live.apply_server_frame(ServerFrame::MemoryReview { report });
    handle_key(key('x'), &mut live, Some(&tx)).await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::InvalidateMemory { fact_id, .. }) if fact_id == flagged
    ));
    assert!(
        !live
            .memory_review
            .as_ref()
            .is_some_and(|r| r.items.iter().any(|i| i.fact.id == flagged))
    );
    let frame = draw_frame(120, 30, &live);
    assert!(frame.contains("Memory review"), "{frame}");
}

#[tokio::test]
async fn demo_memory_review_and_hard_delete_work_offline() {
    let key = |c: char| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
    let mut demo = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    demo.modal = Modal::Memory {
        query: String::new(),
        selected: 0,
        include_invalidated: true,
        mode: MemoryModalMode::Browse,
    };
    handle_key(key('R'), &mut demo, None).await;
    assert!(
        demo.memory_review
            .as_ref()
            .is_some_and(|r| !r.items.is_empty())
    );
    let frame = draw_frame(120, 30, &demo);
    assert!(frame.contains("Low confidence"), "{frame}");

    let before = demo.memory_facts.len();
    handle_key(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        &mut demo,
        None,
    )
    .await;
    handle_key(key('D'), &mut demo, None).await;
    let frame = draw_frame(120, 30, &demo);
    assert!(frame.contains("Delete permanently?"), "{frame}");
    handle_key(key('y'), &mut demo, None).await;
    assert!(demo.memory_facts.len() < before);
}

#[test]
fn remember_scope_cycles_shared_then_each_bot() {
    use crate::input::modals_v03::cycle_scope;
    let (a, b) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    let bots = [a, b];
    assert_eq!(cycle_scope(None, &bots, false), Some(a));
    assert_eq!(cycle_scope(Some(a), &bots, false), Some(b));
    assert_eq!(cycle_scope(Some(b), &bots, false), None);
    assert_eq!(cycle_scope(None, &bots, true), Some(b));
    assert_eq!(cycle_scope(None, &[], false), None);
}
