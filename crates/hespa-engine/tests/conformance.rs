//! Hespa Engine Conformance & Prompt Surface Budget Test Suite.
//!
//! Verifies engine trait lifecycle invariants, untouched Claude Code CLI
//! argument construction, parser resilience against Claude Code 2.1.336 and
//! 2.1.340 wire frames (subagents, background tasks, self-started turns), version-pin compatibility checks, and prompt surface budgets.

use std::path::PathBuf;
use std::time::Duration;

use base64::Engine as _;
use hespa_engine::claude::parser::parse_stream_line;
use hespa_engine::claude::stream::StreamParser;
use hespa_engine::claude::{
    ClaudeEngineFactory, MAX_APPEND_SYSTEM_PROMPT_BYTES, TERMINAL_MCP_TOOLS,
    build_user_message_frame, default_append_system_prompt, model_matches,
};
use hespa_engine::codex::{CodexEngineFactory, parse_codex_jsonl_line};
use hespa_engine::gemini::{
    GeminiEngineFactory, parse_gemini_jsonl_line, sync_gemini_mcp_settings,
};
use hespa_engine::pin::{recommended_pinned_version, verify_claude_compatibility};
use hespa_engine::replay::ReplayEngineFactory;
use hespa_engine::router::MultiEngineFactory;
use hespa_engine::sandbox::{
    DEFAULT_SANDBOX_IMAGE, build_container_args, build_container_command_with_runtime,
};
use hespa_engine::{EngineCapabilities, EngineError, EngineFactory, LaunchConfig};
use hespa_proto::{
    Attachment, AuthMode, BackgroundTaskInfo, EngineKind, EventPayload, PermissionBehavior,
    PermissionMode, ReasoningEffort, SandboxMode, TaskListStatus, TaskUsage,
};
use serde_json::json;
use uuid::Uuid;

fn sample_launch_config(sid: Uuid, resume: bool) -> LaunchConfig {
    LaunchConfig {
        acp: None,
        extra_env: Vec::new(),
        engine: EngineKind::ClaudeCode,
        engine_session_id: sid,
        resume,
        fork_from_session_id: None,
        workspace_path: PathBuf::from("/tmp/hespa-conformance"),
        model: Some("opus".to_owned()),
        effort: ReasoningEffort::Default,
        auth_mode: AuthMode::Subscription,
        permissions: PermissionMode::Manual,
        mcp_config_path: Some(PathBuf::from("/tmp/hespa-conformance/mcp.json")),
        append_system_prompt: Some(default_append_system_prompt("nova", "main")),
        sandbox: SandboxMode::Off,
        sandbox_image: None,
        sandbox_network_none: false,
        session_name: None,
        state_dir: None,
        extra_mcp_servers: Default::default(),
        antigravity_profile_dir: None,
    }
}

#[tokio::test]
async fn replay_engine_conformance_golden_2_1_336_turn() {
    let factory = ReplayEngineFactory::builtin_fixture();

    let health = factory.check_health().await.unwrap();
    assert!(health.logged_in);
    assert!(health.version.starts_with(recommended_pinned_version()));

    let sid = Uuid::new_v4();
    let (handle, mut rx) = factory
        .spawn(sample_launch_config(sid, false))
        .await
        .unwrap();

    assert_eq!(
        handle.capabilities(),
        EngineCapabilities {
            supports_streaming: true,
            supports_resume: true,
            supports_interrupt: true,
            supports_interactive_permissions: true,
        }
    );

    handle
        .send_user_message(Uuid::new_v4(), "Run echo ok and write note.txt")
        .await
        .unwrap();

    let mut events = Vec::new();
    let collect = tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(ev) = rx.recv().await {
            let done = matches!(ev, EventPayload::TurnComplete { .. });
            events.push(ev);
            if done {
                break;
            }
        }
    })
    .await;
    assert!(
        collect.is_ok(),
        "timed out waiting for TurnComplete from replay fixture"
    );

    // Verify every required normalized event kind is emitted in logical order.
    let idx_init = events
        .iter()
        .position(|e| {
            matches!(
                e,
                EventPayload::SessionInit {
                    model,
                    claude_code_version,
                    tools,
                    ..
                } if model == "claude-opus-5-5"
                    && claude_code_version == "2.1.336"
                    && tools.iter().any(|t| t == "Bash")
            )
        })
        .expect("missing SessionInit");

    let idx_thinking = events
        .iter()
        .position(|e| {
            matches!(
                e,
                EventPayload::AssistantThinking { text, duration_ms }
                    if !text.is_empty() && *duration_ms == Some(180)
            )
        })
        .expect("missing AssistantThinking");

    let idx_tool_call = events
        .iter()
        .position(|e| {
            matches!(
                e,
                EventPayload::ToolCall {
                    tool_use_id,
                    tool_name,
                    ..
                } if tool_use_id == "toolu_01" && tool_name == "Bash"
            )
        })
        .expect("missing ToolCall");

    let idx_tool_result = events
        .iter()
        .position(|e| {
            matches!(
                e,
                EventPayload::ToolResult {
                    tool_use_id,
                    content,
                    is_error: false,
                } if tool_use_id == "toolu_01" && content == "ok"
            )
        })
        .expect("missing ToolResult");

    let idx_perm = events
        .iter()
        .position(|e| {
            matches!(
                e,
                EventPayload::PermissionRequest {
                    request_id,
                    tool_name,
                    ..
                } if request_id == "perm_req_01" && tool_name == "Write"
            )
        })
        .expect("missing PermissionRequest");

    let idx_rate_limit = events
        .iter()
        .position(|e| {
            matches!(
                e,
                EventPayload::RateLimit { info }
                    if info.status == "allowed" && info.utilization == Some(0.01)
            )
        })
        .expect("missing RateLimit");

    let idx_delta = events
        .iter()
        .position(|e| matches!(e, EventPayload::TextDelta { text } if text == "Done: "))
        .expect("missing TextDelta");

    let idx_assistant_text = events
        .iter()
        .position(|e| {
            matches!(
                e,
                EventPayload::AssistantText {
                    text,
                    thinking_duration_ms: Some(340),
                } if text == "Done: ok"
            )
        })
        .expect("missing AssistantText");

    let idx_complete = events
        .iter()
        .position(|e| {
            matches!(
                e,
                EventPayload::TurnComplete {
                    usage,
                    is_error: false,
                    result_text: Some(text),
                } if text == "Done: ok"
                    && usage.input_tokens == 10
                    && usage.output_tokens == 42
                    && usage.thinking_tokens == 18
                    && usage.duration_ms == 1420
            )
        })
        .expect("missing TurnComplete");

    assert!(idx_init < idx_thinking);
    assert!(idx_thinking < idx_tool_call);
    assert!(idx_tool_call < idx_tool_result);
    assert!(idx_tool_result < idx_perm);
    assert!(idx_perm < idx_rate_limit);
    assert!(idx_rate_limit < idx_delta);
    assert!(idx_delta < idx_assistant_text);
    assert!(idx_assistant_text < idx_complete);

    // Control methods and shutdown semantics.
    handle
        .respond_permission(
            "perm_req_01",
            PermissionBehavior::AllowOnce,
            json!({"file_path": "/tmp/hespa-fixture/note.txt"}),
        )
        .await
        .unwrap();
    handle.interrupt().await.unwrap();
    handle.stop().await.unwrap();

    let post_stop = handle.send_user_message(Uuid::new_v4(), "after stop").await;
    assert!(matches!(post_stop, Err(EngineError::StdinClosed)));
}

#[test]
fn claude_build_args_invariants_for_new_and_resumed_sessions() {
    let sid = Uuid::new_v4();
    let sid_str = sid.to_string();

    for resume in [false, true] {
        let cfg = sample_launch_config(sid, resume);
        let args = ClaudeEngineFactory::build_args(&cfg);

        // Forbidden flags that would lobotomize or override native Claude Code.
        for forbidden in [
            "--system-prompt",
            "--strict-mcp-config",
            "--tools",
            "--bare",
        ] {
            assert!(
                !args
                    .iter()
                    .any(|a| a == forbidden || a.starts_with(&format!("{forbidden}="))),
                "forbidden flag `{forbidden}` appeared in args: {args:?}"
            );
        }

        // Mandatory untouched-CLI stream-json flags.
        assert!(args.iter().any(|a| a == "-p"));
        assert!(args.iter().any(|a| a == "--verbose"));
        assert!(args.iter().any(|a| a == "--include-partial-messages"));
        assert!(args.iter().any(|a| a == "--replay-user-messages"));
        assert!(
            args.windows(2)
                .any(|w| w == ["--input-format", "stream-json"])
        );
        assert!(
            args.windows(2)
                .any(|w| w == ["--output-format", "stream-json"])
        );
        assert!(
            args.windows(2)
                .any(|w| w == ["--setting-sources", "project,local"])
        );
        assert!(
            args.windows(2)
                .any(|w| w == ["--permission-prompt-tool", "stdio"])
        );
        assert!(
            args.windows(2)
                .any(|w| w == ["--permission-mode", "manual"])
        );

        // Session ID vs resume switch.
        if resume {
            assert!(args.windows(2).any(|w| w == ["--resume", sid_str.as_str()]));
            assert!(!args.iter().any(|a| a == "--session-id"));
        } else {
            assert!(
                args.windows(2)
                    .any(|w| w == ["--session-id", sid_str.as_str()])
            );
            assert!(!args.iter().any(|a| a == "--resume"));
        }

        // Optional forwarded arguments.
        assert!(
            args.windows(2)
                .any(|w| w == ["--mcp-config", "/tmp/hespa-conformance/mcp.json"])
        );
        assert!(args.windows(2).any(|w| w == ["--model", "opus"]));
        let expected_note = default_append_system_prompt("nova", "main");
        assert!(
            args.windows(2)
                .any(|w| w == ["--append-system-prompt", expected_note.as_str()])
        );
    }

    // Blank / None optional fields are cleanly omitted.
    let minimal = LaunchConfig {
        acp: None,
        extra_env: Vec::new(),
        engine: EngineKind::ClaudeCode,
        engine_session_id: sid,
        resume: false,
        fork_from_session_id: None,
        workspace_path: PathBuf::from("/tmp/minimal"),
        model: Some("   ".to_owned()),
        effort: ReasoningEffort::Default,
        auth_mode: AuthMode::Subscription,
        permissions: PermissionMode::BypassPermissions,
        mcp_config_path: None,
        append_system_prompt: Some(" \n\t ".to_owned()),
        sandbox: SandboxMode::Off,
        sandbox_image: None,
        sandbox_network_none: false,
        session_name: None,
        state_dir: None,
        extra_mcp_servers: Default::default(),
        antigravity_profile_dir: None,
    };
    let min_args = ClaudeEngineFactory::build_args(&minimal);
    assert!(!min_args.iter().any(|a| a == "--model"));
    assert!(!min_args.iter().any(|a| a == "--mcp-config"));
    assert!(!min_args.iter().any(|a| a == "--append-system-prompt"));
    assert!(
        min_args
            .windows(2)
            .any(|w| w == ["--permission-mode", "bypassPermissions"])
    );
}

#[test]
fn model_matching_handles_aliases_case_exact_and_mismatch() {
    // Aliases
    assert!(model_matches("opus", "claude-opus-5-5"));
    assert!(model_matches("sonnet", "claude-sonnet-4-6"));
    assert!(model_matches("haiku", "claude-haiku-4-5"));

    // Exact match
    assert!(model_matches("claude-opus-5-5", "claude-opus-5-5"));

    // Case insensitivity & surrounding whitespace
    assert!(model_matches("OPUS", "claude-opus-5-5"));
    assert!(model_matches("  Claude-Opus-5-5  ", "CLAUDE-OPUS-5-5"));
    assert!(model_matches("", "claude-opus-5-5"));
    assert!(model_matches("   ", "claude-sonnet-4-6"));

    // Rejects wrong model family or missing reported model
    assert!(!model_matches("sonnet", "claude-opus-5-5"));
    assert!(!model_matches("haiku", "claude-opus-5-5"));
    assert!(!model_matches("opus", "claude-sonnet-4-6"));
    assert!(!model_matches("claude-sonnet-4-6", "claude-opus-5-5"));
    assert!(!model_matches("opus", ""));
}

#[test]
fn parser_handles_malformed_unknown_and_hardened_events_without_panicking() {
    // Malformed JSON returns Err without panicking.
    assert!(parse_stream_line("{not valid json").is_err());
    assert!(parse_stream_line("{\"type\":\"assistant\"").is_err());

    // Blank / whitespace lines produce empty events.
    assert!(parse_stream_line("").unwrap().is_empty());
    assert!(parse_stream_line("   \t\n").unwrap().is_empty());

    // Valid JSON with unknown or missing structure degrades safely to empty Vec.
    for harmless in [
        "null",
        "42",
        "\"raw string\"",
        "[]",
        "{}",
        r#"{"type":"future_telemetry_event","payload":{"x":1}}"#,
        r#"{"type":"system","subtype":"unknown_future_subtype"}"#,
        r#"{"type":"stream_event","event":{"type":"message_start"}}"#,
        r#"{"type":"control_request","request":{"subtype":"unknown"}}"#,
        r#"{"type":"assistant","message":{"content":[{"type":"thinking","thinking":""},{"type":"text","text":""}]}}"#,
    ] {
        assert!(
            parse_stream_line(harmless).unwrap().is_empty(),
            "expected empty events for `{harmless}`"
        );
    }

    // Assistant message with thinking + text + tool_use emits all three in order.
    let mixed = r#"{"type":"assistant","thinking_duration_ms":210,"message":{"content":[{"type":"thinking","thinking":"Plan step 1"},{"type":"text","text":"Working on it"},{"type":"tool_use","id":"toolu_99","name":"Read","input":{"file_path":"Cargo.toml"}}]}}"#;
    let mixed_events = parse_stream_line(mixed).unwrap();
    assert_eq!(mixed_events.len(), 3);
    assert!(matches!(
        &mixed_events[0],
        EventPayload::AssistantThinking { text, duration_ms: Some(210) } if text == "Plan step 1"
    ));
    assert!(matches!(
        &mixed_events[1],
        EventPayload::AssistantText { text, thinking_duration_ms: Some(210) } if text == "Working on it"
    ));
    assert!(matches!(
        &mixed_events[2],
        EventPayload::ToolCall { tool_use_id, tool_name, .. }
            if tool_use_id == "toolu_99" && tool_name == "Read"
    ));

    // system/task_started -> structured TaskStarted (no legacy SystemNotice)
    let task_started = r#"{"type":"system","subtype":"task_started","task_id":"task_7","task_type":"local_bash","description":"cargo test"}"#;
    assert_eq!(
        parse_stream_line(task_started).unwrap(),
        vec![EventPayload::TaskStarted {
            task_id: "task_7".to_owned(),
            tool_use_id: None,
            task_type: "local_bash".to_owned(),
            description: "cargo test".to_owned(),
            subagent_type: None,
            is_backgrounded: false,
        }]
    );

    // system/background_tasks_changed supports snake_case, camelCase, and arrays
    let bg_count = r#"{"type":"system","subtype":"background_tasks_changed","activeCount":3}"#;
    assert_eq!(
        parse_stream_line(bg_count).unwrap(),
        vec![EventPayload::BackgroundTasksChanged {
            active_count: 3,
            tasks: Vec::new()
        }]
    );
    let bg_tasks =
        r#"{"type":"system","subtype":"background_tasks_changed","tasks":[{"id":"a"},{"id":"b"}]}"#;
    assert_eq!(
        parse_stream_line(bg_tasks).unwrap(),
        vec![EventPayload::BackgroundTasksChanged {
            active_count: 2,
            tasks: ["a", "b"]
                .into_iter()
                .map(|id| BackgroundTaskInfo {
                    task_id: id.to_owned(),
                    task_type: "unknown".to_owned(),
                    description: String::new(),
                    subagent_type: None,
                    start_time_ms: None,
                })
                .collect()
        }]
    );

    // result error subtypes preserve error text cleanly
    let err_with_result = r#"{"type":"result","subtype":"error_during_execution","is_error":true,"result":"Subprocess aborted","duration_ms":50}"#;
    assert!(matches!(
        parse_stream_line(err_with_result).unwrap().as_slice(),
        [EventPayload::TurnComplete {
            is_error: true,
            result_text: Some(msg),
            ..
        }] if msg == "Subprocess aborted"
    ));

    let err_with_errors_array = r#"{"type":"result","subtype":"error_max_turns","is_error":true,"errors":["Reached max turns (10)","Stopped cleanly"],"duration_ms":80}"#;
    assert!(matches!(
        parse_stream_line(err_with_errors_array).unwrap().as_slice(),
        [EventPayload::TurnComplete {
            is_error: true,
            result_text: Some(msg),
            ..
        }] if msg == "Reached max turns (10); Stopped cleanly"
    ));

    let err_subtype_only = r#"{"type":"result","subtype":"error_max_budget_usd","is_error":false}"#;
    assert!(matches!(
        parse_stream_line(err_subtype_only).unwrap().as_slice(),
        [EventPayload::TurnComplete {
            is_error: true,
            result_text: Some(msg),
            ..
        }] if msg == "error_max_budget_usd"
    ));
}

#[test]
fn prompt_surface_budget_stays_tiny_and_deterministic() {
    // Terminal MCP tools list must remain tiny, whitespace-free, and exact.
    assert_eq!(TERMINAL_MCP_TOOLS, "nothing_to_do,thread_done");
    assert!(TERMINAL_MCP_TOOLS.len() <= 64);
    assert!(!TERMINAL_MCP_TOOLS.chars().any(char::is_whitespace));
    let tools: Vec<&str> = TERMINAL_MCP_TOOLS.split(',').collect();
    assert!(tools.len() <= 4);
    for tool in tools {
        assert!(!tool.is_empty());
        assert!(
            tool.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'),
            "unexpected character in terminal MCP tool `{tool}`"
        );
    }

    // Default append-system-prompt harness note must stay tiny, single-line, and deterministic.
    let note_a = default_append_system_prompt("nova", "main");
    let note_b = default_append_system_prompt("nova", "main");
    assert_eq!(note_a, note_b);
    assert!(!note_a.is_empty());
    assert!(!note_a.contains('\n'));
    assert!(
        note_a.len() <= MAX_APPEND_SYSTEM_PROMPT_BYTES,
        "default append note exceeded budget: {} > {}",
        note_a.len(),
        MAX_APPEND_SYSTEM_PROMPT_BYTES
    );
}

#[cfg(unix)]
#[tokio::test]
async fn verify_claude_compatibility_checks_version_help_and_auth_status() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();

    // 1. Fully compatible fake binary
    let good_bin = tmp.path().join("fake-claude-ok");
    std::fs::write(
        &good_bin,
        r#"#!/bin/sh
case "$1" in
  --version)
    echo "2.1.336 (Claude Code)"
    ;;
  --help)
    echo "Options: --input-format --output-format --include-partial-messages --setting-sources --permission-prompt-tool --mcp-config --resume --session-id"
    ;;
  auth)
    echo '{"loggedIn":true,"authMethod":"claude.ai","subscriptionType":"max"}'
    ;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(&good_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    let report = verify_claude_compatibility(
        &good_bin.to_string_lossy(),
        Some(recommended_pinned_version()),
    )
    .await
    .unwrap();
    assert_eq!(report.detected_version, "2.1.336 (Claude Code)");
    assert_eq!(report.pinned_version.as_deref(), Some("2.1.336"));
    assert!(report.version_ok);
    assert!(report.stream_json_supported);
    assert!(report.logged_in);
    assert_eq!(report.auth_method.as_deref(), Some("claude.ai"));
    assert_eq!(report.subscription_type.as_deref(), Some("max"));
    assert!(report.warnings.is_empty());

    // 2. Version mismatch + missing flags + logged out
    let degraded_bin = tmp.path().join("fake-claude-degraded");
    std::fs::write(
        &degraded_bin,
        r#"#!/bin/sh
case "$1" in
  --version)
    echo "2.0.0 (Claude Code)"
    ;;
  --help)
    echo "Options: --input-format --output-format"
    ;;
  auth)
    echo '{"loggedIn":false}'
    exit 1
    ;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(&degraded_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    let degraded = verify_claude_compatibility(&degraded_bin.to_string_lossy(), Some("2.1.336"))
        .await
        .unwrap();
    assert!(!degraded.version_ok);
    assert!(!degraded.stream_json_supported);
    assert!(!degraded.logged_in);
    assert!(degraded.warnings.len() >= 3);

    // 3. Missing binary surfaces EngineError::Spawn
    let missing_bin = tmp.path().join("does-not-exist-claude");
    let err = verify_claude_compatibility(&missing_bin.to_string_lossy(), None).await;
    assert!(matches!(err, Err(EngineError::Spawn { .. })));
}

#[tokio::test]
async fn claude_fork_session_args_and_multimodal_image_encoding() {
    let sid = Uuid::new_v4();
    let parent_id = Uuid::new_v4();

    // Fresh fork passes `--fork-session --resume <parent_id>` and pins the new
    // session to `--session-id <sid>` so later `--resume <sid>` finds the fork.
    let mut fork_cfg = sample_launch_config(sid, false);
    fork_cfg.fork_from_session_id = Some(parent_id);
    let fork_args = ClaudeEngineFactory::build_args(&fork_cfg);
    assert!(
        fork_args
            .windows(3)
            .any(|w| { w == ["--fork-session", "--resume", parent_id.to_string().as_str()] })
    );
    assert!(
        fork_args
            .windows(2)
            .any(|w| w == ["--session-id", sid.to_string().as_str()])
    );
    assert_eq!(fork_args.iter().filter(|a| *a == "--session-id").count(), 1);

    // Once resumed, `--resume <sid>` takes precedence over `fork_from_session_id`.
    let mut resumed_fork_cfg = sample_launch_config(sid, true);
    resumed_fork_cfg.fork_from_session_id = Some(parent_id);
    let resumed_args = ClaudeEngineFactory::build_args(&resumed_fork_cfg);
    assert!(
        resumed_args
            .windows(2)
            .any(|w| w == ["--resume", sid.to_string().as_str()])
    );
    assert!(!resumed_args.iter().any(|a| a == "--fork-session"));

    // Multimodal image frame encoding + plain text fallback.
    let delivery_id = Uuid::new_v4();
    let plain = build_user_message_frame(sid, delivery_id, "plain prompt", &[])
        .await
        .unwrap();
    assert_eq!(plain["type"], "user");
    assert_eq!(plain["message"]["content"], json!("plain prompt"));

    let tmp = tempfile::tempdir().unwrap();
    let img_path = tmp.path().join("diagram.png");
    let bytes = b"fake-png-bytes-for-conformance";
    std::fs::write(&img_path, bytes).unwrap();

    let frame = build_user_message_frame(
        sid,
        delivery_id,
        "describe this",
        &[Attachment::Image {
            path: img_path.to_string_lossy().into_owned(),
            media_type: "image/png".to_owned(),
        }],
    )
    .await
    .unwrap();

    let blocks = frame["message"]["content"].as_array().unwrap();
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks[0]["type"], "image");
    assert_eq!(blocks[0]["source"]["type"], "base64");
    assert_eq!(blocks[0]["source"]["media_type"], "image/png");
    assert_eq!(
        blocks[0]["source"]["data"],
        base64::engine::general_purpose::STANDARD.encode(bytes)
    );
    assert_eq!(blocks[1]["type"], "text");
    assert_eq!(blocks[1]["text"], "describe this");
}

#[test]
fn codex_jsonl_fixture_parsing_and_arg_construction() {
    let fixture = [
        r#"{"type":"thread.started","thread_id":"0199a213-81c0-7800-8aa1-bbab2a035a53"}"#,
        r#"{"type":"turn.started"}"#,
        r#"{"type":"item.completed","item":{"id":"item_0","type":"reasoning","text":"Inspecting repository"}}"#,
        r#"{"type":"item.started","item":{"id":"item_1","type":"command_execution","command":"ls -la","status":"in_progress"}}"#,
        r#"{"type":"item.completed","item":{"id":"item_1","type":"command_execution","command":"ls -la","aggregated_output":"Cargo.toml\nsrc","exit_code":0,"status":"completed"}}"#,
        r#"{"type":"item.completed","item":{"id":"item_2","type":"agent_message","text":"Repository looks healthy."}}"#,
        r#"{"type":"turn.completed","usage":{"input_tokens":500,"cached_input_tokens":200,"output_tokens":75}}"#,
        r#"{"type":"error","message":"transient warning"}"#,
    ];

    let mut captured_tid = None;
    let mut events = Vec::new();
    for line in fixture {
        let (tid, evs) = parse_codex_jsonl_line(line);
        if tid.is_some() {
            captured_tid = tid;
        }
        events.extend(evs);
    }

    assert_eq!(
        captured_tid.as_deref(),
        Some("0199a213-81c0-7800-8aa1-bbab2a035a53")
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, EventPayload::SessionInit { .. }))
    );
    assert!(events.iter().any(
        |e| matches!(e, EventPayload::AssistantThinking { text, .. } if text == "Inspecting repository")
    ));
    assert!(events.iter().any(|e| matches!(
        e,
        EventPayload::ToolCall { tool_use_id, tool_name, .. }
            if tool_use_id == "item_1" && tool_name == "command_execution"
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        EventPayload::ToolResult { tool_use_id, content, is_error: false }
            if tool_use_id == "item_1" && content.contains("Cargo.toml")
    )));
    assert!(events.iter().any(
        |e| matches!(e, EventPayload::AssistantText { text, .. } if text == "Repository looks healthy.")
    ));
    assert!(events.iter().any(|e| matches!(
        e,
        EventPayload::TurnComplete { usage, is_error: false, .. }
            if usage.input_tokens == 500
                && usage.cache_read_tokens == 200
                && usage.output_tokens == 75
    )));
    assert!(
        events.iter().any(
            |e| matches!(e, EventPayload::Error { message } if message == "transient warning")
        )
    );

    // Verify first-turn and follow-up resume args.
    let cfg = LaunchConfig {
        acp: None,
        extra_env: Vec::new(),
        engine: EngineKind::Codex,
        engine_session_id: Uuid::new_v4(),
        resume: false,
        fork_from_session_id: None,
        workspace_path: PathBuf::from("/tmp/codex-repo"),
        model: Some("gpt-5-codex".to_owned()),
        effort: ReasoningEffort::Default,
        auth_mode: AuthMode::Subscription,
        permissions: PermissionMode::BypassPermissions,
        mcp_config_path: None,
        append_system_prompt: None,
        sandbox: SandboxMode::Off,
        sandbox_image: None,
        sandbox_network_none: false,
        session_name: None,
        state_dir: None,
        extra_mcp_servers: Default::default(),
        antigravity_profile_dir: None,
    };
    let atts = vec![Attachment::Image {
        path: "/tmp/ui.png".to_owned(),
        media_type: "image/png".to_owned(),
    }];
    let turn1 = CodexEngineFactory::build_args(&cfg, None, &atts);
    assert_eq!(turn1[0], "exec");
    assert!(turn1.windows(2).any(|w| w == ["-C", "/tmp/codex-repo"]));
    assert!(turn1.windows(2).any(|w| w == ["--model", "gpt-5-codex"]));
    assert!(
        turn1
            .iter()
            .any(|a| a == "--dangerously-bypass-approvals-and-sandbox")
    );
    assert!(turn1.windows(2).any(|w| w == ["-i", "/tmp/ui.png"]));
    assert_eq!(turn1.last().map(String::as_str), Some("-"));

    let turn2 =
        CodexEngineFactory::build_args(&cfg, Some("0199a213-81c0-7800-8aa1-bbab2a035a53"), &[]);
    assert_eq!(&turn2[0..3], &["exec", "resume", "--json"]);
    assert_eq!(
        &turn2[turn2.len() - 2..],
        &[
            "0199a213-81c0-7800-8aa1-bbab2a035a53".to_owned(),
            "-".to_owned()
        ]
    );
}

#[test]
fn gemini_jsonl_fixture_parsing_and_arg_construction() {
    let fixture = [
        r#"{"type":"init","session_id":"gem_sess_99","model":"gemini-2.5-pro"}"#,
        r#"{"type":"message","role":"user","content":"Check tests"}"#,
        r#"{"type":"message","role":"assistant","content":"Running ","delta":true}"#,
        r#"{"type":"tool_use","tool_id":"t_1","tool_name":"run_shell_command","parameters":{"command":"cargo test"}}"#,
        r#"{"type":"tool_result","tool_id":"t_1","status":"success","output":"test result: ok."}"#,
        r#"{"type":"message","role":"assistant","content":"Running checks complete."}"#,
        r#"{"type":"result","status":"success","stats":{"input_tokens":310,"output_tokens":45,"cached":100,"duration_ms":880}}"#,
    ];

    let mut events = Vec::new();
    for line in fixture {
        events.extend(parse_gemini_jsonl_line(line));
    }

    assert!(events.iter().any(
        |e| matches!(e, EventPayload::SessionInit { model, .. } if model == "gemini-2.5-pro")
    ));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, EventPayload::TextDelta { text } if text == "Running "))
    );
    assert!(events.iter().any(|e| matches!(
        e,
        EventPayload::ToolCall { tool_use_id, tool_name, .. }
            if tool_use_id == "t_1" && tool_name == "run_shell_command"
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        EventPayload::ToolResult { tool_use_id, content, is_error: false }
            if tool_use_id == "t_1" && content == "test result: ok."
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        EventPayload::AssistantText { text, .. } if text == "Running checks complete."
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        EventPayload::TurnComplete { usage, is_error: false, .. }
            if usage.input_tokens == 310
                && usage.output_tokens == 45
                && usage.cache_read_tokens == 100
                && usage.duration_ms == 880
    )));

    let cfg = LaunchConfig {
        acp: None,
        extra_env: Vec::new(),
        engine: EngineKind::Gemini,
        engine_session_id: Uuid::new_v4(),
        resume: false,
        fork_from_session_id: None,
        workspace_path: PathBuf::from("/tmp/gemini-repo"),
        model: Some("gemini-2.5-pro".to_owned()),
        effort: ReasoningEffort::Default,
        auth_mode: AuthMode::Subscription,
        permissions: PermissionMode::BypassPermissions,
        mcp_config_path: None,
        append_system_prompt: None,
        sandbox: SandboxMode::Off,
        sandbox_image: None,
        sandbox_network_none: false,
        session_name: None,
        state_dir: None,
        extra_mcp_servers: Default::default(),
        antigravity_profile_dir: None,
    };
    let args = GeminiEngineFactory::build_args(&cfg, Some("gem_sess_99"));
    assert_eq!(&args[0..3], &["-p", "--output-format", "stream-json"]);
    assert!(args.windows(2).any(|w| w == ["--model", "gemini-2.5-pro"]));
    assert!(args.windows(2).any(|w| w == ["--resume", "gem_sess_99"]));
    assert!(args.iter().any(|a| a == "--yolo"));
}

#[cfg(unix)]
#[tokio::test]
async fn multi_engine_factory_routes_codex_and_gemini_multi_turn_resume() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().to_path_buf();

    // Fake codex binary that verifies turn 1 (`exec`) and turn 2 (`exec resume ... <tid> -`).
    let fake_codex = tmp.path().join("fake-codex");
    std::fs::write(
        &fake_codex,
        r#"#!/bin/sh
# No app-server support: Hespa falls back to `codex exec --json`.
[ "$1" = "app-server" ] && exit 2
cat >/dev/null
if [ "$1" = "exec" ] && [ "$2" = "resume" ]; then
  echo '{"type":"item.completed","item":{"id":"m2","type":"agent_message","text":"resumed-ok"}}'
  echo '{"type":"turn.completed","usage":{"input_tokens":5,"output_tokens":2}}'
else
  echo '{"type":"thread.started","thread_id":"codex_tid_77"}'
  echo '{"type":"item.completed","item":{"id":"m1","type":"agent_message","text":"turn1-ok"}}'
  echo '{"type":"turn.completed","usage":{"input_tokens":3,"output_tokens":1}}'
fi
"#,
    )
    .unwrap();
    std::fs::set_permissions(&fake_codex, std::fs::Permissions::from_mode(0o755)).unwrap();

    // Fake gemini binary that verifies turn 1 and turn 2 (`--resume gem_sid_88`).
    let fake_gemini = tmp.path().join("fake-gemini");
    std::fs::write(
        &fake_gemini,
        r#"#!/bin/sh
cat >/dev/null
case "$*" in
  *"--resume gem_sid_88"*)
    echo '{"type":"message","role":"assistant","content":"gemini-resumed"}'
    echo '{"type":"result","status":"success","stats":{"input_tokens":4,"output_tokens":2}}'
    ;;
  *)
    echo '{"type":"init","session_id":"gem_sid_88","model":"gemini-2.5-pro"}'
    echo '{"type":"message","role":"assistant","content":"gemini-turn1"}'
    echo '{"type":"result","status":"success","stats":{"input_tokens":2,"output_tokens":1}}'
    ;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(&fake_gemini, std::fs::Permissions::from_mode(0o755)).unwrap();

    // Fake agy binary that verifies turn 1 (`--print=...`) and turn 2 (`--resume agy_conv_99`).
    let fake_agy = tmp.path().join("fake-agy");
    std::fs::write(
        &fake_agy,
        r#"#!/bin/sh
case "$*" in
  *"--resume agy_conv_99"*)
    echo '{"event":"step_update","step_update":{"conversation_id":"agy_conv_99","step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"agy-resumed"}}'
    echo '{"event":"result","result":{"conversation_id":"agy_conv_99","status":"SUCCESS","response":"agy-resumed","duration_seconds":0.2,"usage":{"input_tokens":5,"output_tokens":3}}}'
    ;;
  *)
    echo '{"event":"init","conversation_id":"agy_conv_99","init":{"model":"gemini-3-pro","permission_mode":"auto","tools":["read_file"]}}'
    echo '{"event":"step_update","step_update":{"conversation_id":"agy_conv_99","step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"agy-turn1"}}'
    echo '{"event":"result","result":{"conversation_id":"agy_conv_99","status":"SUCCESS","response":"agy-turn1","duration_seconds":0.3,"usage":{"input_tokens":3,"output_tokens":2}}}'
    ;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(&fake_agy, std::fs::Permissions::from_mode(0o755)).unwrap();

    let router = MultiEngineFactory::from_binaries(
        "/nonexistent-claude",
        None,
        fake_codex.to_string_lossy(),
        fake_gemini.to_string_lossy(),
    )
    .with_agy_bin(fake_agy.to_string_lossy());

    // 1. Route to Codex and verify native thread_id capture + resume on turn 2.
    let (codex_handle, mut codex_rx) = router
        .spawn(LaunchConfig {
            acp: None,
            extra_env: Vec::new(),
            engine: EngineKind::Codex,
            engine_session_id: Uuid::new_v4(),
            resume: false,
            fork_from_session_id: None,
            workspace_path: ws.clone(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::Manual,
            mcp_config_path: None,
            append_system_prompt: None,
            sandbox: SandboxMode::Off,
            sandbox_image: None,
            sandbox_network_none: false,
            session_name: None,
            state_dir: None,
            extra_mcp_servers: Default::default(),
            antigravity_profile_dir: None,
        })
        .await
        .unwrap();

    codex_handle
        .send_user_message(Uuid::new_v4(), "first turn")
        .await
        .unwrap();
    let mut turn1_events = Vec::new();
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(ev) = codex_rx.recv().await {
            let done = matches!(ev, EventPayload::TurnComplete { .. });
            turn1_events.push(ev);
            if done {
                break;
            }
        }
    })
    .await
    .unwrap();
    assert!(
        turn1_events
            .iter()
            .any(|e| matches!(e, EventPayload::AssistantText { text, .. } if text == "turn1-ok"))
    );

    codex_handle
        .send_user_message(Uuid::new_v4(), "second turn")
        .await
        .unwrap();
    let mut turn2_events = Vec::new();
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(ev) = codex_rx.recv().await {
            let done = matches!(ev, EventPayload::TurnComplete { .. });
            turn2_events.push(ev);
            if done {
                break;
            }
        }
    })
    .await
    .unwrap();
    assert!(
        turn2_events
            .iter()
            .any(|e| matches!(e, EventPayload::AssistantText { text, .. } if text == "resumed-ok"))
    );
    codex_handle.stop().await.unwrap();

    // 2. Route to Gemini and verify native session_id capture + --resume on turn 2.
    let (gemini_handle, mut gemini_rx) = router
        .spawn(LaunchConfig {
            acp: None,
            extra_env: Vec::new(),
            engine: EngineKind::Gemini,
            engine_session_id: Uuid::new_v4(),
            resume: false,
            fork_from_session_id: None,
            workspace_path: ws.clone(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::Manual,
            mcp_config_path: None,
            append_system_prompt: None,
            sandbox: SandboxMode::Off,
            sandbox_image: None,
            sandbox_network_none: false,
            session_name: None,
            state_dir: None,
            extra_mcp_servers: Default::default(),
            antigravity_profile_dir: None,
        })
        .await
        .unwrap();

    gemini_handle
        .send_user_message(Uuid::new_v4(), "first gemini turn")
        .await
        .unwrap();
    let mut g1 = Vec::new();
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(ev) = gemini_rx.recv().await {
            let done = matches!(ev, EventPayload::TurnComplete { .. });
            g1.push(ev);
            if done {
                break;
            }
        }
    })
    .await
    .unwrap();
    assert!(
        g1.iter().any(
            |e| matches!(e, EventPayload::AssistantText { text, .. } if text == "gemini-turn1")
        )
    );

    gemini_handle
        .send_user_message(Uuid::new_v4(), "second gemini turn")
        .await
        .unwrap();
    let mut g2 = Vec::new();
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(ev) = gemini_rx.recv().await {
            let done = matches!(ev, EventPayload::TurnComplete { .. });
            g2.push(ev);
            if done {
                break;
            }
        }
    })
    .await
    .unwrap();
    assert!(g2.iter().any(
        |e| matches!(e, EventPayload::AssistantText { text, .. } if text == "gemini-resumed")
    ));
    gemini_handle.stop().await.unwrap();

    // 3. Route to Antigravity and verify native conversation_id capture + --resume on turn 2.
    let (agy_handle, mut agy_rx) = router
        .spawn(LaunchConfig {
            acp: None,
            extra_env: Vec::new(),
            engine: EngineKind::Antigravity,
            engine_session_id: Uuid::new_v4(),
            resume: false,
            fork_from_session_id: None,
            workspace_path: ws,
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::Manual,
            mcp_config_path: None,
            append_system_prompt: None,
            sandbox: SandboxMode::Off,
            sandbox_image: None,
            sandbox_network_none: false,
            session_name: None,
            state_dir: None,
            extra_mcp_servers: Default::default(),
            antigravity_profile_dir: None,
        })
        .await
        .unwrap();

    agy_handle
        .send_user_message(Uuid::new_v4(), "first agy turn")
        .await
        .unwrap();
    let mut a1 = Vec::new();
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(ev) = agy_rx.recv().await {
            let done = matches!(ev, EventPayload::TurnComplete { .. });
            a1.push(ev);
            if done {
                break;
            }
        }
    })
    .await
    .unwrap();
    assert!(
        a1.iter()
            .any(|e| matches!(e, EventPayload::AssistantText { text, .. } if text == "agy-turn1"))
    );

    agy_handle
        .send_user_message(Uuid::new_v4(), "second agy turn")
        .await
        .unwrap();
    let mut a2 = Vec::new();
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(ev) = agy_rx.recv().await {
            let done = matches!(ev, EventPayload::TurnComplete { .. });
            a2.push(ev);
            if done {
                break;
            }
        }
    })
    .await
    .unwrap();
    assert!(
        a2.iter().any(
            |e| matches!(e, EventPayload::AssistantText { text, .. } if text == "agy-resumed")
        )
    );
    agy_handle.stop().await.unwrap();
}

#[test]
fn sandbox_argv_hardening_and_fail_closed_conformance() {
    let mut cfg = sample_launch_config(Uuid::new_v4(), false);
    cfg.sandbox = SandboxMode::Docker;
    cfg.sandbox_network_none = true;
    cfg.sandbox_image = None;

    let claude_args = ClaudeEngineFactory::build_args(&cfg);
    let container_args = build_container_args(
        &cfg,
        "claude",
        &claude_args,
        &[("DISABLE_AUTOUPDATER".to_owned(), "1".to_owned())],
    );

    assert_eq!(&container_args[0..3], &["run", "--rm", "-i"]);
    assert!(
        container_args
            .windows(2)
            .any(|w| w == ["--cap-drop", "ALL"])
    );
    assert!(
        container_args
            .windows(2)
            .any(|w| w == ["--security-opt", "no-new-privileges"])
    );
    assert!(
        container_args
            .windows(2)
            .any(|w| w == ["--pids-limit", "256"])
    );
    assert!(container_args.windows(2).any(|w| w == ["--memory", "4g"]));
    assert!(
        container_args
            .windows(2)
            .any(|w| w == ["--network", "none"])
    );
    assert!(
        container_args
            .windows(2)
            .any(|w| w == ["-v", "/tmp/hespa-conformance:/tmp/hespa-conformance"])
    );
    assert!(container_args.windows(2).any(|w| w
        == [
            "-v",
            "/tmp/hespa-conformance/mcp.json:/tmp/hespa-conformance/mcp.json:ro"
        ]));
    assert!(container_args.iter().any(|a| a == DEFAULT_SANDBOX_IMAGE));

    // Fail-closed: missing container binary must error instead of falling back to host.
    let err = build_container_command_with_runtime(
        "nonexistent-sandbox-runtime-hespa",
        &cfg,
        "claude",
        &claude_args,
        &[],
    );
    assert!(matches!(err, Err(EngineError::Spawn { .. })));
}

#[test]
fn gemini_loopback_mcp_and_claude_mcp_init_warning_conformance() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("gem-ws");
    std::fs::create_dir_all(&ws).unwrap();
    let mcp_path = tmp.path().join("mcp.json");
    std::fs::write(
        &mcp_path,
        r#"{"mcpServers":{"hespa":{"type":"http","url":"http://127.0.0.1:7420/mcp","headers":{"Authorization":"Bearer tok_conformance"}}}}"#,
    )
    .unwrap();

    let settings_path = sync_gemini_mcp_settings(&ws, Some(&mcp_path))
        .unwrap()
        .expect("settings path");
    let raw = std::fs::read_to_string(settings_path).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(
        parsed["mcpServers"]["hespa"]["httpUrl"],
        "http://127.0.0.1:7420/mcp"
    );
    assert_eq!(
        parsed["mcpServers"]["hespa"]["headers"]["Authorization"],
        "Bearer ${HESPA_MCP_BEARER_TOKEN}"
    );
    assert!(!raw.contains("tok_conformance"));

    // Claude system/init with failed hespa MCP server must emit a loud SystemNotice.
    let init_line = r#"{"type":"system","subtype":"init","model":"claude-opus-5-5","claude_code_version":"2.1.336","permissionMode":"manual","apiKeySource":"none","tools":["Bash"],"mcp_servers":[{"name":"hespa","status":"disconnected"}],"slash_commands":[]}"#;
    let events = parse_stream_line(init_line).unwrap();
    assert!(events.iter().any(|e| matches!(
        e,
        EventPayload::SystemNotice { message }
            if message.contains("Hespa MCP server") && message.contains("disconnected")
    )));
}

// ---------------------------------------------------------------------------
// Claude Code 2.1.340: subagents (`Agent` tool) and engine background tasks.
// ---------------------------------------------------------------------------

const BG_SUBAGENT_FIXTURE: &str = include_str!("fixtures/claude_2_1_340_subagent_background.jsonl");
const FG_SUBAGENT_FIXTURE: &str = include_str!("fixtures/claude_2_1_340_foreground_subagent.jsonl");
const SELF_STARTED_FIXTURE: &str = include_str!("fixtures/claude_2_1_340_self_started_turn.jsonl");

fn parse_fixture(jsonl: &str) -> Vec<EventPayload> {
    jsonl
        .lines()
        .scan(StreamParser::new(), |stream, line| {
            Some((stream.parse_line(line), line))
        })
        .flat_map(|(parsed, line)| match parsed {
            Ok(events) => events,
            Err(err) => panic!("malformed fixture line ({err}): {line}"),
        })
        .collect()
}

/// `(parent_tool_use_id, inner event)` for every nested subagent step.
fn subagent_steps(events: &[EventPayload]) -> Vec<(&str, &EventPayload)> {
    events
        .iter()
        .filter_map(|e| match e {
            EventPayload::SubagentActivity {
                parent_tool_use_id,
                event,
            } => Some((parent_tool_use_id.as_str(), event.as_ref())),
            _ => None,
        })
        .collect()
}

fn top_level_tool_call_ids(events: &[EventPayload]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|e| match e {
            EventPayload::ToolCall { tool_use_id, .. } => Some(tool_use_id.as_str()),
            _ => None,
        })
        .collect()
}

fn top_level_tool_result_ids(events: &[EventPayload]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|e| match e {
            EventPayload::ToolResult { tool_use_id, .. } => Some(tool_use_id.as_str()),
            _ => None,
        })
        .collect()
}

fn top_level_texts(events: &[EventPayload]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|e| match e {
            EventPayload::AssistantText { text, .. } | EventPayload::TextDelta { text } => {
                Some(text.as_str())
            }
            _ => None,
        })
        .collect()
}

#[test]
fn claude_2_1_340_background_subagent_fixture_nests_subagent_and_maps_tasks() {
    const AGENT: &str = "toolu_01BGM5LaU96UVWUXSJbisn9e";
    const SUB_BASH: &str = "toolu_01A4tWmJyWtLUf64wmAzR8td";
    let events = parse_fixture(BG_SUBAGENT_FIXTURE);

    // No legacy `task_started` notices and never a user message from the subagent prompt.
    assert!(!events.iter().any(|e| matches!(
        e,
        EventPayload::SystemNotice { message } if message.contains("task started")
    )));
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, EventPayload::UserMessage { .. }))
    );

    // Subagent steps are nested under the Agent tool call, in stream order.
    let steps = subagent_steps(&events);
    assert!(steps.iter().all(|(parent, _)| *parent == AGENT));
    let inner_kinds: Vec<&str> = steps
        .iter()
        .map(|(_, e)| match e {
            EventPayload::AssistantThinking { .. } => "thinking",
            EventPayload::AssistantText { .. } => "text",
            EventPayload::ToolCall { .. } => "call",
            EventPayload::ToolResult { .. } => "result",
            other => panic!("unexpected nested event {other:?}"),
        })
        .filter(|k| *k != "thinking")
        .collect();
    assert_eq!(inner_kinds, ["call", "result", "text"]);
    assert!(steps.iter().any(|(_, e)| matches!(
        e,
        EventPayload::ToolCall { tool_use_id, tool_name, .. } if tool_use_id == SUB_BASH && tool_name == "Bash"
    )));
    assert!(steps.iter().any(|(_, e)| matches!(
        e,
        EventPayload::ToolResult { tool_use_id, content, is_error: false } if tool_use_id == SUB_BASH && content.contains("alpha")
    )));
    assert!(steps.iter().any(|(_, e)| matches!(
        e,
        EventPayload::AssistantText { text, .. } if text.starts_with("`a.txt` contains \"alpha\"")
    )));

    // Subagent work never shows up top-level; main-thread calls do.
    assert!(!top_level_tool_call_ids(&events).contains(&SUB_BASH));
    assert!(!top_level_tool_result_ids(&events).contains(&SUB_BASH));
    assert_eq!(
        top_level_tool_call_ids(&events),
        [
            "toolu_011RRuNsec9LCQyCCmUTaVP3",
            AGENT,
            "toolu_01VVRMnwRMNP7D1REJawsmZi",
            "toolu_01DRaEXCRPM6q2PmAxaK5ae7",
            "toolu_01K65DPnyjEnsNvZEKXvbxfw",
            "toolu_012Y756LTthdUsVHPuTqCRUN",
        ]
    );
    assert!(
        top_level_texts(&events)
            .iter()
            .all(|t| !t.starts_with("`a.txt` contains"))
    );

    // Task lifecycle: Agent (backgrounded Explore), background Bash, two Monitors.
    let started: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            EventPayload::TaskStarted {
                task_id,
                tool_use_id,
                task_type,
                description,
                subagent_type,
                is_backgrounded,
            } => Some((
                task_id.as_str(),
                tool_use_id.as_deref(),
                task_type.as_str(),
                description.as_str(),
                subagent_type.as_deref(),
                *is_backgrounded,
            )),
            _ => None,
        })
        .collect();
    assert_eq!(
        started,
        [
            (
                "a889593ff5868b19a",
                Some(AGENT),
                "local_agent",
                "List and read txt files",
                Some("Explore"),
                true
            ),
            (
                "biiwx6ofu",
                Some("toolu_011RRuNsec9LCQyCCmUTaVP3"),
                "local_bash",
                "Run a 6-second sleep then echo bg-done in background",
                None,
                true
            ),
            (
                "b1fretnzb",
                Some("toolu_01DRaEXCRPM6q2PmAxaK5ae7"),
                "local_bash",
                "Wait for background bg-done output",
                None,
                true
            ),
            (
                "bpwg39h8l",
                Some("toolu_01K65DPnyjEnsNvZEKXvbxfw"),
                "local_bash",
                "Wait for background bg-done output",
                None,
                true
            ),
        ]
    );

    let progress: Vec<_> = events
        .iter()
        .filter(|e| matches!(e, EventPayload::TaskProgress { .. }))
        .collect();
    assert_eq!(
        progress,
        [&EventPayload::TaskProgress {
            task_id: "a889593ff5868b19a".to_owned(),
            tool_use_id: Some(AGENT.to_owned()),
            description: "Running List and print .txt files in the working directory".to_owned(),
            last_tool_name: Some("Bash".to_owned()),
            usage: TaskUsage {
                total_tokens: Some(9432),
                tool_uses: Some(1),
                duration_ms: Some(1776),
            },
        }]
    );

    let finished: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            EventPayload::TaskFinished {
                task_id,
                tool_use_id,
                status,
                summary,
                output_file,
                usage,
            } => Some((
                task_id.as_str(),
                tool_use_id.as_deref(),
                status.as_str(),
                summary.as_str(),
                output_file.as_deref(),
                usage.clone(),
            )),
            _ => None,
        })
        .collect();
    assert_eq!(finished.len(), 4, "exactly one TaskFinished per task");
    let (id, tool, status, summary, output_file, usage) = &finished[0];
    assert_eq!(*id, "a889593ff5868b19a");
    assert_eq!(*tool, Some(AGENT));
    assert_eq!(*status, "completed");
    assert!(summary.starts_with("`a.txt` contains \"alpha\""));
    assert!(output_file.is_some_and(|f| f.ends_with("a889593ff5868b19a.output")));
    assert_eq!(
        usage,
        &TaskUsage {
            total_tokens: Some(11065),
            tool_uses: Some(1),
            duration_ms: Some(3996),
        }
    );
    // Shell / monitor notifications report `duration_ms` at the top level.
    assert_eq!(finished[1].0, "biiwx6ofu");
    assert_eq!(
        finished[1].5,
        TaskUsage {
            total_tokens: None,
            tool_uses: None,
            duration_ms: Some(6017),
        }
    );
    assert!(finished[1].3.contains("completed (exit code 0)"));
    assert_eq!(
        finished.iter().map(|f| f.0).collect::<Vec<_>>(),
        ["a889593ff5868b19a", "biiwx6ofu", "b1fretnzb", "bpwg39h8l"]
    );

    // Background task snapshots carry the full task list.
    let snapshots: Vec<(u32, Vec<&str>)> = events
        .iter()
        .filter_map(|e| match e {
            EventPayload::BackgroundTasksChanged {
                active_count,
                tasks,
            } => {
                assert_eq!(*active_count as usize, tasks.len());
                Some((
                    *active_count,
                    tasks.iter().map(|t| t.task_id.as_str()).collect(),
                ))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        snapshots,
        [
            (1, vec!["a889593ff5868b19a"]),
            (2, vec!["a889593ff5868b19a", "biiwx6ofu"]),
            (1, vec!["biiwx6ofu"]),
            (2, vec!["biiwx6ofu", "b1fretnzb"]),
            (3, vec!["biiwx6ofu", "b1fretnzb", "bpwg39h8l"]),
            (2, vec!["b1fretnzb", "bpwg39h8l"]),
            (1, vec!["bpwg39h8l"]),
            (0, vec![]),
        ]
    );
    let first_snapshot = events.iter().find_map(|e| match e {
        EventPayload::BackgroundTasksChanged { tasks, .. } => tasks.first(),
        _ => None,
    });
    assert_eq!(
        first_snapshot,
        Some(&BackgroundTaskInfo {
            task_id: "a889593ff5868b19a".to_owned(),
            task_type: "local_agent".to_owned(),
            description: "List and read txt files".to_owned(),
            subagent_type: Some("Explore".to_owned()),
            start_time_ms: Some(1_796_816_995_090),
        })
    );

    // Exactly one turn; its result text is the main thread's answer.
    let completes: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            EventPayload::TurnComplete { result_text, .. } => Some(result_text.as_deref()),
            _ => None,
        })
        .collect();
    assert_eq!(completes.len(), 1);
    assert!(completes[0].is_some_and(|t| t.starts_with("The background command printed")));
}

#[test]
fn claude_2_1_340_foreground_subagent_fixture_nests_steps_before_agent_result() {
    const AGENT: &str = "toolu_01NxGMSYpjcC8bcAucaiv9uB";
    const SUB_READ: &str = "toolu_019VA6UnGpCbFW4EPNc5P7Mw";
    let events = parse_fixture(FG_SUBAGENT_FIXTURE);

    let pos = |pred: &dyn Fn(&EventPayload) -> bool| {
        events
            .iter()
            .position(pred)
            .unwrap_or_else(|| panic!("event not found in {events:?}"))
    };
    let agent_call = pos(
        &|e| matches!(e, EventPayload::ToolCall { tool_use_id, tool_name, .. } if tool_use_id == AGENT && tool_name == "Agent"),
    );
    let task_started = pos(&|e| {
        matches!(
            e,
            EventPayload::TaskStarted {
                task_id,
                tool_use_id: Some(tool),
                task_type,
                subagent_type: Some(sub),
                is_backgrounded: false,
                description,
            } if task_id == "a78c048464eb46977"
                && tool == AGENT
                && task_type == "local_agent"
                && sub == "general-purpose"
                && description == "Read a.txt contents"
        )
    });
    let progress = pos(&|e| {
        matches!(
            e,
            EventPayload::TaskProgress { task_id, last_tool_name: Some(tool), usage, .. }
                if task_id == "a78c048464eb46977" && tool == "Read" && usage.total_tokens == Some(13339)
        )
    });
    let nested_call = pos(&|e| {
        matches!(
            e,
            EventPayload::SubagentActivity { parent_tool_use_id, event }
                if parent_tool_use_id == AGENT
                    && matches!(event.as_ref(), EventPayload::ToolCall { tool_use_id, tool_name, .. } if tool_use_id == SUB_READ && tool_name == "Read")
        )
    });
    let nested_result = pos(&|e| {
        matches!(
            e,
            EventPayload::SubagentActivity { parent_tool_use_id, event }
                if parent_tool_use_id == AGENT
                    && matches!(event.as_ref(), EventPayload::ToolResult { tool_use_id, content, .. } if tool_use_id == SUB_READ && content.contains("alpha"))
        )
    });
    let finished = pos(&|e| {
        matches!(
            e,
            EventPayload::TaskFinished { task_id, status, summary, usage, .. }
                if task_id == "a78c048464eb46977"
                    && status == "completed"
                    && summary == "alpha"
                    && usage.duration_ms == Some(2767)
        )
    });
    let agent_result = pos(
        &|e| matches!(e, EventPayload::ToolResult { tool_use_id, is_error: false, .. } if tool_use_id == AGENT),
    );
    let turn_complete = pos(&|e| matches!(e, EventPayload::TurnComplete { .. }));
    assert!(
        agent_call < task_started
            && task_started < progress
            && progress < nested_call
            && nested_call < nested_result
            && nested_result < finished
            && finished < agent_result
            && agent_result < turn_complete,
        "unexpected order: {events:?}"
    );

    // The subagent prompt is never a user message and nothing nested leaks top-level.
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, EventPayload::UserMessage { .. }))
    );
    assert!(!top_level_tool_call_ids(&events).contains(&SUB_READ));
    assert!(!top_level_tool_result_ids(&events).contains(&SUB_READ));
    assert_eq!(subagent_steps(&events).len(), 2);
    assert!(top_level_texts(&events).contains(&"The file a.txt contains \"alpha\"."));
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, EventPayload::TaskFinished { .. }))
            .count(),
        1
    );
}

#[test]
fn claude_2_1_340_self_started_turn_fixture_yields_second_turn_complete() {
    let events = parse_fixture(SELF_STARTED_FIXTURE);

    let first_complete = events
        .iter()
        .position(|e| matches!(e, EventPayload::TurnComplete { .. }))
        .unwrap();
    let rest = &events[first_complete + 1..];

    // After the first turn ends, the background shell finishes...
    let finished = rest
        .iter()
        .position(|e| {
            matches!(
                e,
                EventPayload::TaskFinished { task_id, tool_use_id: Some(tool), status, usage, .. }
                    if task_id == "b9ji6w5h2"
                        && tool == "toolu_0154TKiMiMC7scNUMv6EUZdk"
                        && status == "completed"
                        && usage.duration_ms == Some(8018)
            )
        })
        .unwrap();
    assert!(matches!(
        &rest[finished + 1],
        EventPayload::BackgroundTasksChanged { active_count: 0, tasks } if tasks.is_empty()
    ));
    // ...and Claude starts a new turn on its own: init, reply, second TurnComplete.
    let second_init = rest
        .iter()
        .position(|e| matches!(e, EventPayload::SessionInit { .. }))
        .unwrap();
    assert!(second_init > finished);
    assert!(rest[second_init..].iter().any(|e| matches!(
        e,
        EventPayload::AssistantText { text, .. } if text.starts_with("The background command finished")
    )));
    let completes: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            EventPayload::TurnComplete {
                result_text,
                is_error,
                ..
            } => Some((result_text.as_deref(), *is_error)),
            _ => None,
        })
        .collect();
    assert_eq!(completes.len(), 2);
    assert_eq!(completes[0], (Some("STARTED"), false));
    assert!(
        completes[1]
            .0
            .is_some_and(|t| t.starts_with("The background command finished"))
    );
    assert!(matches!(
        events.last(),
        Some(EventPayload::TurnComplete { .. })
    ));

    // The only task started in the first turn is a backgrounded shell.
    assert!(events.iter().any(|e| matches!(
        e,
        EventPayload::TaskStarted { task_id, task_type, is_backgrounded: true, subagent_type: None, .. }
            if task_id == "b9ji6w5h2" && task_type == "local_bash"
    )));
}

#[tokio::test]
async fn replay_engine_streams_self_started_turn_fixture_through_production_parser() {
    let factory = ReplayEngineFactory::from_jsonl(SELF_STARTED_FIXTURE);
    let (handle, mut rx) = factory
        .spawn(sample_launch_config(Uuid::new_v4(), false))
        .await
        .unwrap();
    handle
        .send_user_message(Uuid::new_v4(), "start it")
        .await
        .unwrap();
    let mut completes = 0;
    let mut events = Vec::new();
    while completes < 2 {
        let ev = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap();
        if matches!(ev, EventPayload::TurnComplete { .. }) {
            completes += 1;
        }
        events.push(ev);
    }
    assert_eq!(events, parse_fixture(SELF_STARTED_FIXTURE));
}

#[test]
fn parser_maps_task_events_with_partial_fields_and_ignores_nested_stream_deltas() {
    // task_updated is superseded by task_notification.
    let updated = r#"{"type":"system","subtype":"task_updated","task_id":"t1","patch":{"status":"completed"}}"#;
    assert!(parse_stream_line(updated).unwrap().is_empty());

    // Missing task ids are dropped rather than producing anonymous tasks.
    for line in [
        r#"{"type":"system","subtype":"task_started","task_type":"local_bash"}"#,
        r#"{"type":"system","subtype":"task_progress","description":"x"}"#,
        r#"{"type":"system","subtype":"task_notification","status":"failed"}"#,
    ] {
        assert!(parse_stream_line(line).unwrap().is_empty(), "{line}");
    }

    let failed =
        r#"{"type":"system","subtype":"task_notification","task_id":"t2","status":"failed"}"#;
    assert_eq!(
        parse_stream_line(failed).unwrap(),
        vec![EventPayload::TaskFinished {
            task_id: "t2".to_owned(),
            tool_use_id: None,
            status: "failed".to_owned(),
            summary: String::new(),
            output_file: None,
            usage: TaskUsage::default(),
        }]
    );

    // Partial deltas from a subagent never reach the main stream.
    let nested_delta = r#"{"type":"stream_event","parent_tool_use_id":"toolu_parent","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"leak"}}}"#;
    assert!(parse_stream_line(nested_delta).unwrap().is_empty());

    // A subagent's prompt (plain text user message) yields nothing.
    let prompt = r#"{"type":"user","parent_tool_use_id":"toolu_parent","message":{"role":"user","content":[{"type":"text","text":"Do the thing"}]}}"#;
    assert!(parse_stream_line(prompt).unwrap().is_empty());

    // Null / empty parent ids are main-thread messages.
    let main = r#"{"type":"assistant","parent_tool_use_id":null,"message":{"content":[{"type":"text","text":"hi"}]}}"#;
    assert!(matches!(
        parse_stream_line(main).unwrap().as_slice(),
        [EventPayload::AssistantText { text, .. }] if text == "hi"
    ));
    let empty_parent = r#"{"type":"assistant","parent_tool_use_id":"","message":{"content":[{"type":"text","text":"hi"}]}}"#;
    assert!(matches!(
        parse_stream_line(empty_parent).unwrap().as_slice(),
        [EventPayload::AssistantText { .. }]
    ));
}

// ---------------------------------------------------------------------------
// Claude Code 2.1.340: tool-result images, checklist tools, compaction, and
// fixture coverage of every event kind the Claude stream parser can emit.
// ---------------------------------------------------------------------------

const IMAGE_FIXTURE: &str = include_str!("fixtures/claude_2_1_340_image_tool_result.jsonl");
const TASK_TOOLS_FIXTURE: &str = include_str!("fixtures/claude_2_1_340_task_tools.jsonl");
const COMPACTION_FIXTURE: &str = include_str!("fixtures/claude_2_1_340_control_compact.jsonl");
const CLAUDE_2_1_336_FIXTURE: &str = include_str!("fixtures/claude_2_1_336_turn.jsonl");
const INTERACTIVE_PROMPTS_FIXTURE: &str =
    include_str!("fixtures/claude_2_1_340_interactive_prompts.jsonl");

/// Every recorded Claude Code fixture, replayed through the production stream parser.
const ALL_CLAUDE_FIXTURES: &[(&str, &str)] = &[
    ("claude_2_1_336_turn", CLAUDE_2_1_336_FIXTURE),
    ("claude_2_1_340_subagent_background", BG_SUBAGENT_FIXTURE),
    ("claude_2_1_340_foreground_subagent", FG_SUBAGENT_FIXTURE),
    ("claude_2_1_340_self_started_turn", SELF_STARTED_FIXTURE),
    ("claude_2_1_340_image_tool_result", IMAGE_FIXTURE),
    ("claude_2_1_340_task_tools", TASK_TOOLS_FIXTURE),
    ("claude_2_1_340_control_compact", COMPACTION_FIXTURE),
    (
        "claude_2_1_340_interactive_prompts",
        INTERACTIVE_PROMPTS_FIXTURE,
    ),
];

/// Event kinds the Claude parser may emit that no recorded fixture covers yet, with
/// the reason. Extend this list (or, better, record a fixture) when adding a kind.
const UNCOVERED_KIND_ALLOWLIST: &[(&str, &str)] = &[
    (
        "system_notice",
        "Hespa-side warnings (MCP server down, failed checklist update)",
    ),
    (
        "thinking_delta",
        "Claude Code 2.1.340 streams thinking redacted (signature only) by default",
    ),
    ("hook_callback", "hook control request; recorded separately"),
];

/// Non-test Rust sources of the Claude stream pipeline.
const CLAUDE_PARSER_SOURCES: &[&str] = &[
    include_str!("../src/claude/parser.rs"),
    include_str!("../src/claude/task_list.rs"),
    include_str!("../src/claude/stream.rs"),
];

fn snake_case(name: &str) -> String {
    let mut out = String::new();
    for (i, ch) in name.chars().enumerate() {
        if ch.is_ascii_uppercase() {
            if i > 0 {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

/// `EventPayload` kinds named in the non-test part of the Claude parser sources.
fn claude_parser_event_kinds() -> std::collections::BTreeSet<String> {
    let mut kinds = std::collections::BTreeSet::new();
    for src in CLAUDE_PARSER_SOURCES {
        let code = src.split("#[cfg(test)]").next().unwrap_or(src);
        for (idx, _) in code.match_indices("EventPayload::") {
            let name: String = code[idx + "EventPayload::".len()..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .collect();
            if name.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
                kinds.insert(snake_case(&name));
            }
        }
    }
    kinds
}

fn event_kind(event: &EventPayload) -> String {
    serde_json::to_value(event)
        .ok()
        .and_then(|v| v.get("kind").and_then(|k| k.as_str()).map(str::to_owned))
        .unwrap_or_default()
}

#[test]
fn every_claude_parser_event_kind_is_covered_by_a_recorded_fixture() {
    let mut covered = std::collections::BTreeSet::new();
    for (_, fixture) in ALL_CLAUDE_FIXTURES {
        for event in parse_fixture(fixture) {
            if let EventPayload::SubagentActivity { event: inner, .. } = &event {
                covered.insert(event_kind(inner));
            }
            covered.insert(event_kind(&event));
        }
    }
    let emitted = claude_parser_event_kinds();
    assert!(
        emitted.len() > 10,
        "source scan found too few kinds: {emitted:?}"
    );
    let missing: Vec<&String> = emitted
        .iter()
        .filter(|kind| !covered.contains(kind.as_str()))
        .filter(|kind| !UNCOVERED_KIND_ALLOWLIST.iter().any(|(k, _)| k == kind))
        .collect();
    assert!(
        missing.is_empty(),
        "Claude parser event kinds without a recorded fixture: {missing:?}. Record a \
         sanitized fixture under tests/fixtures/ or extend UNCOVERED_KIND_ALLOWLIST."
    );
}

#[test]
fn claude_2_1_340_image_fixture_emits_tool_image_after_its_result() {
    let events = parse_fixture(IMAGE_FIXTURE);
    let read_id = events
        .iter()
        .find_map(|e| match e {
            EventPayload::ToolCall {
                tool_use_id,
                tool_name,
                ..
            } if tool_name == "Read" => Some(tool_use_id.clone()),
            _ => None,
        })
        .expect("Read tool call");
    let result_pos = events
        .iter()
        .position(|e| matches!(e, EventPayload::ToolResult { tool_use_id, .. } if *tool_use_id == read_id))
        .expect("Read tool result");
    let image_pos = events
        .iter()
        .position(|e| matches!(e, EventPayload::ToolImage { .. }))
        .expect("ToolImage");
    assert_eq!(image_pos, result_pos + 1);
    let EventPayload::ToolImage {
        tool_use_id,
        media_type,
        data_base64,
        file,
        ..
    } = &events[image_pos]
    else {
        unreachable!();
    };
    assert_eq!(tool_use_id, &read_id);
    assert_eq!(media_type, "image/png");
    assert!(file.is_none());
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data_base64.as_deref().unwrap_or_default())
        .expect("valid base64");
    assert!(bytes.starts_with(b"\x89PNG"));
    // The raw payload never leaves the daemon: it is not serialized once cleared.
    let mut stripped = events[image_pos].clone();
    if let EventPayload::ToolImage { data_base64, .. } = &mut stripped {
        *data_base64 = None;
    }
    let json = serde_json::to_string(&stripped).unwrap();
    assert!(!json.contains("data_base64"));
}

#[test]
fn claude_2_1_340_task_tools_fixture_folds_into_one_checklist() {
    let events = parse_fixture(TASK_TOOLS_FIXTURE);
    // The checklist tools are no longer surfaced as raw tool calls or results.
    assert!(!events.iter().any(|e| matches!(
        e,
        EventPayload::ToolCall { tool_name, .. } if tool_name.starts_with("Task") && tool_name != "TaskStop"
    )));
    let lists: Vec<Vec<(String, TaskListStatus)>> = events
        .iter()
        .filter_map(|e| match e {
            EventPayload::TaskListUpdated { items } => Some(
                items
                    .iter()
                    .map(|i| (i.content.clone(), i.status))
                    .collect(),
            ),
            _ => None,
        })
        .collect();
    assert_eq!(lists.len(), 5, "{lists:?}");
    assert_eq!(
        lists[0],
        vec![("Alpha".to_owned(), TaskListStatus::Pending)]
    );
    assert_eq!(
        lists[2],
        vec![
            ("Alpha".to_owned(), TaskListStatus::InProgress),
            ("Beta".to_owned(), TaskListStatus::Pending),
        ]
    );
    assert_eq!(
        lists[4],
        vec![
            ("Alpha".to_owned(), TaskListStatus::Completed),
            ("Beta".to_owned(), TaskListStatus::Completed),
        ]
    );
    // `activeForm` from TaskCreate is kept for the in-progress label.
    assert!(events.iter().any(|e| matches!(
        e,
        EventPayload::TaskListUpdated { items }
            if items.first().and_then(|i| i.active_form.as_deref()) == Some("Running Alpha")
    )));
}

#[test]
fn todo_write_tool_maps_to_task_list_updated() {
    // `TodoWrite` is not offered by Claude Code 2.1.340 in `-p` mode; its input shape
    // (`todos: [{content, status, activeForm}]`) matches earlier recorded transcripts.
    let lines = [
        r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"toolu_todo_1","name":"TodoWrite","input":{"todos":[{"content":"Read the parser","status":"completed","activeForm":"Reading the parser"},{"content":"Add tests","status":"in_progress","activeForm":"Adding tests"}]}}]},"parent_tool_use_id":null,"session_id":"s"}"#,
        r#"{"type":"user","message":{"role":"user","content":[{"tool_use_id":"toolu_todo_1","type":"tool_result","content":"Todos have been modified successfully."}]},"parent_tool_use_id":null,"session_id":"s"}"#,
    ];
    let events = parse_fixture(&lines.join("\n"));
    assert_eq!(events.len(), 1, "{events:?}");
    assert!(matches!(
        &events[0],
        EventPayload::TaskListUpdated { items }
            if items.len() == 2
                && items[1].status == TaskListStatus::InProgress
                && items[1].active_form.as_deref() == Some("Adding tests")
    ));
}

#[test]
fn claude_2_1_340_compaction_fixture_emits_one_context_compacted_marker() {
    let events = parse_fixture(COMPACTION_FIXTURE);
    // `/compact` yields exactly one compaction marker with the engine's token counts.
    let compactions: Vec<_> = events
        .iter()
        .filter(|e| matches!(e, EventPayload::ContextCompacted { .. }))
        .collect();
    assert_eq!(compactions.len(), 1, "{compactions:?}");
    assert!(matches!(
        compactions[0],
        EventPayload::ContextCompacted {
            trigger,
            pre_tokens: Some(_),
            post_tokens: Some(_),
        } if trigger == "manual"
    ));
    assert!(events.iter().any(|e| matches!(
        e,
        EventPayload::TurnComplete {
            is_error: false,
            ..
        }
    )));
}
