//! Hespa Engine Conformance & Prompt Surface Budget Test Suite.
//!
//! Verifies engine trait lifecycle invariants, untouched Claude Code CLI
//! argument construction, parser resilience against Claude Code 2.1.336 wire
//! frames, version-pin compatibility checks, and prompt surface budgets.

use std::path::PathBuf;
use std::time::Duration;

use base64::Engine as _;
use hespa_engine::claude::parser::parse_stream_line;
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
    Attachment, AuthMode, EngineKind, EventPayload, PermissionBehavior, PermissionMode,
    ReasoningEffort, SandboxMode,
};
use serde_json::json;
use uuid::Uuid;

fn sample_launch_config(sid: Uuid, resume: bool) -> LaunchConfig {
    LaunchConfig {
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

    // system/task_started -> clean SystemNotice
    let task_started = r#"{"type":"system","subtype":"task_started","task_id":"task_7","task_type":"local_bash","description":"cargo test"}"#;
    let ts_events = parse_stream_line(task_started).unwrap();
    assert_eq!(ts_events.len(), 1);
    assert!(matches!(
        &ts_events[0],
        EventPayload::SystemNotice { message }
            if message.contains("local_bash") && message.contains("cargo test")
    ));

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
            tasks: Vec::new()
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

    // Fresh fork passes `--fork-session --resume <parent_id>` instead of `--session-id`.
    let mut fork_cfg = sample_launch_config(sid, false);
    fork_cfg.fork_from_session_id = Some(parent_id);
    let fork_args = ClaudeEngineFactory::build_args(&fork_cfg);
    assert!(
        fork_args
            .windows(3)
            .any(|w| { w == ["--fork-session", "--resume", parent_id.to_string().as_str()] })
    );
    assert!(!fork_args.iter().any(|a| a == "--session-id"));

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
        "Bearer tok_conformance"
    );

    // Claude system/init with failed hespa MCP server must emit a loud SystemNotice.
    let init_line = r#"{"type":"system","subtype":"init","model":"claude-opus-5-5","claude_code_version":"2.1.336","permissionMode":"manual","apiKeySource":"none","tools":["Bash"],"mcp_servers":[{"name":"hespa","status":"disconnected"}],"slash_commands":[]}"#;
    let events = parse_stream_line(init_line).unwrap();
    assert!(events.iter().any(|e| matches!(
        e,
        EventPayload::SystemNotice { message }
            if message.contains("Hespa MCP server") && message.contains("disconnected")
    )));
}
