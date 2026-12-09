//! Replays sanitized `codex app-server` sessions recorded with codex-cli 0.160.0 through
//! the pure message parser and event mapper.
//!
//! The fixtures hold every server → client line of a real session (paths, account and
//! machine details replaced, long delta runs shortened):
//! - `basic`: `initialize`, `thread/start`, one turn with a plain answer.
//! - `approve`: `untrusted` + `workspace-write`, a file change approved via
//!   `item/fileChange/requestApproval` (`accept`), then `serverRequest/resolved`.
//! - `steer`: a long answer steered with `turn/steer` mid-turn.
//! - `resume`: `thread/resume` of that thread in a new process, then one more turn.

// Test-only helpers outside `#[test]` functions panic on malformed fixtures by design.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use hespa_engine::codex::app_server::{
    AppServerMapper, Incoming, PromptReply, RequestOutcome, parse_incoming,
};
use hespa_proto::EventPayload;
use hespa_proto::prompts::{self, PromptKind};
use serde_json::Value;

const BASIC: &str = include_str!("fixtures/codex_0_160_0_app_server_basic.jsonl");
const APPROVE: &str = include_str!("fixtures/codex_0_160_0_app_server_approve.jsonl");
const STEER: &str = include_str!("fixtures/codex_0_160_0_app_server_steer.jsonl");
const RESUME: &str = include_str!("fixtures/codex_0_160_0_app_server_resume.jsonl");

#[derive(Default)]
struct Replay {
    events: Vec<EventPayload>,
    responses: Vec<(i64, Result<Value, String>)>,
    prompts: Vec<(Value, PromptReply)>,
    resolved: Vec<Value>,
}

fn replay(fixture: &str) -> Replay {
    let mut mapper = AppServerMapper::new("fixture1");
    let mut out = Replay::default();
    for line in fixture.lines().filter(|l| !l.trim().is_empty()) {
        match parse_incoming(line).expect("every recorded line is JSON-RPC") {
            Incoming::Response { id, outcome } => out.responses.push((id, outcome)),
            Incoming::Notification { method, params } => {
                if method == "serverRequest/resolved" {
                    out.resolved.push(params["requestId"].clone());
                }
                out.events.extend(mapper.on_notification(&method, &params));
            }
            Incoming::Request { id, method, params } => {
                match mapper.on_request(&id, &method, &params) {
                    RequestOutcome::Prompt { prompt, event, .. } => {
                        out.prompts.push((prompt.rpc_id, prompt.reply));
                        out.events.push(*event);
                    }
                    other => panic!("unexpected outcome for {method}: {other:?}"),
                }
            }
        }
    }
    out
}

fn assistant_texts(events: &[EventPayload]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|e| match e {
            EventPayload::AssistantText { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn turn_completes(events: &[EventPayload]) -> Vec<&EventPayload> {
    events
        .iter()
        .filter(|e| matches!(e, EventPayload::TurnComplete { .. }))
        .collect()
}

/// Handshake responses: `initialize` (1), thread open (2), `turn/start` (3).
fn assert_handshake(replay: &Replay) -> String {
    let (id, init) = &replay.responses[0];
    assert_eq!(*id, 1);
    let init = init.as_ref().expect("initialize succeeds");
    assert_eq!(init["platformFamily"], "unix");
    assert!(init["userAgent"].as_str().unwrap().contains("0.160.0"));
    let (id, thread) = &replay.responses[1];
    assert_eq!(*id, 2);
    let thread = thread.as_ref().expect("thread opens");
    assert_eq!(thread["thread"]["cliVersion"], "0.160.0");
    let (id, turn) = &replay.responses[2];
    assert_eq!(*id, 3);
    assert_eq!(
        turn.as_ref().expect("turn starts")["turn"]["status"],
        "inProgress"
    );
    thread["thread"]["id"].as_str().unwrap().to_owned()
}

#[test]
fn codex_0_160_0_basic_turn_maps_text_usage_and_rate_limits() {
    let r = replay(BASIC);
    assert!(!assert_handshake(&r).is_empty());
    assert!(r.prompts.is_empty());
    let texts = assistant_texts(&r.events);
    assert_eq!(texts.len(), 1, "{:?}", r.events);
    assert!(
        r.events
            .iter()
            .any(|e| matches!(e, EventPayload::TextDelta { .. }))
    );
    assert!(r.events.iter().any(|e| matches!(e,
        EventPayload::ContextUsage { usage } if usage.used_tokens > 0 && usage.window_tokens > 0)));
    assert!(r.events.iter().any(|e| matches!(e,
        EventPayload::RateLimit { info } if info.status == "allowed" && info.rate_limit_type.is_some())));
    let completes = turn_completes(&r.events);
    assert_eq!(completes.len(), 1);
    let EventPayload::TurnComplete {
        usage, is_error, ..
    } = completes[0]
    else {
        unreachable!()
    };
    assert!(!is_error);
    assert!(usage.input_tokens > 0 && usage.output_tokens > 0);
    assert!(usage.duration_ms > 0);
    assert!(usage.context.is_some());
}

#[test]
fn codex_0_160_0_file_change_approval_becomes_a_permission_prompt() {
    let r = replay(APPROVE);
    assert_handshake(&r);

    // The approval request carries only the item id; the diff comes from `item/started`.
    let call = r
        .events
        .iter()
        .position(
            |e| matches!(e, EventPayload::ToolCall { tool_name, .. } if tool_name == "file_change"),
        )
        .expect("file change tool call");
    let prompt = r
        .events
        .iter()
        .position(|e| matches!(e, EventPayload::PermissionRequest { .. }))
        .expect("permission request");
    assert!(call < prompt);
    let EventPayload::PermissionRequest {
        request_id,
        tool_use_id,
        tool_name,
        description,
        input,
        suggestions,
    } = &r.events[prompt]
    else {
        unreachable!()
    };
    assert_eq!(request_id, "codex-fixture1-0");
    assert_eq!(tool_name, "file_change");
    assert!(tool_use_id.as_deref().unwrap().starts_with("exec-"));
    assert_eq!(
        description.as_deref(),
        Some("add: /workspace/hello.txt\nhi")
    );
    assert_eq!(input["changes"][0]["path"], "/workspace/hello.txt");
    assert_eq!(PromptKind::of(tool_name, input), PromptKind::Permission);
    assert!(prompts::describe_suggestions(suggestions).is_some());
    assert_eq!(r.prompts.len(), 1);
    assert_eq!(r.prompts[0].0, Value::from(0));
    assert_eq!(r.prompts[0].1, PromptReply::FileChange);
    // Codex reports the answered request as resolved.
    assert_eq!(r.resolved, vec![Value::from(0)]);

    assert!(r.events.iter().any(|e| matches!(e,
        EventPayload::ToolResult { tool_use_id: id, is_error: false, .. } if Some(id) == tool_use_id.as_ref())));
    assert_eq!(assistant_texts(&r.events).last(), Some(&"done"));
    let completes = turn_completes(&r.events);
    assert_eq!(completes.len(), 1);
    let EventPayload::TurnComplete {
        usage, is_error, ..
    } = completes[0]
    else {
        unreachable!()
    };
    assert!(!is_error);
    // Two model requests in this turn: the turn's usage sums both `last` blocks.
    assert_eq!(usage.input_tokens, 14_907 + 15_360);
}

#[test]
fn codex_0_160_0_steered_turn_keeps_one_turn_with_both_answers() {
    let r = replay(STEER);
    assert_handshake(&r);
    // `turn/steer` answered with the running turn's id.
    let (id, steer) = &r.responses[3];
    assert_eq!(*id, 4);
    let turn_id = steer.as_ref().expect("steer accepted")["turnId"].clone();
    assert!(turn_id.is_string());
    let texts = assistant_texts(&r.events);
    assert_eq!(texts.len(), 2, "{texts:?}");
    assert!(texts[1].contains("STEERED"));
    assert_eq!(turn_completes(&r.events).len(), 1);
}

#[test]
fn codex_0_160_0_resumed_thread_continues_in_a_new_process() {
    let r = replay(RESUME);
    let (id, init) = &r.responses[0];
    assert_eq!(*id, 1);
    assert!(init.is_ok());
    let (id, thread) = &r.responses[1];
    assert_eq!(*id, 2);
    assert!(thread.as_ref().expect("thread resumes")["thread"]["id"].is_string());
    // The restored usage arrives before the turn and only updates the context meter.
    let first_usage = r
        .events
        .iter()
        .position(|e| matches!(e, EventPayload::ContextUsage { .. }))
        .unwrap();
    let first_text = r
        .events
        .iter()
        .position(|e| matches!(e, EventPayload::TextDelta { .. }))
        .unwrap();
    assert!(first_usage < first_text);
    assert_eq!(assistant_texts(&r.events).len(), 1);
    let completes = turn_completes(&r.events);
    assert_eq!(completes.len(), 1);
    let EventPayload::TurnComplete {
        usage, is_error, ..
    } = completes[0]
    else {
        unreachable!()
    };
    assert!(!is_error);
    // Usage restored with the thread is not billed to the new turn.
    assert!(usage.input_tokens < 30_383);
}
