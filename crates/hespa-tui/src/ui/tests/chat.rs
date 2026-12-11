use super::*;

#[test]
fn renders_demo_with_top_nav_tool_cards_diffs_engine_tags_and_worktree_badge() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    state.expand_tools = true;
    let rendered = render_to_string(124, 60, &state);
    assert!(rendered.contains("HESPA"));
    // Clickable Workspace Dock items in the borderless Sidebar (including Playbooks, Kanban & Hooks)
    for nav in [
        "Chat",
        "Kanban 8",
        "Playbooks",
        "Memory",
        "Rooms",
        "Jobs",
        "Inbox 3",
        "Audit",
        "Hooks",
        "Hosts",
    ] {
        assert!(
            rendered.contains(nav),
            "missing workspace dock item `{nav}`"
        );
    }
    assert!(rendered.contains("AGENTS"));
    assert!(rendered.contains("WORKSPACE"));
    assert!(rendered.contains("architect"));
    assert!(rendered.contains("claude"));
    assert!(rendered.contains("codex"));
    assert!(rendered.contains("agy"));
    assert!(!rendered.contains("gemini"));
    assert!(rendered.contains("⎇"));
    assert!(rendered.contains("Thought (1.2s)"));
    assert!(rendered.contains("✓ Bash · cargo test --workspace"));
    assert!(rendered.contains("✓ Edit · crates/hespa-daemon/src/server.rs"));
    assert!(rendered.contains("mcp_http_handler"));
    assert!(rendered.contains("╭─  rust "));
    assert!(rendered.contains("Permission · Write"));
    assert!(rendered.contains("/ commands"));
    assert!(rendered.contains("Ctrl+K menu"));
    assert!(rendered.contains("Ctrl+P inbox"));
    assert!(rendered.contains("Tab focus"));
    assert_clean_macos_ui(&rendered);
}

#[test]
fn renders_individual_tool_card_expansion_without_expanding_siblings() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    state.expand_tools = false;

    let collapsed = render_to_string(120, 60, &state);
    assert!(collapsed.contains("▸ ✓ Bash · cargo test --workspace"));
    assert!(collapsed.contains("▸ ✓ Edit · crates/hespa-daemon/src/server.rs"));
    assert!(!collapsed.contains("mcp_http_handler"));
    assert!(!collapsed.contains("24 passed; 0 failed"));

    // Expand ONLY the Edit card.
    state.toggle_tool_card("toolu_demo_edit");
    let edit_only = render_to_string(120, 60, &state);
    assert!(edit_only.contains("▸ ✓ Bash · cargo test --workspace"));
    assert!(edit_only.contains("▾ ✓ Edit · crates/hespa-daemon/src/server.rs"));
    assert!(edit_only.contains("mcp_http_handler"));
    assert!(!edit_only.contains("24 passed; 0 failed"));
    assert_clean_macos_ui(&edit_only);
}

#[test]
fn renders_empty_chat_quick_actions_for_new_session_and_empty_workspace() {
    // 0 bots -> clean empty state with New Bot & Setup Wizard quick actions
    let empty_app = AppState::new(Theme::neutral(), false, PathBuf::from("/tmp/hespa/bots"));
    let no_bots = render_to_string(110, 30, &empty_app);
    assert!(no_bots.contains("No bots yet"));
    assert!(no_bots.contains("New Bot"));
    assert!(no_bots.contains("Setup Wizard"));
    assert_clean_macos_ui(&no_bots);

    // Active session with 0 events -> quick actions instead of dead blank screen
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let sid = state.selected_session_id.unwrap();
    state.events_by_session.insert(sid, Vec::new());
    state.pending_permissions.remove(&sid);
    let empty_chat = render_to_string(110, 32, &state);
    assert!(empty_chat.contains("QUICK ACTIONS"));
    assert!(empty_chat.contains("New Thread"));
    assert!(empty_chat.contains("Worktree Thread"));
    assert!(empty_chat.contains("Switch Model"));
    assert!(empty_chat.contains("Memory"));
    assert!(empty_chat.contains("War-Rooms"));
    assert_clean_macos_ui(&empty_chat);
}

#[test]
fn unified_tool_card_shows_pending_success_and_error_states() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let sid = state.selected_session_id.unwrap();
    let now = Utc::now();
    state.events_by_session.insert(
        sid,
        vec![
            SessionEvent {
                seq: 1,
                session_id: sid,
                ts: now,
                payload: EventPayload::ToolCall {
                    tool_use_id: "t_pending".to_owned(),
                    tool_name: "Bash".to_owned(),
                    input: json!({"command": "cargo check"}),
                },
            },
            SessionEvent {
                seq: 2,
                session_id: sid,
                ts: now,
                payload: EventPayload::ToolCall {
                    tool_use_id: "t_err".to_owned(),
                    tool_name: "Bash".to_owned(),
                    input: json!({"command": "cargo clippy"}),
                },
            },
            SessionEvent {
                seq: 3,
                session_id: sid,
                ts: now,
                payload: EventPayload::ToolResult {
                    tool_use_id: "t_err".to_owned(),
                    content: "error[E0308]: mismatched types".to_owned(),
                    is_error: true,
                },
            },
        ],
    );

    state.expand_tools = false;
    let rendered = render_to_string(110, 30, &state);
    assert!(rendered.contains("⠋ Bash · cargo check"));
    assert!(rendered.contains("✕ Bash · cargo clippy"));
    assert!(rendered.contains("error[E0308]: mismatched types"));
}

#[test]
fn wrapped_line_scrolling_tracks_exact_max_scroll_and_offsets() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let sid = state.selected_session_id.unwrap();
    let now = Utc::now();
    let long_para = "word ".repeat(120);
    state.events_by_session.insert(
        sid,
        vec![
            SessionEvent {
                seq: 1,
                session_id: sid,
                ts: now,
                payload: EventPayload::UserMessage {
                    steered: false,
                    delivery_id: Uuid::new_v4(),
                    text: "TOP_MARKER_START".to_owned(),
                    attachments: Vec::new(),
                    origin: None,
                },
            },
            SessionEvent {
                seq: 2,
                session_id: sid,
                ts: now,
                payload: EventPayload::AssistantText {
                    text: format!("{long_para}\n\nBOTTOM_MARKER_END"),
                    thinking_duration_ms: None,
                },
            },
            SessionEvent {
                seq: 3,
                session_id: sid,
                ts: now,
                payload: EventPayload::TurnComplete {
                    usage: TurnUsage::default(),
                    is_error: false,
                    result_text: None,
                },
            },
        ],
    );

    let at_bottom = render_to_string(80, 20, &state);
    assert!(at_bottom.contains("BOTTOM_MARKER_END"));
    let max_scroll = state.last_max_scroll.get();
    assert!(max_scroll > 5, "expected wrapped lines to exceed viewport");

    state.scroll_up(max_scroll + 50);
    assert_eq!(state.scroll_offset, max_scroll);
    let at_top = render_to_string(80, 20, &state);
    assert!(at_top.contains("TOP_MARKER_START"));
}

#[test]
fn renders_remote_stream_reject_with_reason_mouse_off_and_copy_code_popup() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));

    let remote_sid = state
        .remote_sessions
        .values()
        .flat_map(|l| l.iter())
        .next()
        .unwrap()
        .id;
    state.active_remote = Some(("studio-m4".to_owned(), "builder".to_owned(), remote_sid));
    state.mouse_capture_enabled = false;
    let remote_out = render_to_string(140, 34, &state);
    assert!(remote_out.contains("remote builder@studio-m4"));
    assert!(remote_out.contains("14.2s"));
    assert!(remote_out.contains("mouse off"));
    assert_clean_macos_ui(&remote_out);

    state.active_remote = None;
    let perm = state.active_pending_permission().unwrap().clone();
    state.permission_reject = Some(PermissionRejectDraft {
        session_id: perm.session_id,
        request_id: perm.request_id,
        reason: "edit src instead".to_owned(),
    });
    let reject_out = render_to_string(120, 34, &state);
    assert!(reject_out.contains("Reject reason:"));
    assert!(reject_out.contains("edit src instead"));
    assert_clean_macos_ui(&reject_out);

    state.permission_reject = None;
    state.focus = Focus::Composer;
    state.composer_set("/copy");
    let copy_popup = render_to_string(120, 34, &state);
    assert!(copy_popup.contains("/copy code"));
    assert!(copy_popup.contains("Copy last code block"));
    assert_clean_macos_ui(&copy_popup);
}

#[test]
fn chat_cache_hits_during_streaming_and_scroll_up_never_poisons_short_chat() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let sid = state.active_session_id().unwrap();

    // First draw warms the cache (1 miss, 0 hits).
    let _ = render_to_string(120, 34, &state);
    let (hits0, misses0) = state.chat_cache_stats();
    assert_eq!(hits0, 0);
    assert_eq!(misses0, 1);

    // Streaming delta updates at 60 FPS: transition idle -> streaming misses once,
    // then every subsequent token frame hits the history cache without re-parsing!
    state.stream_buffer.insert(sid, "Hello ".to_owned());
    let _ = render_to_string(120, 34, &state);
    let (hits1, misses1) = state.chat_cache_stats();

    for i in 0..5 {
        state.tick = state.tick.wrapping_add(1);
        state
            .stream_buffer
            .entry(sid)
            .and_modify(|s| s.push_str(&format!("token{i} ")));
        let out = render_to_string(120, 34, &state);
        assert!(out.contains(&format!("token{i}")));
    }
    let (hits2, misses2) = state.chat_cache_stats();
    assert_eq!(
        misses2, misses1,
        "streaming tokens must not re-parse history"
    );
    assert_eq!(
        hits2,
        hits1 + 5,
        "every streaming frame must hit history cache"
    );

    // Theme change invalidates cache cleanly.
    state.theme = Theme::light();
    let _ = render_to_string(120, 34, &state);
    let (_, misses3) = state.chat_cache_stats();
    assert_eq!(misses3, misses2 + 1);

    // Short chat (`last_max_scroll == 0`) must keep `scroll_offset == 0` when scrolling up.
    let mut empty_state = AppState::new(Theme::neutral(), false, PathBuf::from("/tmp/hespa/bots"));
    let _ = render_to_string(120, 34, &empty_state);
    assert_eq!(empty_state.last_max_scroll.get(), 0);
    empty_state.scroll_up(10);
    assert_eq!(empty_state.scroll_offset, 0);
}

#[test]
fn idle_session_unmatched_tool_call_renders_interrupted_instead_of_spinner() {
    use hespa_proto::SessionStatus;

    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let sid = state.selected_session_id.unwrap();
    let now = Utc::now();
    state.events_by_session.insert(
        sid,
        vec![SessionEvent {
            seq: 1,
            session_id: sid,
            ts: now,
            payload: EventPayload::ToolCall {
                tool_use_id: "t_crashed".to_owned(),
                tool_name: "Bash".to_owned(),
                input: json!({"command": "long_running_cmd"}),
            },
        }],
    );

    // Mark session Idle: historical unmatched tool call must render muted `⊘`, NOT spinner `⠋`.
    for sessions in state.sessions_by_bot.values_mut() {
        for s in sessions {
            if s.id == sid {
                s.status = SessionStatus::Idle;
            }
        }
    }
    let idle_out = render_to_string(110, 30, &state);
    assert!(idle_out.contains("⊘ Bash · long_running_cmd"));
    assert!(!idle_out.contains("⠋ Bash · long_running_cmd"));

    // Mark session Running: live unmatched tool call renders spinner `⠋`.
    for sessions in state.sessions_by_bot.values_mut() {
        for s in sessions {
            if s.id == sid {
                s.status = SessionStatus::Running;
            }
        }
    }
    let running_out = render_to_string(110, 30, &state);
    assert!(running_out.contains("⠋ Bash · long_running_cmd"));
}

#[test]
fn demo_renders_context_meter_compaction_marker_and_fail_open_hook() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    // Header context meter of the active session (29.5k of 200k): token counts and a
    // mini gauge on wide terminals, the percentage alone on narrower ones.
    let wide = render_to_string(200, 50, &state);
    assert!(wide.contains("ctx 15% 29k/200k"), "missing context meter");
    // Durable compaction marker in the timeline.
    assert!(wide.contains("Context compacted (auto, 168k → 12k tokens)"));
    let narrow = render_to_string(140, 50, &state);
    assert!(narrow.contains("ctx 15%"));
    assert!(!narrow.contains("29k/200k"));

    state.modal = Modal::Hooks {
        selected: 0,
        mode: crate::app::HooksModalMode::Browse,
    };
    let hooks = render_to_string(140, 40, &state);
    assert!(hooks.contains("fail-open"));

    state.modal = Modal::Hooks {
        selected: 0,
        mode: crate::app::HooksModalMode::Create {
            name: "guard".to_owned(),
            is_webhook: false,
            command_or_url: "./guard.sh".to_owned(),
            secret_env: String::new(),
            events: vec![hespa_proto::HookEvent::ToolPre],
            event_cursor: 0,
            field: 3,
            fail_open: false,
        },
    };
    let create = render_to_string(140, 40, &state);
    assert!(create.contains("On hook error"));
    assert!(create.contains("deny the tool call (default)"));
    if let Modal::Hooks {
        mode: crate::app::HooksModalMode::Create { fail_open, .. },
        ..
    } = &mut state.modal
    {
        *fail_open = true;
    }
    assert!(render_to_string(140, 40, &state).contains("continue the tool call (fail-open)"));
}

fn checklist(items: &[(&str, hespa_proto::TaskListStatus)]) -> EventPayload {
    EventPayload::TaskListUpdated {
        items: items
            .iter()
            .map(|(content, status)| hespa_proto::TaskListItem {
                content: (*content).to_owned(),
                status: *status,
                active_form: None,
            })
            .collect(),
    }
}

#[test]
fn task_checklist_renders_once_per_turn_with_latest_state() {
    use hespa_proto::TaskListStatus::{Completed, InProgress, Pending};
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let sid = state.selected_session_id.unwrap();
    let user = |seq: i64, text: &str| {
        task_ev(
            seq,
            sid,
            EventPayload::UserMessage {
                steered: false,
                delivery_id: Uuid::new_v4(),
                text: text.to_owned(),
                attachments: Vec::new(),
                origin: None,
            },
        )
    };
    state.events_by_session.insert(
        sid,
        vec![
            user(1, "Plan the release"),
            task_ev(
                2,
                sid,
                checklist(&[("Bump version", InProgress), ("Tag", Pending)]),
            ),
            task_ev(
                3,
                sid,
                checklist(&[("Bump version", Completed), ("Tag", InProgress)]),
            ),
            // Cleared on completion: the turn keeps showing its last non-empty list.
            task_ev(4, sid, checklist(&[])),
        ],
    );
    let rendered = render_rows(110, 40, &state).join("\n");
    assert_eq!(rendered.matches("Tasks · 1/2").count(), 1, "{rendered}");
    assert!(rendered.contains("✓ Bump version"));
    assert!(rendered.contains("▸ Tag"));
    assert!(!rendered.contains("○ Tag"));
    assert_clean_macos_ui(&rendered);
}

#[test]
fn tool_image_renders_caption_row_targeting_the_viewer() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let sid = state.selected_session_id.unwrap();
    let file = hespa_proto::DeliverableFile {
        id: "img-1".to_owned(),
        path: "/tmp/hespa/tool-images/shot.png".to_owned(),
        filename: "image-1a2b3c4d.png".to_owned(),
        kind: hespa_proto::DeliverableKind::Image,
        mime_type: "image/png".to_owned(),
        size_bytes: 1024,
    };
    let image = |tool_use_id: &str| EventPayload::ToolImage {
        tool_use_id: tool_use_id.to_owned(),
        media_type: "image/png".to_owned(),
        width: Some(640),
        height: Some(480),
        size_bytes: 1024,
        file: Some(file.clone()),
        data_base64: None,
    };
    state.events_by_session.insert(
        sid,
        vec![
            task_ev(
                1,
                sid,
                EventPayload::ToolCall {
                    tool_use_id: "toolu_shot".to_owned(),
                    tool_name: "mcp__browser__screenshot".to_owned(),
                    input: serde_json::json!({}),
                },
            ),
            task_ev(
                2,
                sid,
                EventPayload::ToolResult {
                    tool_use_id: "toolu_shot".to_owned(),
                    content: String::new(),
                    is_error: false,
                },
            ),
            task_ev(3, sid, image("toolu_shot")),
        ],
    );
    let rendered = render_rows(110, 30, &state).join("\n");
    assert!(
        rendered.contains("🖼 image-1a2b3c4d.png · 640×480 · 1.0 KB  click or v to view"),
        "{rendered}"
    );
    let entries = super::super::chat::build_chat_entries(&state);
    let key = format!("d:{}", file.id);
    assert!(entries.iter().any(|(_, hit)| matches!(
        hit,
        Some(crate::app::ChatRowTarget::Image(k)) if *k == key
    )));
    // Without a graphics-capable renderer no rows are reserved for a thumbnail.
    assert!(
        !entries
            .iter()
            .any(|(_, hit)| matches!(hit, Some(crate::app::ChatRowTarget::ImageThumb { .. })))
    );
    assert_clean_macos_ui(&rendered);
}

#[test]
fn demo_thread_showcases_checklist_and_tool_image() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    state.motion.intro = None;
    select_demo_session(&mut state, "ws-auth-audit");
    let rendered = render_rows(130, 80, &state).join("\n");
    assert!(rendered.contains("Tasks · 2/3"), "{rendered}");
    assert!(
        rendered.contains("🖼 image-1a2b3c4d.png · 320×200"),
        "{rendered}"
    );
    assert!(rendered.contains("🖼 auth-flow.png"), "{rendered}");
}

#[test]
fn renders_permission_always_label_question_modal_and_plan_review_card() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let sid = state.selected_session_id.unwrap();
    let demo_queue = state.pending_permissions.get(&sid).cloned().unwrap();

    // Permission bar names the always-allow rule the engine offered.
    let perm_out = render_to_string(140, 40, &state);
    assert!(perm_out.contains("Permission · Write"));
    assert!(perm_out.contains("[y] Allow once"));
    assert!(perm_out.contains("[a] Always: auto-accept edits"));
    assert_clean_macos_ui(&perm_out);

    // Question prompt bar + modal.
    if let Some(list) = state.pending_permissions.get_mut(&sid) {
        list.retain(|p| p.tool_name == "AskUserQuestion");
    }
    let bar_out = render_to_string(140, 40, &state);
    assert!(bar_out.contains("Question · Database"));
    assert!(bar_out.contains("Which database should the cache layer use?"));
    assert!(bar_out.contains("(+1 more)"));
    assert!(bar_out.contains("[o] Answer"));
    assert!(bar_out.contains("[n] Decline"));
    assert!(state.open_active_prompt());
    if let Modal::Question(draft) = &mut state.modal {
        draft.activate_option(0);
    }
    let q_out = render_to_string(140, 40, &state);
    assert!(q_out.contains("Question 1 of 2"));
    assert!(q_out.contains("✓ Database"));
    assert!(q_out.contains("Checks"));
    assert!(q_out.contains("Select one"));
    assert!(q_out.contains("(•) SQLite"));
    assert!(q_out.contains("( ) Redis"));
    assert!(q_out.contains("Embedded, zero setup"));
    assert!(q_out.contains("Other…"));
    assert!(q_out.contains("Submit answers"));
    assert_clean_macos_ui(&q_out);
    if let Modal::Question(draft) = &mut state.modal {
        draft.go_to(1);
    }
    let q2_out = render_to_string(140, 40, &state);
    assert!(q2_out.contains("Which checks should run before every commit?"));
    assert!(q2_out.contains("Select all that apply"));
    assert!(q2_out.contains("[ ] cargo clippy"));

    // Plan review bar + card.
    state.modal = Modal::None;
    if let Some(list) = state.pending_permissions.get_mut(&sid) {
        list.clear();
    }
    let plan = demo_queue
        .iter()
        .find(|p| p.tool_name == "ExitPlanMode")
        .cloned()
        .unwrap();
    state.pending_permissions.insert(sid, vec![plan]);
    let plan_bar = render_to_string(140, 40, &state);
    assert!(plan_bar.contains("Plan review"));
    assert!(plan_bar.contains("Add a response cache"));
    assert!(plan_bar.contains("[o] Review"));
    assert!(plan_bar.contains("[n] Keep planning…"));
    assert!(state.open_active_prompt());
    let plan_out = render_to_string(140, 40, &state);
    assert!(plan_out.contains("Add a response cache"));
    assert!(plan_out.contains("TTL map keyed by request hash"));
    assert!(plan_out.contains("Approve & auto-accept edits"));
    assert!(plan_out.contains("Approve, review edits manually"));
    assert!(plan_out.contains("Keep planning…"));
    assert_clean_macos_ui(&plan_out);
    if let Modal::PlanReview(draft) = &mut state.modal {
        draft.feedback = Some("drop step 3".to_owned());
    }
    let fb_out = render_to_string(140, 40, &state);
    assert!(fb_out.contains("Keep planning: tell the engine what to change"));
    assert!(fb_out.contains("drop step 3"));
}
