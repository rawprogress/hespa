use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use hespa_proto::{
    ClientFrame, EngineKind, EventPayload, InboxMode, PermissionBehavior, PermissionMode,
    ReasoningEffort, ServerFrame, SessionStatus, SlashCommandInfo, WorktreeActionKind,
};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use tokio::sync::mpsc;
use uuid::Uuid;

use super::actions::base64_encode;
use super::{handle_key, handle_mouse, handle_paste};
use crate::app::{
    AppState, ChatRowTarget, EmptyChatAction, Focus, HostsModalMode, LibraryModalMode,
    MemoryModalMode, Modal, RoomsModalMode, TopNavTab,
};
use crate::theme::Theme;
use crate::ui;
use crate::ws::reconnect_delay_ms;

fn draw_frame(width: u16, height: u16, state: &AppState) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|f| ui::draw(f, state)).unwrap();
    terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|c| c.symbol())
        .collect()
}

fn left_click(column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

#[test]
fn reconnect_backoff_schedule_caps_at_10s() {
    assert_eq!(reconnect_delay_ms(0), 500);
    assert_eq!(reconnect_delay_ms(1), 1_000);
    assert_eq!(reconnect_delay_ms(2), 2_000);
    assert_eq!(reconnect_delay_ms(3), 5_000);
    assert_eq!(reconnect_delay_ms(4), 10_000);
    assert_eq!(reconnect_delay_ms(99), 10_000);
}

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
async fn onboarding_two_step_flow_creates_bot_and_lands_in_chat() {
    let mut state = AppState::new(Theme::neutral(), false, PathBuf::from("/tmp/bots"));
    state.open_onboarding();
    assert!(matches!(state.modal, Modal::Onboarding { step: 0, .. }));

    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        None,
    )
    .await;
    assert!(matches!(state.modal, Modal::Onboarding { step: 1, .. }));

    handle_key(
        KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
        &mut state,
        None,
    )
    .await;
    handle_key(
        KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
        &mut state,
        None,
    )
    .await;
    handle_key(
        KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
        &mut state,
        None,
    )
    .await;
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        None,
    )
    .await;

    // Step 3 (recipe gallery) is optional: Esc skips it.
    assert!(matches!(state.modal, Modal::RecipeGallery { .. }));
    handle_key(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        &mut state,
        None,
    )
    .await;
    assert_eq!(state.modal, Modal::None);
    assert_eq!(state.focus, Focus::Composer);
    assert_eq!(state.bots.len(), 1);
    assert_eq!(state.bots[0].name, "main");
    assert_eq!(state.bots[0].engine, hespa_proto::EngineKind::Codex);
    assert!(state.selected_session_id.is_some());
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
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut live,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::RememberMemory { ref spec })
            if spec.subject == "user" && spec.predicate == "editor" && spec.object == "Zed"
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
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::RewindCheckpoint { .. })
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
async fn catalog_add_in_demo_mode_records_library_item_once() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    let before = state.library_items.len();
    state.modal = Modal::Library {
        selected: 0,
        mode: LibraryModalMode::Catalog { selected: 0 },
    };
    for _ in 0..2 {
        handle_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &mut state,
            None,
        )
        .await;
    }
    assert_eq!(state.library_items.len(), before + 1);
    assert!(state.library_items.iter().any(|i| i.name == "github"));
    let github = state
        .catalog_view()
        .into_iter()
        .find(|e| e.recipe.id == "github")
        .unwrap();
    assert!(github.installed);
}

#[tokio::test]
#[allow(clippy::unwrap_used)]
async fn recipe_gallery_creates_picked_routines_for_the_target_bot() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    let bot = state.bots[0].clone();
    let (tx, mut rx) = mpsc::channel::<ClientFrame>(16);

    super::modals_catalog::open_recipes(&mut state, Some(bot.name.clone()), Some(&tx)).await;
    assert!(matches!(rx.try_recv(), Ok(ClientFrame::ListCatalog)));
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::ListJobs { bot_id: None })
    ));
    // Pick the first and third recipe, then create.
    for code in [
        KeyCode::Char(' '),
        KeyCode::Down,
        KeyCode::Down,
        KeyCode::Char(' '),
        KeyCode::Enter,
    ] {
        handle_key(
            KeyEvent::new(code, KeyModifiers::NONE),
            &mut state,
            Some(&tx),
        )
        .await;
    }
    let mut names = Vec::new();
    while let Ok(frame) = rx.try_recv() {
        if let ClientFrame::CreateJob { spec } = frame {
            assert_eq!(spec.bot_id, bot.id);
            names.push(spec.name);
        }
    }
    assert_eq!(names, vec!["morning-briefing", "dependency-audit"]);
    assert!(matches!(state.modal, Modal::None));

    // Enter with nothing picked just closes; an unknown bot keeps the dialog open.
    state.open_recipe_gallery(Some("not-yet-created".to_owned()));
    for code in [KeyCode::Char(' '), KeyCode::Enter] {
        handle_key(
            KeyEvent::new(code, KeyModifiers::NONE),
            &mut state,
            Some(&tx),
        )
        .await;
    }
    assert!(matches!(state.modal, Modal::RecipeGallery { .. }));
    assert!(
        state
            .status_banner
            .as_deref()
            .is_some_and(|b| b.contains("Waiting for bot"))
    );
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
#[allow(clippy::unwrap_used)]
async fn onboarding_submit_opens_recipe_gallery_for_the_new_bot() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.open_onboarding();
    if let Modal::Onboarding { step, .. } = &mut state.modal {
        *step = 1;
    }
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        None,
    )
    .await;
    assert!(matches!(
        state.modal,
        Modal::RecipeGallery { bot_name: Some(ref n), .. } if n == "main"
    ));
    // Demo flow: pick the first recipe and create it on the new demo bot.
    for code in [KeyCode::Char(' '), KeyCode::Enter] {
        handle_key(KeyEvent::new(code, KeyModifiers::NONE), &mut state, None).await;
    }
    let bot_id = state.bots.iter().find(|b| b.name == "main").unwrap().id;
    let count = |state: &AppState| {
        state
            .jobs
            .iter()
            .filter(|j| j.bot_id == bot_id && j.name == "morning-briefing")
            .count()
    };
    assert_eq!(count(&state), 1);
    // Picking the same recipe again keeps the existing routine.
    state.open_recipe_gallery(Some("main".to_owned()));
    for code in [KeyCode::Char(' '), KeyCode::Enter] {
        handle_key(KeyEvent::new(code, KeyModifiers::NONE), &mut state, None).await;
    }
    assert_eq!(count(&state), 1);
    assert!(
        state
            .status_banner
            .as_deref()
            .is_some_and(|b| b.contains("already there: morning-briefing"))
    );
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
        review_comments: Vec::new(),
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
        review_comments: Vec::new(),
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
        Ok(ClientFrame::SaveKnowledge { ref name, ref content })
            if name == "runbook.md" && content.contains("Deploy steps")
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
async fn switching_engine_in_new_bot_and_edit_bot_resets_model_idx_to_default() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    let (tx, mut rx) = mpsc::channel(16);

    // 1. NewBot modal: select a Claude model (model_idx > 0), then cycle engine -> resets model_idx to 0
    state.open_create_bot_modal();
    if let Modal::CreateBot {
        engine_idx,
        model_idx,
        field,
        ..
    } = &mut state.modal
    {
        *engine_idx = 0; // ClaudeCode
        *model_idx = 2; // sonnet
        *field = 2; // Engine selector
    }
    handle_key(
        KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        state.modal,
        Modal::CreateBot {
            engine_idx: 1,
            model_idx: 0,
            ..
        }
    ));

    // 2. EditBot modal: bot on ClaudeCode with custom model -> preserves custom model on open,
    //    then cycling engine_idx resets model_idx = 0 and sends model: Some(None) on save.
    state.modal = Modal::None;
    state.bots[0].model = Some("claude-custom-override".to_owned());
    assert!(state.open_edit_bot_modal());
    let custom_choices_len = state
        .models_for_edit_bot(
            EngineKind::ClaudeCode,
            EngineKind::ClaudeCode,
            Some("claude-custom-override"),
        )
        .len();
    assert!(matches!(
        state.modal,
        Modal::EditBot {
            engine_idx: 0,
            model_idx,
            model_touched: false,
            ..
        } if model_idx == custom_choices_len - 1
    ));

    // Cycle engine from ClaudeCode (0) -> Left wraps to ACP agent (3) -> Antigravity (2),
    // resetting model_idx to 0
    for _ in 0..2 {
        handle_key(
            KeyEvent::new(KeyCode::Left, KeyModifiers::NONE),
            &mut state,
            Some(&tx),
        )
        .await;
    }
    assert!(matches!(
        state.modal,
        Modal::EditBot {
            engine_idx: 2,
            model_idx: 0,
            model_touched: true,
            ..
        }
    ));

    // Saving EditBot emits UpdateBot with Antigravity + model reset to None (default)
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::UpdateBot { ref spec, .. })
            if spec.engine == Some(EngineKind::Antigravity) && spec.model == Some(None)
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
async fn slash_evolve_opens_evolution_modal_and_dispatches_all_actions() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    state.focus = Focus::Composer;
    let bot_id = state.bots[0].id;
    let cand_id = state.evolution_candidates[0].id;
    let camp_id = state.evolution_campaigns[0].id;
    let var_id = state.evolution_variants[0].id;
    let (tx, mut rx) = mpsc::channel(32);

    // `/evolve` opens Modal::Evolution and sends ListEvolution + GetAutoConfirm
    state.composer_set("/evolve");
    handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        state.modal,
        Modal::Evolution {
            tab: crate::app::EvolutionTab::Skills,
            creating: false,
            ..
        }
    ));
    assert!(matches!(rx.try_recv(), Ok(ClientFrame::ListEvolution)));
    assert!(matches!(rx.try_recv(), Ok(ClientFrame::GetAutoConfirm)));

    // `m` -> MineFriction, `e` -> EvolveBot, `a` -> Promote, `x` -> Reject, `r` -> Rollback
    for (ch, check) in [
        ('m', "mine"),
        ('e', "evolve"),
        ('a', "promote"),
        ('x', "reject"),
        ('r', "rollback"),
    ] {
        handle_key(
            KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
            &mut state,
            Some(&tx),
        )
        .await;
        match (check, rx.try_recv()) {
            ("mine", Ok(ClientFrame::MineFriction { bot_id: None })) => {}
            ("evolve", Ok(ClientFrame::EvolveBot { bot_id: bid })) if bid == bot_id => {}
            ("promote", Ok(ClientFrame::PromoteEvolutionCandidate { candidate_id }))
                if candidate_id == cand_id => {}
            ("reject", Ok(ClientFrame::RejectEvolutionCandidate { candidate_id }))
                if candidate_id == cand_id => {}
            ("rollback", Ok(ClientFrame::RollbackEvolutionCandidate { candidate_id }))
                if candidate_id == cand_id => {}
            other => panic!("unexpected frame for {check}: {other:?}"),
        }
    }

    // Switch to Archive tab (`2`), step campaign (`s`), move to variant (`Down`) and discard (`d`)
    handle_key(
        KeyEvent::new(KeyCode::Char('2'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        state.modal,
        Modal::Evolution {
            tab: crate::app::EvolutionTab::Archive,
            ..
        }
    ));
    handle_key(
        KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::StepEvolutionCampaign { campaign_id }) if campaign_id == camp_id
    ));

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
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::DiscardEvolutionVariant { variant_id }) if variant_id == var_id
    ));

    // `n` opens inline New Campaign form; `Esc` cancels form without closing modal
    handle_key(
        KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        state.modal,
        Modal::Evolution { creating: true, .. }
    ));
    handle_key(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        &mut state,
        Some(&tx),
    )
    .await;
    assert!(matches!(
        state.modal,
        Modal::Evolution {
            creating: false,
            ..
        }
    ));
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
            },
        },
    });
}

fn press(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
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
fn image_slash_command_finds_latest_tool_image_in_demo_thread() {
    use crate::app::{SLASH_COMMANDS, SlashCommand, parse_slash_command};
    assert_eq!(parse_slash_command("/image"), Some(SlashCommand::OpenImage));
    assert!(SLASH_COMMANDS.iter().any(|c| c.name == "/image"));
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.motion.intro = None;
    select_session_titled(&mut state, "ws-auth-audit");
    assert_eq!(
        super::actions::latest_tool_image_path(&state).as_deref(),
        Some("/tmp/hespa-demo/image-1a2b3c4d.png")
    );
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

/// Live (non-demo) state whose active session has exactly `perms` pending.
fn live_prompt_state(perms: Vec<hespa_proto::PendingPermission>) -> (AppState, Uuid) {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    state.focus = Focus::Composer;
    let sid = state.selected_session_id.unwrap();
    let perms = perms
        .into_iter()
        .map(|mut p| {
            p.session_id = sid;
            p
        })
        .collect();
    state.pending_permissions.insert(sid, perms);
    (state, sid)
}

async fn press_key(state: &mut AppState, tx: &mpsc::Sender<ClientFrame>, code: KeyCode) {
    handle_key(KeyEvent::new(code, KeyModifiers::NONE), state, Some(tx)).await;
}

/// Focuses the active prompt bar (as Tab would) and presses `code` on it.
async fn bar_key(state: &mut AppState, tx: &mpsc::Sender<ClientFrame>, code: KeyCode) {
    assert!(state.focus_prompt(), "no pending prompt to focus");
    press_key(state, tx, code).await;
}

async fn type_text(state: &mut AppState, tx: &mpsc::Sender<ClientFrame>, text: &str) {
    for c in text.chars() {
        press_key(state, tx, KeyCode::Char(c)).await;
    }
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

#[tokio::test]
async fn acp_agent_field_cycles_presets_accepts_commands_and_requires_an_agent() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    let (tx, mut rx) = mpsc::channel(16);
    let key = |code| KeyEvent::new(code, KeyModifiers::NONE);

    // New Bot: switch the engine to `ACP agent` (last choice); the agent field appears
    // pre-filled with the first installed preset.
    state.open_create_bot_modal();
    if let Modal::CreateBot { name, field, .. } = &mut state.modal {
        name.push_str("coder2");
        *field = 2;
    }
    handle_key(key(KeyCode::Left), &mut state, Some(&tx)).await;
    let acp_idx = state
        .visible_engine_choices(None)
        .iter()
        .position(|k| *k == EngineKind::Acp)
        .expect("acp engine choice");
    if let Modal::CreateBot { engine_idx, .. } = &mut state.modal {
        *engine_idx = acp_idx;
    }
    assert!(matches!(
        &state.modal,
        Modal::CreateBot { acp_agent, .. } if acp_agent == "agy"
    ));
    let popup = draw_frame(100, 34, &state);
    assert!(popup.contains("ACP agent"));
    assert!(popup.contains("preset · agy acp"));

    // Tab to the agent field (6) and cycle presets with ←/→.
    for _ in 0..4 {
        handle_key(key(KeyCode::Tab), &mut state, Some(&tx)).await;
    }
    assert!(matches!(state.modal, Modal::CreateBot { field: 6, .. }));
    handle_key(key(KeyCode::Right), &mut state, Some(&tx)).await;
    assert!(matches!(
        &state.modal,
        Modal::CreateBot { acp_agent, .. } if acp_agent == "opencode"
    ));

    // Clearing the field blocks submit with a hint; a typed command line is accepted.
    if let Modal::CreateBot { acp_agent, .. } = &mut state.modal {
        acp_agent.clear();
    }
    handle_key(key(KeyCode::Enter), &mut state, Some(&tx)).await;
    assert!(matches!(state.modal, Modal::CreateBot { .. }));
    assert!(
        state
            .status_banner
            .as_deref()
            .is_some_and(|b| b.contains("ACP agent required"))
    );
    for c in "my-agent --acp".chars() {
        handle_key(key(KeyCode::Char(c)), &mut state, Some(&tx)).await;
    }
    handle_key(key(KeyCode::Enter), &mut state, Some(&tx)).await;
    match rx.try_recv() {
        Ok(ClientFrame::CreateBot { spec }) => {
            assert_eq!(spec.engine, EngineKind::Acp);
            let acp = spec.acp.expect("acp config");
            assert_eq!(acp.command, "my-agent");
            assert_eq!(acp.args, ["--acp"]);
            assert!(acp.preset.is_none());
        }
        other => panic!("expected CreateBot, got {other:?}"),
    }

    // Edit Bot on the demo ACP bot shows its preset and saves it unchanged.
    let coder_idx = state
        .bots
        .iter()
        .position(|b| b.engine == EngineKind::Acp)
        .expect("demo acp bot");
    state.selected_bot_idx = coder_idx;
    state.selected_session_id = state
        .sessions_by_bot
        .get(&state.bots[coder_idx].id)
        .and_then(|s| s.first())
        .map(|s| s.id);
    assert!(state.open_edit_bot_modal());
    assert!(matches!(
        &state.modal,
        Modal::EditBot { acp_agent, .. } if acp_agent == "opencode"
    ));
    handle_key(key(KeyCode::Enter), &mut state, Some(&tx)).await;
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientFrame::UpdateBot { ref spec, .. })
            if spec.acp.as_ref().and_then(|a| a.preset.as_deref()) == Some("opencode")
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
    super::actions::execute_command_action(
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

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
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
