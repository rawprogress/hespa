//! Property tests for the engine output parsers (Claude stream-json, Codex exec JSONL and
//! app-server JSON-RPC, Gemini headless JSONL, Antigravity stream-json, ACP JSON-RPC
//! framing and `session/update` mapping).
//!
//! Engine output is untrusted: a CLI update, a crashed process or a malicious MCP server
//! echoing into the stream can produce any line. The properties are:
//!
//! - no parser or mapper ever panics, neither on arbitrary text nor on structure-aware
//!   mutations of real fixture lines (values swapped for other JSON types, keys dropped,
//!   strings replaced with arbitrary Unicode, lines truncated mid-character),
//! - every event they emit serializes and deserializes back to itself (it crosses the
//!   WebSocket to the TUI, the Web PWA and the CLI),
//! - JSON-RPC frames Hespa writes parse back to the same request, notification or
//!   response.
//!
//! Case counts are moderate so CI stays fast; raise them locally with
//! `PROPTEST_CASES=5000 cargo test -p hespa-engine --test parser_proptests`.

// Test-only helpers outside `#[test]` functions panic on malformed fixtures by design.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;
use std::sync::OnceLock;

use hespa_engine::acp::mapping::{UpdateMapper, plan_items, slash_commands};
use hespa_engine::acp::wire::{
    self, AgentInfo, Incoming as AcpIncoming, RpcError, notification_frame, parse_config_options,
    parse_permission_options, request_frame, response_frame,
};
use hespa_engine::antigravity::{AgyStreamParser, parse_agy_models_output};
use hespa_engine::claude::control::{parse_control_response, parse_hook_callback};
use hespa_engine::claude::parser::{parse_context_usage_response, parse_initialize_commands};
use hespa_engine::claude::stream::StreamParser;
use hespa_engine::codex::app_server::{AppServerMapper, Incoming as CodexIncoming, parse_incoming};
use hespa_engine::codex::parse_codex_jsonl_line;
use hespa_engine::gemini::parse_gemini_jsonl_line;
use hespa_engine::quota::{claude_windows, parse_agy_usage, parse_codex_rate_limits_read};
use hespa_proto::EventPayload;
use proptest::prelude::*;
use proptest::sample::{Index, select};
use serde_json::{Map, Value, json};

// ── Seed corpus ──────────────────────────────────────────────────────────────────────

const CLAUDE_FIXTURES: &[&str] = &[
    include_str!("fixtures/claude_2_1_336_turn.jsonl"),
    include_str!("fixtures/claude_2_1_340_control_compact.jsonl"),
    include_str!("fixtures/claude_2_1_340_foreground_subagent.jsonl"),
    include_str!("fixtures/claude_2_1_340_image_tool_result.jsonl"),
    include_str!("fixtures/claude_2_1_340_interactive_prompts.jsonl"),
    include_str!("fixtures/claude_2_1_340_self_started_turn.jsonl"),
    include_str!("fixtures/claude_2_1_340_subagent_background.jsonl"),
    include_str!("fixtures/claude_2_1_340_task_tools.jsonl"),
];

const CODEX_APP_SERVER_FIXTURES: &[&str] = &[
    include_str!("fixtures/codex_0_160_0_app_server_approve.jsonl"),
    include_str!("fixtures/codex_0_160_0_app_server_basic.jsonl"),
    include_str!("fixtures/codex_0_160_0_app_server_resume.jsonl"),
    include_str!("fixtures/codex_0_160_0_app_server_steer.jsonl"),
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
    r#"{"type":"item.completed","item":{"id":"item_4","type":"file_change","changes":[{"path":"src/a.rs","kind":"update"}],"status":"completed"}}"#,
    r#"{"type":"turn.completed","usage":{"input_tokens":500,"cached_input_tokens":200,"output_tokens":75}}"#,
    r#"{"type":"turn.failed","error":{"message":"boom"}}"#,
    r#"{"type":"error","message":"transient warning"}"#,
];

const GEMINI_LINES: &[&str] = &[
    r#"{"type":"init","session_id":"gem_sess_99","model":"gemini-2.5-pro"}"#,
    r#"{"type":"message","role":"user","content":"Check tests"}"#,
    r#"{"type":"message","role":"assistant","content":"Running ","delta":true}"#,
    r#"{"type":"tool_use","tool_id":"t_1","tool_name":"run_shell_command","parameters":{"command":"cargo test"}}"#,
    r#"{"type":"tool_result","tool_id":"t_1","status":"success","output":"test result: ok."}"#,
    r#"{"type":"tool_result","tool_id":"t_2","status":"error","output":"boom"}"#,
    r#"{"type":"message","role":"assistant","content":"Running checks complete."}"#,
    r#"{"type":"result","status":"success","stats":{"input_tokens":310,"output_tokens":45,"cached":100,"duration_ms":880}}"#,
    r#"{"type":"error","severity":"error","message":"quota exceeded"}"#,
];

const AGY_LINES: &[&str] = &[
    r#"{"event":"init","conversation_id":"conv-abc-123","init":{"model":"gemini-3-pro","cwd":"/ws","tools":["read_file","run_command"],"permission_mode":"auto"}}"#,
    r#"{"event":"step_update","step_update":{"conversation_id":"conv-abc-123","step_index":0,"state":"DONE","step_type":"user_input","text_delta":"hi"}}"#,
    r#"{"event":"step_update","step_update":{"conversation_id":"conv-abc-123","step_index":2,"state":"DONE","step_type":"thinking","thinking_delta":"Planning the read."}}"#,
    r#"{"event":"step_update","step_update":{"conversation_id":"conv-abc-123","step_index":3,"state":"ACTIVE","step_type":"tool","tool_name":"read_file","tool_info":{"name":"read_file","parameters":{"path":"Cargo.toml"}}}}"#,
    r#"{"event":"step_update","step_update":{"conversation_id":"conv-abc-123","step_index":3,"state":"DONE","step_type":"tool","tool_name":"read_file","tool_info":{"name":"read_file","parameters":{"path":"Cargo.toml"},"output":"[package]"}}}"#,
    r#"{"event":"step_update","step_update":{"conversation_id":"conv-abc-123","step_index":4,"state":"DONE","step_type":"tool","tool_info":{"name":"run_command","parameters":{"cmd":"false"},"error":"exit code 1"}}}"#,
    r#"{"event":"step_update","step_update":{"conversation_id":"conv-abc-123","step_index":5,"state":"DONE","step_type":"agent_response","text_delta":"Done."}}"#,
    r#"{"event":"result","conversation_id":"conv-abc-123","status":"SUCCESS","response":"Done.","duration_seconds":2,"num_turns":1,"usage":{"input_tokens":10,"output_tokens":5}}"#,
];

fn acp_updates() -> Vec<Value> {
    vec![
        json!({"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "Thinking"}}),
        json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Hello "}}),
        json!({"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "ls -la", "kind": "execute", "status": "pending", "rawInput": {"command": "ls -la"}}),
        json!({"sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed", "content": [{"type": "content", "content": {"type": "text", "text": "a\nb"}}]}),
        json!({"sessionUpdate": "tool_call", "toolCallId": "m1", "title": "hespa: bot_list", "kind": "other", "status": "in_progress", "rawInput": {}}),
        json!({"sessionUpdate": "tool_call_update", "toolCallId": "m1", "status": "failed", "rawOutput": "boom"}),
        json!({"sessionUpdate": "tool_call", "toolCallId": "e1", "title": "Edit a.rs", "kind": "edit", "status": "in_progress", "content": [{"type": "diff", "path": "/ws/a.rs", "oldText": "x", "newText": "y"}]}),
        json!({"sessionUpdate": "plan", "entries": [{"content": "Step 1", "status": "in_progress", "priority": "high"}]}),
        json!({"sessionUpdate": "available_commands_update", "availableCommands": [{"name": "review", "description": "Review", "input": {"hint": "path"}}]}),
        json!({"sessionUpdate": "current_mode_update", "currentModeId": "code"}),
        json!({"sessionUpdate": "config_option_update", "configOptions": [{"id": "model", "name": "Model", "category": "model", "currentValue": "m1", "options": [{"value": "m1", "name": "M1"}]}]}),
        json!({"sessionUpdate": "session_info_update", "title": "A title"}),
        json!({"sessionUpdate": "usage_update", "used": 1200, "size": 200000, "cost": {"amount": 0.01, "currency": "USD"}}),
    ]
}

fn acp_side_values() -> Vec<Value> {
    vec![
        json!({"protocolVersion": 1, "agentCapabilities": {"loadSession": true, "promptCapabilities": {"image": true, "embeddedContext": true}, "mcpCapabilities": {"http": true}}, "agentInfo": {"name": "agent", "version": "1.0"}, "authMethods": [{"id": "login", "name": "Login"}]}),
        json!({"sessionId": "s1", "modes": {"currentModeId": "code", "availableModes": [{"id": "code", "name": "Code"}]}, "models": {"currentModelId": "m1", "availableModels": [{"modelId": "m1", "name": "M1"}]}}),
        json!({"sessionId": "s1", "toolCall": {"toolCallId": "t9", "title": "rm -rf build", "kind": "execute", "rawInput": {"command": "rm -rf build"}}, "options": [{"optionId": "allow", "name": "Allow", "kind": "allow_once"}, {"optionId": "reject", "name": "Reject", "kind": "reject_once"}]}),
        json!({"stopReason": "end_turn", "usage": {"inputTokens": 10, "outputTokens": 5, "cachedReadTokens": 2}}),
    ]
}

/// All seed values, parsed once.
struct Corpus {
    claude: Vec<Vec<Value>>,
    codex_app_server: Vec<Vec<Value>>,
    codex_exec: Vec<Value>,
    gemini: Vec<Value>,
    agy: Vec<Value>,
    acp: Vec<Value>,
    acp_side: Vec<Value>,
    /// Every object key and short string value seen in the seeds.
    words: Vec<String>,
}

fn parse_lines(text: &str) -> Vec<Value> {
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("bad fixture line {l}: {e}")))
        .collect()
}

fn collect_words(val: &Value, out: &mut BTreeSet<String>) {
    match val {
        Value::String(s) if s.len() <= 40 => {
            out.insert(s.clone());
        }
        Value::Array(items) => items.iter().for_each(|v| collect_words(v, out)),
        Value::Object(map) => {
            for (k, v) in map {
                out.insert(k.clone());
                collect_words(v, out);
            }
        }
        _ => {}
    }
}

fn corpus() -> &'static Corpus {
    static CORPUS: OnceLock<Corpus> = OnceLock::new();
    CORPUS.get_or_init(|| {
        let claude: Vec<Vec<Value>> = CLAUDE_FIXTURES.iter().map(|f| parse_lines(f)).collect();
        let codex_app_server: Vec<Vec<Value>> = CODEX_APP_SERVER_FIXTURES
            .iter()
            .map(|f| parse_lines(f))
            .collect();
        let codex_exec = parse_lines(&CODEX_EXEC_LINES.join("\n"));
        let gemini = parse_lines(&GEMINI_LINES.join("\n"));
        let agy = parse_lines(&AGY_LINES.join("\n"));
        let acp = acp_updates();
        let acp_side = acp_side_values();
        let mut words = BTreeSet::new();
        for v in claude
            .iter()
            .flatten()
            .chain(codex_app_server.iter().flatten())
            .chain(&codex_exec)
            .chain(&gemini)
            .chain(&agy)
            .chain(&acp)
            .chain(&acp_side)
        {
            collect_words(v, &mut words);
        }
        Corpus {
            claude,
            codex_app_server,
            codex_exec,
            gemini,
            agy,
            acp,
            acp_side,
            words: words.into_iter().collect(),
        }
    })
}

// ── Strategies ───────────────────────────────────────────────────────────────────────

fn arb_string() -> impl Strategy<Value = String> {
    prop_oneof![
        3 => select(corpus().words.clone()),
        2 => any::<String>(),
        1 => Just(String::new()),
        1 => "[ \t\n]{0,3}",
        // Multi-byte characters around typical truncation lengths.
        1 => ("[a-z]{0,4}", 0usize..300).prop_map(|(p, n)| format!("{p}{}", "é🦀".repeat(n))),
    ]
}

fn arb_number(floats: bool) -> impl Strategy<Value = Value> {
    // serde_json (without `float_roundtrip`) may change the last digit of a float when
    // re-parsing, so exact round-trip properties use integers only.
    let float_weight = if floats { 1 } else { 0 };
    prop_oneof![
        2 => any::<i64>().prop_map(Value::from),
        1 => any::<u64>().prop_map(Value::from),
        float_weight => any::<f64>().prop_map(|f| json!(f)),
        1 => prop_oneof![Just(0i64), Just(-1), Just(1), Just(i64::MIN), Just(i64::MAX)].prop_map(Value::from),
    ]
}

fn arb_json() -> impl Strategy<Value = Value> {
    json_tree(true)
}

/// JSON without floats, for exact round trips.
fn arb_json_exact() -> impl Strategy<Value = Value> {
    json_tree(false)
}

fn json_tree(floats: bool) -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        arb_number(floats),
        arb_string().prop_map(Value::String),
    ];
    leaf.prop_recursive(3, 32, 6, |inner| {
        prop_oneof![
            proptest::collection::vec(inner.clone(), 0..6).prop_map(Value::Array),
            proptest::collection::vec((arb_string(), inner), 0..6)
                .prop_map(|kv| Value::Object(kv.into_iter().collect::<Map<_, _>>())),
        ]
    })
}

/// One structure-aware edit of a seed value.
#[derive(Debug, Clone)]
enum Mutation {
    /// Replace the node at the chosen path with an arbitrary value.
    Replace(Index, Value),
    /// Remove the node at the chosen path from its parent.
    Remove(Index),
    /// Add or overwrite a (likely meaningful) key on the chosen object.
    Insert(Index, String, Value),
}

fn arb_mutation() -> impl Strategy<Value = Mutation> {
    prop_oneof![
        3 => (any::<Index>(), arb_json()).prop_map(|(i, v)| Mutation::Replace(i, v)),
        1 => any::<Index>().prop_map(Mutation::Remove),
        2 => (any::<Index>(), select(corpus().words.clone()), arb_json())
            .prop_map(|(i, k, v)| Mutation::Insert(i, k, v)),
    ]
}

fn paths(val: &Value, prefix: &mut Vec<String>, out: &mut Vec<Vec<String>>) {
    out.push(prefix.clone());
    match val {
        Value::Array(items) => {
            for (i, v) in items.iter().enumerate() {
                prefix.push(i.to_string());
                paths(v, prefix, out);
                prefix.pop();
            }
        }
        Value::Object(map) => {
            for (k, v) in map {
                prefix.push(k.clone());
                paths(v, prefix, out);
                prefix.pop();
            }
        }
        _ => {}
    }
}

fn node_mut<'a>(mut val: &'a mut Value, path: &[String]) -> Option<&'a mut Value> {
    for seg in path {
        val = match val {
            Value::Array(items) => items.get_mut(seg.parse::<usize>().ok()?)?,
            Value::Object(map) => map.get_mut(seg)?,
            _ => return None,
        };
    }
    Some(val)
}

fn apply(val: &mut Value, mutation: &Mutation) {
    let mut all = Vec::new();
    paths(val, &mut Vec::new(), &mut all);
    let pick = |i: &Index| all[i.index(all.len())].clone();
    match mutation {
        Mutation::Replace(i, new) => {
            if let Some(node) = node_mut(val, &pick(i)) {
                *node = new.clone();
            }
        }
        Mutation::Remove(i) => {
            let path = pick(i);
            if let Some((last, parent)) = path.split_last()
                && let Some(node) = node_mut(val, parent)
            {
                match node {
                    Value::Array(items) => {
                        if let Ok(idx) = last.parse::<usize>()
                            && idx < items.len()
                        {
                            items.remove(idx);
                        }
                    }
                    Value::Object(map) => {
                        map.remove(last);
                    }
                    _ => {}
                }
            }
        }
        Mutation::Insert(i, key, new) => {
            if let Some(Value::Object(map)) = node_mut(val, &pick(i)) {
                map.insert(key.clone(), new.clone());
            }
        }
    }
}

/// A seed sequence with mutations applied to random lines; optionally serialized and
/// truncated at a random byte offset (rounded down to a character boundary).
#[derive(Debug, Clone)]
struct Mutated {
    lines: Vec<String>,
}

fn mutated(seeds: Vec<Vec<Value>>) -> impl Strategy<Value = Mutated> {
    let count = seeds.len();
    (
        0..count,
        proptest::collection::vec((any::<Index>(), arb_mutation()), 0..6),
        proptest::option::weighted(0.1, (any::<Index>(), any::<Index>())),
    )
        .prop_map(move |(seq, edits, truncate)| {
            let mut lines = seeds[seq].clone();
            for (line, edit) in &edits {
                if lines.is_empty() {
                    break;
                }
                let idx = line.index(lines.len());
                apply(&mut lines[idx], edit);
            }
            let mut out: Vec<String> = lines.iter().map(Value::to_string).collect();
            if let Some((line, at)) = truncate
                && !out.is_empty()
            {
                let idx = line.index(out.len());
                let s = &mut out[idx];
                let mut cut = at.index(s.len() + 1);
                while !s.is_char_boundary(cut) {
                    cut -= 1;
                }
                s.truncate(cut);
            }
            Mutated { lines: out }
        })
}

fn singletons(values: &[Value]) -> Vec<Vec<Value>> {
    vec![values.to_vec()]
}

/// Every emitted event must survive the WebSocket round trip unchanged.
fn assert_events_round_trip(events: &[EventPayload]) -> Result<(), TestCaseError> {
    for event in events {
        let text = serde_json::to_string(event)
            .map_err(|e| TestCaseError::fail(format!("serialize {event:?}: {e}")))?;
        let back: EventPayload = serde_json::from_str(&text)
            .map_err(|e| TestCaseError::fail(format!("deserialize {text}: {e}")))?;
        let (before, after) = (
            serde_json::to_value(event).unwrap(),
            serde_json::to_value(&back).unwrap(),
        );
        prop_assert!(
            json_eq(&before, &after),
            "event changed across serde: {}",
            text
        );
    }
    Ok(())
}

/// Structural equality that tolerates the last-digit float drift of serde_json.
fn json_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => match (x.as_f64(), y.as_f64()) {
            (Some(x), Some(y))
                if x.is_finite()
                    && y.is_finite()
                    && (x.fract() != 0.0 || y.fract() != 0.0 || x.abs() > 9.0e15) =>
            {
                (x - y).abs() <= x.abs().max(y.abs()) * 1e-12
            }
            _ => x == y,
        },
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(x, y)| json_eq(x, y))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).is_some_and(|w| json_eq(v, w)))
        }
        _ => a == b,
    }
}

fn values(lines: &[String]) -> Vec<Value> {
    lines
        .iter()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// `cases` unless `PROPTEST_CASES` is set (for longer local runs).
fn config(cases: u32) -> ProptestConfig {
    let mut config = ProptestConfig::default();
    if std::env::var_os("PROPTEST_CASES").is_none() {
        config.cases = cases;
    }
    config
}

proptest! {
    #![proptest_config(config(192))]

    #[test]
    fn arbitrary_text_never_panics_any_line_parser(line in prop_oneof![
        any::<String>(),
        arb_json().prop_map(|v| v.to_string()),
    ]) {
        let _ = StreamParser::new().parse_line(&line);
        let _ = parse_initialize_commands(&line);
        let _ = parse_codex_jsonl_line(&line);
        let _ = parse_gemini_jsonl_line(&line);
        let _ = parse_incoming(&line);
        let _ = wire::parse_incoming(&line);
        let mut agy = AgyStreamParser::new(false, "agy");
        let _ = agy.parse_line(&line);
        let _ = agy.finish();
        let _ = parse_agy_usage(&line);
        let _ = parse_agy_models_output(&line);
    }

    #[test]
    fn arbitrary_json_never_panics_value_parsers(val in arb_json()) {
        let _ = StreamParser::new().parse_value(&val);
        let _ = parse_context_usage_response(&val);
        let _ = parse_control_response(&val);
        let _ = parse_hook_callback(&val);
        let _ = claude_windows(&val);
        let _ = parse_codex_rate_limits_read(&val);
        let _ = AgentInfo::from_initialize(&val);
        let _ = parse_config_options(Some(&val));
        let _ = parse_permission_options(&val);
        let _ = plan_items(&val);
        let _ = slash_commands(&val);
        let mut mapper = UpdateMapper::default();
        let _ = mapper.on_update(&val);
        let _ = mapper.permission_view(&val);
        let _ = mapper.finish_turn(Ok(&val), 1, false);
        let mut codex = AppServerMapper::new("p");
        let _ = codex.on_notification("item/completed", &val);
        let _ = codex.on_request(&val, "item/commandExecution/requestApproval", &val);
    }

    #[test]
    fn mutated_claude_streams_never_panic(m in mutated(corpus().claude.clone())) {
        let mut parser = StreamParser::new();
        for line in &m.lines {
            if let Ok(events) = parser.parse_line(line) {
                assert_events_round_trip(&events)?;
            }
            let _ = parse_control_response(&serde_json::from_str(line).unwrap_or(Value::Null));
        }
    }

    #[test]
    fn mutated_codex_app_server_streams_never_panic(m in mutated(corpus().codex_app_server.clone())) {
        let mut mapper = AppServerMapper::new("fixture");
        for line in &m.lines {
            match parse_incoming(line) {
                Some(CodexIncoming::Notification { method, params }) => {
                    assert_events_round_trip(&mapper.on_notification(&method, &params))?;
                }
                Some(CodexIncoming::Request { id, method, params }) => {
                    let _ = mapper.on_request(&id, &method, &params);
                }
                Some(CodexIncoming::Response { .. }) | None => {}
            }
        }
        for val in values(&m.lines) {
            let _ = parse_codex_rate_limits_read(&val);
        }
    }

    #[test]
    fn mutated_codex_exec_gemini_and_agy_lines_never_panic(
        exec in mutated(singletons(&corpus().codex_exec)),
        gemini in mutated(singletons(&corpus().gemini)),
        agy in mutated(singletons(&corpus().agy)),
    ) {
        for line in &exec.lines {
            assert_events_round_trip(&parse_codex_jsonl_line(line).1)?;
        }
        for line in &gemini.lines {
            assert_events_round_trip(&parse_gemini_jsonl_line(line))?;
        }
        let mut parser = AgyStreamParser::new(false, "agy");
        for line in &agy.lines {
            assert_events_round_trip(&parser.parse_line(line).1)?;
        }
        assert_events_round_trip(&parser.finish())?;
    }

    #[test]
    fn mutated_acp_updates_never_panic(
        updates in mutated(singletons(&corpus().acp)),
        side in mutated(singletons(&corpus().acp_side)),
        interrupted in any::<bool>(),
        failed in any::<bool>(),
    ) {
        let mut mapper = UpdateMapper::default();
        for update in values(&updates.lines) {
            assert_events_round_trip(&mapper.on_update(&update).0)?;
        }
        let side = values(&side.lines);
        for val in &side {
            let _ = AgentInfo::from_initialize(val);
            let _ = parse_permission_options(val);
            let _ = mapper.permission_view(val.get("toolCall").unwrap_or(val));
        }
        let result = side.last().cloned().unwrap_or(Value::Null);
        let outcome = if failed { Err("agent crashed") } else { Ok(&result) };
        assert_events_round_trip(&mapper.finish_turn(outcome, 1234, interrupted))?;
    }

    #[test]
    fn acp_frames_round_trip(
        id in any::<u64>(),
        method in arb_string(),
        params in arb_json_exact(),
        code in any::<i64>(),
        message in any::<String>(),
        data in proptest::option::of(arb_json_exact()),
        is_err in any::<bool>(),
    ) {
        let line = request_frame(id, &method, params.clone()).to_string();
        match wire::parse_incoming(&line) {
            Some(AcpIncoming::Request { id: got, method: m, params: p }) => {
                prop_assert_eq!(got, json!(id));
                prop_assert_eq!(m, method.clone());
                prop_assert_eq!(p, params.clone());
            }
            other => prop_assert!(false, "request parsed as {other:?}"),
        }

        let line = notification_frame(&method, params.clone()).to_string();
        match wire::parse_incoming(&line) {
            Some(AcpIncoming::Notification { method: m, params: p }) => {
                prop_assert_eq!(m, method);
                prop_assert_eq!(p, params.clone());
            }
            other => prop_assert!(false, "notification parsed as {other:?}"),
        }

        let result = if is_err {
            Err(RpcError { code, message, data })
        } else {
            Ok(params)
        };
        let line = response_frame(&json!(id), result.clone()).to_string();
        match wire::parse_incoming(&line) {
            Some(AcpIncoming::Response { id: got, result: r }) => {
                prop_assert_eq!(got, json!(id));
                prop_assert_eq!(r, result);
            }
            other => prop_assert!(false, "response parsed as {other:?}"),
        }
    }

    #[test]
    fn codex_app_server_frames_round_trip(id in 0i64..i64::MAX, method in arb_string(), params in arb_json_exact()) {
        let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string();
        match parse_incoming(&line) {
            Some(CodexIncoming::Request { id: got, method: m, params: p }) => {
                prop_assert_eq!(got, json!(id));
                prop_assert_eq!(m, method);
                prop_assert_eq!(p, params.clone());
            }
            other => prop_assert!(false, "request parsed as {other:?}"),
        }
        let line = json!({"id": id, "result": params}).to_string();
        match parse_incoming(&line) {
            Some(CodexIncoming::Response { id: got, outcome }) => {
                prop_assert_eq!(got, id);
                prop_assert_eq!(outcome, Ok(params));
            }
            other => prop_assert!(false, "response parsed as {other:?}"),
        }
    }
}
