//! Byte-for-byte regression snapshots of what Hespa hands to each engine CLI and how it
//! maps engine output back to events.
//!
//! Engine-scoped changes (for example Antigravity-only fixes) must leave the Claude Code,
//! Codex and Gemini CLI argument lists and event mappings untouched. These tests pin them
//! against committed golden files under `tests/fixtures/snapshots/`. After an intended
//! change, regenerate with
//! `HESPA_UPDATE_SNAPSHOTS=1 cargo test -p hespa-engine --test engine_regression_snapshots`
//! and review the diff.

// Test-only helpers outside `#[test]` functions panic on malformed fixtures by design.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use hespa_engine::LaunchConfig;
use hespa_engine::acp::mapping::UpdateMapper;
use hespa_engine::acp::wire;
use hespa_engine::antigravity::AntigravityEngineFactory;
use hespa_engine::claude::stream::StreamParser;
use hespa_engine::claude::{ClaudeEngineFactory, default_append_system_prompt};
use hespa_engine::codex::app_server::{AppServerMapper, Incoming, RequestOutcome, parse_incoming};
use hespa_engine::codex::{CodexEngineFactory, parse_codex_jsonl_line};
use hespa_engine::gemini::{GeminiEngineFactory, parse_gemini_jsonl_line};
use hespa_proto::{
    AuthMode, EngineKind, EventPayload, PermissionMode, ReasoningEffort, SandboxMode,
};
use serde_json::{Value, json};
use uuid::Uuid;

fn snapshot_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/snapshots")
        .join(name)
}

/// Compares `actual` with the committed snapshot (or rewrites it when
/// `HESPA_UPDATE_SNAPSHOTS=1`).
fn assert_snapshot(name: &str, actual: &str) {
    let path = snapshot_path(name);
    if std::env::var("HESPA_UPDATE_SNAPSHOTS").is_ok_and(|v| v == "1") {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, actual).unwrap();
        return;
    }
    let expected = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("missing snapshot {}: {e}", path.display()));
    if expected != actual {
        let first_diff = expected
            .lines()
            .zip(actual.lines())
            .position(|(a, b)| a != b)
            .unwrap_or_else(|| expected.lines().count().min(actual.lines().count()));
        panic!(
            "snapshot {name} changed (first differing line {}):\n  expected: {:?}\n  actual:   {:?}\n\
             Regenerate with HESPA_UPDATE_SNAPSHOTS=1 only if the change is intended.",
            first_diff + 1,
            expected.lines().nth(first_diff),
            actual.lines().nth(first_diff),
        );
    }
}

fn config(engine: EngineKind, resume: bool, permissions: PermissionMode) -> LaunchConfig {
    let mut extra = BTreeMap::new();
    extra.insert(
        "docs".to_owned(),
        json!({"command": "docs-mcp", "args": ["--stdio"], "env": {"DOCS_TOKEN": "t"}}),
    );
    LaunchConfig {
        acp: None,
        extra_env: vec![("HESPA_PORT".to_owned(), "41000".to_owned())],
        engine,
        engine_session_id: Uuid::from_u128(0x1111_2222_3333_4444_5555_6666_7777_8888),
        resume,
        fork_from_session_id: None,
        workspace_path: PathBuf::from("/ws/bot"),
        model: Some("model-x".to_owned()),
        effort: ReasoningEffort::High,
        auth_mode: AuthMode::Subscription,
        permissions,
        mcp_config_path: Some(PathBuf::from("/run/mcp-session.json")),
        append_system_prompt: Some(default_append_system_prompt("nova", "Main")),
        sandbox: SandboxMode::Off,
        sandbox_image: None,
        sandbox_network_none: false,
        session_name: Some("Main".to_owned()),
        state_dir: Some(PathBuf::from("/run")),
        extra_mcp_servers: extra,
        antigravity_profile_dir: None,
    }
}

const MODES: [PermissionMode; 4] = [
    PermissionMode::Manual,
    PermissionMode::AcceptEdits,
    PermissionMode::BypassPermissions,
    PermissionMode::Plan,
];

fn line(label: &str, args: &[String]) -> String {
    format!("{label}: {}\n", serde_json::to_string(args).unwrap())
}

#[test]
fn spawn_args_snapshot_for_every_engine() {
    let mut out = String::new();
    for mode in MODES {
        for resume in [false, true] {
            let tag = format!("{mode:?} resume={resume}");
            let claude = config(EngineKind::ClaudeCode, resume, mode);
            out.push_str(&line(
                &format!("claude {tag}"),
                &ClaudeEngineFactory::build_args(&claude),
            ));
            let codex = config(EngineKind::Codex, resume, mode);
            let thread = resume.then_some("thread-1");
            out.push_str(&line(
                &format!("codex-exec {tag}"),
                &CodexEngineFactory::build_args(&codex, thread, &[]),
            ));
            let gemini = config(EngineKind::Gemini, resume, mode);
            out.push_str(&line(
                &format!("gemini {tag}"),
                &GeminiEngineFactory::build_args(&gemini, resume.then_some("gem-1")),
            ));
            let agy = config(EngineKind::Antigravity, resume, mode);
            out.push_str(&line(
                &format!("antigravity-print {tag}"),
                &AntigravityEngineFactory::build_args(&agy, resume.then_some("conv-1"), "hi"),
            ));
        }
    }
    // ACP client handshake (Gemini/Antigravity native ACP and generic ACP agents).
    out.push_str(&format!(
        "acp initialize fs=true: {}\n",
        wire::initialize_params(true)
    ));
    out.push_str(&format!(
        "acp initialize fs=false: {}\n",
        wire::initialize_params(false)
    ));
    // The client version changes with every release; it is not part of the contract.
    let out = out.replace(
        &format!("\"version\":\"{}\"", env!("CARGO_PKG_VERSION")),
        "\"version\":\"<version>\"",
    );
    assert_snapshot("spawn_args.txt", &out);
}

fn events_json(events: &[EventPayload]) -> String {
    events
        .iter()
        .map(|e| serde_json::to_string(e).unwrap() + "\n")
        .collect()
}

const CLAUDE_FIXTURES: &[(&str, &str)] = &[
    (
        "claude_2_1_336_turn",
        include_str!("fixtures/claude_2_1_336_turn.jsonl"),
    ),
    (
        "claude_2_1_340_control_compact",
        include_str!("fixtures/claude_2_1_340_control_compact.jsonl"),
    ),
    (
        "claude_2_1_340_foreground_subagent",
        include_str!("fixtures/claude_2_1_340_foreground_subagent.jsonl"),
    ),
    (
        "claude_2_1_340_image_tool_result",
        include_str!("fixtures/claude_2_1_340_image_tool_result.jsonl"),
    ),
    (
        "claude_2_1_340_interactive_prompts",
        include_str!("fixtures/claude_2_1_340_interactive_prompts.jsonl"),
    ),
    (
        "claude_2_1_340_self_started_turn",
        include_str!("fixtures/claude_2_1_340_self_started_turn.jsonl"),
    ),
    (
        "claude_2_1_340_subagent_background",
        include_str!("fixtures/claude_2_1_340_subagent_background.jsonl"),
    ),
    (
        "claude_2_1_340_task_tools",
        include_str!("fixtures/claude_2_1_340_task_tools.jsonl"),
    ),
];

const CODEX_APP_SERVER_FIXTURES: &[(&str, &str)] = &[
    (
        "codex_app_server_basic",
        include_str!("fixtures/codex_0_160_0_app_server_basic.jsonl"),
    ),
    (
        "codex_app_server_approve",
        include_str!("fixtures/codex_0_160_0_app_server_approve.jsonl"),
    ),
    (
        "codex_app_server_steer",
        include_str!("fixtures/codex_0_160_0_app_server_steer.jsonl"),
    ),
    (
        "codex_app_server_resume",
        include_str!("fixtures/codex_0_160_0_app_server_resume.jsonl"),
    ),
];

const CODEX_EXEC_LINES: &[&str] = &[
    r#"{"type":"thread.started","thread_id":"0199a213-81c0-7800-8aa1-bbab2a035a53"}"#,
    r#"{"type":"turn.started"}"#,
    r#"{"type":"item.completed","item":{"id":"item_0","type":"reasoning","text":"Inspecting repository"}}"#,
    r#"{"type":"item.started","item":{"id":"item_1","type":"command_execution","command":"ls -la","status":"in_progress"}}"#,
    r#"{"type":"item.completed","item":{"id":"item_1","type":"command_execution","command":"ls -la","aggregated_output":"Cargo.toml\nsrc","exit_code":0,"status":"completed"}}"#,
    r#"{"type":"item.started","item":{"id":"item_2","type":"mcp_tool_call","server":"hespa","tool":"bot_list","arguments":{},"status":"in_progress"}}"#,
    r#"{"type":"item.completed","item":{"id":"item_2","type":"mcp_tool_call","server":"hespa","tool":"bot_list","arguments":{},"result":{"content":[{"type":"text","text":"ok"}]},"status":"completed"}}"#,
    r#"{"type":"item.completed","item":{"id":"item_3","type":"agent_message","text":"Repository looks healthy."}}"#,
    r#"{"type":"turn.completed","usage":{"input_tokens":500,"cached_input_tokens":200,"output_tokens":75}}"#,
    r#"{"type":"error","message":"transient warning"}"#,
];

const GEMINI_LINES: &[&str] = &[
    r#"{"type":"init","session_id":"gem_sess_99","model":"gemini-2.5-pro"}"#,
    r#"{"type":"message","role":"user","content":"Check tests"}"#,
    r#"{"type":"message","role":"assistant","content":"Running ","delta":true}"#,
    r#"{"type":"tool_use","tool_id":"t_1","tool_name":"run_shell_command","parameters":{"command":"cargo test"}}"#,
    r#"{"type":"tool_result","tool_id":"t_1","status":"success","output":"test result: ok."}"#,
    r#"{"type":"tool_use","tool_id":"t_2","tool_name":"mcp__hespa__bot_list","parameters":{}}"#,
    r#"{"type":"tool_result","tool_id":"t_2","status":"error","output":"boom"}"#,
    r#"{"type":"message","role":"assistant","content":"Running checks complete."}"#,
    r#"{"type":"result","status":"success","stats":{"input_tokens":310,"output_tokens":45,"cached":100,"duration_ms":880}}"#,
];

/// Representative ACP `session/update` sequences of non-Antigravity agents (standard
/// ACP shapes as sent by Gemini CLI / OpenCode), plus the turn end.
fn generic_acp_updates() -> Vec<Value> {
    vec![
        json!({"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "Thinking"}}),
        json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Hello "}}),
        json!({"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "ls -la", "kind": "execute", "status": "pending", "rawInput": {"command": "ls -la"}}),
        json!({"sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed", "content": [{"type": "content", "content": {"type": "text", "text": "a\nb"}}]}),
        json!({"sessionUpdate": "tool_call", "toolCallId": "m1", "title": "hespa: bot_list", "kind": "other", "status": "in_progress", "rawInput": {}}),
        json!({"sessionUpdate": "tool_call_update", "toolCallId": "m1", "status": "failed", "rawOutput": "boom"}),
        json!({"sessionUpdate": "tool_call", "toolCallId": "e1", "title": "Edit a.rs", "kind": "edit", "status": "in_progress", "content": [{"type": "diff", "path": "/ws/a.rs", "oldText": "x", "newText": "y"}]}),
        json!({"sessionUpdate": "plan", "entries": [{"content": "Step 1", "status": "in_progress", "priority": "high"}]}),
        json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "world"}}),
        json!({"sessionUpdate": "usage_update", "used": 1200, "size": 200000}),
    ]
}

#[test]
fn event_mapping_snapshot_for_claude_codex_gemini_and_generic_acp() {
    let mut out = String::new();
    for (name, fixture) in CLAUDE_FIXTURES {
        let mut parser = StreamParser::new();
        let mut events = Vec::new();
        for l in fixture.lines() {
            events.extend(parser.parse_line(l).unwrap());
        }
        out.push_str(&format!("## {name}\n{}", events_json(&events)));
    }
    for (name, fixture) in CODEX_APP_SERVER_FIXTURES {
        let mut mapper = AppServerMapper::new("fixture1");
        let mut events = Vec::new();
        for l in fixture.lines().filter(|l| !l.trim().is_empty()) {
            match parse_incoming(l).unwrap() {
                Incoming::Response { .. } => {}
                Incoming::Notification { method, params } => {
                    events.extend(mapper.on_notification(&method, &params));
                }
                Incoming::Request { id, method, params } => {
                    if let RequestOutcome::Prompt { event, .. } =
                        mapper.on_request(&id, &method, &params)
                    {
                        events.push(*event);
                    }
                }
            }
        }
        out.push_str(&format!("## {name}\n{}", events_json(&events)));
    }
    let codex_exec: Vec<EventPayload> = CODEX_EXEC_LINES
        .iter()
        .flat_map(|l| parse_codex_jsonl_line(l).1)
        .collect();
    out.push_str(&format!("## codex_exec\n{}", events_json(&codex_exec)));
    let gemini: Vec<EventPayload> = GEMINI_LINES
        .iter()
        .flat_map(|l| parse_gemini_jsonl_line(l))
        .collect();
    out.push_str(&format!("## gemini_headless\n{}", events_json(&gemini)));

    let mut mapper = UpdateMapper::default();
    let mut acp = Vec::new();
    for update in generic_acp_updates() {
        acp.extend(mapper.on_update(&update).0);
    }
    let mut end = mapper.finish_turn(
        Ok(&json!({"stopReason": "end_turn", "usage": {"inputTokens": 10, "outputTokens": 5}})),
        1234,
        false,
    );
    // Duration-dependent fields are fixed by the explicit `1234` above.
    acp.append(&mut end);
    out.push_str(&format!("## generic_acp\n{}", events_json(&acp)));
    assert_snapshot("event_mapping.txt", &out);
}
