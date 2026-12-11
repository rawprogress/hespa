use chrono::{TimeZone, Utc};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use uuid::Uuid;

use super::*;

fn sample_ts() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 4, 1, 12, 30, 0).unwrap()
}

fn assert_roundtrip<T>(value: &T) -> Value
where
    T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug,
{
    let json_str = serde_json::to_string(value).unwrap();
    let back: T = serde_json::from_str(&json_str).unwrap();
    assert_eq!(value, &back);
    serde_json::from_str(&json_str).unwrap()
}

fn assert_client_frame(frame: &ClientFrame, expected_type: &str) {
    let val = assert_roundtrip(frame);
    assert_eq!(
        val.get("type").and_then(Value::as_str),
        Some(expected_type),
        "unexpected wire `type` for {frame:?}"
    );
}

fn assert_server_frame(frame: &ServerFrame, expected_type: &str) {
    let val = assert_roundtrip(frame);
    assert_eq!(
        val.get("type").and_then(Value::as_str),
        Some(expected_type),
        "unexpected wire `type` for {frame:?}"
    );
}

fn sample_goal(session_id: Uuid) -> SessionGoal {
    SessionGoal {
        id: Uuid::new_v4(),
        session_id,
        objective: "Ship protocol v5 cleanly".to_owned(),
        contract: GoalContract {
            verification: Some("cargo test -p hespa-proto".to_owned()),
            constraints: Some("no unsafe code".to_owned()),
            boundaries: Some("only edit crates/hespa-proto".to_owned()),
            stop_when: Some("all clippy and unit tests pass".to_owned()),
        },
        subgoals: vec!["Add goal types".to_owned(), "Add kanban types".to_owned()],
        quality_gates: vec!["cargo clippy -p hespa-proto -- -D warnings".to_owned()],
        staged_gates: Vec::new(),
        max_turns: 15,
        turns_used: 3,
        status: GoalStatus::Active,
        last_gate_summary: Some("all 2 gates passed".to_owned()),
        created_at: sample_ts(),
        updated_at: sample_ts(),
    }
}

fn sample_loop(session_id: Uuid) -> SessionLoop {
    SessionLoop {
        id: Uuid::new_v4(),
        session_id,
        prompt: "Check CI build status and summarize failures".to_owned(),
        interval_secs: Some(300),
        current_delay_secs: 300,
        max_ticks: 12,
        ticks_fired: 2,
        next_run_at: sample_ts(),
        status: LoopStatus::Active,
        last_reply_hash: Some("sha256:abcdef".to_owned()),
        created_at: sample_ts(),
        updated_at: sample_ts(),
    }
}

fn sample_kanban_task() -> KanbanTask {
    KanbanTask {
        id: Uuid::new_v4(),
        board: "v0.4".to_owned(),
        title: "Implement Ralph-loop engine".to_owned(),
        body: "Run quality gates after each turn until achieved.".to_owned(),
        status: KanbanStatus::Running,
        assignee_bot_id: Some(Uuid::new_v4()),
        reviewer_bot_id: None,
        workspace_mode: KanbanWorkspaceMode::Worktree,
        worktree_path: Some("/tmp/wt/ralph".to_owned()),
        session_id: Some(Uuid::new_v4()),
        pr_url: None,
        goal_mode: true,
        quality_gate_cmd: Some("cargo test".to_owned()),
        parent_ids: vec![Uuid::new_v4()],
        artifacts: vec!["report.md".to_owned()],
        retries: 1,
        max_retries: 3,
        last_error: Some("clippy warning on first attempt".to_owned()),
        ship: KanbanShipState::default(),
        created_at: sample_ts(),
        updated_at: sample_ts(),
    }
}

fn sample_session() -> Session {
    Session {
        context: None,
        id: Uuid::new_v4(),
        bot_id: Uuid::new_v4(),
        kind: SessionKind::Thread,
        engine_session_id: Uuid::new_v4(),
        title: "Background audit".to_owned(),
        status: SessionStatus::Running,
        parent_id: None,
        worktree_path: None,
        unread_count: 1,
        parked: None,
        last_seq: 4,
        pinned: false,
        archived: false,
        created_at: sample_ts(),
        updated_at: sample_ts(),
    }
}

#[test]
fn protocol_version_is_v5() {
    assert_eq!(PROTOCOL_VERSION, 5);
    assert_eq!(MIN_PROTOCOL_VERSION, 1);
}

#[test]
fn memory_and_room_frames_roundtrip() {
    let frame = ClientFrame::RememberMemory {
        spec: RememberFactSpec {
            bot_id: None,
            subject: "user".to_owned(),
            predicate: "prefers_language".to_owned(),
            object: "Rust".to_owned(),
            valid_from: None,
            source_session_id: Some(Uuid::new_v4()),
            source_seq: Some(4),
            epistemic: EpistemicState::Confirmed,
            base_salience: Some(0.5),
        },
    };
    assert_client_frame(&frame, "remember_memory");

    let room_frame = ClientFrame::CreateRoom {
        name: "architecture".to_owned(),
        bot_ids: vec![Uuid::new_v4(), Uuid::new_v4()],
    };
    assert_client_frame(&room_frame, "create_room");
}

#[test]
fn goals_and_loops_types_and_frames_roundtrip() {
    for (status, wire) in [
        (GoalStatus::Active, "active"),
        (GoalStatus::Paused, "paused"),
        (GoalStatus::Achieved, "achieved"),
        (GoalStatus::Failed, "failed"),
        (GoalStatus::Cancelled, "cancelled"),
    ] {
        assert_eq!(status.as_str(), wire);
        assert_eq!(GoalStatus::parse_str(wire), status);
        let val = assert_roundtrip(&status);
        assert_eq!(val, json!(wire));
    }
    assert!(!GoalStatus::Active.is_terminal());
    assert!(!GoalStatus::Paused.is_terminal());
    assert!(GoalStatus::Achieved.is_terminal());
    assert!(GoalStatus::Failed.is_terminal());
    assert!(GoalStatus::Cancelled.is_terminal());

    assert!(GoalContract::default().is_empty());

    for (status, wire) in [
        (LoopStatus::Active, "active"),
        (LoopStatus::Paused, "paused"),
        (LoopStatus::Completed, "completed"),
        (LoopStatus::Stopped, "stopped"),
    ] {
        assert_eq!(status.as_str(), wire);
        assert_eq!(LoopStatus::parse_str(wire), status);
        let val = assert_roundtrip(&status);
        assert_eq!(val, json!(wire));
    }
    assert!(!LoopStatus::Active.is_terminal());
    assert!(LoopStatus::Completed.is_terminal());
    assert!(LoopStatus::Stopped.is_terminal());

    let session_id = Uuid::new_v4();
    let goal = sample_goal(session_id);
    let session_loop = sample_loop(session_id);
    assert_roundtrip(&goal);
    assert_roundtrip(&session_loop);

    for (action, kind) in [
        (GoalActionKind::Status, "status"),
        (GoalActionKind::Pause, "pause"),
        (GoalActionKind::Resume, "resume"),
        (GoalActionKind::Clear, "clear"),
        (
            GoalActionKind::AddSubgoal {
                text: "write tests".to_owned(),
            },
            "add_subgoal",
        ),
        (GoalActionKind::RemoveSubgoal { index: 1 }, "remove_subgoal"),
        (
            GoalActionKind::AddGate {
                command: "cargo test".to_owned(),
            },
            "add_gate",
        ),
        (GoalActionKind::RemoveGate { index: 0 }, "remove_gate"),
        (GoalActionKind::ClearGates, "clear_gates"),
    ] {
        let val = assert_roundtrip(&action);
        assert_eq!(val.get("kind").and_then(Value::as_str), Some(kind));
        assert_client_frame(
            &ClientFrame::GoalAction { session_id, action },
            "goal_action",
        );
    }

    for (action, wire) in [
        (LoopActionKind::Status, "status"),
        (LoopActionKind::Pause, "pause"),
        (LoopActionKind::Resume, "resume"),
        (LoopActionKind::Stop, "stop"),
    ] {
        assert_eq!(action.as_str(), wire);
        let val = assert_roundtrip(&action);
        assert_eq!(val, json!(wire));
        assert_client_frame(
            &ClientFrame::LoopAction { session_id, action },
            "loop_action",
        );
    }

    assert_client_frame(
        &ClientFrame::SetGoal {
            session_id,
            objective: goal.objective.clone(),
            contract: goal.contract.clone(),
            subgoals: goal.subgoals.clone(),
            quality_gates: goal.quality_gates.clone(),
            max_turns: goal.max_turns,
        },
        "set_goal",
    );
    assert_client_frame(
        &ClientFrame::SetLoop {
            session_id,
            prompt: session_loop.prompt.clone(),
            interval_secs: None,
            max_ticks: 25,
        },
        "set_loop",
    );

    // Verify serde(default) on minimal SetGoal and SetLoop JSON payloads.
    let minimal_set_goal: ClientFrame = serde_json::from_value(json!({
        "type": "set_goal",
        "session_id": session_id,
        "objective": "Fix flaky test"
    }))
    .unwrap();
    assert_eq!(
        minimal_set_goal,
        ClientFrame::SetGoal {
            session_id,
            objective: "Fix flaky test".to_owned(),
            contract: GoalContract::default(),
            subgoals: vec![],
            quality_gates: vec![],
            max_turns: DEFAULT_GOAL_MAX_TURNS,
        }
    );

    let minimal_set_loop: ClientFrame = serde_json::from_value(json!({
        "type": "set_loop",
        "session_id": session_id,
        "prompt": "Ping status"
    }))
    .unwrap();
    assert_eq!(
        minimal_set_loop,
        ClientFrame::SetLoop {
            session_id,
            prompt: "Ping status".to_owned(),
            interval_secs: None,
            max_ticks: DEFAULT_LOOP_MAX_TICKS,
        }
    );

    assert_server_frame(
        &ServerFrame::GoalUpdated {
            session_id,
            goal: Some(goal),
        },
        "goal_updated",
    );
    assert_server_frame(
        &ServerFrame::GoalUpdated {
            session_id,
            goal: None,
        },
        "goal_updated",
    );
    assert_server_frame(
        &ServerFrame::LoopUpdated {
            session_id,
            session_loop: Some(session_loop),
        },
        "loop_updated",
    );
    assert_server_frame(
        &ServerFrame::LoopUpdated {
            session_id,
            session_loop: None,
        },
        "loop_updated",
    );

    let goal_ev = EventPayload::GoalStatusChanged {
        status: GoalStatus::Achieved,
        turns_used: 4,
        max_turns: 15,
        detail: "All quality gates green".to_owned(),
    };
    let val = assert_roundtrip(&goal_ev);
    assert_eq!(
        val.get("kind").and_then(Value::as_str),
        Some("goal_status_changed")
    );
    assert!(goal_ev.is_durable());
    assert_eq!(
        goal_ev.searchable_text().as_deref(),
        Some("All quality gates green")
    );

    let loop_ev = EventPayload::LoopTick {
        tick: 3,
        max_ticks: 12,
        detail: "Adaptive delay 120s".to_owned(),
    };
    let val = assert_roundtrip(&loop_ev);
    assert_eq!(val.get("kind").and_then(Value::as_str), Some("loop_tick"));
    assert!(loop_ev.is_durable());
    assert_eq!(
        loop_ev.searchable_text().as_deref(),
        Some("Adaptive delay 120s")
    );
}

#[test]
fn kanban_types_and_frames_roundtrip() {
    for (status, wire, open) in [
        (KanbanStatus::Todo, "todo", true),
        (KanbanStatus::Ready, "ready", true),
        (KanbanStatus::Running, "running", true),
        (KanbanStatus::Review, "review", true),
        (KanbanStatus::AwaitingCi, "awaiting_ci", true),
        (KanbanStatus::Blocked, "blocked", true),
        (KanbanStatus::Done, "done", false),
        (KanbanStatus::Archived, "archived", false),
    ] {
        assert_eq!(status.as_str(), wire);
        assert_eq!(KanbanStatus::parse_str(wire), status);
        assert_eq!(status.is_open(), open);
        let val = assert_roundtrip(&status);
        assert_eq!(val, json!(wire));
    }
    assert_eq!(KanbanStatus::ALL.len(), 9);

    assert_eq!(KanbanWorkspaceMode::default(), KanbanWorkspaceMode::BotCwd);
    for (mode, kind) in [
        (KanbanWorkspaceMode::BotCwd, "bot_cwd"),
        (KanbanWorkspaceMode::Worktree, "worktree"),
        (
            KanbanWorkspaceMode::Dir {
                path: "/workspace/sub".to_owned(),
            },
            "dir",
        ),
    ] {
        let val = assert_roundtrip(&mode);
        assert_eq!(val.get("kind").and_then(Value::as_str), Some(kind));
    }

    let task = sample_kanban_task();
    let comment = KanbanComment {
        id: 7,
        task_id: task.id,
        author: "coordinator".to_owned(),
        body: "Looks good, moving to review.".to_owned(),
        created_at: sample_ts(),
    };
    assert_roundtrip(&task);
    assert_roundtrip(&comment);

    assert_client_frame(
        &ClientFrame::ListKanban {
            board: Some("v0.4".to_owned()),
        },
        "list_kanban",
    );
    assert_client_frame(
        &ClientFrame::GetKanbanTask { task_id: task.id },
        "get_kanban_task",
    );
    assert_client_frame(
        &ClientFrame::CreateKanbanTask {
            board: None,
            title: "Build hooks runner".to_owned(),
            body: "Support shell and webhook actions".to_owned(),
            assignee_bot_id: task.assignee_bot_id,
            reviewer_bot_id: None,
            workspace_mode: KanbanWorkspaceMode::Dir {
                path: "/repo".to_owned(),
            },
            parent_ids: vec![task.id],
            goal_mode: true,
            quality_gate_cmd: Some("cargo test".to_owned()),
        },
        "create_kanban_task",
    );

    // Test all 3 states of `UpdateKanbanTask.assignee_bot_id`:
    // 1. None (unchanged / omitted)
    // 2. Some(None) (explicitly unassign via JSON `null`)
    // 3. Some(Some(uuid)) (assign to a bot)
    let bot_id = Uuid::new_v4();
    for assignee_bot_id in [None, Some(None), Some(Some(bot_id))] {
        assert_client_frame(
            &ClientFrame::UpdateKanbanTask {
                task_id: task.id,
                status: Some(KanbanStatus::Review),
                assignee_bot_id,
                reviewer_bot_id: None,
                title: None,
                body: None,
                comment: Some("Ready for check".to_owned()),
            },
            "update_kanban_task",
        );
    }
    let unassign_from_raw: ClientFrame = serde_json::from_value(json!({
        "type": "update_kanban_task",
        "task_id": task.id,
        "assignee_bot_id": null
    }))
    .unwrap();
    assert_eq!(
        unassign_from_raw,
        ClientFrame::UpdateKanbanTask {
            task_id: task.id,
            status: None,
            assignee_bot_id: Some(None),
            reviewer_bot_id: None,
            title: None,
            body: None,
            comment: None,
        }
    );

    assert_client_frame(
        &ClientFrame::AddKanbanComment {
            task_id: task.id,
            author: "reviewer".to_owned(),
            body: "Shipped!".to_owned(),
        },
        "add_kanban_comment",
    );
    assert_client_frame(
        &ClientFrame::DeleteKanbanTask { task_id: task.id },
        "delete_kanban_task",
    );
    assert_client_frame(
        &ClientFrame::DispatchKanban { board: None },
        "dispatch_kanban",
    );

    assert_server_frame(
        &ServerFrame::KanbanBoard {
            board: "v0.4".to_owned(),
            tasks: vec![task.clone()],
        },
        "kanban_board",
    );
    assert_server_frame(
        &ServerFrame::KanbanTaskDetail {
            task: task.clone(),
            comments: vec![comment],
        },
        "kanban_task_detail",
    );
    assert_server_frame(
        &ServerFrame::KanbanTaskUpdated { task: task.clone() },
        "kanban_task_updated",
    );
    assert_server_frame(
        &ServerFrame::KanbanTaskDeleted { task_id: task.id },
        "kanban_task_deleted",
    );
}

#[test]
fn session_commands_context_ref_and_deliverables_roundtrip() {
    for (fmt, wire, ext) in [
        (ExportFormat::Markdown, "markdown", "md"),
        (ExportFormat::Json, "json", "json"),
        (ExportFormat::Html, "html", "html"),
    ] {
        assert_eq!(fmt.as_str(), wire);
        assert_eq!(fmt.extension(), ext);
        assert_eq!(ExportFormat::parse_str(wire), fmt);
        assert_eq!(assert_roundtrip(&fmt), json!(wire));
    }

    for (target, wire) in [
        (HandoffTarget::Telegram, "telegram"),
        (HandoffTarget::Discord, "discord"),
        (HandoffTarget::Slack, "slack"),
    ] {
        assert_eq!(target.as_str(), wire);
        assert_eq!(HandoffTarget::parse_str(wire), Some(target));
        assert_eq!(assert_roundtrip(&target), json!(wire));
    }

    let session_id = Uuid::new_v4();
    let bot_id = Uuid::new_v4();

    assert_client_frame(
        &ClientFrame::AskBtw {
            session_id,
            question: "What crate owns wire frames?".to_owned(),
        },
        "ask_btw",
    );
    assert_client_frame(
        &ClientFrame::RunBackground {
            bot_id,
            prompt: "Audit dependencies for unused crates".to_owned(),
            title: Some("Dep audit".to_owned()),
        },
        "run_background",
    );
    assert_client_frame(
        &ClientFrame::HandoffSession {
            session_id,
            target: HandoffTarget::Telegram,
            chat_id: Some("123456".to_owned()),
        },
        "handoff_session",
    );
    assert_client_frame(
        &ClientFrame::ExportSession {
            session_id,
            format: ExportFormat::Html,
            redact_secrets: true,
        },
        "export_session",
    );
    // Verify safe defaults on ExportSession when optional fields are omitted.
    let minimal_export: ClientFrame = serde_json::from_value(json!({
        "type": "export_session",
        "session_id": session_id
    }))
    .unwrap();
    assert_eq!(
        minimal_export,
        ClientFrame::ExportSession {
            session_id,
            format: ExportFormat::Markdown,
            redact_secrets: true,
        }
    );

    assert_client_frame(
        &ClientFrame::CompleteContextRef {
            session_id,
            prefix: "@file:src/".to_owned(),
        },
        "complete_context_ref",
    );

    assert_server_frame(
        &ServerFrame::BtwReply {
            session_id,
            question: "What crate owns wire frames?".to_owned(),
            answer: "crates/hespa-proto".to_owned(),
            error: None,
        },
        "btw_reply",
    );
    assert_server_frame(
        &ServerFrame::BackgroundStarted {
            session: sample_session(),
        },
        "background_started",
    );
    assert_server_frame(
        &ServerFrame::HandoffResult {
            session_id,
            target: HandoffTarget::Discord,
            ok: true,
            detail: "Posted thread summary to #ops".to_owned(),
        },
        "handoff_result",
    );
    assert_server_frame(
        &ServerFrame::SessionExported {
            session_id,
            format: ExportFormat::Markdown,
            filename: "session-2026-04-01.md".to_owned(),
            content: "# Transcript\n".to_owned(),
            redacted_count: 2,
        },
        "session_exported",
    );
    assert_server_frame(
        &ServerFrame::ContextRefCompletions {
            prefix: "@file:src/".to_owned(),
            items: vec![ContextRefSuggestion {
                token: "@file:src/lib.rs".to_owned(),
                label: "src/lib.rs".to_owned(),
                kind: "file".to_owned(),
            }],
        },
        "context_ref_completions",
    );

    // Deliverables
    for (kind, wire) in [
        (DeliverableKind::Image, "image"),
        (DeliverableKind::Document, "document"),
        (DeliverableKind::Data, "data"),
        (DeliverableKind::Archive, "archive"),
        (DeliverableKind::Audio, "audio"),
        (DeliverableKind::Video, "video"),
    ] {
        assert_eq!(kind.as_str(), wire);
        assert_eq!(DeliverableKind::parse_str(wire), Some(kind));
        assert_eq!(assert_roundtrip(&kind), json!(wire));
    }

    let deliverables = EventPayload::Deliverables {
        files: vec![
            DeliverableFile {
                id: "deliv-1".to_owned(),
                path: "/tmp/chart.png".to_owned(),
                filename: "chart.png".to_owned(),
                kind: DeliverableKind::Image,
                mime_type: "image/png".to_owned(),
                size_bytes: 42_018,
            },
            DeliverableFile {
                id: "deliv-2".to_owned(),
                path: "/tmp/metrics.csv".to_owned(),
                filename: "metrics.csv".to_owned(),
                kind: DeliverableKind::Data,
                mime_type: "text/csv".to_owned(),
                size_bytes: 1_024,
            },
        ],
    };
    let val = assert_roundtrip(&deliverables);
    assert_eq!(
        val.get("kind").and_then(Value::as_str),
        Some("deliverables")
    );
    assert!(deliverables.is_durable());
    assert_eq!(
        deliverables.searchable_text().as_deref(),
        Some("chart.png metrics.csv")
    );
}

#[test]
fn hooks_types_and_frames_roundtrip() {
    for (ev, wire) in [
        (HookEvent::TurnStart, "turn_start"),
        (HookEvent::TurnEnd, "turn_end"),
        (HookEvent::ToolPre, "tool_pre"),
        (HookEvent::ToolPost, "tool_post"),
        (HookEvent::MemoryWrite, "memory_write"),
        (HookEvent::KanbanDone, "kanban_done"),
        (HookEvent::GoalAchieved, "goal_achieved"),
    ] {
        assert_eq!(ev.as_str(), wire);
        assert_eq!(HookEvent::parse_str(wire), Some(ev));
        assert_eq!(assert_roundtrip(&ev), json!(wire));
    }
    assert_eq!(HookEvent::ALL.len(), 7);

    let shell_hook = HookConfig {
        id: "hook-notify".to_owned(),
        name: "Desktop chime".to_owned(),
        enabled: true,
        events: vec![HookEvent::GoalAchieved, HookEvent::KanbanDone],
        action: HookAction::Shell {
            command: "afplay /System/Library/Sounds/Glass.aiff".to_owned(),
            timeout_secs: 10,
            fail_open: true,
        },
    };
    let webhook_hook = HookConfig {
        id: "hook-slack".to_owned(),
        name: "Outbound webhook".to_owned(),
        enabled: true,
        events: vec![HookEvent::TurnEnd, HookEvent::MemoryWrite],
        action: HookAction::Webhook {
            url: "https://hooks.example.com/hespa".to_owned(),
            secret_env: Some("HESPA_WEBHOOK_SECRET".to_owned()),
            timeout_secs: 20,
        },
    };

    let shell_val = assert_roundtrip(&shell_hook);
    assert_eq!(shell_val["action"]["kind"], json!("shell"));
    assert_eq!(shell_val["action"]["fail_open"], json!(true));
    let webhook_val = assert_roundtrip(&webhook_hook);
    assert_eq!(webhook_val["action"]["kind"], json!("webhook"));

    // Verify default timeout and enabled flag on minimal hook JSON.
    let minimal_hook: HookConfig = serde_json::from_value(json!({
        "id": "h1",
        "name": "Minimal",
        "action": { "kind": "shell", "command": "echo hi" }
    }))
    .unwrap();
    assert!(minimal_hook.enabled);
    assert!(minimal_hook.events.is_empty());
    assert_eq!(
        minimal_hook.action,
        HookAction::Shell {
            command: "echo hi".to_owned(),
            timeout_secs: DEFAULT_HOOK_TIMEOUT_SECS,
            fail_open: false,
        }
    );

    assert_client_frame(&ClientFrame::ListHooks, "list_hooks");
    assert_client_frame(
        &ClientFrame::UpsertHook {
            hook: shell_hook.clone(),
        },
        "upsert_hook",
    );
    assert_client_frame(
        &ClientFrame::DeleteHook {
            id: "hook-notify".to_owned(),
        },
        "delete_hook",
    );
    assert_client_frame(
        &ClientFrame::TestHook {
            id: "hook-slack".to_owned(),
        },
        "test_hook",
    );

    assert_server_frame(
        &ServerFrame::HooksList {
            hooks: vec![shell_hook, webhook_hook],
        },
        "hooks_list",
    );
    assert_server_frame(
        &ServerFrame::HookTested {
            id: "hook-slack".to_owned(),
            ok: true,
            detail: "HTTP 200 OK (42ms)".to_owned(),
        },
        "hook_tested",
    );
}

#[test]
fn hello_ack_v4_compat_and_v5_roundtrip() {
    // v4 payload without v5 fields must deserialize cleanly via #[serde(default)].
    let v4_ack: ServerFrame = serde_json::from_value(json!({
        "type": "hello_ack",
        "protocol_version": 4,
        "min_protocol_version": 1,
        "daemon_version": "0.3.0",
        "claude_version": "2.1.336",
        "host_name": "devbox"
    }))
    .unwrap();
    assert_eq!(
        v4_ack,
        ServerFrame::HelloAck {
            protocol_version: 4,
            min_protocol_version: 1,
            daemon_version: "0.3.0".to_owned(),
            claude_version: Some("2.1.336".to_owned()),
            host_name: "devbox".to_owned(),
            engines: vec![],
            active_goals: vec![],
            active_loops: vec![],
            kanban_open_count: 0,
            hooks_count: 0,
            config_issues: Vec::new(),
            features: Vec::new(),
        }
    );

    // v5 payload with all additive fields populated round-trips cleanly.
    let sid = Uuid::new_v4();
    let v5_ack = ServerFrame::HelloAck {
        protocol_version: PROTOCOL_VERSION,
        min_protocol_version: MIN_PROTOCOL_VERSION,
        daemon_version: "0.4.0".to_owned(),
        claude_version: Some("2.1.336".to_owned()),
        host_name: "devbox".to_owned(),
        engines: vec![EngineAvailability {
            acp_presets: Vec::new(),
            engine: EngineKind::ClaudeCode,
            available: true,
            version: Some("2.1.336".to_owned()),
            logged_in: true,
            models: vec![EngineModelInfo {
                id: "claude-opus-5-5".to_owned(),
                display_name: "Opus 5.5".to_owned(),
            }],
        }],
        active_goals: vec![sample_goal(sid)],
        active_loops: vec![sample_loop(sid)],
        kanban_open_count: 4,
        hooks_count: 2,
        config_issues: vec![ConfigIssue {
            kind: ConfigIssueKind::UnknownKey,
            file: "/tmp/hespa/config.toml".to_owned(),
            line: Some(12),
            column: Some(1),
            key: "telegram.bot_tokn".to_owned(),
            message: "unknown key `telegram.bot_tokn`".to_owned(),
            suggestion: Some("bot_token_env".to_owned()),
        }],
        features: vec![crate::FEATURE_REQUEST_IDS.to_owned()],
    };
    assert_server_frame(&v5_ack, "hello_ack");

    // Tagged requests and their answers round-trip.
    let request = ClientFrame::Request {
        request_id: "r1".to_owned(),
        frame: Box::new(ClientFrame::ListBots),
    };
    let json = serde_json::to_value(&request).unwrap();
    assert_eq!(json["type"], "request");
    assert_eq!(json["frame"]["type"], "list_bots");
    assert_eq!(
        serde_json::from_value::<ClientFrame>(json).unwrap(),
        request
    );
    assert_server_frame(
        &ServerFrame::Reply {
            request_id: "r1".to_owned(),
            frame: Box::new(ServerFrame::Bots { bots: Vec::new() }),
        },
        "reply",
    );
    assert_server_frame(
        &ServerFrame::RequestDone {
            request_id: "r1".to_owned(),
        },
        "request_done",
    );
}

#[test]
fn attachment_variants_helpers_and_serde_roundtrip() {
    // Raster images -> Attachment::Image
    for (path, expected_mime, expected_name) in [
        ("/tmp/uploads/screen.png", "image/png", "screen.png"),
        ("/tmp/photo.JPG", "image/jpeg", "photo.JPG"),
        ("C:\\Users\\demo\\banner.jpeg", "image/jpeg", "banner.jpeg"),
        ("preview.webp", "image/webp", "preview.webp"),
        ("/var/tmp/anim.gif", "image/gif", "anim.gif"),
    ] {
        let att = Attachment::from_path(path, 12_345);
        assert!(att.is_image(), "expected image for {path}");
        assert_eq!(att.path(), path);
        assert_eq!(att.media_type(), expected_mime);
        assert_eq!(att.filename(), expected_name);
        let val = assert_roundtrip(&att);
        assert_eq!(val.get("kind").and_then(Value::as_str), Some("image"));
    }

    // Non-raster files (including PDF, SVG, Office docs, audio, video, archives, text, code, unknown) -> Attachment::File
    for (path, expected_mime, expected_name) in [
        ("/tmp/diagram.svg", "image/svg+xml", "diagram.svg"),
        ("/tmp/report.pdf", "application/pdf", "report.pdf"),
        (
            "/tmp/spec.docx",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            "spec.docx",
        ),
        (
            "/tmp/budget.xlsx",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            "budget.xlsx",
        ),
        (
            "/tmp/deck.pptx",
            "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            "deck.pptx",
        ),
        ("/tmp/notes.txt", "text/plain", "notes.txt"),
        ("/tmp/readme.md", "text/markdown", "readme.md"),
        ("/tmp/data.csv", "text/csv", "data.csv"),
        ("/tmp/data.tsv", "text/tab-separated-values", "data.tsv"),
        ("/tmp/payload.json", "application/json", "payload.json"),
        ("/tmp/config.yaml", "application/yaml", "config.yaml"),
        ("/tmp/config.yml", "application/yaml", "config.yml"),
        ("/tmp/feed.xml", "application/xml", "feed.xml"),
        ("/tmp/index.html", "text/html", "index.html"),
        ("/tmp/clip.mp3", "audio/mpeg", "clip.mp3"),
        ("/tmp/voice.wav", "audio/wav", "voice.wav"),
        ("/tmp/memo.ogg", "audio/ogg", "memo.ogg"),
        ("/tmp/memo.m4a", "audio/mp4", "memo.m4a"),
        ("/tmp/demo.mp4", "video/mp4", "demo.mp4"),
        ("/tmp/demo.webm", "video/webm", "demo.webm"),
        ("/tmp/demo.mov", "video/quicktime", "demo.mov"),
        ("/tmp/bundle.zip", "application/zip", "bundle.zip"),
        ("/tmp/archive.tar.gz", "application/gzip", "archive.tar.gz"),
        ("/tmp/archive.tar", "application/x-tar", "archive.tar"),
        ("/tmp/lib.rs", "text/x-rust", "lib.rs"),
        ("/tmp/main.py", "text/x-python", "main.py"),
        ("/tmp/app.js", "text/javascript", "app.js"),
        ("/tmp/app.ts", "text/typescript", "app.ts"),
        (
            "/tmp/blob.unknownext",
            "application/octet-stream",
            "blob.unknownext",
        ),
        ("/tmp/README", "application/octet-stream", "README"),
        ("/tmp/.env", "application/octet-stream", ".env"),
    ] {
        assert_eq!(Attachment::guess_media_type(path), expected_mime);
        let att = Attachment::from_path(path, 4096);
        assert!(!att.is_image(), "expected file for {path}");
        assert_eq!(att.path(), path);
        assert_eq!(att.media_type(), expected_mime);
        assert_eq!(att.filename(), expected_name);
        let val = assert_roundtrip(&att);
        assert_eq!(val.get("kind").and_then(Value::as_str), Some("file"));
        assert_eq!(val.get("size_bytes").and_then(Value::as_u64), Some(4096));
    }

    // Verify `#[serde(default)]` on `Attachment::File::size_bytes`.
    let minimal_file: Attachment = serde_json::from_value(json!({
        "kind": "file",
        "path": "/tmp/doc.pdf",
        "filename": "doc.pdf",
        "media_type": "application/pdf"
    }))
    .unwrap();
    assert_eq!(
        minimal_file,
        Attachment::File {
            path: "/tmp/doc.pdf".to_owned(),
            filename: "doc.pdf".to_owned(),
            media_type: "application/pdf".to_owned(),
            size_bytes: 0,
        }
    );

    // Round-trip mixed attachments inside SendMessage & EventPayload::UserMessage.
    let session_id = Uuid::new_v4();
    let delivery_id = Uuid::new_v4();
    let attachments = vec![
        Attachment::from_path("/tmp/shot.png", 1024),
        Attachment::from_path("/tmp/brief.pdf", 8192),
    ];
    assert_client_frame(
        &ClientFrame::SendMessage {
            session_id,
            delivery_id,
            text: "Review these attachments".to_owned(),
            mode: InboxMode::Queue,
            attachments: attachments.clone(),
            untrusted: false,
            origin: None,
        },
        "send_message",
    );
    let ev = EventPayload::UserMessage {
        steered: false,
        delivery_id,
        text: "Review these attachments".to_owned(),
        attachments,
        origin: None,
    };
    let ev_val = assert_roundtrip(&ev);
    assert_eq!(ev_val["attachments"][0]["kind"], json!("image"));
    assert_eq!(ev_val["attachments"][1]["kind"], json!("file"));
    // `steered` is additive: omitted when false, defaulted when absent (older daemons).
    assert!(ev_val.get("steered").is_none());
    let steered: EventPayload = serde_json::from_value(json!({
        "kind": "user_message",
        "delivery_id": delivery_id,
        "text": "also this",
        "steered": true,
    }))
    .unwrap();
    assert!(matches!(
        steered,
        EventPayload::UserMessage { steered: true, .. }
    ));
    let old: EventPayload = serde_json::from_value(json!({
        "kind": "user_message",
        "delivery_id": delivery_id,
        "text": "hi",
    }))
    .unwrap();
    assert!(matches!(
        old,
        EventPayload::UserMessage { steered: false, .. }
    ));
}

#[test]
fn roundtrip_playbook_frames_and_config() {
    let cfg: HespaConfig = serde_json::from_value(json!({
        "theme": "neutral",
        "playbooks": {
            "default_lang": "en",
            "default_bot": "coder",
            "llm": {
                "base_url": "http://127.0.0.1:11434/v1",
                "model": "qwen3-vl",
                "supports_vision": true
            }
        }
    }))
    .unwrap();
    assert_eq!(cfg.playbooks.default_lang, "en");
    assert_eq!(cfg.playbooks.default_bot.as_deref(), Some("coder"));
    let llm = cfg.playbooks.llm.as_ref().unwrap();
    assert_eq!(llm.model, "qwen3-vl");
    assert!(llm.supports_vision);
    assert_eq!(llm.max_frames_per_chapter, DEFAULT_PLAYBOOK_MAX_FRAMES);

    assert_client_frame(&ClientFrame::ListPlaybooks, "list_playbooks");
    assert_client_frame(
        &ClientFrame::InitPlaybook {
            name: "rust".to_owned(),
        },
        "init_playbook",
    );
    assert_client_frame(
        &ClientFrame::SearchPlaybook {
            playbook: "rust".to_owned(),
            query: "async traits".to_owned(),
            limit: 10,
            context: true,
        },
        "search_playbook",
    );
    assert_client_frame(
        &ClientFrame::IngestPlaybookSource {
            playbook: "rust".to_owned(),
            target: "https://example.com/article".to_owned(),
            bot_id: None,
            lang: Some("en".to_owned()),
            vision: Some(true),
            text_only: false,
            max_frames: Some(6),
        },
        "ingest_playbook_source",
    );
    assert_client_frame(
        &ClientFrame::ContributePlaybook {
            playbook: "rust".to_owned(),
            title: "Avoid holding Mutex across await".to_owned(),
            body: "Drop std::sync::MutexGuard before `.await`.".to_owned(),
            tags: vec!["async".to_owned(), "concurrency".to_owned()],
            stack: vec!["Rust 1.89".to_owned(), "Tokio".to_owned()],
            skill_level: Some("intermediate".to_owned()),
        },
        "contribute_playbook",
    );

    assert_server_frame(
        &ServerFrame::PlaybookIngestProgress {
            progress: PlaybookIngestProgress {
                job_id: Uuid::new_v4(),
                playbook: "rust".to_owned(),
                target: "https://example.com/article".to_owned(),
                source_kind: PlaybookSourceKind::WebArticle,
                stage: "observing".to_owned(),
                chapter_current: 1,
                chapter_total: 3,
                message: "Observing section 1/3".to_owned(),
                output_path: None,
            },
        },
        "playbook_ingest_progress",
    );
}

#[test]
fn v04_competitive_upgrade_types_and_frames_roundtrip() {
    let bot_id = Uuid::new_v4();
    let host_id = Uuid::new_v4();
    let item_id = Uuid::new_v4();
    let job_id = Uuid::new_v4();
    let task_id = Uuid::new_v4();

    assert_eq!(
        SandboxMode::from_str_loose("docker"),
        Some(SandboxMode::Docker)
    );
    assert_eq!(
        SandboxMode::from_str_loose("PODMAN"),
        Some(SandboxMode::Podman)
    );
    assert_eq!(SandboxMode::from_str_loose("local"), Some(SandboxMode::Off));
    assert_eq!(SandboxMode::from_str_loose("unknown"), None);

    assert_eq!(
        ChannelKind::from_str_loose("tg"),
        Some(ChannelKind::Telegram)
    );
    assert_eq!(
        ChannelKind::from_str_loose("discord"),
        Some(ChannelKind::Discord)
    );
    assert_eq!(
        ChannelKind::from_str_loose("slack"),
        Some(ChannelKind::Slack)
    );
    assert_eq!(ChannelKind::from_str_loose("irc"), None);

    let sandbox = BotSandboxConfig {
        bot_id,
        mode: SandboxMode::Docker,
        image: Some("hespa-sandbox:latest".to_owned()),
        network_none: true,
    };
    assert_roundtrip(&sandbox);

    let pairing = ChannelPairingCode {
        code: "K7M9P2Q4".to_owned(),
        channel: ChannelKind::Slack,
        external_id: "U01234567".to_owned(),
        display_name: "Alice".to_owned(),
        created_at: sample_ts(),
        expires_at: sample_ts(),
    };
    assert_roundtrip(&pairing);

    let lib_meta = LibraryItemMeta {
        item_id,
        source_url: Some("https://raw.githubusercontent.com/org/repo/main/SKILL.md".to_owned()),
        pinned_sha: Some("deadbeef".to_owned()),
        requires_bins: vec!["gh".to_owned()],
        requires_env: vec!["GITHUB_TOKEN".to_owned()],
        requires_os: vec!["macos".to_owned(), "linux".to_owned()],
        pinned: true,
        archived: false,
        use_count: 7,
        last_used_at: Some(sample_ts()),
        eligible: true,
        missing_requirements: Vec::new(),
    };
    assert_roundtrip(&lib_meta);

    let cfg = HespaConfig {
        slack: Some(SlackConfig {
            bot_token_env: "SLACK_BOT_TOKEN".to_owned(),
            app_token_env: "SLACK_APP_TOKEN".to_owned(),
            allowed_channel_ids: vec!["C12345".to_owned()],
            allowed_user_ids: Vec::new(),
            default_bot: "coder".to_owned(),
            push_postfach: true,
        }),
        secret_cmd: Some("op read {ref}".to_owned()),
        collect_debounce_ms: 1500,
        sandbox_image: Some("ubuntu:24.04".to_owned()),
        engine: EngineSettings {
            native_acp: true,
            env_passthrough: vec!["GH_TOKEN".to_owned()],
            codex: CodexEngineSettings {
                transport: CodexTransport::Exec,
            },
            antigravity: AntigravityEngineSettings {
                isolated_profile: true,
            },
        },
        ..HespaConfig::default()
    };
    assert_roundtrip(&cfg);

    // `[engine.antigravity] isolated_profile` is off by default and omitted when off.
    assert!(!HespaConfig::default().engine.antigravity.isolated_profile);
    let agy: HespaConfig = serde_json::from_value(
        json!({ "engine": { "antigravity": { "isolated_profile": true } } }),
    )
    .unwrap();
    assert!(agy.engine.antigravity.isolated_profile);
    let default_engine = serde_json::to_value(EngineSettings::default()).unwrap();
    assert!(default_engine.get("antigravity").is_none());

    // `[engine.codex] transport` (also accepted as `[engines.codex]`), app-server by default.
    let aliased: HespaConfig =
        serde_json::from_value(json!({ "engines": { "codex": { "transport": "exec" } } })).unwrap();
    assert_eq!(aliased.engine.codex.transport, CodexTransport::Exec);
    let plain: HespaConfig =
        serde_json::from_value(json!({ "engine": { "codex": { "transport": "app-server" } } }))
            .unwrap();
    assert_eq!(plain.engine.codex.transport, CodexTransport::AppServer);
    assert_eq!(
        HespaConfig::default().engine.codex.transport,
        CodexTransport::AppServer
    );

    // ClientFrames
    assert_client_frame(
        &ClientFrame::SetBotSandbox {
            bot_id,
            mode: SandboxMode::Podman,
            image: Some("hespa-sandbox:latest".to_owned()),
            network_none: true,
        },
        "set_bot_sandbox",
    );
    assert_client_frame(&ClientFrame::ListBotSandboxes, "list_bot_sandboxes");
    assert_client_frame(
        &ClientFrame::SetHostAuth {
            host_id,
            auth_token_env: Some("PEER_A_TOKEN".to_owned()),
        },
        "set_host_auth",
    );
    assert_client_frame(&ClientFrame::ListPairingCodes, "list_pairing_codes");
    assert_client_frame(
        &ClientFrame::CreatePairingCode {
            channel: ChannelKind::Telegram,
            external_id: "123456".to_owned(),
            display_name: "Bob".to_owned(),
        },
        "create_pairing_code",
    );
    assert_client_frame(
        &ClientFrame::ApprovePairingCode {
            code: "K7M9P2Q4".to_owned(),
        },
        "approve_pairing_code",
    );
    assert_client_frame(
        &ClientFrame::RejectPairingCode {
            code: "K7M9P2Q4".to_owned(),
        },
        "reject_pairing_code",
    );
    assert_client_frame(
        &ClientFrame::ReportOutboundDeadLetter {
            channel: ChannelKind::Telegram,
            target: "123456".to_owned(),
            bot: Some("default".to_owned()),
            preview: "Build finished".to_owned(),
            error: "HTTP 502".to_owned(),
            attempts: 57,
            first_failed_at: sample_ts(),
        },
        "report_outbound_dead_letter",
    );
    assert_client_frame(
        &ClientFrame::InstallLibrarySkill {
            source_url: "https://example.com/SKILL.md".to_owned(),
            pinned_sha: Some("abcdef1".to_owned()),
        },
        "install_library_skill",
    );
    assert_client_frame(
        &ClientFrame::CurateLibraryItem {
            item_id,
            pinned: Some(true),
            archived: Some(false),
        },
        "curate_library_item",
    );
    assert_client_frame(&ClientFrame::ListLibraryMeta, "list_library_meta");
    assert_client_frame(&ClientFrame::GetJobScratch { job_id }, "get_job_scratch");
    assert_client_frame(
        &ClientFrame::UpdateJobScratch {
            job_id,
            scratch: "last_seen=42".to_owned(),
        },
        "update_job_scratch",
    );
    assert_client_frame(
        &ClientFrame::SetKanbanContract {
            task_id,
            completion_contract: Some("hespa-dev/hespa".to_owned()),
        },
        "set_kanban_contract",
    );
    assert_client_frame(&ClientFrame::ListKanbanContracts, "list_kanban_contracts");

    // ServerFrames
    assert_server_frame(
        &ServerFrame::BotSandboxes {
            sandboxes: vec![sandbox],
        },
        "bot_sandboxes",
    );
    assert_server_frame(
        &ServerFrame::HostAuthUpdated {
            host_id,
            auth_token_env: Some("PEER_A_TOKEN".to_owned()),
        },
        "host_auth_updated",
    );
    assert_server_frame(
        &ServerFrame::PairingCodes {
            codes: vec![pairing],
        },
        "pairing_codes",
    );
    assert_server_frame(
        &ServerFrame::PairingResolved {
            code: "K7M9P2Q4".to_owned(),
            approved: true,
            channel: ChannelKind::Slack,
            external_id: "U01234567".to_owned(),
            persisted: true,
            persist_error: None,
        },
        "pairing_resolved",
    );
    // Frames from older daemons (no persistence fields) still decode.
    let legacy: ServerFrame = serde_json::from_value(serde_json::json!({
        "type": "pairing_resolved",
        "code": "K7M9P2Q4",
        "approved": false,
        "channel": "telegram",
        "external_id": "42",
    }))
    .expect("legacy pairing_resolved");
    assert!(matches!(
        legacy,
        ServerFrame::PairingResolved {
            persisted: false,
            persist_error: None,
            ..
        }
    ));
    assert_server_frame(
        &ServerFrame::LibraryMeta {
            items: vec![lib_meta],
        },
        "library_meta",
    );
    assert_server_frame(
        &ServerFrame::JobScratch {
            job_id,
            scratch: "last_seen=42".to_owned(),
        },
        "job_scratch",
    );
    assert_server_frame(
        &ServerFrame::KanbanContracts {
            contracts: vec![(task_id, "hespa-dev/hespa".to_owned())],
        },
        "kanban_contracts",
    );
}

#[test]
fn antigravity_engine_kind_and_config_roundtrip() {
    assert_eq!(EngineKind::Antigravity.as_str(), "antigravity");
    assert_eq!(EngineKind::Antigravity.display_name(), "Antigravity CLI");
    assert_eq!(
        EngineKind::parse_str("antigravity"),
        EngineKind::Antigravity
    );
    assert_eq!(EngineKind::parse_str("agy"), EngineKind::Antigravity);
    assert_eq!(
        EngineKind::parse_str("antigravity_cli"),
        EngineKind::Antigravity
    );
    let val = assert_roundtrip(&EngineKind::Antigravity);
    assert_eq!(val.as_str(), Some("antigravity"));

    let cfg = HespaConfig::default();
    assert_eq!(cfg.agy_bin, "agy");
    let decoded: HespaConfig = serde_json::from_str("{}").expect("empty config decodes");
    assert_eq!(decoded.agy_bin, "agy");

    let clear = ClientFrame::ClearSession {
        session_id: Uuid::new_v4(),
    };
    let clear_val = assert_roundtrip(&clear);
    assert_eq!(
        clear_val.get("type").and_then(Value::as_str),
        Some("clear_session")
    );

    // UpdateBotSpec.model distinguishes omitted (None), explicit null (Some(None)), and value (Some(Some(_))).
    let omitted: UpdateBotSpec = serde_json::from_str("{}").expect("omitted");
    assert_eq!(omitted.model, None);
    let cleared: UpdateBotSpec = serde_json::from_str(r#"{"model":null}"#).expect("null");
    assert_eq!(cleared.model, Some(None));
    let set: UpdateBotSpec =
        serde_json::from_str(r#"{"model":"gemini-4-neon-high"}"#).expect("set");
    assert_eq!(set.model, Some(Some("gemini-4-neon-high".to_owned())));
    let reencoded = serde_json::to_string(&cleared).expect("serialize");
    assert!(reencoded.contains(r#""model":null"#));
}

#[test]
fn evolution_layer_a_and_b_types_and_frames_roundtrip() {
    let now = Utc::now();
    let bot_id = Uuid::new_v4();
    let session_id = Uuid::new_v4();
    let candidate_id = Uuid::new_v4();
    let campaign_id = Uuid::new_v4();
    let variant_id = Uuid::new_v4();

    let episode = FrictionEpisode {
        id: Uuid::new_v4(),
        bot_id,
        session_id,
        kind: FrictionKind::ToolErrorRecovery,
        fingerprint: "cargo-test::missing-feature".to_owned(),
        tool_name: Some("Bash".to_owned()),
        error_summary: "cargo test failed without --offline".to_owned(),
        recovery_summary: "passed with --offline --locked".to_owned(),
        occurrences: 2,
        mined_at: now,
        consumed: false,
    };
    let candidate = EvolutionCandidate {
        id: candidate_id,
        bot_id,
        parent_candidate_id: None,
        artifact_kind: EvolutionArtifactKind::Skill,
        title: "offline-cargo-verification".to_owned(),
        content: "# Offline Cargo Verification\nUse `--offline --locked`.".to_owned(),
        hypothesis: "Avoids network retry loops in air-gapped workspaces.".to_owned(),
        evidence_summary: "Observed 2 tool_error_recovery episodes.".to_owned(),
        source_session_id: Some(session_id),
        status: EvolutionCandidateStatus::Candidate,
        pareto_status: ParetoStatus::Frontier,
        library_item_id: None,
        promoted_fact_id: None,
        uses: 4,
        clean_turns: 4,
        error_turns: 0,
        avg_retries: 0.0,
        created_at: now,
        updated_at: now,
    };
    let spec = CreateEvolutionCampaignSpec {
        name: "parser-speedup".to_owned(),
        bot_id,
        repo_path: Some("/tmp/repo".to_owned()),
        objective: "Reduce stream parser allocations without regressions.".to_owned(),
        eval_cmd: "cargo test --workspace".to_owned(),
        protected_paths: vec!["tests/".to_owned()],
        max_generations: 6,
    };
    let campaign = EvolutionCampaign {
        id: campaign_id,
        name: spec.name.clone(),
        bot_id,
        repo_path: "/tmp/repo".to_owned(),
        objective: spec.objective.clone(),
        eval_cmd: spec.eval_cmd.clone(),
        protected_paths: spec.protected_paths.clone(),
        max_generations: spec.max_generations,
        current_generation: 1,
        status: EvolutionCampaignStatus::Idle,
        created_at: now,
        updated_at: now,
    };
    let variant = EvolutionVariant {
        id: variant_id,
        campaign_id,
        parent_variant_id: None,
        generation: 1,
        branch_name: "hespa/evo-12345678".to_owned(),
        worktree_path: "/tmp/repo/.hespa-worktrees/evo-12345678".to_owned(),
        commit_sha: Some("deadbeef".to_owned()),
        hypothesis: "Reuse line buffer across NDJSON reads".to_owned(),
        diff_summary: "1 file changed, 12 insertions(+), 6 deletions(-)".to_owned(),
        eval_passed: true,
        score: 0.94,
        duration_ms: 1420,
        pareto_frontier: true,
        cmp_score: 0.94,
        status: EvolutionVariantStatus::Passed,
        eval_output: "ok".to_owned(),
        created_at: now,
    };
    let summary = EvolutionSummary {
        open_episodes: 1,
        pending_candidates: 1,
        active_skills: 0,
        retired_skills: 0,
        campaigns_count: 1,
        passed_variants: 1,
        frontier_variants: 1,
    };

    assert_client_frame(&ClientFrame::ListEvolution, "list_evolution");
    assert_client_frame(
        &ClientFrame::MineFriction {
            bot_id: Some(bot_id),
        },
        "mine_friction",
    );
    assert_client_frame(&ClientFrame::EvolveBot { bot_id }, "evolve_bot");
    assert_client_frame(
        &ClientFrame::PromoteEvolutionCandidate { candidate_id },
        "promote_evolution_candidate",
    );
    assert_client_frame(
        &ClientFrame::RejectEvolutionCandidate { candidate_id },
        "reject_evolution_candidate",
    );
    assert_client_frame(
        &ClientFrame::RollbackEvolutionCandidate { candidate_id },
        "rollback_evolution_candidate",
    );
    assert_client_frame(
        &ClientFrame::CreateEvolutionCampaign { spec },
        "create_evolution_campaign",
    );
    assert_client_frame(
        &ClientFrame::StepEvolutionCampaign { campaign_id },
        "step_evolution_campaign",
    );
    assert_client_frame(
        &ClientFrame::DeleteEvolutionCampaign { campaign_id },
        "delete_evolution_campaign",
    );
    assert_client_frame(
        &ClientFrame::DiscardEvolutionVariant { variant_id },
        "discard_evolution_variant",
    );

    assert_server_frame(
        &ServerFrame::EvolutionSnapshot {
            episodes: vec![episode],
            candidates: vec![candidate.clone()],
            campaigns: vec![campaign],
            variants: vec![variant.clone()],
            summary: summary.clone(),
        },
        "evolution_snapshot",
    );
    assert_server_frame(
        &ServerFrame::EvolutionCandidateUpdated { candidate },
        "evolution_candidate_updated",
    );
    assert_server_frame(
        &ServerFrame::EvolutionVariantUpdated { variant },
        "evolution_variant_updated",
    );
    assert_server_frame(
        &ServerFrame::EvolutionSummaryUpdated { summary },
        "evolution_summary_updated",
    );
}

#[test]
fn routine_actions_delivery_update_and_runs_roundtrip() {
    let now = Utc::now();
    let job_id = Uuid::new_v4();
    let bot_id = Uuid::new_v4();
    let campaign_id = Uuid::new_v4();

    let actions = [
        JobAction::BotPrompt,
        JobAction::EvolveLayerA,
        JobAction::EvolveLayerB { campaign_id },
        JobAction::Backup {
            dest_dir: Some("/tmp/backups".to_owned()),
            keep_last: Some(7),
        },
        JobAction::PlaybookQueue {
            playbook: "rust".to_owned(),
        },
    ];
    for action in actions {
        assert_roundtrip(&action);
    }

    let update_json =
        r#"{"name":"Nightly Evo","active_hours":null,"pre_check_cmd":null,"use_local_tz":true}"#;
    let decoded: UpdateJobSpec = serde_json::from_str(update_json).expect("decode update");
    assert_eq!(decoded.active_hours, Some(None));
    assert_eq!(decoded.pre_check_cmd, Some(None));
    assert_eq!(decoded.use_local_tz, Some(true));

    let run = JobRun {
        id: Uuid::new_v4(),
        job_id,
        bot_id,
        trigger: "manual".to_owned(),
        outcome: JobRunOutcome::Succeeded,
        session_id: Some(Uuid::new_v4()),
        summary: "Mined 2 episodes, proposed 1 skill".to_owned(),
        started_at: now,
        finished_at: Some(now),
        duration_ms: Some(420),
    };

    assert_client_frame(
        &ClientFrame::UpdateJob {
            job_id,
            spec: decoded,
        },
        "update_job",
    );
    assert_client_frame(&ClientFrame::RunJobNow { job_id }, "run_job_now");
    assert_client_frame(
        &ClientFrame::ListJobRuns {
            job_id: Some(job_id),
            limit: 20,
        },
        "list_job_runs",
    );
    assert_server_frame(
        &ServerFrame::JobRuns {
            job_id: Some(job_id),
            runs: vec![run.clone()],
        },
        "job_runs",
    );
    assert_server_frame(&ServerFrame::JobRunUpdated { run }, "job_run_updated");
    assert_client_frame(
        &ClientFrame::ReplyKanbanTask {
            task_id: Uuid::new_v4(),
            message: "Go for step 1, defer step 2".to_owned(),
            resume: true,
        },
        "reply_kanban_task",
    );
}

#[test]
fn self_update_frames_round_trip_with_snake_case_tags() {
    assert_client_frame(&ClientFrame::CheckForUpdate, "check_for_update");
    assert_client_frame(&ClientFrame::ApplyUpdate, "apply_update");
    assert_client_frame(
        &ClientFrame::SetAutoUpdate { enabled: false },
        "set_auto_update",
    );
    assert_client_frame(&ClientFrame::AckUpdateNotes, "ack_update_notes");

    let status = UpdateStatus {
        current_version: "0.4.0".to_owned(),
        latest_version: Some("0.5.0".to_owned()),
        phase: UpdatePhase::WaitingForIdle,
        install_method: InstallMethod::ReadOnly,
        auto_update: true,
        can_self_update: false,
        manual_command: Some("brew upgrade hespa".to_owned()),
        release_notes: Some("## Added\n- things".to_owned()),
        release_url: Some("https://example.invalid/releases/v0.5.0".to_owned()),
        last_checked_at: Some(Utc::now()),
        error: None,
        just_updated: Some(AppliedUpdate {
            from_version: "0.3.0".to_owned(),
            to_version: "0.4.0".to_owned(),
            release_notes: None,
            release_url: None,
        }),
    };
    assert_server_frame(
        &ServerFrame::UpdateStatus {
            status: status.clone(),
        },
        "update_status",
    );
    let json = serde_json::to_value(&status).unwrap();
    assert_eq!(json["phase"], "waiting_for_idle");
    assert_eq!(json["install_method"], "read_only");

    // Old/minimal payloads decode with defaults.
    let minimal: ServerFrame =
        serde_json::from_str(r#"{"type":"update_status","status":{"current_version":"1.0.0"}}"#)
            .unwrap();
    let ServerFrame::UpdateStatus { status } = minimal else {
        panic!("expected update_status");
    };
    assert_eq!(status.phase, UpdatePhase::Idle);
    assert!(status.just_updated.is_none());
}

#[test]
fn hello_features_are_optional_and_omitted_when_empty() {
    let legacy: ClientFrame = serde_json::from_str(
        r#"{"type":"hello","protocol_version":5,"client_name":"old","client_version":"0.4.0"}"#,
    )
    .unwrap();
    let ClientFrame::Hello { features, .. } = &legacy else {
        panic!("expected hello");
    };
    assert!(features.is_empty());
    assert!(!serde_json::to_string(&legacy).unwrap().contains("features"));

    let modern = ClientFrame::Hello {
        protocol_version: PROTOCOL_VERSION,
        client_name: "hespa-tui".to_owned(),
        client_version: "0.4.0".to_owned(),
        features: vec![FEATURE_UPDATE_STATUS.to_owned()],
    };
    let json = serde_json::to_value(&modern).unwrap();
    assert_eq!(json["features"][0], "update_status");
    assert_client_frame(&modern, "hello");
}

#[test]
fn roundtrip_database_backup_frames() {
    assert_client_frame(&ClientFrame::BackupDatabases, "backup_databases");
    assert_server_frame(
        &ServerFrame::DatabasesBackedUp {
            dir: "/data/backups/online-20261209T120000Z".to_owned(),
            files: vec!["hespa.db".to_owned(), "memory.db".to_owned()],
        },
        "databases_backed_up",
    );
}

#[test]
fn context_usage_percent_label_and_compaction_marker() {
    let usage = ContextUsage {
        used_tokens: 84_000,
        window_tokens: 200_000,
    };
    assert_eq!(usage.percent(), Some(42));
    assert_eq!(usage.label().as_deref(), Some("42% (84k/200k)"));
    // Rounds to nearest, clamps above 100, unknown window yields no percentage.
    let rounding = ContextUsage {
        used_tokens: 24_702,
        window_tokens: 400_000,
    };
    assert_eq!(rounding.percent(), Some(6));
    let over = ContextUsage {
        used_tokens: 500,
        window_tokens: 100,
    };
    assert_eq!(over.percent(), Some(100));
    assert_eq!(ContextUsage::default().percent(), None);
    assert_eq!(ContextUsage::default().label(), None);
    assert_eq!(compact_token_count(950), "950");
    assert_eq!(compact_token_count(4_608), "4.6k");
    assert_eq!(compact_token_count(1_000_000), "1.0M");

    assert_eq!(
        context_compacted_label("manual", Some(24_746), Some(4_608)),
        "Context compacted (manual, 25k → 4.6k tokens)"
    );
    assert_eq!(
        context_compacted_label("auto", Some(168_000), None),
        "Context compacted (auto, 168k tokens before)"
    );
    assert_eq!(
        context_compacted_label("", None, None),
        "Context compacted (auto)"
    );

    // Wire shape: ContextUsage is ephemeral, ContextCompacted is durable, and old
    // TurnUsage JSON without `context` still parses.
    let ev = EventPayload::ContextUsage { usage };
    assert!(!ev.is_durable());
    assert_eq!(assert_roundtrip(&ev)["kind"], json!("context_usage"));
    let compacted = EventPayload::ContextCompacted {
        trigger: "auto".to_owned(),
        pre_tokens: Some(1),
        post_tokens: None,
    };
    assert!(compacted.is_durable());
    assert_eq!(
        assert_roundtrip(&compacted)["kind"],
        json!("context_compacted")
    );
    let legacy: TurnUsage = serde_json::from_value(json!({
        "input_tokens": 1, "output_tokens": 2, "cache_read_tokens": 0,
        "cache_creation_tokens": 0, "thinking_tokens": 0, "cost_usd": 0.0, "duration_ms": 5
    }))
    .unwrap();
    assert_eq!(legacy.context, None);
    assert!(
        serde_json::to_value(&legacy)
            .unwrap()
            .get("context")
            .is_none()
    );
}

#[test]
fn quota_stats_and_rate_limits_stay_compatible_with_older_payloads() {
    // Older daemons send no `engines`; older engines/clients no `windows` / `plan`.
    let stats: QuotaStats = serde_json::from_str(
        r#"{"utilization_pct":12.0,"throttle_pct":80.0,"total_cost_usd":0.5,"cache_hit_ratio":0.1,"bot_costs":[]}"#,
    )
    .unwrap();
    assert!(stats.engines.is_empty());
    let info: RateLimitStatus = serde_json::from_str(
        r#"{"status":"allowed","rate_limit_type":"five_hour","utilization":0.5,"resets_at":1}"#,
    )
    .unwrap();
    assert!(info.windows.is_empty() && info.plan.is_none());
    // Empty additions are not serialized, so older clients see the same shape.
    let json = serde_json::to_value(&info).unwrap();
    assert!(json.get("windows").is_none() && json.get("plan").is_none());

    let quota = EngineQuota {
        engine: EngineKind::Codex,
        windows: vec![
            QuotaWindow {
                key: "a".to_owned(),
                used_pct: Some(40.0),
                ..QuotaWindow::default()
            },
            QuotaWindow {
                key: "b".to_owned(),
                limited: true,
                ..QuotaWindow::default()
            },
            QuotaWindow {
                key: "c".to_owned(),
                used_pct: Some(99.0),
                stale: true,
                ..QuotaWindow::default()
            },
        ],
        ..EngineQuota::default()
    };
    assert_eq!(quota.max_used_pct(), Some(100.0));
    let back: EngineQuota = serde_json::from_value(serde_json::to_value(&quota).unwrap()).unwrap();
    assert_eq!(back, quota);
    assert_eq!(
        serde_json::from_str::<ClientFrame>(r#"{"type":"refresh_engine_quotas"}"#).unwrap(),
        ClientFrame::RefreshEngineQuotas
    );
}

#[test]
fn checkpoint_for_message_picks_the_first_checkpoint_at_or_after_it() {
    let cp = |seq: i64| Checkpoint {
        id: Uuid::new_v4(),
        session_id: Uuid::nil(),
        seq,
        git_head: "abc".to_owned(),
        stash_ref: None,
        label: format!("turn {seq}"),
        created_at: sample_ts(),
    };
    let list = vec![cp(12), cp(2), cp(7)];
    assert_eq!(Checkpoint::for_message(&list, 1).map(|c| c.seq), Some(2));
    assert_eq!(Checkpoint::for_message(&list, 7).map(|c| c.seq), Some(7));
    assert_eq!(Checkpoint::for_message(&list, 8).map(|c| c.seq), Some(12));
    assert!(Checkpoint::for_message(&list, 13).is_none());
}

#[test]
fn review_fingerprint_matches_the_web_implementation_and_frames_roundtrip() {
    // Same vectors as `patchFingerprint` in the Web PWA (`lib/diff.test.ts`).
    assert_eq!(review_patch_fingerprint(""), "cbf29ce484222325");
    assert_eq!(review_patch_fingerprint("a"), "af63dc4c8601ec8c");

    let mut draft = ReviewDraft::default();
    assert!(draft.toggle_seen("a.rs", "f1"));
    assert!(draft.is_seen("a.rs", "f1"));
    assert!(!draft.toggle_seen("a.rs", "f1"));
    assert!(draft.is_empty());

    let frame = ClientFrame::SaveReviewDraft {
        session_id: Uuid::nil(),
        draft: ReviewDraft {
            summary: "s".to_owned(),
            ..ReviewDraft::default()
        },
    };
    let json = assert_roundtrip(&frame);
    assert_eq!(json["type"], "save_review_draft");

    // `at_seq` is optional on the wire (older clients omit it).
    let fork: ClientFrame = serde_json::from_value(json!({
        "type": "fork_session",
        "session_id": Uuid::nil(),
        "title": "x",
    }))
    .unwrap();
    assert!(matches!(
        fork,
        ClientFrame::ForkSession { at_seq: None, .. }
    ));
}

#[test]
fn roundtrip_maintenance_frames() {
    assert_client_frame(&ClientFrame::GetMaintenanceStatus, "get_maintenance_status");
    assert_client_frame(
        &ClientFrame::RunMaintenance {
            dry_run: true,
            vacuum: false,
        },
        "run_maintenance",
    );
    // Older clients may omit both flags.
    let parsed: ClientFrame = serde_json::from_str(r#"{"type":"run_maintenance"}"#).unwrap();
    assert_eq!(
        parsed,
        ClientFrame::RunMaintenance {
            dry_run: false,
            vacuum: false,
        }
    );
    let report = MaintenanceReport {
        events_deleted: 42,
        db_bytes_freed: 4096,
        ..MaintenanceReport::default()
    };
    assert_server_frame(
        &ServerFrame::MaintenanceStatus {
            status: MaintenanceStatus {
                last_run: Some(report.clone()),
                report: Some(report),
                db_size_bytes: 1 << 20,
                ..MaintenanceStatus::default()
            },
        },
        "maintenance_status",
    );
    // `[retention]` and `[log]` are optional sections with defaults.
    let cfg: HespaConfig =
        toml::from_str("[retention]\naudit_days = 0\n\n[log]\nformat = \"json\"\n").unwrap();
    assert_eq!(cfg.retention.audit_days, 0);
    assert_eq!(cfg.retention.archived_history_days, 0);
    assert_eq!(cfg.log.format, LogFormat::Json);
    assert_eq!(cfg.log.keep, 5);
}
