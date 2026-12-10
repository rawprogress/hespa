use super::*;

/// A completed foreground Explore subagent with three nested steps.
fn subagent_transcript(sid: Uuid) -> Vec<SessionEvent> {
    vec![
        task_ev(
            1,
            sid,
            EventPayload::ToolCall {
                tool_use_id: "toolu_agent".to_owned(),
                tool_name: "Agent".to_owned(),
                input: json!({"description": "Find config loader", "subagent_type": "Explore", "prompt": "Locate the config loader."}),
            },
        ),
        task_ev(
            2,
            sid,
            EventPayload::TaskStarted {
                task_id: "task_a".to_owned(),
                tool_use_id: Some("toolu_agent".to_owned()),
                task_type: "local_agent".to_owned(),
                description: "Find config loader".to_owned(),
                subagent_type: Some("Explore".to_owned()),
                is_backgrounded: false,
            },
        ),
        task_ev(
            3,
            sid,
            sub(
                "toolu_agent",
                EventPayload::ToolCall {
                    tool_use_id: "toolu_sub_1".to_owned(),
                    tool_name: "Grep".to_owned(),
                    input: json!({"pattern": "load_config"}),
                },
            ),
        ),
        task_ev(
            4,
            sid,
            sub(
                "toolu_agent",
                EventPayload::ToolResult {
                    tool_use_id: "toolu_sub_1".to_owned(),
                    content: "src/config.rs:12".to_owned(),
                    is_error: false,
                },
            ),
        ),
        task_ev(
            5,
            sid,
            sub(
                "toolu_agent",
                EventPayload::ToolCall {
                    tool_use_id: "toolu_sub_2".to_owned(),
                    tool_name: "Read".to_owned(),
                    input: json!({"file_path": "src/config.rs"}),
                },
            ),
        ),
        task_ev(
            6,
            sid,
            sub(
                "toolu_agent",
                EventPayload::ToolResult {
                    tool_use_id: "toolu_sub_2".to_owned(),
                    content: "fn load_config() {}".to_owned(),
                    is_error: false,
                },
            ),
        ),
        task_ev(
            7,
            sid,
            sub(
                "toolu_agent",
                EventPayload::AssistantText {
                    text: "The loader lives in src/config.rs.".to_owned(),
                    thinking_duration_ms: None,
                },
            ),
        ),
        task_ev(
            8,
            sid,
            EventPayload::TaskFinished {
                task_id: "task_a".to_owned(),
                tool_use_id: Some("toolu_agent".to_owned()),
                status: "completed".to_owned(),
                summary: "Found it.".to_owned(),
                output_file: None,
                usage: hespa_proto::TaskUsage {
                    total_tokens: Some(11_065),
                    tool_uses: Some(2),
                    duration_ms: Some(3_996),
                },
            },
        ),
        task_ev(
            9,
            sid,
            EventPayload::ToolResult {
                tool_use_id: "toolu_agent".to_owned(),
                content: "Config loader: src/config.rs".to_owned(),
                is_error: false,
            },
        ),
    ]
}

#[test]
fn subagent_card_nests_steps_collapsed_by_default_and_expands_on_toggle() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let sid = state.selected_session_id.unwrap();
    state
        .events_by_session
        .insert(sid, subagent_transcript(sid));

    let collapsed = render_rows(124, 40, &state).join("\n");
    assert!(collapsed.contains("▸ ✓ Agent · Explore · Find config loader"));
    assert!(collapsed.contains("3 steps · 4.0s · 11.1k tokens"));
    // Collapsed: only the last step, with a closing tree guide.
    assert!(collapsed.contains("│   └ ◆ The loader lives in src/config.rs."));
    assert!(!collapsed.contains("Grep · load_config"));
    // Agent task lifecycle is shown inside the card, never as extra lines.
    assert!(!collapsed.contains("Subagent started"));
    assert!(!collapsed.contains("Subagent finished"));

    state.toggle_tool_card("toolu_agent");
    let expanded = render_rows(124, 40, &state).join("\n");
    assert!(expanded.contains("▾ ✓ Agent · Explore · Find config loader"));
    assert!(expanded.contains("▎ Locate the config loader."));
    assert!(expanded.contains("│   ├ ✓ Grep · load_config"));
    assert!(expanded.contains("│   ├ ✓ Read · src/config.rs"));
    assert!(expanded.contains("│   ├ ◆ The loader lives in src/config.rs."));
    assert!(expanded.contains("│   └ Result"));
    assert!(expanded.contains("Config loader: src/config.rs"));
    // Nested steps never leak out as top-level tool cards.
    assert!(!expanded.contains("    │ ▸ ✓ Grep"));
    assert_clean_macos_ui(&expanded);
}

#[test]
fn subagent_steps_render_after_history_replay() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let sid = state.selected_session_id.unwrap();
    state.events_by_session.remove(&sid);
    state.apply_server_frame(hespa_proto::ServerFrame::Replay {
        session_id: sid,
        events: subagent_transcript(sid),
        pending_permissions: Vec::new(),
        window: None,
    });
    state.toggle_tool_card("toolu_agent");
    let rendered = render_rows(124, 40, &state).join("\n");
    assert!(rendered.contains("▾ ✓ Agent · Explore · Find config loader"));
    assert!(rendered.contains("├ ✓ Grep · load_config"));
}

#[test]
fn background_task_lines_render_muted_and_failures_in_danger() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let sid = state.selected_session_id.unwrap();
    let started = |seq, id: &str, desc: &str| {
        task_ev(
            seq,
            sid,
            EventPayload::TaskStarted {
                task_id: id.to_owned(),
                tool_use_id: None,
                task_type: "local_bash".to_owned(),
                description: desc.to_owned(),
                subagent_type: None,
                is_backgrounded: true,
            },
        )
    };
    let finished = |seq, id: &str, status: &str, summary: &str, ms| {
        task_ev(
            seq,
            sid,
            EventPayload::TaskFinished {
                task_id: id.to_owned(),
                tool_use_id: None,
                status: status.to_owned(),
                summary: summary.to_owned(),
                output_file: None,
                usage: hespa_proto::TaskUsage {
                    total_tokens: None,
                    tool_uses: None,
                    duration_ms: Some(ms),
                },
            },
        )
    };
    state.events_by_session.insert(
        sid,
        vec![
            started(1, "b1", "Run e2e suite"),
            started(2, "b2", "Lint docs"),
            started(3, "m1", "Watch build log"),
            finished(4, "b1", "completed", "e2e passed (exit code 0)", 6_017),
            finished(5, "b2", "failed", "lint failed (exit code 1)", 1_200),
            task_ev(
                6,
                sid,
                EventPayload::TaskStarted {
                    task_id: "x1".to_owned(),
                    tool_use_id: None,
                    task_type: "remote_agent".to_owned(),
                    description: "Cloud review".to_owned(),
                    subagent_type: None,
                    is_backgrounded: true,
                },
            ),
        ],
    );

    let rows = render_rows(124, 40, &state);
    let joined = rows.join("\n");
    assert!(joined.contains("⏵ Background task started · Run e2e suite"));
    assert!(joined.contains("✓ Background task finished · e2e passed (exit code 0) · 6.0s"));
    assert!(joined.contains("✕ Background task failed · lint failed (exit code 1) · 1.2s"));
    // Unknown task types are shown verbatim.
    assert!(joined.contains("⏵ Task (remote_agent) started · Cloud review"));

    let backend = TestBackend::new(124, 40);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|f| draw(f, &state)).unwrap();
    let buffer = terminal.backend().buffer().clone();
    let (row_idx, col) = rows
        .iter()
        .enumerate()
        .find_map(|(y, r)| {
            r.find("Background task failed")
                .map(|byte| (y, r[..byte].chars().count()))
        })
        .unwrap();
    let fg = buffer[(u16::try_from(col).unwrap(), u16::try_from(row_idx).unwrap())].fg;
    assert_eq!(fg, state.theme.danger);
    let (ok_row, ok_col) = rows
        .iter()
        .enumerate()
        .find_map(|(y, r)| {
            r.find("Background task finished")
                .map(|byte| (y, r[..byte].chars().count()))
        })
        .unwrap();
    let ok_fg = buffer[(
        u16::try_from(ok_col).unwrap(),
        u16::try_from(ok_row).unwrap(),
    )]
        .fg;
    assert_eq!(ok_fg, state.theme.text_muted);
}

#[test]
fn live_background_snapshot_drives_status_indicator_sidebar_marker_and_agent_spinner() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let sid = state.selected_session_id.unwrap();
    let mut events = subagent_transcript(sid);
    // Turn the agent into a backgrounded one that is still running.
    events.truncate(7);
    if let EventPayload::TaskStarted {
        is_backgrounded, ..
    } = &mut events[1].payload
    {
        *is_backgrounded = true;
    }
    state.events_by_session.insert(sid, events);
    state.apply_server_frame(hespa_proto::ServerFrame::Event {
        event: task_ev(
            0,
            sid,
            EventPayload::BackgroundTasksChanged {
                active_count: 2,
                tasks: vec![
                    hespa_proto::BackgroundTaskInfo {
                        task_id: "task_a".to_owned(),
                        task_type: "local_agent".to_owned(),
                        description: "Find config loader".to_owned(),
                        subagent_type: Some("Explore".to_owned()),
                        start_time_ms: None,
                    },
                    hespa_proto::BackgroundTaskInfo {
                        task_id: "b1".to_owned(),
                        task_type: "local_bash".to_owned(),
                        description: "Run e2e suite".to_owned(),
                        subagent_type: None,
                        start_time_ms: None,
                    },
                ],
            },
        ),
    });

    let rendered = render_rows(124, 40, &state).join("\n");
    assert!(rendered.contains("⏵ 1 subagent · 1 background"));
    assert!(rendered.contains("Main ◆ ⏵2"));
    assert!(rendered.contains("⠋ Agent · Explore · Find config loader"));
    assert!(rendered.contains("background · 3 steps"));
}

#[test]
fn tasks_modal_lists_running_and_recently_finished_tasks() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    state.motion.intro = None;
    select_demo_session(&mut state, "ws-auth-audit");
    state.open_tasks_modal();
    assert_eq!(state.modal, Modal::Tasks { selected: 0 });

    let rendered = render_rows(130, 40, &state).join("\n");
    assert!(rendered.contains("Background Tasks"));
    assert!(rendered.contains("RUNNING  1 subagent · 1 background"));
    assert!(rendered.contains("general-purpose"));
    assert!(rendered.contains("last: Grep · 5.8k tokens"));
    assert!(rendered.contains("Watch e2e log for failures"));
    assert!(rendered.contains("RECENTLY FINISHED"));
    assert!(rendered.contains("Lint documentation  failed · 1.2s"));
    assert!(rendered.contains("completed · 4.1s · 11.2k tokens"));
    assert_clean_macos_ui(&rendered);
}

#[test]
fn demo_thread_showcases_subagents_and_background_tasks() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    state.motion.intro = None;
    select_demo_session(&mut state, "ws-auth-audit");
    let rendered = render_rows(130, 50, &state).join("\n");
    assert!(rendered.contains("✓ Agent · Explore · Audit WebSocket auth checks"));
    assert!(rendered.contains("Agent · general-purpose · Draft auth hardening notes"));
    assert!(rendered.contains("⏵ Background task started · Run daemon e2e suite"));
    assert!(rendered.contains("✕ Background task failed"));
    assert!(rendered.contains("ws-auth-audit ⏸ ⏵2"));
    assert!(rendered.contains("⏵ 1 subagent · 1 background"));
    // Autopilot: the parked demo run shows its rate-limit wait in the dock.
    assert!(rendered.contains("WAITING"));
    assert!(rendered.contains("Waiting for rate limit reset at"));
    assert!(rendered.contains("five_hour usage limit reached"));
}

#[test]
fn lost_tasks_render_as_muted_warning_and_unlisted_background_agents_as_unknown() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let sid = state.selected_session_id.unwrap();
    state.events_by_session.remove(&sid);
    let mut events = subagent_transcript(sid);
    // Backgrounded agent without `TaskFinished`, plus a lost background shell task.
    events.truncate(7);
    if let EventPayload::TaskStarted {
        is_backgrounded, ..
    } = &mut events[1].payload
    {
        *is_backgrounded = true;
    }
    events.push(task_ev(
        20,
        sid,
        EventPayload::TaskStarted {
            task_id: "b_lost".to_owned(),
            tool_use_id: None,
            task_type: "local_bash".to_owned(),
            description: "Watch dev server".to_owned(),
            subagent_type: None,
            is_backgrounded: true,
        },
    ));
    events.push(task_ev(
        21,
        sid,
        EventPayload::TaskFinished {
            task_id: "b_lost".to_owned(),
            tool_use_id: None,
            status: "lost".to_owned(),
            summary: "Engine process ended before the task finished".to_owned(),
            output_file: None,
            usage: hespa_proto::TaskUsage::default(),
        },
    ));
    state.apply_server_frame(hespa_proto::ServerFrame::Replay {
        session_id: sid,
        events,
        pending_permissions: Vec::new(),
        window: None,
    });
    // Daemon sends an empty snapshot after the replay: the agent is not running.
    state.apply_server_frame(hespa_proto::ServerFrame::Event {
        event: task_ev(
            0,
            sid,
            EventPayload::BackgroundTasksChanged {
                active_count: 0,
                tasks: Vec::new(),
            },
        ),
    });

    let rows = render_rows(124, 40, &state);
    let joined = rows.join("\n");
    assert!(joined.contains("◌ Agent · Explore · Find config loader  status unknown · background"));
    assert!(!joined.contains("⠋ Agent"));
    assert!(!joined.contains("⏵ 1 subagent"));
    assert!(
        joined.contains("△ Background task lost · Engine process ended before the task finished")
    );

    let backend = TestBackend::new(124, 40);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|f| draw(f, &state)).unwrap();
    let buffer = terminal.backend().buffer().clone();
    let (row, col) = rows
        .iter()
        .enumerate()
        .find_map(|(y, r)| {
            r.find("Background task lost")
                .map(|byte| (y, r[..byte].chars().count()))
        })
        .unwrap();
    let fg = buffer[(u16::try_from(col).unwrap(), u16::try_from(row).unwrap())].fg;
    assert_eq!(fg, state.theme.warning);
    assert_ne!(fg, state.theme.danger);
}
