#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::time::Duration;

use hespa_proto::{AuthMode, PermissionMode, ReasoningEffort, SandboxMode};

use super::*;

fn launch(engine: EngineKind, workspace: &Path) -> LaunchConfig {
    LaunchConfig {
        engine,
        engine_session_id: Uuid::new_v4(),
        resume: false,
        fork_from_session_id: None,
        workspace_path: workspace.to_path_buf(),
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
        extra_mcp_servers: BTreeMap::new(),
        acp: None,
        extra_env: Vec::new(),
        antigravity_profile_dir: None,
    }
}

async fn next(rx: &mut mpsc::Receiver<EventPayload>) -> EventPayload {
    tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("event in time")
        .expect("channel open")
}

/// Collects events up to and including the next `TurnComplete` or `PermissionRequest`.
async fn until_pause(rx: &mut mpsc::Receiver<EventPayload>) -> Vec<EventPayload> {
    let mut out = Vec::new();
    loop {
        let ev = next(rx).await;
        let stop = matches!(
            ev,
            EventPayload::TurnComplete { .. } | EventPayload::PermissionRequest { .. }
        );
        out.push(ev);
        if stop {
            return out;
        }
    }
}

#[test]
fn builtin_scenarios_parse_and_unknown_ones_fail() {
    for (name, _) in BUILTIN_SCENARIOS {
        let s = Scenario::load(&format!("builtin:{name}")).unwrap();
        assert!(!s.turns.is_empty(), "{name}");
        assert!(
            s.turns.iter().any(|t| t.r#match.is_empty()),
            "{name} needs a default turn"
        );
    }
    assert!(Scenario::load("builtin:nope").is_err());
    assert!(
        Scenario::parse("{ \"turns\": [ { \"steps\": [ { \"type\": \"bogus\" } ] } ] }").is_err()
    );
}

#[test]
fn turns_are_selected_by_match_and_engine() {
    let s = Scenario::load("builtin:demo").unwrap();
    let plan = s
        .select("Please PLAN the rate limiter", EngineKind::ClaudeCode)
        .unwrap();
    assert!(plan.r#match.iter().any(|m| m == "plan"));
    let codex = s.select("anything", EngineKind::Codex).unwrap();
    assert_eq!(codex.engines, vec!["codex".to_owned()]);
    let default = s.select("anything", EngineKind::Gemini).unwrap();
    assert!(default.r#match.is_empty() && default.engines.is_empty());
}

#[tokio::test]
async fn repeat_runs_its_steps_count_times_with_the_iteration() {
    let tmp = tempfile::tempdir().unwrap();
    let factory = ScenarioEngineFactory::load("builtin:e2e").unwrap();
    let (handle, mut rx) = factory
        .spawn(launch(EngineKind::ClaudeCode, tmp.path()))
        .await
        .unwrap();
    handle
        .send_user_message(Uuid::new_v4(), "make a long history")
        .await
        .unwrap();
    let events = until_pause(&mut rx).await;
    let texts: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            EventPayload::AssistantText { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(texts.len(), 151);
    assert_eq!(texts[0], "Checked part 1.");
    assert_eq!(texts[149], "Checked part 150.");
    assert_eq!(texts[150], "Long history done.");
    let reads = events
        .iter()
        .filter(|e| matches!(e, EventPayload::ToolCall { input, .. } if input["file_path"] == "src/part_7.rs"))
        .count();
    assert_eq!(reads, 1);
}

#[tokio::test]
async fn permission_allow_runs_the_allow_branch_and_writes_files() {
    let tmp = tempfile::tempdir().unwrap();
    let factory = ScenarioEngineFactory::load("builtin:e2e").unwrap();
    let (handle, mut rx) = factory
        .spawn(launch(EngineKind::ClaudeCode, tmp.path()))
        .await
        .unwrap();
    handle
        .send_user_message(Uuid::new_v4(), "Please edit the greeting")
        .await
        .unwrap();
    let first = until_pause(&mut rx).await;
    assert!(matches!(first[0], EventPayload::SessionInit { .. }));
    let Some(EventPayload::PermissionRequest {
        request_id,
        tool_name,
        input,
        ..
    }) = first.last().cloned()
    else {
        panic!("expected a permission prompt: {first:?}");
    };
    assert_eq!(tool_name, "Edit");
    handle
        .respond_permission(&request_id, PermissionBehavior::AllowOnce, input)
        .await
        .unwrap();
    let rest = until_pause(&mut rx).await;
    let Some(EventPayload::TurnComplete {
        is_error,
        result_text,
        ..
    }) = rest.last()
    else {
        panic!("{rest:?}");
    };
    assert!(!is_error);
    assert!(result_text.as_deref().unwrap().contains("Hello, Hespa"));
    assert!(
        std::fs::read_to_string(tmp.path().join("src/greet.rs"))
            .unwrap()
            .contains("Hello, Hespa")
    );

    // Second turn: no second SessionInit; deny runs the deny branch.
    handle
        .send_user_message(Uuid::new_v4(), "edit the greeting again")
        .await
        .unwrap();
    let again = until_pause(&mut rx).await;
    assert!(
        !again
            .iter()
            .any(|e| matches!(e, EventPayload::SessionInit { .. }))
    );
    let Some(EventPayload::PermissionRequest { request_id, .. }) = again.last().cloned() else {
        panic!("{again:?}");
    };
    handle
        .respond_permission(
            &request_id,
            PermissionBehavior::Reject { reason: None },
            Value::Null,
        )
        .await
        .unwrap();
    let denied = until_pause(&mut rx).await;
    assert!(denied.iter().any(
        |e| matches!(e, EventPayload::AssistantText { text, .. } if text.contains("unchanged"))
    ));
}

#[tokio::test]
async fn questions_substitute_the_answer_and_subagents_nest() {
    let tmp = tempfile::tempdir().unwrap();
    let factory = ScenarioEngineFactory::load("builtin:e2e").unwrap();
    let (handle, mut rx) = factory
        .spawn(launch(EngineKind::Gemini, tmp.path()))
        .await
        .unwrap();
    handle
        .send_user_message(Uuid::new_v4(), "ask me something")
        .await
        .unwrap();
    let evs = until_pause(&mut rx).await;
    let Some(EventPayload::PermissionRequest {
        request_id, input, ..
    }) = evs.last().cloned()
    else {
        panic!("{evs:?}");
    };
    let mut answered = input;
    answered["answers"] = serde_json::json!({ "Which database should I use?": "SQLite" });
    handle
        .respond_permission(&request_id, PermissionBehavior::AllowOnce, answered)
        .await
        .unwrap();
    let rest = until_pause(&mut rx).await;
    assert!(rest.iter().any(
        |e| matches!(e, EventPayload::AssistantText { text, .. } if text == "Going with SQLite.")
    ));

    handle
        .send_user_message(Uuid::new_v4(), "use a subagent")
        .await
        .unwrap();
    let sub = until_pause(&mut rx).await;
    assert!(sub.iter().any(
        |e| matches!(e, EventPayload::TaskStarted { task_type, .. } if task_type == "local_agent")
    ));
    assert!(sub.iter().any(|e| matches!(e, EventPayload::SubagentActivity { event, .. } if matches!(**event, EventPayload::ToolCall { .. }))));
    assert!(
        sub.iter()
            .any(|e| matches!(e, EventPayload::TaskFinished { .. }))
    );
    let reply = sub
        .iter()
        .find_map(|e| match e {
            EventPayload::TurnComplete { result_text, .. } => result_text.clone(),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        reply, "The subagent found two Rust sources.",
        "subagent text stays out of the reply"
    );
}

#[tokio::test]
async fn failures_interrupts_and_unsafe_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let factory = ScenarioEngineFactory::load("builtin:e2e").unwrap();
    let (handle, mut rx) = factory
        .spawn(launch(EngineKind::Codex, tmp.path()))
        .await
        .unwrap();
    handle
        .send_user_message(Uuid::new_v4(), "fail please")
        .await
        .unwrap();
    let evs = until_pause(&mut rx).await;
    assert!(matches!(
        evs.last(),
        Some(EventPayload::TurnComplete { is_error: true, .. })
    ));

    handle
        .send_user_message(Uuid::new_v4(), "plan the work")
        .await
        .unwrap();
    let evs = until_pause(&mut rx).await;
    assert!(
        matches!(evs.last(), Some(EventPayload::PermissionRequest { tool_name, .. }) if tool_name == "ExitPlanMode")
    );
    handle.interrupt().await.unwrap();
    let done = until_pause(&mut rx).await;
    assert!(matches!(
        done.last(),
        Some(EventPayload::TurnComplete { is_error: true, .. })
    ));

    assert!(write_workspace_file(tmp.path(), "../escape.txt", "x").is_err());
    assert!(write_workspace_file(tmp.path(), "/etc/hosts", "x").is_err());
    assert!(write_workspace_file(tmp.path(), "ok/inside.txt", "x").is_ok());
    assert_eq!(factory.availability().len(), REPLAY_ENGINES.len());
}
