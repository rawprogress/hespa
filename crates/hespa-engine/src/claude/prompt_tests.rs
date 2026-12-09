//! Interactive prompt round-trips against a real Claude Code 2.1.340 recording:
//! `AskUserQuestion`, `ExitPlanMode`, `permission_suggestions` and `control_cancel_request`.

use std::collections::BTreeMap;

use hespa_proto::prompts::{self, PromptKind};
use hespa_proto::{EventPayload, PermissionBehavior};
use serde_json::{Value, json};

use super::{OpenPrompts, parser, permission_response_body};

const FIXTURE: &str = include_str!("../../tests/fixtures/claude_2_1_340_interactive_prompts.jsonl");

fn fixture_events() -> Vec<EventPayload> {
    FIXTURE
        .lines()
        .flat_map(|l| parser::parse_stream_line(l).unwrap_or_default())
        .collect()
}

fn request(tool: &str, nth: usize) -> (String, Value, Vec<Value>) {
    fixture_events()
        .into_iter()
        .filter_map(|ev| match ev {
            EventPayload::PermissionRequest {
                request_id,
                tool_name,
                input,
                suggestions,
                ..
            } if tool_name == tool => Some((request_id, input, suggestions)),
            _ => None,
        })
        .nth(nth)
        .unwrap_or_else(|| panic!("fixture has no {tool} request #{nth}"))
}

fn body_for(request_id: &str, behavior: PermissionBehavior, input: Value) -> Value {
    let prompts_map = OpenPrompts::default();
    for ev in fixture_events() {
        prompts_map.track(&ev);
    }
    let prompt = prompts_map.take(request_id);
    permission_response_body(prompt.as_ref(), behavior, input)
}

#[test]
fn ask_user_question_answer_matches_claude_code_format() {
    let (rid, input, suggestions) = request("AskUserQuestion", 0);
    assert!(suggestions.is_empty());
    assert_eq!(
        PromptKind::of("AskUserQuestion", &input),
        PromptKind::Question
    );
    let questions = prompts::parse_questions(&input);
    assert_eq!(questions.len(), 2);
    assert!(questions[1].multi_select);

    let mut answers = BTreeMap::new();
    answers.insert("Which color?".to_owned(), "Red".to_owned());
    answers.insert(
        "Which toppings?".to_owned(),
        prompts::join_answer(&["Cheese", "Ham"]),
    );
    prompts::validate_answers(&questions, &answers).unwrap();
    let body = body_for(
        &rid,
        PermissionBehavior::AllowOnce,
        prompts::input_with_answers(&input, &answers),
    );
    // Exactly what the recorded session sent and Claude Code accepted.
    let mut expected_input = input.clone();
    expected_input["answers"] = json!({"Which color?": "Red", "Which toppings?": "Cheese, Ham"});
    assert_eq!(
        body,
        json!({"behavior": "allow", "updatedInput": expected_input})
    );
    // Claude Code echoed the answers in the tool result.
    assert!(FIXTURE.contains(r#"\"Which toppings?\"=\"Cheese, Ham\""#));
}

#[test]
fn exit_plan_mode_decisions_set_the_session_mode() {
    let (rid, input, suggestions) = request("ExitPlanMode", 0);
    assert!(suggestions.is_empty());
    assert!(prompts::plan_markdown(&input).is_some_and(|p| p.contains("hello.txt")));

    let accept = body_for(&rid, PermissionBehavior::AllowAlways, input.clone());
    assert_eq!(
        accept,
        json!({
            "behavior": "allow",
            "updatedInput": input,
            "updatedPermissions": [{"type": "setMode", "mode": "acceptEdits", "destination": "session"}]
        })
    );
    let manual = body_for(&rid, PermissionBehavior::AllowOnce, input.clone());
    assert_eq!(
        manual["updatedPermissions"],
        json!([{"type": "setMode", "mode": "default", "destination": "session"}])
    );
    let reject = body_for(
        &rid,
        PermissionBehavior::Reject {
            reason: Some("Also add a README section.".to_owned()),
        },
        input,
    );
    assert_eq!(
        reject,
        json!({"behavior": "deny", "message": "Also add a README section."})
    );
}

#[test]
fn allow_always_applies_exactly_the_engine_suggestions() {
    let (rid, input, suggestions) = request("Bash", 0);
    assert_eq!(
        prompts::describe_suggestions(&suggestions).as_deref(),
        Some("Bash(mkdir -p sub/dir), Bash(touch sub/dir/a.txt)")
    );
    let body = body_for(&rid, PermissionBehavior::AllowAlways, input.clone());
    assert_eq!(
        body,
        json!({"behavior": "allow", "updatedInput": input, "updatedPermissions": suggestions})
    );

    let (write_rid, write_input, write_suggestions) = request("Write", 0);
    assert_eq!(
        prompts::describe_suggestions(&write_suggestions).as_deref(),
        Some("auto-accept edits")
    );
    let body = body_for(&write_rid, PermissionBehavior::AllowAlways, write_input);
    assert_eq!(body["updatedPermissions"], Value::Array(write_suggestions));

    // Allow once never grants rules.
    let once = body_for(&rid, PermissionBehavior::AllowOnce, input);
    assert!(once.get("updatedPermissions").is_none());
}

#[test]
fn allow_always_without_suggestions_is_allow_once() {
    let body = permission_response_body(None, PermissionBehavior::AllowAlways, json!({"a": 1}));
    assert_eq!(body, json!({"behavior": "allow", "updatedInput": {"a": 1}}));
}

#[test]
fn control_cancel_request_withdraws_the_prompt() {
    let events = fixture_events();
    let cancelled: Vec<&str> = events
        .iter()
        .filter_map(|ev| match ev {
            EventPayload::PermissionCancelled { request_id, .. } => Some(request_id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(cancelled, ["17776a10-a28b-490c-a446-2ec41468804a"]);

    let open = OpenPrompts::default();
    for ev in &events {
        open.track(ev);
    }
    assert!(open.take("17776a10-a28b-490c-a446-2ec41468804a").is_none());
    assert!(open.take("ebcdaff9-90fa-45aa-8d68-9d24cc377a2f").is_some());
}
