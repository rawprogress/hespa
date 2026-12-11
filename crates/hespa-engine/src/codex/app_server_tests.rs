//! In-process fake `codex app-server` tests: handshake, turns, steering, approvals,
//! questions, interrupt, resume, fork, live mode switch and failure paths.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use hespa_proto::prompts::{self, PromptKind};
use hespa_proto::{
    AuthMode, EngineKind, EventPayload, PermissionBehavior, PermissionMode, ReasoningEffort,
    SandboxMode, TaskListStatus,
};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf};
use tokio::sync::mpsc;
use uuid::Uuid;

use super::app_server::{AppServerHandle, AppServerIo};
use super::policy::codex_mcp_plan;
use crate::util::persist_native_session_id;
use crate::{EngineError, EngineHandle, LaunchConfig};

const WAIT: Duration = Duration::from_secs(5);

/// Server side of the fake: reads client lines, writes server lines.
struct FakeServer {
    lines: tokio::io::Lines<BufReader<ReadHalf<DuplexStream>>>,
    writer: WriteHalf<DuplexStream>,
}

impl FakeServer {
    async fn recv(&mut self) -> Value {
        let line = tokio::time::timeout(WAIT, self.lines.next_line())
            .await
            .expect("client message in time")
            .expect("readable pipe")
            .expect("client message");
        serde_json::from_str(&line).expect("client sends JSON")
    }

    /// Next client request with `method`; returns `(id, params)`.
    async fn expect_request(&mut self, method: &str) -> (Value, Value) {
        let msg = self.recv().await;
        assert_eq!(msg["method"], method, "unexpected client message: {msg}");
        (msg["id"].clone(), msg["params"].clone())
    }

    async fn send(&mut self, msg: Value) {
        let mut line = msg.to_string();
        line.push('\n');
        self.writer.write_all(line.as_bytes()).await.unwrap();
        self.writer.flush().await.unwrap();
    }

    async fn reply(&mut self, id: &Value, result: Value) {
        self.send(json!({ "id": id, "result": result })).await;
    }

    async fn notify(&mut self, method: &str, params: Value) {
        self.send(json!({ "method": method, "params": params }))
            .await;
    }

    /// Answers `initialize` and swallows `initialized`.
    async fn initialize(&mut self) {
        let (id, params) = self.expect_request("initialize").await;
        assert_eq!(params["clientInfo"]["name"], "hespa");
        self.reply(
            &id,
            json!({
                "userAgent": "hespa/0.160.0",
                "codexHome": "/tmp/codex-home",
                "platformFamily": "unix",
                "platformOs": "linux",
            }),
        )
        .await;
        let initialized = self.recv().await;
        assert_eq!(initialized["method"], "initialized");
        assert!(initialized.get("id").is_none());
    }

    /// Answers a thread-opening request with `thread_id`.
    async fn open_thread(&mut self, method: &str, thread_id: &str) -> Value {
        let (id, params) = self.expect_request(method).await;
        self.reply(&id, thread_response(thread_id)).await;
        params
    }

    async fn start_turn(&mut self, turn_id: &str) -> Value {
        let (id, params) = self.expect_request("turn/start").await;
        self.reply(&id, json!({ "turn": turn(turn_id, "inProgress") }))
            .await;
        self.notify(
            "turn/started",
            json!({ "threadId": "thr_1", "turn": turn(turn_id, "inProgress") }),
        )
        .await;
        params
    }

    async fn complete_turn(&mut self, turn_id: &str, status: &str) {
        let mut t = turn(turn_id, status);
        t["durationMs"] = json!(1234);
        if status == "failed" {
            t["error"] = json!({ "message": "boom" });
        }
        self.notify("turn/completed", json!({ "threadId": "thr_1", "turn": t }))
            .await;
    }
}

fn turn(id: &str, status: &str) -> Value {
    json!({ "id": id, "items": [], "status": status, "error": null })
}

fn thread_response(thread_id: &str) -> Value {
    json!({
        "thread": {
            "id": thread_id,
            "cliVersion": "0.160.0",
            "model": "gpt-test",
            "turns": [],
        },
        "model": "gpt-test",
        "modelProvider": "openai",
        "cwd": "/tmp/ws",
        "approvalPolicy": "untrusted",
        "approvalsReviewer": "user",
        "sandbox": { "type": "workspaceWrite" },
    })
}

fn config(state_dir: &Path, mode: PermissionMode) -> LaunchConfig {
    LaunchConfig {
        engine: EngineKind::Codex,
        engine_session_id: Uuid::new_v4(),
        resume: false,
        fork_from_session_id: None,
        workspace_path: PathBuf::from("/tmp/codex-app-server-ws"),
        model: Some("gpt-test".to_owned()),
        effort: ReasoningEffort::Low,
        auth_mode: AuthMode::Subscription,
        permissions: mode,
        mcp_config_path: None,
        append_system_prompt: Some("Persona note.".to_owned()),
        sandbox: SandboxMode::Off,
        sandbox_image: None,
        sandbox_network_none: false,
        session_name: None,
        state_dir: Some(state_dir.to_path_buf()),
        acp: None,
        extra_env: Vec::new(),
        extra_mcp_servers: [(
            "github".to_owned(),
            json!({ "command": "npx", "args": ["github-mcp"], "env": { "GITHUB_TOKEN": "gh" } }),
        )]
        .into(),
        antigravity_profile_dir: None,
    }
}

/// Connects a handle to a fake server; `serve` runs the server side of the handshake.
async fn connect<F, Fut>(
    cfg: LaunchConfig,
    serve: F,
) -> (
    Result<(AppServerHandle, mpsc::Receiver<EventPayload>), EngineError>,
    FakeServer,
)
where
    F: FnOnce(FakeServer) -> Fut,
    Fut: std::future::Future<Output = FakeServer>,
{
    let (client, server) = tokio::io::duplex(1 << 16);
    let (client_read, client_write) = tokio::io::split(client);
    let (server_read, server_write) = tokio::io::split(server);
    let fake = FakeServer {
        lines: BufReader::new(server_read).lines(),
        writer: server_write,
    };
    let io = AppServerIo {
        reader: Box::new(client_read),
        writer: Box::new(client_write),
        child: None,
        stderr_tail: None,
    };
    let mcp = codex_mcp_plan(&cfg);
    let (connected, fake) = tokio::join!(
        AppServerHandle::connect(io, cfg, &mcp, Duration::from_secs(2)),
        serve(fake)
    );
    (connected, fake)
}

async fn next_event(rx: &mut mpsc::Receiver<EventPayload>) -> EventPayload {
    tokio::time::timeout(WAIT, rx.recv())
        .await
        .expect("event in time")
        .expect("event")
}

/// Collects events until (and including) `TurnComplete`.
async fn until_turn_complete(rx: &mut mpsc::Receiver<EventPayload>) -> Vec<EventPayload> {
    let mut events = Vec::new();
    loop {
        let ev = next_event(rx).await;
        let done = matches!(ev, EventPayload::TurnComplete { .. });
        events.push(ev);
        if done {
            return events;
        }
    }
}

/// Waits until the event channel yields a matching event.
async fn wait_for(
    rx: &mut mpsc::Receiver<EventPayload>,
    pred: impl Fn(&EventPayload) -> bool,
) -> EventPayload {
    loop {
        let ev = next_event(rx).await;
        if pred(&ev) {
            return ev;
        }
    }
}

fn sidecar(state_dir: &Path, sid: Uuid) -> PathBuf {
    state_dir.join(format!("native-session-{sid}.txt"))
}

#[tokio::test]
async fn handshake_turn_streaming_usage_plan_and_completion() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path(), PermissionMode::Manual);
    let sid = cfg.engine_session_id;
    let (connected, mut fake) = connect(cfg, |mut fake| async move {
        fake.initialize().await;
        let params = fake.open_thread("thread/start", "thr_1").await;
        assert_eq!(params["cwd"], "/tmp/codex-app-server-ws");
        assert_eq!(params["model"], "gpt-test");
        assert_eq!(params["approvalPolicy"], "untrusted");
        assert_eq!(params["approvalsReviewer"], "user");
        assert_eq!(params["sandbox"], "workspace-write");
        assert_eq!(params["config"]["model_reasoning_effort"], "low");
        assert_eq!(params["config"]["mcp_servers"]["github"]["command"], "npx");
        assert_eq!(
            params["config"]["mcp_servers"]["github"]["env"]["GITHUB_TOKEN"],
            "gh"
        );
        fake
    })
    .await;
    let (handle, mut rx) = connected.unwrap();
    assert!(handle.supports_mid_turn_steer());
    assert!(handle.capabilities().supports_interactive_permissions);

    let init = next_event(&mut rx).await;
    assert!(matches!(
        &init,
        EventPayload::SessionInit { model, claude_code_version, permission_mode, mcp_servers, .. }
            if model == "gpt-test" && claude_code_version == "codex-cli 0.160.0"
                && permission_mode == "manual" && mcp_servers == &["github".to_owned()]
    ));
    assert_eq!(
        std::fs::read_to_string(sidecar(tmp.path(), sid)).unwrap(),
        "thr_1"
    );

    let send = handle.send_user_message(Uuid::new_v4(), "hello");
    let (sent, params) = tokio::join!(send, fake.start_turn("turn_1"));
    sent.unwrap();
    assert_eq!(params["threadId"], "thr_1");
    assert_eq!(params["effort"], "low");
    assert_eq!(params["model"], "gpt-test");
    assert_eq!(params["approvalPolicy"], "untrusted");
    assert_eq!(params["sandboxPolicy"], json!({ "type": "workspaceWrite" }));
    let text = params["input"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("<hespa_context>\nPersona note.\n</hespa_context>"));
    assert!(text.ends_with("hello"));

    fake.notify(
        "item/started",
        json!({ "threadId": "thr_1", "turnId": "turn_1", "item": {
            "type": "commandExecution", "id": "cmd_1", "command": "ls", "cwd": "/tmp/ws",
            "commandActions": [], "status": "inProgress" } }),
    )
    .await;
    fake.notify(
        "item/completed",
        json!({ "threadId": "thr_1", "turnId": "turn_1", "item": {
            "type": "commandExecution", "id": "cmd_1", "command": "ls", "cwd": "/tmp/ws",
            "commandActions": [], "status": "completed", "exitCode": 0,
            "aggregatedOutput": "a.txt\n" } }),
    )
    .await;
    fake.notify(
        "turn/plan/updated",
        json!({ "threadId": "thr_1", "turnId": "turn_1", "plan": [
            { "step": "Read", "status": "completed" },
            { "step": "Write", "status": "inProgress" } ] }),
    )
    .await;
    fake.notify(
        "item/reasoning/summaryTextDelta",
        json!({ "threadId": "thr_1", "turnId": "turn_1", "itemId": "rs_1", "delta": "Thinking", "summaryIndex": 0 }),
    )
    .await;
    fake.notify(
        "item/agentMessage/delta",
        json!({ "threadId": "thr_1", "turnId": "turn_1", "itemId": "msg_1", "delta": "Hi" }),
    )
    .await;
    fake.notify(
        "item/completed",
        json!({ "threadId": "thr_1", "turnId": "turn_1", "item": {
            "type": "agentMessage", "id": "msg_1", "text": "Hi there" } }),
    )
    .await;
    for (input, total) in [(100, 120), (300, 330)] {
        fake.notify(
            "thread/tokenUsage/updated",
            json!({ "threadId": "thr_1", "turnId": "turn_1", "tokenUsage": {
                "total": { "totalTokens": 0, "inputTokens": 0, "cachedInputTokens": 0, "outputTokens": 0, "reasoningOutputTokens": 0 },
                "last": { "totalTokens": total, "inputTokens": input, "cachedInputTokens": 50,
                          "outputTokens": total - input, "reasoningOutputTokens": 10 },
                "modelContextWindow": 1000 } }),
        )
        .await;
    }
    fake.notify(
        "account/rateLimits/updated",
        json!({ "rateLimits": {
            "primary": { "usedPercent": 10, "windowDurationMins": 300, "resetsAt": 1700000000 },
            "secondary": { "usedPercent": 85, "windowDurationMins": 10080, "resetsAt": 1700500000 } } }),
    )
    .await;
    fake.complete_turn("turn_1", "completed").await;

    let events = until_turn_complete(&mut rx).await;
    assert!(events.iter().any(|e| matches!(e,
        EventPayload::ToolCall { tool_use_id, tool_name, input }
            if tool_use_id == "cmd_1" && tool_name == "command_execution" && input["command"] == "ls")));
    assert!(events.iter().any(|e| matches!(e,
        EventPayload::ToolResult { tool_use_id, content, is_error: false }
            if tool_use_id == "cmd_1" && content == "a.txt\n")));
    assert!(events.iter().any(|e| matches!(e,
        EventPayload::TaskListUpdated { items }
            if items.len() == 2 && items[0].status == TaskListStatus::Completed
                && items[1].status == TaskListStatus::InProgress)));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, EventPayload::ThinkingDelta { text } if text == "Thinking"))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, EventPayload::TextDelta { text } if text == "Hi"))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, EventPayload::AssistantText { text, .. } if text == "Hi there"))
    );
    assert!(events.iter().any(|e| matches!(e,
        EventPayload::ContextUsage { usage } if usage.used_tokens == 320 && usage.window_tokens == 1000)));
    assert!(events.iter().any(|e| matches!(e,
        EventPayload::RateLimit { info }
            if info.status == "allowed_warning"
                && info.rate_limit_type.as_deref() == Some("seven_day")
                && info.utilization == Some(0.85)
                && info.resets_at == Some(1_700_500_000))));
    let Some(EventPayload::TurnComplete {
        usage,
        is_error,
        result_text,
    }) = events.last()
    else {
        panic!("turn must end with TurnComplete");
    };
    assert!(!is_error);
    assert_eq!(result_text.as_deref(), Some("Hi there"));
    assert_eq!(usage.input_tokens, 400);
    assert_eq!(usage.cache_read_tokens, 100);
    assert_eq!(usage.output_tokens, 50);
    assert_eq!(usage.thinking_tokens, 20);
    assert_eq!(usage.duration_ms, 1234);
    assert_eq!(usage.context.map(|c| c.used_tokens), Some(320));

    // The persona note is only sent once.
    let send = handle.send_user_message(Uuid::new_v4(), "again");
    let (sent, params) = tokio::join!(send, fake.start_turn("turn_2"));
    sent.unwrap();
    assert_eq!(params["input"][0]["text"], "again");
    handle.stop().await.unwrap();
}

#[tokio::test]
async fn messages_during_a_turn_steer_it_and_start_a_new_turn_afterwards() {
    let tmp = tempfile::tempdir().unwrap();
    let (connected, mut fake) = connect(
        config(tmp.path(), PermissionMode::Manual),
        |mut f| async move {
            f.initialize().await;
            f.open_thread("thread/start", "thr_1").await;
            f
        },
    )
    .await;
    let (handle, mut rx) = connected.unwrap();
    let send = handle.send_user_message(Uuid::new_v4(), "first");
    let (sent, _) = tokio::join!(send, fake.start_turn("turn_1"));
    sent.unwrap();
    // Let the reader record `turn/started`.
    tokio::time::sleep(Duration::from_millis(50)).await;

    let steer = handle.send_user_message(Uuid::new_v4(), "also this");
    let serve = async {
        let (id, params) = fake.expect_request("turn/steer").await;
        fake.reply(&id, json!({ "turnId": "turn_1" })).await;
        params
    };
    let (steered, params) = tokio::join!(steer, serve);
    steered.unwrap();
    assert_eq!(params["threadId"], "thr_1");
    assert_eq!(params["expectedTurnId"], "turn_1");
    assert_eq!(params["input"][0]["text"], "also this");

    fake.complete_turn("turn_1", "completed").await;
    until_turn_complete(&mut rx).await;

    // After the turn ended, a message starts a turn of its own.
    let send = handle.send_user_message(Uuid::new_v4(), "next");
    let (sent, params) = tokio::join!(send, fake.start_turn("turn_2"));
    sent.unwrap();
    assert_eq!(params["input"][0]["text"], "next");

    // A steer that loses the race against the end of the turn becomes a new turn.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let late = handle.send_user_message(Uuid::new_v4(), "late");
    let serve = async {
        let (id, _) = fake.expect_request("turn/steer").await;
        fake.send(json!({ "id": id, "error": { "code": -32600, "message": "no active turn" } }))
            .await;
        fake.start_turn("turn_3").await
    };
    let (sent, params) = tokio::join!(late, serve);
    sent.unwrap();
    assert_eq!(params["input"][0]["text"], "late");
    handle.stop().await.unwrap();
}

#[tokio::test]
async fn approvals_become_permission_prompts_and_answers_go_back() {
    let tmp = tempfile::tempdir().unwrap();
    let (connected, mut fake) = connect(
        config(tmp.path(), PermissionMode::Manual),
        |mut f| async move {
            f.initialize().await;
            f.open_thread("thread/start", "thr_1").await;
            f
        },
    )
    .await;
    let (handle, mut rx) = connected.unwrap();
    let send = handle.send_user_message(Uuid::new_v4(), "edit");
    let (sent, _) = tokio::join!(send, fake.start_turn("turn_1"));
    sent.unwrap();

    // File change: the diff comes from the `item/started` that precedes the request.
    fake.notify(
        "item/started",
        json!({ "threadId": "thr_1", "turnId": "turn_1", "item": {
            "type": "fileChange", "id": "fc_1", "status": "inProgress",
            "changes": [{ "path": "/tmp/ws/hello.txt", "kind": { "type": "add" }, "diff": "hi\n" }] } }),
    )
    .await;
    fake.send(json!({ "id": 0, "method": "item/fileChange/requestApproval", "params": {
        "threadId": "thr_1", "turnId": "turn_1", "itemId": "fc_1", "startedAtMs": 1, "reason": null, "grantRoot": null } }))
        .await;
    let call = wait_for(&mut rx, |e| matches!(e, EventPayload::ToolCall { .. })).await;
    assert!(
        matches!(&call, EventPayload::ToolCall { tool_name, input, .. }
        if tool_name == "file_change" && input["changes"][0]["kind"] == "add" && input["changes"][0]["diff"] == "hi\n")
    );
    let EventPayload::PermissionRequest {
        request_id,
        tool_use_id,
        tool_name,
        description,
        input,
        suggestions,
    } = wait_for(&mut rx, |e| {
        matches!(e, EventPayload::PermissionRequest { .. })
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!(tool_name, "file_change");
    assert_eq!(tool_use_id.as_deref(), Some("fc_1"));
    assert_eq!(description.as_deref(), Some("add: /tmp/ws/hello.txt\nhi"));
    assert_eq!(PromptKind::of(&tool_name, &input), PromptKind::Permission);
    assert_eq!(
        prompts::describe_suggestions(&suggestions).as_deref(),
        Some("file changes for the rest of this session")
    );
    handle
        .respond_permission(&request_id, PermissionBehavior::AllowAlways, input)
        .await
        .unwrap();
    let answer = fake.recv().await;
    assert_eq!(
        answer,
        json!({ "id": 0, "result": { "decision": "acceptForSession" } })
    );

    // Command: deny.
    fake.send(
        json!({ "id": 1, "method": "item/commandExecution/requestApproval", "params": {
        "threadId": "thr_1", "turnId": "turn_1", "itemId": "cmd_9", "startedAtMs": 1,
        "command": "rm -rf build", "cwd": "/tmp/ws", "reason": "clean up" } }),
    )
    .await;
    let EventPayload::PermissionRequest {
        request_id,
        tool_name,
        description,
        input,
        suggestions,
        ..
    } = wait_for(&mut rx, |e| {
        matches!(e, EventPayload::PermissionRequest { .. })
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!(tool_name, "command_execution");
    assert_eq!(description.as_deref(), Some("$ rm -rf build\nclean up"));
    assert_eq!(input["command"], "rm -rf build");
    assert_eq!(
        prompts::describe_suggestions(&suggestions).as_deref(),
        Some("`rm -rf build` for the rest of this session")
    );
    handle
        .respond_permission(
            &request_id,
            PermissionBehavior::Reject {
                reason: Some("no".to_owned()),
            },
            input,
        )
        .await
        .unwrap();
    assert_eq!(
        fake.recv().await,
        json!({ "id": 1, "result": { "decision": "decline" } })
    );

    // A prompt Codex resolves itself (e.g. the turn moved on) is withdrawn.
    fake.send(json!({ "id": 2, "method": "item/commandExecution/requestApproval", "params": {
        "threadId": "thr_1", "turnId": "turn_1", "itemId": "cmd_10", "startedAtMs": 1, "command": "make" } }))
        .await;
    let EventPayload::PermissionRequest { request_id, .. } = wait_for(&mut rx, |e| {
        matches!(e, EventPayload::PermissionRequest { .. })
    })
    .await
    else {
        unreachable!()
    };
    fake.notify(
        "serverRequest/resolved",
        json!({ "threadId": "thr_1", "requestId": 2 }),
    )
    .await;
    let cancelled = wait_for(&mut rx, |e| {
        matches!(e, EventPayload::PermissionCancelled { .. })
    })
    .await;
    assert!(
        matches!(cancelled, EventPayload::PermissionCancelled { request_id: id, .. } if id == request_id)
    );
    // Answering it afterwards is a no-op, not an error.
    handle
        .respond_permission(&request_id, PermissionBehavior::AllowOnce, json!({}))
        .await
        .unwrap();

    // Additional permissions: granted for the turn.
    fake.send(json!({ "id": 3, "method": "item/permissions/requestApproval", "params": {
        "threadId": "thr_1", "turnId": "turn_1", "itemId": "p_1", "startedAtMs": 1, "cwd": "/tmp/ws",
        "permissions": { "network": { "enabled": true } }, "reason": "fetch deps" } }))
        .await;
    let EventPayload::PermissionRequest {
        request_id, input, ..
    } = wait_for(&mut rx, |e| {
        matches!(e, EventPayload::PermissionRequest { .. })
    })
    .await
    else {
        unreachable!()
    };
    handle
        .respond_permission(&request_id, PermissionBehavior::AllowOnce, input)
        .await
        .unwrap();
    assert_eq!(
        fake.recv().await,
        json!({ "id": 3, "result": { "permissions": { "network": { "enabled": true } }, "scope": "turn" } })
    );
    handle.stop().await.unwrap();
}

#[tokio::test]
async fn request_user_input_becomes_a_question_card() {
    let tmp = tempfile::tempdir().unwrap();
    let (connected, mut fake) = connect(
        config(tmp.path(), PermissionMode::Manual),
        |mut f| async move {
            f.initialize().await;
            f.open_thread("thread/start", "thr_1").await;
            f
        },
    )
    .await;
    let (handle, mut rx) = connected.unwrap();
    fake.send(json!({ "id": "q-1", "method": "item/tool/requestUserInput", "params": {
        "threadId": "thr_1", "turnId": "turn_1", "itemId": "ui_1", "isBlocking": true,
        "questions": [
            { "id": "indent", "header": "Indent", "question": "Tabs or spaces?",
              "options": [ { "label": "Tabs", "description": "One tab" }, { "label": "Spaces", "description": "Four spaces" } ] },
            { "id": "name", "header": "Name", "question": "Project name?", "isOther": true }
        ] } }))
        .await;
    let EventPayload::PermissionRequest {
        request_id,
        tool_name,
        input,
        ..
    } = wait_for(&mut rx, |e| {
        matches!(e, EventPayload::PermissionRequest { .. })
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!(PromptKind::of(&tool_name, &input), PromptKind::Question);
    let questions = prompts::parse_questions(&input);
    assert_eq!(questions.len(), 2);
    assert_eq!(questions[0].options[1].label, "Spaces");
    assert!(questions[1].options.is_empty());

    // The daemon merges validated answers into the input (`answer_question`).
    let answers: BTreeMap<String, String> = [
        ("Tabs or spaces?".to_owned(), "Spaces".to_owned()),
        ("Project name?".to_owned(), "hespa".to_owned()),
    ]
    .into();
    prompts::validate_answers(&questions, &answers).unwrap();
    let answered = prompts::input_with_answers(&input, &answers);
    handle
        .respond_permission(&request_id, PermissionBehavior::AllowOnce, answered)
        .await
        .unwrap();
    assert_eq!(
        fake.recv().await,
        json!({ "id": "q-1", "result": { "answers": {
            "indent": { "answers": ["Spaces"] },
            "name": { "answers": ["hespa"] } } } })
    );

    // A denied question returns no answers.
    fake.send(
        json!({ "id": "q-2", "method": "item/tool/requestUserInput", "params": {
        "threadId": "thr_1", "turnId": "turn_1", "itemId": "ui_2", "isBlocking": true,
        "questions": [ { "id": "x", "header": "X", "question": "Continue?" } ] } }),
    )
    .await;
    let EventPayload::PermissionRequest {
        request_id, input, ..
    } = wait_for(&mut rx, |e| {
        matches!(e, EventPayload::PermissionRequest { .. })
    })
    .await
    else {
        unreachable!()
    };
    handle
        .respond_permission(
            &request_id,
            PermissionBehavior::Reject { reason: None },
            input,
        )
        .await
        .unwrap();
    assert_eq!(
        fake.recv().await,
        json!({ "id": "q-2", "result": { "answers": {} } })
    );

    // Unsupported requests are declined or rejected, never left hanging.
    fake.send(json!({ "id": 7, "method": "mcpServer/elicitation/request", "params": {
        "threadId": "thr_1", "serverName": "docs", "mode": "form", "message": "Pick one", "requestedSchema": {} } }))
        .await;
    assert_eq!(
        fake.recv().await,
        json!({ "id": 7, "result": { "action": "decline" } })
    );
    let notice = wait_for(&mut rx, |e| matches!(e, EventPayload::SystemNotice { .. })).await;
    assert!(matches!(notice, EventPayload::SystemNotice { message } if message.contains("`docs`")));
    fake.send(json!({ "id": 8, "method": "item/tool/call", "params": {} }))
        .await;
    let rejected = fake.recv().await;
    assert_eq!(rejected["id"], 8);
    assert_eq!(rejected["error"]["code"], -32601);
    handle.stop().await.unwrap();
}

#[tokio::test]
async fn interrupt_and_failed_turns_end_with_an_error_turn_complete() {
    let tmp = tempfile::tempdir().unwrap();
    let (connected, mut fake) = connect(
        config(tmp.path(), PermissionMode::Manual),
        |mut f| async move {
            f.initialize().await;
            f.open_thread("thread/start", "thr_1").await;
            f
        },
    )
    .await;
    let (handle, mut rx) = connected.unwrap();

    // Nothing running: interrupt is a no-op.
    handle.interrupt().await.unwrap();

    let send = handle.send_user_message(Uuid::new_v4(), "long task");
    let (sent, _) = tokio::join!(send, fake.start_turn("turn_1"));
    sent.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    let interrupt = handle.interrupt();
    let serve = async {
        let (id, params) = fake.expect_request("turn/interrupt").await;
        fake.reply(&id, json!({})).await;
        fake.complete_turn("turn_1", "interrupted").await;
        params
    };
    let (interrupted, params) = tokio::join!(interrupt, serve);
    interrupted.unwrap();
    assert_eq!(params, json!({ "threadId": "thr_1", "turnId": "turn_1" }));
    let events = until_turn_complete(&mut rx).await;
    assert!(
        matches!(events.last(), Some(EventPayload::TurnComplete { is_error: true, result_text: Some(t), .. }) if t == "Interrupted")
    );

    // Codex keeps reporting the command of the interrupted turn when it finally exits; that
    // must not show up as new activity (the daemon would take it for a self-started turn).
    fake.notify(
        "item/completed",
        json!({ "threadId": "thr_1", "turnId": "turn_1", "completedAtMs": 1,
                "item": { "type": "commandExecution", "id": "cmd_late", "command": "sleep 97",
                          "status": "completed", "aggregatedOutput": "" } }),
    )
    .await;

    // A failed turn reports its error once.
    let send = handle.send_user_message(Uuid::new_v4(), "fail");
    let (sent, _) = tokio::join!(send, fake.start_turn("turn_2"));
    sent.unwrap();
    fake.notify(
        "error",
        json!({ "threadId": "thr_1", "turnId": "turn_2", "willRetry": true, "error": { "message": "429" } }),
    )
    .await;
    fake.complete_turn("turn_2", "failed").await;
    let events = until_turn_complete(&mut rx).await;
    assert!(events.iter().any(
        |e| matches!(e, EventPayload::SystemNotice { message } if message.contains("retrying"))
    ));
    let errors: Vec<_> = events
        .iter()
        .filter(|e| matches!(e, EventPayload::Error { .. }))
        .collect();
    assert_eq!(errors.len(), 1, "{events:?}");
    assert!(
        matches!(events.last(), Some(EventPayload::TurnComplete { is_error: true, result_text: Some(t), .. }) if t == "boom")
    );
    assert!(
        !events.iter().any(|e| matches!(
            e,
            EventPayload::ToolResult { tool_use_id, .. } | EventPayload::ToolCall { tool_use_id, .. }
                if tool_use_id == "cmd_late"
        )),
        "late item of the interrupted turn leaked: {events:?}"
    );
    handle.stop().await.unwrap();
}

#[tokio::test]
async fn mcp_tool_approvals_become_permission_prompts() {
    let tmp = tempfile::tempdir().unwrap();
    let (connected, mut fake) = connect(
        config(tmp.path(), PermissionMode::Manual),
        |mut f| async move {
            f.initialize().await;
            f.open_thread("thread/start", "thr_1").await;
            f
        },
    )
    .await;
    let (handle, mut rx) = connected.unwrap();
    let send = handle.send_user_message(Uuid::new_v4(), "remember this");
    let (sent, _) = tokio::join!(send, fake.start_turn("turn_1"));
    sent.unwrap();
    fake.notify(
        "item/started",
        json!({ "threadId": "thr_1", "turnId": "turn_1", "startedAtMs": 1,
                "item": { "type": "mcpToolCall", "id": "mcp_1", "server": "hespa",
                          "tool": "memory_remember", "status": "inProgress",
                          "arguments": { "subject": "sky" } } }),
    )
    .await;
    let approval = |id: i64| {
        json!({ "id": id, "method": "mcpServer/elicitation/request", "params": {
            "threadId": "thr_1", "turnId": "turn_1", "serverName": "hespa", "mode": "form",
            "_meta": { "codex_approval_kind": "mcp_tool_call", "persist": ["session", "always"],
                       "tool_description": "Store a fact", "tool_params": { "subject": "sky" } },
            "message": "Allow the hespa MCP server to run tool \"memory_remember\"?",
            "requestedSchema": { "type": "object", "properties": {} } } })
    };

    // "Always allow" accepts and asks Codex to remember the tool for the session.
    fake.send(approval(11)).await;
    let EventPayload::PermissionRequest {
        request_id,
        tool_use_id,
        tool_name,
        description,
        input,
        suggestions,
    } = wait_for(&mut rx, |e| {
        matches!(e, EventPayload::PermissionRequest { .. })
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!(tool_name, "mcp__hespa__memory_remember");
    assert_eq!(tool_use_id.as_deref(), Some("mcp_1"));
    assert_eq!(input, json!({ "subject": "sky" }));
    assert!(description.unwrap_or_default().contains("memory_remember"));
    assert_eq!(suggestions.len(), 1);
    handle
        .respond_permission(&request_id, PermissionBehavior::AllowAlways, input)
        .await
        .unwrap();
    assert_eq!(
        fake.recv().await,
        json!({ "id": 11, "result": { "action": "accept", "content": {}, "_meta": { "persist": "session" } } })
    );

    // Allow once accepts without persisting; deny declines.
    fake.send(approval(12)).await;
    let EventPayload::PermissionRequest {
        request_id, input, ..
    } = wait_for(&mut rx, |e| {
        matches!(e, EventPayload::PermissionRequest { .. })
    })
    .await
    else {
        unreachable!()
    };
    handle
        .respond_permission(&request_id, PermissionBehavior::AllowOnce, input)
        .await
        .unwrap();
    assert_eq!(
        fake.recv().await,
        json!({ "id": 12, "result": { "action": "accept", "content": {} } })
    );
    fake.send(approval(13)).await;
    let EventPayload::PermissionRequest {
        request_id, input, ..
    } = wait_for(&mut rx, |e| {
        matches!(e, EventPayload::PermissionRequest { .. })
    })
    .await
    else {
        unreachable!()
    };
    handle
        .respond_permission(
            &request_id,
            PermissionBehavior::Reject { reason: None },
            input,
        )
        .await
        .unwrap();
    assert_eq!(
        fake.recv().await,
        json!({ "id": 13, "result": { "action": "decline" } })
    );

    // The turn result is the last agent message (channels, notifications, OpenAI API).
    fake.notify(
        "item/completed",
        json!({ "threadId": "thr_1", "turnId": "turn_1", "completedAtMs": 2,
                "item": { "type": "agentMessage", "id": "msg_1", "text": "Stored it." } }),
    )
    .await;
    fake.complete_turn("turn_1", "completed").await;
    let events = until_turn_complete(&mut rx).await;
    assert!(
        matches!(events.last(), Some(EventPayload::TurnComplete { is_error: false, result_text: Some(t), .. }) if t == "Stored it."),
        "{events:?}"
    );
    handle.stop().await.unwrap();
}

#[tokio::test]
async fn live_mode_and_model_switch_apply_to_the_next_turn() {
    let tmp = tempfile::tempdir().unwrap();
    let (connected, mut fake) = connect(
        config(tmp.path(), PermissionMode::Manual),
        |mut f| async move {
            f.initialize().await;
            f.open_thread("thread/start", "thr_1").await;
            f
        },
    )
    .await;
    let (handle, _rx) = connected.unwrap();
    handle
        .set_permission_mode(PermissionMode::BypassPermissions)
        .await
        .unwrap();
    handle.set_model(Some("gpt-other")).await.unwrap();
    assert!(handle.set_model(None).await.is_err());
    let send = handle.send_user_message(Uuid::new_v4(), "go");
    let (sent, params) = tokio::join!(send, fake.start_turn("turn_1"));
    sent.unwrap();
    assert_eq!(params["approvalPolicy"], "never");
    assert_eq!(
        params["sandboxPolicy"],
        json!({ "type": "dangerFullAccess" })
    );
    assert_eq!(params["model"], "gpt-other");

    handle
        .set_permission_mode(PermissionMode::Plan)
        .await
        .unwrap();
    fake.complete_turn("turn_1", "completed").await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let send = handle.send_user_message(Uuid::new_v4(), "plan");
    let (sent, params) = tokio::join!(send, fake.start_turn("turn_2"));
    sent.unwrap();
    assert_eq!(params["approvalPolicy"], "on-request");
    assert_eq!(params["sandboxPolicy"], json!({ "type": "readOnly" }));
    handle.stop().await.unwrap();
}

#[tokio::test]
async fn resume_reopens_the_saved_thread_and_falls_back_to_a_new_one() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = config(tmp.path(), PermissionMode::AcceptEdits);
    cfg.resume = true;
    persist_native_session_id(
        Some(&sidecar(tmp.path(), cfg.engine_session_id)),
        "thr_saved",
    );

    let (connected, mut fake) = connect(cfg.clone(), |mut f| async move {
        f.initialize().await;
        let params = f.open_thread("thread/resume", "thr_saved").await;
        assert_eq!(params["threadId"], "thr_saved");
        assert_eq!(params["excludeTurns"], true);
        assert_eq!(params["approvalPolicy"], "on-request");
        f
    })
    .await;
    let (handle, _rx) = connected.unwrap();
    // A resumed thread already has the persona note.
    let send = handle.send_user_message(Uuid::new_v4(), "continue");
    let (sent, params) = tokio::join!(send, fake.start_turn("turn_1"));
    sent.unwrap();
    assert_eq!(params["threadId"], "thr_saved");
    assert_eq!(params["input"][0]["text"], "continue");
    handle.stop().await.unwrap();

    // The saved thread is gone: start a new one and say so.
    let (connected, _fake) = connect(cfg.clone(), |mut f| async move {
        f.initialize().await;
        let (id, _) = f.expect_request("thread/resume").await;
        f.send(json!({ "id": id, "error": { "code": -32600, "message": "thread not found" } }))
            .await;
        f.open_thread("thread/start", "thr_new").await;
        f
    })
    .await;
    let (handle, mut rx) = connected.unwrap();
    let notice = next_event(&mut rx).await;
    assert!(matches!(&notice, EventPayload::SystemNotice { message }
        if message.contains("thr_saved") && message.contains("thread not found")));
    assert!(matches!(
        next_event(&mut rx).await,
        EventPayload::SessionInit { .. }
    ));
    assert_eq!(
        std::fs::read_to_string(sidecar(tmp.path(), cfg.engine_session_id)).unwrap(),
        "thr_new"
    );
    handle.stop().await.unwrap();
}

#[tokio::test]
async fn fork_copies_the_parent_thread() {
    let tmp = tempfile::tempdir().unwrap();
    let parent = Uuid::new_v4();
    persist_native_session_id(Some(&sidecar(tmp.path(), parent)), "thr_parent");
    let mut cfg = config(tmp.path(), PermissionMode::Manual);
    cfg.fork_from_session_id = Some(parent);
    let (connected, _fake) = connect(cfg.clone(), |mut f| async move {
        f.initialize().await;
        let params = f.open_thread("thread/fork", "thr_child").await;
        assert_eq!(params["threadId"], "thr_parent");
        f
    })
    .await;
    let (handle, _rx) = connected.unwrap();
    assert_eq!(
        std::fs::read_to_string(sidecar(tmp.path(), cfg.engine_session_id)).unwrap(),
        "thr_child"
    );
    // The parent's thread id is untouched.
    assert_eq!(
        std::fs::read_to_string(sidecar(tmp.path(), parent)).unwrap(),
        "thr_parent"
    );
    handle.stop().await.unwrap();
}

#[tokio::test]
async fn handshake_failures_are_reported_for_the_exec_fallback() {
    let tmp = tempfile::tempdir().unwrap();
    // Error response to `initialize`.
    let (connected, _fake) = connect(
        config(tmp.path(), PermissionMode::Manual),
        |mut f| async move {
            let (id, _) = f.expect_request("initialize").await;
            f.send(json!({ "id": id, "error": { "code": -32601, "message": "unknown method" } }))
                .await;
            f
        },
    )
    .await;
    let err = connected.expect_err("handshake must fail");
    assert!(err.to_string().contains("unknown method"), "{err}");

    // The process speaks something else entirely and exits.
    let (connected, _fake) = connect(
        config(tmp.path(), PermissionMode::Manual),
        |mut f| async move {
            let _ = f.recv().await;
            f.send(json!({ "type": "thread.started", "thread_id": "exec-style" }))
                .await;
            drop(f.writer);
            FakeServer {
                lines: f.lines,
                writer: tokio::io::split(tokio::io::duplex(8).0).1,
            }
        },
    )
    .await;
    assert!(connected.is_err());
}

#[tokio::test]
async fn process_exit_mid_turn_ends_the_turn_and_the_session() {
    let tmp = tempfile::tempdir().unwrap();
    let (connected, mut fake) = connect(
        config(tmp.path(), PermissionMode::Manual),
        |mut f| async move {
            f.initialize().await;
            f.open_thread("thread/start", "thr_1").await;
            f
        },
    )
    .await;
    let (handle, mut rx) = connected.unwrap();
    let send = handle.send_user_message(Uuid::new_v4(), "work");
    let (sent, _) = tokio::join!(send, fake.start_turn("turn_1"));
    sent.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    drop(fake);

    let events = until_turn_complete(&mut rx).await;
    assert!(
        events
            .iter()
            .any(|e| matches!(e, EventPayload::Error { message } if message.contains("exited")))
    );
    assert!(matches!(
        events.last(),
        Some(EventPayload::TurnComplete { is_error: true, .. })
    ));
    // The channel closes so the daemon retires the process.
    assert!(
        tokio::time::timeout(WAIT, rx.recv())
            .await
            .unwrap()
            .is_none()
    );
    // Later messages fail fast instead of waiting for a timeout.
    assert!(
        handle
            .send_user_message(Uuid::new_v4(), "again")
            .await
            .is_err()
    );
}
