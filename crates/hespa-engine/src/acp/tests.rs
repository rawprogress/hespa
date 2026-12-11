//! End-to-end tests of the ACP client engine against a fake ACP agent.
//!
//! The fake agent is this test binary re-executed with `HESPA_FAKE_ACP_AGENT=1`: the
//! `fake_agent_entry` test then speaks ACP over stdio instead of returning. libtest's own
//! header lines on stdout double as "non-JSON noise" the client must skip.

use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use hespa_proto::{
    AcpAgentConfig, Attachment, AuthMode, EngineKind, EventPayload, PermissionBehavior,
    PermissionMode, ReasoningEffort, SandboxMode,
};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use uuid::Uuid;

use super::*;

// ---------------------------------------------------------------------------
// Fake agent (runs in a child process)
// ---------------------------------------------------------------------------

struct FakeAgent {
    out: std::io::Stdout,
    lines: std::io::Lines<std::io::StdinLock<'static>>,
    caps: String,
    record: Value,
    session: String,
    next_id: u64,
}

impl FakeAgent {
    fn send(&mut self, v: Value) {
        let mut lock = self.out.lock();
        let _ = writeln!(lock, "{v}");
        let _ = lock.flush();
    }

    fn notify(&mut self, update: Value) {
        let session = self.session.clone();
        self.send(json!({"jsonrpc": "2.0", "method": "session/update",
            "params": {"sessionId": session, "update": update}}));
    }

    fn text(&mut self, text: &str) {
        self.notify(json!({"sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": text}}));
    }

    fn reply(&mut self, id: &Value, result: Value) {
        self.send(json!({"jsonrpc": "2.0", "id": id, "result": result}));
    }

    fn next_message(&mut self) -> Option<Value> {
        loop {
            let line = self.lines.next()?.ok()?;
            if let Ok(v) = serde_json::from_str::<Value>(&line) {
                return Some(v);
            }
        }
    }

    /// Sends a request to the client and waits for its response (other messages that
    /// arrive meanwhile are recorded and otherwise ignored).
    fn ask(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = format!("agent-{}", self.next_id);
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        while let Some(msg) = self.next_message() {
            if msg.get("id") == Some(&json!(id)) && msg.get("method").is_none() {
                return msg;
            }
            if msg.get("method").and_then(Value::as_str) == Some("session/cancel") {
                self.record["cancelled_while_asking"] = json!(true);
            }
        }
        Value::Null
    }

    fn has(&self, cap: &str) -> bool {
        self.caps.split(',').any(|c| c.trim() == cap)
    }

    fn session_result(&self) -> Value {
        if self.has("cfgmode") {
            // OpenCode 2.5: modes only as a `configOptions` entry of category `mode`.
            return json!({
                "sessionId": self.session,
                "configOptions": [{"id": "mode", "name": "Session Mode", "category": "mode",
                    "type": "select", "currentValue": "build",
                    "options": [{"value": "build", "name": "build"}, {"value": "plan", "name": "plan"}]}]
            });
        }
        json!({
            "sessionId": self.session,
            "modes": {"currentModeId": "default", "availableModes": [
                {"id": "default", "name": "Default"},
                {"id": "acceptEdits", "name": "Accept edits"},
                {"id": "yolo", "name": "YOLO"},
                {"id": "plan", "name": "Plan"}
            ]},
            "models": {"currentModelId": "fake-large", "availableModels": [
                {"modelId": "fake-large", "name": "Fake Large"},
                {"modelId": "fake-small", "name": "Fake Small"}
            ]},
            "configOptions": [{"id": "thought_level", "name": "Thinking", "category": "thought_level",
                "type": "select", "currentValue": "medium",
                "options": [{"value": "low", "name": "Low"}, {"value": "medium", "name": "Medium"},
                            {"value": "high", "name": "High"}]}]
        })
    }

    fn run(&mut self) {
        while let Some(msg) = self.next_message() {
            let method = msg
                .get("method")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let id = msg.get("id").cloned().unwrap_or(Value::Null);
            let params = msg.get("params").cloned().unwrap_or(Value::Null);
            match method.as_str() {
                "initialize" => {
                    if self.has("exit_on_init") {
                        std::process::exit(3);
                    }
                    self.record["client_capabilities"] = params["clientCapabilities"].clone();
                    // Plain-text noise on stdout must be skipped by the client.
                    self.send(json!("not a JSON-RPC frame"));
                    let _ = writeln!(self.out.lock(), "Loaded cached credentials.");
                    let mut result = json!({
                        "protocolVersion": if self.has("v2") { 2 } else { 1 },
                        "agentCapabilities": {
                            "loadSession": self.has("load"),
                            "promptCapabilities": {"image": self.has("image"), "embeddedContext": true},
                            "mcpCapabilities": {"http": self.has("http")},
                            "sessionCapabilities": {
                                "resume": if self.has("resume") { json!({}) } else { Value::Null },
                                "fork": if self.has("fork") { json!({}) } else { Value::Null }
                            }
                        },
                        "agentInfo": {"name": "fake-agent", "version": "9.9.9"},
                        "authMethods": [{"id": "fake-login", "name": "Fake Login"}]
                    });
                    if self.has("sysprompt") {
                        result["agentCapabilities"]["_meta"] =
                            json!({"antigravity": {"systemPrompt": {"append": true}}});
                    }
                    self.reply(&id, result);
                }
                "session/new" => {
                    if self.has("auth_required") {
                        self.send(json!({"jsonrpc": "2.0", "id": id,
                            "error": {"code": -32000, "message": "Authentication required"}}));
                        continue;
                    }
                    self.record["new_params"] = params.clone();
                    self.session = format!("sess-{}", std::process::id());
                    let result = self.session_result();
                    self.reply(&id, result);
                    self.notify(json!({"sessionUpdate": "available_commands_update",
                        "availableCommands": [{"name": "compact", "description": "Compact"}]}));
                }
                "session/load" | "session/resume" => {
                    let sid = params["sessionId"].as_str().unwrap_or("").to_owned();
                    if !sid.starts_with("sess-") {
                        self.send(json!({"jsonrpc": "2.0", "id": id,
                            "error": {"code": -32002, "message": format!("Session not found: {sid}")}}));
                        continue;
                    }
                    self.session = sid;
                    self.record["resumed_with"] = json!(method);
                    self.record["resume_params"] = params.clone();
                    if method == "session/load" {
                        self.notify(json!({"sessionUpdate": "user_message_chunk",
                            "content": {"type": "text", "text": "old question"}}));
                        self.text("old answer");
                        self.notify(json!({"sessionUpdate": "tool_call", "toolCallId": "old-1",
                            "title": "old tool", "status": "completed"}));
                    }
                    let result = self.session_result();
                    self.reply(&id, result);
                }
                "session/set_mode" => {
                    self.record["set_mode"] = params["modeId"].clone();
                    self.reply(&id, json!({}));
                    let mode = params["modeId"].clone();
                    self.notify(
                        json!({"sessionUpdate": "current_mode_update", "currentModeId": mode}),
                    );
                }
                "session/set_model" => {
                    self.record["set_model"] = params["modelId"].clone();
                    self.reply(&id, json!({}));
                }
                "session/set_config_option" => {
                    self.record["set_config"] = json!([params["configId"], params["value"]]);
                    if params["configId"] == "mode" {
                        let mut modes = self.record["config_modes"]
                            .as_array()
                            .cloned()
                            .unwrap_or_default();
                        modes.push(params["value"].clone());
                        self.record["config_modes"] = json!(modes);
                    }
                    self.reply(&id, json!({}));
                }
                "session/fork" => {
                    self.record["fork_params"] = params.clone();
                    self.session = format!("sess-fork-{}", std::process::id());
                    let result = self.session_result();
                    self.reply(&id, result);
                }
                "authenticate" => {
                    self.record["authenticate"] = params["methodId"].clone();
                    self.reply(&id, json!({}));
                }
                "session/cancel" => {}
                "session/prompt" => self.prompt(&id, &params),
                _ if !id.is_null() => self.send(json!({"jsonrpc": "2.0", "id": id,
                    "error": {"code": -32601, "message": "unknown"}})),
                _ => {}
            }
        }
    }

    fn end(&mut self, id: &Value, stop: &str) {
        self.reply(
            id,
            json!({"stopReason": stop, "usage": {
            "inputTokens": 120, "outputTokens": 7, "cachedReadTokens": 100,
            "cachedWriteTokens": 0, "thoughtTokens": 3, "totalTokens": 230}}),
        );
    }

    fn prompt(&mut self, id: &Value, params: &Value) {
        let blocks = params["prompt"].as_array().cloned().unwrap_or_default();
        let text: String = blocks
            .iter()
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n");
        let command = text.lines().last().unwrap_or("").trim().to_owned();
        match command.as_str() {
            "hello" => {
                self.notify(json!({"sessionUpdate": "agent_thought_chunk",
                    "content": {"type": "text", "text": "thinking"}}));
                self.text("Hel");
                self.text("lo");
                self.notify(json!({"sessionUpdate": "usage_update", "used": 230, "size": 1000}));
                self.end(id, "end_turn");
            }
            "tool" => {
                self.notify(json!({"sessionUpdate": "plan", "entries": [
                    {"content": "List files", "priority": "high", "status": "in_progress"},
                    {"content": "Report", "priority": "low", "status": "pending"}]}));
                self.text("Let me look.");
                self.notify(json!({"sessionUpdate": "tool_call", "toolCallId": "t1",
                    "title": "ls", "kind": "execute", "status": "pending", "rawInput": {"command": "ls"}}));
                self.notify(json!({"sessionUpdate": "tool_call_update", "toolCallId": "t1",
                    "status": "completed",
                    "content": [{"type": "content", "content": {"type": "text", "text": "a.txt\nb.txt"}}]}));
                self.text("Two files.");
                self.end(id, "end_turn");
            }
            "permission" => {
                self.notify(json!({"sessionUpdate": "tool_call", "toolCallId": "w1",
                    "title": "Write out.txt", "kind": "edit", "status": "pending"}));
                let response = self.ask("session/request_permission", json!({
                    "sessionId": self.session,
                    "toolCall": {"toolCallId": "w1", "title": "Write out.txt", "kind": "edit",
                        "content": [{"type": "diff", "path": "/ws/out.txt", "oldText": "a", "newText": "b"}]},
                    "options": [
                        {"optionId": "once", "name": "Allow", "kind": "allow_once"},
                        {"optionId": "always", "name": "Always Allow", "kind": "allow_always"},
                        {"optionId": "reject", "name": "Reject", "kind": "reject_once"}
                    ]}));
                let outcome = &response["result"]["outcome"];
                let answer = match outcome["outcome"].as_str() {
                    Some("selected") => {
                        format!("selected:{}", outcome["optionId"].as_str().unwrap_or(""))
                    }
                    Some(other) => other.to_owned(),
                    None => "no-answer".to_owned(),
                };
                if answer == "cancelled" {
                    self.end(id, "cancelled");
                    return;
                }
                let status = if answer.starts_with("selected:reject") {
                    "failed"
                } else {
                    "completed"
                };
                self.notify(json!({"sessionUpdate": "tool_call_update", "toolCallId": "w1", "status": status}));
                self.text(&answer);
                self.end(id, "end_turn");
            }
            "fs" => {
                let cwd = self.record["new_params"]["cwd"]
                    .as_str()
                    .unwrap_or("")
                    .to_owned();
                let read = self.ask(
                    "fs/read_text_file",
                    json!({"sessionId": self.session, "path": format!("{cwd}/input.txt")}),
                );
                let write = self.ask("fs/write_text_file",
                    json!({"sessionId": self.session, "path": format!("{cwd}/sub/out.txt"), "content": "written"}));
                let outside = self.ask(
                    "fs/read_text_file",
                    json!({"sessionId": self.session, "path": "/etc/hosts"}),
                );
                let terminal = self.ask(
                    "terminal/create",
                    json!({"sessionId": self.session, "command": "ls"}),
                );
                let summary = format!(
                    "read={};write={};outside={};terminal={}",
                    read["result"]["content"].as_str().unwrap_or("ERR"),
                    if write.get("error").is_none() {
                        "ok"
                    } else {
                        "ERR"
                    },
                    outside["error"]["code"],
                    terminal["error"]["code"],
                );
                self.text(&summary);
                self.end(id, "end_turn");
            }
            "slow" => {
                self.text("working");
                while let Some(msg) = self.next_message() {
                    if msg.get("method").and_then(Value::as_str) == Some("session/cancel") {
                        break;
                    }
                }
                self.end(id, "cancelled");
            }
            "ignore-cancel" => {
                self.text("busy");
                // Never answers: the client ends the turn after its grace period.
                while let Some(msg) = self.next_message() {
                    if msg.get("method").and_then(Value::as_str) == Some("session/prompt") {
                        let pid = msg["id"].clone();
                        self.end(&pid, "end_turn");
                    }
                }
            }
            "error" => {
                self.send(json!({"jsonrpc": "2.0", "id": id,
                    "error": {"code": -32603, "message": "boom", "data": "stack"}}));
            }
            "crash" => {
                self.text("about to crash");
                let _ = writeln!(std::io::stderr(), "fatal: fake crash");
                std::process::exit(7);
            }
            "echo-setup" => {
                let record = self.record.to_string();
                self.text(&record);
                self.end(id, "end_turn");
            }
            _ => {
                let summary: Vec<Value> = blocks
                    .iter()
                    .map(|b| json!({"type": b["type"], "text": b.get("text"), "mimeType": b.get("mimeType")}))
                    .collect();
                let echo = json!(summary).to_string();
                self.text(&echo);
                self.end(id, "end_turn");
            }
        }
    }
}

#[test]
fn fake_agent_entry() {
    if std::env::var_os("HESPA_FAKE_ACP_AGENT").is_none() {
        return;
    }
    let stdin: &'static std::io::Stdin = Box::leak(Box::new(std::io::stdin()));
    let mut agent = FakeAgent {
        out: std::io::stdout(),
        lines: stdin.lock().lines(),
        caps: std::env::var("FAKE_ACP_CAPS").unwrap_or_default(),
        record: json!({}),
        session: String::new(),
        next_id: 0,
    };
    agent.run();
    std::process::exit(0);
}

// ---------------------------------------------------------------------------
// Client-side harness
// ---------------------------------------------------------------------------

fn agent_config(caps: &str) -> AcpAgentConfig {
    let exe = std::env::current_exe().unwrap();
    let mut env = BTreeMap::new();
    env.insert("HESPA_FAKE_ACP_AGENT".to_owned(), "1".to_owned());
    env.insert("FAKE_ACP_CAPS".to_owned(), caps.to_owned());
    AcpAgentConfig {
        preset: None,
        command: exe.to_string_lossy().into_owned(),
        args: vec![
            "acp::tests::fake_agent_entry".to_owned(),
            "--exact".to_owned(),
            "--nocapture".to_owned(),
            "--test-threads=1".to_owned(),
        ],
        env,
    }
}

fn launch(ws: &Path, caps: &str, permissions: PermissionMode) -> LaunchConfig {
    LaunchConfig {
        engine: EngineKind::Acp,
        engine_session_id: Uuid::new_v4(),
        resume: false,
        fork_from_session_id: None,
        workspace_path: ws.to_path_buf(),
        model: None,
        effort: ReasoningEffort::Default,
        auth_mode: AuthMode::Subscription,
        permissions,
        mcp_config_path: None,
        append_system_prompt: None,
        sandbox: SandboxMode::Off,
        sandbox_image: None,
        sandbox_network_none: false,
        session_name: None,
        acp: Some(agent_config(caps)),
        extra_env: Vec::new(),
        state_dir: None,
        extra_mcp_servers: BTreeMap::new(),
        antigravity_profile_dir: None,
    }
}

async fn spawn(cfg: LaunchConfig) -> (Box<dyn EngineHandle>, mpsc::Receiver<EventPayload>) {
    AcpEngineFactory::default().spawn(cfg).await.unwrap()
}

async fn until(
    rx: &mut mpsc::Receiver<EventPayload>,
    mut stop: impl FnMut(&EventPayload) -> bool,
) -> Vec<EventPayload> {
    let mut out = Vec::new();
    tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(ev) = rx.recv().await {
            let done = stop(&ev);
            out.push(ev);
            if done {
                break;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out; got {out:?}"));
    out
}

async fn turn(
    handle: &dyn EngineHandle,
    rx: &mut mpsc::Receiver<EventPayload>,
    text: &str,
) -> Vec<EventPayload> {
    handle
        .send_user_message(Uuid::new_v4(), text)
        .await
        .unwrap();
    until(rx, |e| matches!(e, EventPayload::TurnComplete { .. })).await
}

fn final_text(events: &[EventPayload]) -> String {
    events
        .iter()
        .filter_map(|e| match e {
            EventPayload::AssistantText { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("|")
}

fn record_of(events: &[EventPayload]) -> Value {
    serde_json::from_str(&final_text(events)).unwrap_or(Value::Null)
}

fn write_mcp_config(dir: &Path) -> PathBuf {
    let path = dir.join("mcp-session.json");
    std::fs::write(
        &path,
        r#"{"mcpServers":{"hespa":{"type":"http","url":"http://127.0.0.1:7420/mcp","headers":{"Authorization":"Bearer tok-123"}}}}"#,
    )
    .unwrap();
    path
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn handshake_streams_text_thoughts_usage_and_session_init() {
    let tmp = tempfile::tempdir().unwrap();
    let (handle, mut rx) = spawn(launch(tmp.path(), "", PermissionMode::Manual)).await;
    // ACP has no mid-turn steering: the daemon queues steer messages for the next turn.
    assert!(!handle.supports_mid_turn_steer());

    // Commands may arrive after `session/new` returns: a later `SessionInit` carries them.
    let first = until(&mut rx, |e| {
        matches!(e, EventPayload::SessionInit { slash_commands, .. } if !slash_commands.is_empty())
    })
    .await;
    let Some(EventPayload::SessionInit {
        model,
        claude_code_version,
        permission_mode,
        slash_commands,
        ..
    }) = first.last()
    else {
        panic!("expected SessionInit, got {first:?}");
    };
    assert_eq!(model, "fake-large");
    assert_eq!(claude_code_version, "fake-agent 9.9.9");
    assert_eq!(permission_mode, "default");
    assert_eq!(slash_commands.len(), 1);
    assert_eq!(slash_commands[0].name, "compact");

    let events = turn(handle.as_ref(), &mut rx, "hello").await;
    assert!(events.contains(&EventPayload::ThinkingDelta {
        text: "thinking".into()
    }));
    assert!(events.contains(&EventPayload::AssistantThinking {
        text: "thinking".into(),
        duration_ms: None
    }));
    assert!(events.contains(&EventPayload::TextDelta { text: "Hel".into() }));
    assert!(events.contains(&EventPayload::AssistantText {
        text: "Hello".into(),
        thinking_duration_ms: None
    }));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, EventPayload::ContextUsage { usage } if usage.used_tokens == 230))
    );
    let Some(EventPayload::TurnComplete {
        usage,
        is_error,
        result_text,
    }) = events.last()
    else {
        panic!("missing TurnComplete");
    };
    assert!(!is_error);
    assert_eq!(result_text.as_deref(), Some("Hello"));
    assert_eq!(
        (
            usage.input_tokens,
            usage.output_tokens,
            usage.cache_read_tokens
        ),
        (120, 7, 100)
    );
    assert_eq!(usage.context.map(|c| c.window_tokens), Some(1000));

    let setup = record_of(&turn(handle.as_ref(), &mut rx, "echo-setup").await);
    assert_eq!(setup["client_capabilities"]["fs"]["readTextFile"], true);
    assert_eq!(setup["client_capabilities"]["terminal"], false);
    assert!(
        setup.get("set_mode").is_none(),
        "manual keeps the agent default mode"
    );
    assert!(handle.capabilities().supports_interactive_permissions);
    handle.stop().await.unwrap();
}

#[tokio::test]
async fn tool_calls_and_plans_map_to_hespa_events() {
    let tmp = tempfile::tempdir().unwrap();
    let (handle, mut rx) = spawn(launch(tmp.path(), "", PermissionMode::Manual)).await;
    let events = turn(handle.as_ref(), &mut rx, "tool").await;
    let pos = |pred: &dyn Fn(&EventPayload) -> bool| events.iter().position(pred).unwrap();
    let plan = pos(&|e| matches!(e, EventPayload::TaskListUpdated { items } if items.len() == 2));
    let text1 =
        pos(&|e| matches!(e, EventPayload::AssistantText { text, .. } if text == "Let me look."));
    let call = pos(&|e| {
        matches!(e, EventPayload::ToolCall { tool_use_id, tool_name, input }
        if tool_use_id == "t1" && tool_name == "Execute" && input["command"] == "ls")
    });
    let result = pos(&|e| {
        matches!(e, EventPayload::ToolResult { tool_use_id, content, is_error: false }
        if tool_use_id == "t1" && content == "a.txt\nb.txt")
    });
    let text2 =
        pos(&|e| matches!(e, EventPayload::AssistantText { text, .. } if text == "Two files."));
    assert!(plan < text1 && text1 < call && call < result && result < text2);
    handle.stop().await.unwrap();
}

#[tokio::test]
async fn permission_requests_round_trip_through_hespa_decisions() {
    let tmp = tempfile::tempdir().unwrap();
    let (handle, mut rx) = spawn(launch(tmp.path(), "", PermissionMode::Manual)).await;

    for (behavior, expected) in [
        (PermissionBehavior::AllowAlways, "selected:always"),
        (PermissionBehavior::AllowOnce, "selected:once"),
        (
            PermissionBehavior::Reject { reason: None },
            "selected:reject",
        ),
    ] {
        handle
            .send_user_message(Uuid::new_v4(), "permission")
            .await
            .unwrap();
        let events = until(&mut rx, |e| {
            matches!(e, EventPayload::PermissionRequest { .. })
        })
        .await;
        let Some(EventPayload::PermissionRequest {
            request_id,
            tool_use_id,
            tool_name,
            description,
            input,
            suggestions,
        }) = events.last()
        else {
            panic!("expected PermissionRequest");
        };
        assert_eq!(tool_use_id.as_deref(), Some("w1"));
        assert_eq!(tool_name, "Edit");
        assert_eq!(description.as_deref(), Some("Write out.txt"));
        assert_eq!(input["file_path"], "/ws/out.txt");
        assert_eq!(input["old_string"], "a");
        assert_eq!(
            hespa_proto::prompts::describe_suggestions(suggestions).as_deref(),
            Some("Always Allow")
        );
        handle
            .respond_permission(request_id, behavior, Value::Null)
            .await
            .unwrap();
        // A second answer to the same request is a no-op.
        handle
            .respond_permission(request_id, PermissionBehavior::AllowOnce, Value::Null)
            .await
            .unwrap();
        let rest = until(&mut rx, |e| matches!(e, EventPayload::TurnComplete { .. })).await;
        assert_eq!(final_text(&rest), expected);
    }
    handle.stop().await.unwrap();
}

#[tokio::test]
async fn bypass_and_dont_ask_answer_permissions_without_asking() {
    let tmp = tempfile::tempdir().unwrap();
    let (handle, mut rx) = spawn(launch(tmp.path(), "", PermissionMode::BypassPermissions)).await;
    let events = turn(handle.as_ref(), &mut rx, "permission").await;
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, EventPayload::PermissionRequest { .. }))
    );
    assert_eq!(final_text(&events), "selected:once");
    let setup = record_of(&turn(handle.as_ref(), &mut rx, "echo-setup").await);
    assert_eq!(
        setup["set_mode"], "yolo",
        "bypass selects the agent's yolo mode"
    );

    // Live switch to dontAsk: requests are rejected without a prompt.
    handle
        .set_permission_mode(PermissionMode::DontAsk)
        .await
        .unwrap();
    let events = turn(handle.as_ref(), &mut rx, "permission").await;
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, EventPayload::PermissionRequest { .. }))
    );
    assert_eq!(final_text(&events), "selected:reject");
    let setup = record_of(&turn(handle.as_ref(), &mut rx, "echo-setup").await);
    assert_eq!(setup["set_mode"], "default");
    handle.stop().await.unwrap();
}

#[tokio::test]
async fn interrupt_cancels_running_turns_and_pending_permissions() {
    let tmp = tempfile::tempdir().unwrap();
    let (handle, mut rx) = spawn(launch(tmp.path(), "", PermissionMode::Manual)).await;

    handle
        .send_user_message(Uuid::new_v4(), "slow")
        .await
        .unwrap();
    until(&mut rx, |e| matches!(e, EventPayload::TextDelta { .. })).await;
    handle.interrupt().await.unwrap();
    let events = until(&mut rx, |e| matches!(e, EventPayload::TurnComplete { .. })).await;
    assert!(
        matches!(events.last(), Some(EventPayload::TurnComplete { is_error: true, result_text: Some(t), .. }) if t == "Interrupted")
    );

    // Pending permission: the client answers `cancelled` and the agent stops.
    handle
        .send_user_message(Uuid::new_v4(), "permission")
        .await
        .unwrap();
    until(&mut rx, |e| {
        matches!(e, EventPayload::PermissionRequest { .. })
    })
    .await;
    handle.interrupt().await.unwrap();
    let events = until(&mut rx, |e| matches!(e, EventPayload::TurnComplete { .. })).await;
    assert!(events.contains(&EventPayload::ToolResult {
        tool_use_id: "w1".into(),
        content: "Interrupted".into(),
        is_error: true
    }));
    assert!(matches!(
        events.last(),
        Some(EventPayload::TurnComplete { is_error: true, .. })
    ));

    // The session keeps working after interrupts.
    let events = turn(handle.as_ref(), &mut rx, "hello").await;
    assert_eq!(final_text(&events), "Hello");
    handle.stop().await.unwrap();
}

#[tokio::test]
async fn interrupt_ends_the_turn_locally_when_the_agent_ignores_cancel() {
    let tmp = tempfile::tempdir().unwrap();
    let (handle, mut rx) = spawn(launch(tmp.path(), "", PermissionMode::Manual)).await;
    handle
        .send_user_message(Uuid::new_v4(), "ignore-cancel")
        .await
        .unwrap();
    until(&mut rx, |e| matches!(e, EventPayload::TextDelta { .. })).await;
    handle.interrupt().await.unwrap();
    let events = until(&mut rx, |e| matches!(e, EventPayload::TurnComplete { .. })).await;
    assert!(
        matches!(events.last(), Some(EventPayload::TurnComplete { is_error: true, result_text: Some(t), .. }) if t == "Interrupted")
    );
    handle.stop().await.unwrap();
}

#[tokio::test]
async fn fs_requests_are_jailed_to_the_workspace_and_terminal_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().canonicalize().unwrap();
    std::fs::write(ws.join("input.txt"), "from-disk").unwrap();
    let (handle, mut rx) = spawn(launch(&ws, "", PermissionMode::Manual)).await;
    let events = turn(handle.as_ref(), &mut rx, "fs").await;
    assert_eq!(
        final_text(&events),
        "read=from-disk;write=ok;outside=-32602;terminal=-32601"
    );
    assert_eq!(
        std::fs::read_to_string(ws.join("sub/out.txt")).unwrap(),
        "written"
    );
    handle.stop().await.unwrap();
}

#[tokio::test]
async fn sessions_resume_via_load_without_replaying_history() {
    let tmp = tempfile::tempdir().unwrap();
    let mcp = write_mcp_config(tmp.path());
    let mut cfg = launch(tmp.path(), "load,http", PermissionMode::Manual);
    cfg.mcp_config_path = Some(mcp);

    let sidecar = native_session_sidecar_path(&cfg).unwrap();
    let stored = || std::fs::read_to_string(&sidecar).unwrap();
    let (handle, mut rx) = spawn(cfg.clone()).await;
    turn(handle.as_ref(), &mut rx, "hello").await;
    let first_sid = stored();
    assert!(first_sid.starts_with("sess-"));
    handle.stop().await.unwrap();
    drop(handle);

    cfg.resume = true;
    let (handle, mut rx) = spawn(cfg.clone()).await;
    let events = turn(handle.as_ref(), &mut rx, "echo-setup").await;
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, EventPayload::TextDelta { text } if text == "old answer"))
    );
    assert!(!events.iter().any(
        |e| matches!(e, EventPayload::ToolCall { tool_use_id, .. } if tool_use_id == "old-1")
    ));
    assert_eq!(record_of(&events)["resumed_with"], "session/load");
    assert_eq!(stored(), first_sid);
    handle.stop().await.unwrap();

    // `session/resume` is preferred when advertised.
    let mut cfg_resume = cfg.clone();
    cfg_resume.acp = Some(agent_config("load,resume,http"));
    let (handle, mut rx) = spawn(cfg_resume).await;
    assert_eq!(
        record_of(&turn(handle.as_ref(), &mut rx, "echo-setup").await)["resumed_with"],
        "session/resume"
    );
    handle.stop().await.unwrap();

    // An unknown stored session falls back to a new session with a notice.
    std::fs::write(&sidecar, "gone-123").unwrap();
    let (handle, mut rx) = spawn(cfg).await;
    let events = until(&mut rx, |e| matches!(e, EventPayload::SystemNotice { .. })).await;
    assert!(events.iter().any(|e| matches!(e, EventPayload::SystemNotice { message } if message.contains("Could not resume"))));
    assert!(stored().starts_with("sess-"));
    handle.stop().await.unwrap();
}

#[tokio::test]
async fn mcp_servers_model_effort_and_mode_are_applied_at_startup() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = launch(tmp.path(), "http", PermissionMode::AcceptEdits);
    cfg.mcp_config_path = Some(write_mcp_config(tmp.path()));
    cfg.model = Some("fake-small".to_owned());
    cfg.effort = ReasoningEffort::High;
    cfg.extra_mcp_servers.insert(
        "github".to_owned(),
        json!({"command": "gh-mcp", "args": ["--stdio"], "env": {"GH_HOST": "example.invalid"}}),
    );
    cfg.extra_mcp_servers.insert(
        "remote-sse".to_owned(),
        json!({"type": "sse", "url": "https://example.invalid/sse"}),
    );
    let (handle, mut rx) = spawn(cfg).await;
    let startup = until(&mut rx, |e| matches!(e, EventPayload::SystemNotice { .. })).await;
    assert!(startup.iter().any(
        |e| matches!(e, EventPayload::SystemNotice { message } if message.contains("remote-sse"))
    ));
    assert!(startup.iter().any(|e| matches!(e, EventPayload::SessionInit { model, mcp_servers, permission_mode, .. }
        if model == "fake-small" && mcp_servers.contains(&"hespa".to_owned()) && permission_mode == "acceptEdits")));

    let setup = record_of(&turn(handle.as_ref(), &mut rx, "echo-setup").await);
    let servers = setup["new_params"]["mcpServers"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(servers.contains(
        &json!({"type": "http", "name": "hespa", "url": "http://127.0.0.1:7420/mcp",
        "headers": [{"name": "Authorization", "value": "Bearer tok-123"}]})
    ));
    assert!(servers.contains(
        &json!({"name": "github", "command": "gh-mcp", "args": ["--stdio"],
        "env": [{"name": "GH_HOST", "value": "example.invalid"}]})
    ));
    assert_eq!(servers.len(), 2);
    assert_eq!(setup["set_model"], "fake-small");
    assert_eq!(setup["set_config"], json!(["thought_level", "high"]));
    assert_eq!(setup["set_mode"], "acceptEdits");

    // Live model switch.
    handle.set_model(Some("fake-large")).await.unwrap();
    let setup = record_of(&turn(handle.as_ref(), &mut rx, "echo-setup").await);
    assert_eq!(setup["set_model"], "fake-large");
    assert!(handle.set_model(None).await.is_err());
    handle.stop().await.unwrap();
}

#[tokio::test]
async fn first_prompt_carries_context_and_images_when_supported() {
    let tmp = tempfile::tempdir().unwrap();
    let image = tmp.path().join("shot.png");
    std::fs::write(&image, [0x89, b'P', b'N', b'G']).unwrap();
    let mut cfg = launch(tmp.path(), "image", PermissionMode::Manual);
    cfg.append_system_prompt = Some("You are bot X.".to_owned());
    let (handle, mut rx) = spawn(cfg).await;

    let attachments = vec![Attachment::Image {
        path: image.to_string_lossy().into_owned(),
        media_type: "image/png".to_owned(),
    }];
    handle
        .send_user_message_with_attachments(Uuid::new_v4(), "describe", &attachments)
        .await
        .unwrap();
    let events = until(&mut rx, |e| matches!(e, EventPayload::TurnComplete { .. })).await;
    let blocks: Value = serde_json::from_str(&final_text(&events)).unwrap();
    assert_eq!(blocks[0]["type"], "text");
    let text = blocks[0]["text"].as_str().unwrap();
    assert!(text.starts_with("<hespa_context>\nYou are bot X.\n</hespa_context>"));
    assert!(text.ends_with("describe"));
    assert_eq!(blocks[1]["type"], "image");
    assert_eq!(blocks[1]["mimeType"], "image/png");

    // The context block is only sent once per new session.
    let blocks: Value =
        serde_json::from_str(&final_text(&turn(handle.as_ref(), &mut rx, "again").await)).unwrap();
    assert_eq!(blocks[0]["text"], "again");
    handle.stop().await.unwrap();

    // Without image support the image is referenced by path.
    let (handle, mut rx) = spawn(launch(tmp.path(), "", PermissionMode::Manual)).await;
    handle
        .send_user_message_with_attachments(Uuid::new_v4(), "describe", &attachments)
        .await
        .unwrap();
    let events = until(&mut rx, |e| matches!(e, EventPayload::TurnComplete { .. })).await;
    let blocks: Value = serde_json::from_str(&final_text(&events)).unwrap();
    assert_eq!(blocks.as_array().map(Vec::len), Some(1));
    assert!(
        blocks[0]["text"]
            .as_str()
            .unwrap()
            .contains(&format!("@{}", image.display()))
    );
    handle.stop().await.unwrap();
}

#[tokio::test]
async fn harness_note_goes_into_the_system_prompt_when_the_agent_offers_an_append() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = launch(tmp.path(), "sysprompt,load", PermissionMode::Manual);
    cfg.state_dir = Some(tmp.path().join("state"));
    cfg.append_system_prompt = Some("You are bot X.".to_owned());
    let (handle, mut rx) = spawn(cfg.clone()).await;
    let record = record_of(&turn(handle.as_ref(), &mut rx, "echo-setup").await);
    assert_eq!(
        record["new_params"]["_meta"],
        json!({"antigravity": {"systemPrompt": {"append": "You are bot X."}}})
    );
    // The first prompt carries no context block.
    let blocks: Value =
        serde_json::from_str(&final_text(&turn(handle.as_ref(), &mut rx, "plain").await)).unwrap();
    assert_eq!(blocks[0]["text"], "plain");
    handle.stop().await.unwrap();
    drop(handle);

    // A loaded session already has the append: it is not sent again (Antigravity would
    // add a second copy) and no context block is prepended either.
    cfg.resume = true;
    let (handle, mut rx) = spawn(cfg.clone()).await;
    let record = record_of(&turn(handle.as_ref(), &mut rx, "echo-setup").await);
    assert_eq!(record["resumed_with"], "session/load");
    assert!(record["resume_params"].get("_meta").is_none());
    let blocks: Value =
        serde_json::from_str(&final_text(&turn(handle.as_ref(), &mut rx, "plain").await)).unwrap();
    assert_eq!(blocks[0]["text"], "plain");
    handle.stop().await.unwrap();

    // Agents without the capability get the classic first-turn context block and no `_meta`.
    let mut cfg = launch(tmp.path(), "", PermissionMode::Manual);
    cfg.append_system_prompt = Some("You are bot X.".to_owned());
    let (handle, mut rx) = spawn(cfg).await;
    let first = final_text(&turn(handle.as_ref(), &mut rx, "echo-setup").await);
    // `echo-setup` is the last line after the context block.
    let record: Value = serde_json::from_str(&first).unwrap();
    assert!(record["new_params"].get("_meta").is_none());
    handle.stop().await.unwrap();

    // An empty note sends no `_meta` even when supported.
    let (handle, mut rx) = spawn(launch(tmp.path(), "sysprompt", PermissionMode::Manual)).await;
    let record = record_of(&turn(handle.as_ref(), &mut rx, "echo-setup").await);
    assert!(record["new_params"].get("_meta").is_none());
    handle.stop().await.unwrap();
}

#[tokio::test]
async fn prompt_errors_and_agent_crashes_end_the_turn_with_errors() {
    let tmp = tempfile::tempdir().unwrap();
    let (handle, mut rx) = spawn(launch(tmp.path(), "", PermissionMode::Manual)).await;

    let events = turn(handle.as_ref(), &mut rx, "error").await;
    assert!(events.contains(&EventPayload::Error {
        message: "boom (stack)".into()
    }));
    assert!(matches!(
        events.last(),
        Some(EventPayload::TurnComplete { is_error: true, .. })
    ));

    let events = turn(handle.as_ref(), &mut rx, "crash").await;
    assert!(events.iter().any(|e| matches!(e, EventPayload::Error { message } if message.contains("exited") && message.contains("fake crash"))));
    assert!(matches!(
        events.last(),
        Some(EventPayload::TurnComplete { is_error: true, .. })
    ));
    // The event stream closes once the process is gone, and new prompts fail fast.
    let rest = tokio::time::timeout(Duration::from_secs(10), async {
        let mut rest = Vec::new();
        while let Some(ev) = rx.recv().await {
            rest.push(ev);
        }
        rest
    })
    .await
    .unwrap();
    assert!(rest.is_empty(), "unexpected events after crash: {rest:?}");
    assert!(
        handle
            .send_user_message(Uuid::new_v4(), "hello")
            .await
            .is_err()
    );
}

#[tokio::test]
async fn handshake_failures_are_spawn_errors() {
    let tmp = tempfile::tempdir().unwrap();
    let factory = AcpEngineFactory::default();

    let err = factory
        .spawn(launch(tmp.path(), "exit_on_init", PermissionMode::Manual))
        .await
        .err()
        .unwrap();
    assert!(err.to_string().contains("exited"), "{err}");

    let err = factory
        .spawn(launch(tmp.path(), "v2", PermissionMode::Manual))
        .await
        .err()
        .unwrap();
    assert!(err.to_string().contains("protocol version 2"), "{err}");

    let err = factory
        .spawn(launch(tmp.path(), "auth_required", PermissionMode::Manual))
        .await
        .err()
        .unwrap();
    let msg = err.to_string();
    assert!(
        msg.contains("Authentication required")
            && msg.contains("Log in")
            && msg.contains("Fake Login"),
        "{msg}"
    );

    let mut missing = launch(tmp.path(), "", PermissionMode::Manual);
    missing.acp = Some(AcpAgentConfig::from_command(
        "/nonexistent/acp-agent-xyz",
        vec![],
    ));
    assert!(matches!(
        factory.spawn(missing).await,
        Err(EngineError::Spawn { .. })
    ));

    let mut unconfigured = launch(tmp.path(), "", PermissionMode::Manual);
    unconfigured.acp = None;
    assert!(
        factory
            .spawn(unconfigured)
            .await
            .err()
            .unwrap()
            .to_string()
            .contains("no agent configured")
    );

    let mut unknown = launch(tmp.path(), "", PermissionMode::Manual);
    unknown.acp = Some(AcpAgentConfig::from_preset("nope"));
    assert!(
        factory
            .spawn(unknown)
            .await
            .err()
            .unwrap()
            .to_string()
            .contains("unknown ACP preset")
    );
}

#[tokio::test]
async fn api_key_auth_mode_authenticates_with_the_agents_key_method() {
    // The fake agent offers no API-key method, so no `authenticate` call happens and the
    // key variable is still passed through under its own name.
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = launch(tmp.path(), "", PermissionMode::Manual);
    cfg.auth_mode = AuthMode::ApiKey {
        env_var: "PATH".to_owned(),
    };
    let (handle, mut rx) = spawn(cfg).await;
    let setup = record_of(&turn(handle.as_ref(), &mut rx, "echo-setup").await);
    assert!(setup.get("authenticate").is_none());
    handle.stop().await.unwrap();

    let mut cfg = launch(tmp.path(), "", PermissionMode::Manual);
    cfg.auth_mode = AuthMode::ApiKey {
        env_var: "HESPA_TEST_DEFINITELY_UNSET_KEY".to_owned(),
    };
    assert!(matches!(
        AcpEngineFactory::default().spawn(cfg).await,
        Err(EngineError::MissingEnvVar(_))
    ));
}

#[test]
fn maps_permission_modes_to_agent_modes() {
    let modes = |ids: &[&str]| -> Vec<Choice> {
        ids.iter()
            .map(|id| Choice {
                id: (*id).to_owned(),
                name: (*id).to_owned(),
            })
            .collect()
    };
    // Gemini CLI modes.
    let gemini = modes(&["default", "autoEdit", "yolo", "plan"]);
    assert_eq!(
        mode_for_permission(PermissionMode::BypassPermissions, &gemini).as_deref(),
        Some("yolo")
    );
    assert_eq!(
        mode_for_permission(PermissionMode::AcceptEdits, &gemini).as_deref(),
        Some("autoEdit")
    );
    assert_eq!(
        mode_for_permission(PermissionMode::Plan, &gemini).as_deref(),
        Some("plan")
    );
    assert_eq!(
        mode_for_permission(PermissionMode::Auto, &gemini).as_deref(),
        Some("default")
    );
    // Antigravity CLI modes (recorded from `agy acp` 1.5.27).
    let agy = modes(&["default", "accept-edits", "auto", "plan"]);
    assert_eq!(
        mode_for_permission(PermissionMode::AcceptEdits, &agy).as_deref(),
        Some("accept-edits")
    );
    assert_eq!(
        mode_for_permission(PermissionMode::Auto, &agy).as_deref(),
        Some("auto")
    );
    // No bypass mode: the normal mode (Hespa answers every request), so switching from
    // plan to bypass never leaves the agent in plan mode.
    assert_eq!(
        mode_for_permission(PermissionMode::BypassPermissions, &agy).as_deref(),
        Some("default")
    );
    // OpenCode 2.5 `mode` config option values.
    let opencode = modes(&["build", "plan"]);
    assert_eq!(
        mode_for_permission(PermissionMode::BypassPermissions, &opencode).as_deref(),
        Some("build")
    );
    assert_eq!(
        mode_for_permission(PermissionMode::Plan, &opencode).as_deref(),
        Some("plan")
    );
    assert_eq!(
        mode_for_permission(PermissionMode::Manual, &agy).as_deref(),
        Some("default")
    );
    assert_eq!(mode_for_permission(PermissionMode::Manual, &[]), None);
}

/// Live smoke test against a real ACP agent on PATH, e.g.
/// `HESPA_ACP_LIVE_PRESET=agy cargo test -p hespa-engine live_acp_preset_smoke -- --ignored --nocapture`.
/// Sends one tiny prompt, then resumes the session in a fresh process.
#[tokio::test]
#[ignore = "needs a logged-in ACP agent on PATH (HESPA_ACP_LIVE_PRESET)"]
async fn live_acp_preset_smoke() {
    let Ok(preset) = std::env::var("HESPA_ACP_LIVE_PRESET") else {
        eprintln!("HESPA_ACP_LIVE_PRESET not set; skipping");
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    // Unused loopback port: the agent's MCP connect fails fast without touching a daemon.
    let mcp = tmp.path().join("mcp-live.json");
    std::fs::write(
        &mcp,
        r#"{"mcpServers":{"hespa":{"type":"http","url":"http://127.0.0.1:9/mcp","headers":{"Authorization":"Bearer live"}}}}"#,
    )
    .unwrap();
    let mut cfg = launch(&ws, "", PermissionMode::Manual);
    cfg.acp = Some(AcpAgentConfig::from_preset(preset.clone()));
    cfg.mcp_config_path = Some(mcp);
    // `HESPA_ACP_LIVE_NATIVE=1`: go through the router as an `antigravity` / `gemini` bot.
    let native = std::env::var_os("HESPA_ACP_LIVE_NATIVE").is_some();
    if native {
        cfg.acp = None;
        cfg.engine = if preset == "gemini" {
            EngineKind::Gemini
        } else {
            EngineKind::Antigravity
        };
    }
    let factory = crate::router::MultiEngineFactory::default();
    let session = cfg.engine_session_id;

    let started = std::time::Instant::now();
    let (handle, mut rx) = factory.spawn(cfg.clone()).await.unwrap();
    let events = live_turn(
        handle.as_ref(),
        &mut rx,
        "Reply with exactly the word: pong",
    )
    .await;
    eprintln!("[{preset}] first turn after {:?}", started.elapsed());
    for ev in &events {
        eprintln!("  {}", live_summary(ev));
    }
    assert!(final_text(&events).to_lowercase().contains("pong"));
    handle.stop().await.unwrap();

    let mut resumed = cfg;
    resumed.resume = true;
    resumed.engine_session_id = session;
    let (handle, mut rx) = factory.spawn(resumed).await.unwrap();
    let events = live_turn(
        handle.as_ref(),
        &mut rx,
        "What single word did you reply with last time? Answer with just that word.",
    )
    .await;
    for ev in &events {
        eprintln!("  {}", live_summary(ev));
    }
    assert!(final_text(&events).to_lowercase().contains("pong"));

    // Manual mode: a file write asks Hespa first; allow it once.
    handle
        .send_user_message(
            Uuid::new_v4(),
            "Create a file named hello.txt in the current directory containing exactly: hi",
        )
        .await
        .unwrap();
    let mut asked = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(240);
    while let Ok(Some(ev)) = tokio::time::timeout_at(deadline, rx.recv()).await {
        eprintln!("  {}", live_summary(&ev));
        match ev {
            EventPayload::PermissionRequest { request_id, .. } => {
                asked = true;
                handle
                    .respond_permission(&request_id, PermissionBehavior::AllowOnce, Value::Null)
                    .await
                    .unwrap();
            }
            EventPayload::TurnComplete { .. } => break,
            _ => {}
        }
    }
    assert!(asked, "expected a permission request in manual mode");
    assert_eq!(
        std::fs::read_to_string(ws.join("hello.txt"))
            .unwrap()
            .trim(),
        "hi"
    );
    handle.stop().await.unwrap();
}

async fn live_turn(
    handle: &dyn EngineHandle,
    rx: &mut mpsc::Receiver<EventPayload>,
    text: &str,
) -> Vec<EventPayload> {
    handle
        .send_user_message(Uuid::new_v4(), text)
        .await
        .unwrap();
    let mut out = Vec::new();
    tokio::time::timeout(Duration::from_secs(240), async {
        while let Some(ev) = rx.recv().await {
            let done = matches!(ev, EventPayload::TurnComplete { .. });
            out.push(ev);
            if done {
                break;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("live turn timed out; got {out:?}"));
    out
}

fn live_summary(ev: &EventPayload) -> String {
    let raw = serde_json::to_string(ev).unwrap_or_default();
    raw.chars().take(240).collect()
}

#[test]
fn endpoint_model_ids_resolve_to_the_unique_provider_option() {
    let ids = ["hespa/coder", "hespa/chat", "other/chat", "plain"];
    assert_eq!(resolve_model_id(&ids, "plain").as_deref(), Some("plain"));
    assert_eq!(
        resolve_model_id(&ids, "coder").as_deref(),
        Some("hespa/coder")
    );
    assert_eq!(
        resolve_model_id(&ids, "hespa/coder").as_deref(),
        Some("hespa/coder")
    );
    // Ambiguous across providers, or unknown: left to the caller.
    assert_eq!(resolve_model_id(&ids, "chat"), None);
    assert_eq!(resolve_model_id(&ids, "der"), None);
}

#[test]
fn endpoint_auth_passes_the_key_under_the_preset_variable_and_allows_keyless() {
    let opencode = presets::find_preset("opencode");
    let keyless = AuthMode::CustomEndpoint {
        base_url: "http://localhost:11434/v1".to_owned(),
        api_key_env: String::new(),
    };
    let env = auth_env(&keyless, opencode).unwrap();
    assert!(
        env.iter()
            .all(|(k, _)| k != presets::OPENCODE_ENDPOINT_KEY_VAR)
    );

    // An unset variable (unique name) fails the launch with a clear error.
    let var = "HESPA_TEST_ACP_ENDPOINT_KEY_7f3a";
    let with_key = AuthMode::CustomEndpoint {
        base_url: "https://api.example.com/v1".to_owned(),
        api_key_env: var.to_owned(),
    };
    assert!(matches!(
        auth_env(&with_key, opencode),
        Err(EngineError::MissingEnvVar(_))
    ));
}

#[tokio::test]
async fn whole_session_forks_continue_the_parent_conversation_via_session_fork() {
    let tmp = tempfile::tempdir().unwrap();
    let mut parent = launch(tmp.path(), "fork", PermissionMode::Manual);
    parent.state_dir = Some(tmp.path().join("state"));
    let (handle, mut rx) = spawn(parent.clone()).await;
    turn(handle.as_ref(), &mut rx, "hello").await;
    handle.stop().await.unwrap();
    let parent_sid =
        std::fs::read_to_string(native_session_sidecar_path(&parent).unwrap()).unwrap();

    let mut child = parent.clone();
    child.engine_session_id = Uuid::new_v4();
    child.fork_from_session_id = Some(parent.engine_session_id);
    let (handle, mut rx) = spawn(child.clone()).await;
    let record = record_of(&turn(handle.as_ref(), &mut rx, "echo-setup").await);
    assert_eq!(record["fork_params"]["sessionId"], parent_sid.trim());
    assert!(
        record.get("new_params").is_none(),
        "forks must not start empty"
    );
    let child_sid = std::fs::read_to_string(native_session_sidecar_path(&child).unwrap()).unwrap();
    assert!(child_sid.starts_with("sess-fork-"), "{child_sid}");
    handle.stop().await.unwrap();

    // Agents without `sessionCapabilities.fork` start a new session and say so.
    let mut plain = child.clone();
    plain.engine_session_id = Uuid::new_v4();
    plain.acp = Some(agent_config(""));
    let (handle, mut rx) = spawn(plain).await;
    let events = until(&mut rx, |e| matches!(e, EventPayload::SystemNotice { .. })).await;
    assert!(events.iter().any(
        |e| matches!(e, EventPayload::SystemNotice { message } if message.contains("cannot fork"))
    ));
    handle.stop().await.unwrap();
}

#[tokio::test]
async fn plan_mode_uses_the_mode_config_option_when_the_agent_has_no_modes() {
    let tmp = tempfile::tempdir().unwrap();
    let (handle, mut rx) = spawn(launch(tmp.path(), "cfgmode", PermissionMode::Plan)).await;
    let record = record_of(&turn(handle.as_ref(), &mut rx, "echo-setup").await);
    assert_eq!(record["config_modes"], json!(["plan"]));

    // Leaving plan mode switches back to the agent's normal mode.
    handle
        .set_permission_mode(PermissionMode::BypassPermissions)
        .await
        .unwrap();
    let record = record_of(&turn(handle.as_ref(), &mut rx, "echo-setup").await);
    assert_eq!(record["config_modes"], json!(["plan", "build"]));
    handle.stop().await.unwrap();

    // Manual on an agent already in `build` sends nothing.
    let (handle, mut rx) = spawn(launch(tmp.path(), "cfgmode", PermissionMode::Manual)).await;
    let record = record_of(&turn(handle.as_ref(), &mut rx, "echo-setup").await);
    assert!(record.get("config_modes").is_none(), "{record}");
    handle.stop().await.unwrap();
}

#[test]
fn opencode_sessions_get_permission_prompts_and_hespa_without_code_mode() {
    let tmp = tempfile::tempdir().unwrap();
    let preset = presets::find_preset("opencode");
    let agent = || ResolvedAgent {
        binary: "opencode".to_owned(),
        args: vec!["acp".to_owned()],
        env: BTreeMap::new(),
        preset,
    };
    let content = |cfg: &LaunchConfig| -> Value {
        let raw = cfg
            .extra_env
            .iter()
            .find(|(k, _)| k == presets::OPENCODE_CONFIG_CONTENT_VAR)
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
        serde_json::from_str(&raw).unwrap_or(Value::Null)
    };

    let mut cfg = launch(tmp.path(), "", PermissionMode::Manual);
    let mut a = agent();
    add_opencode_inline_config(&mut cfg, &mut a, Some("http://127.0.0.1:7420/mcp"));
    let v = content(&cfg);
    assert_eq!(v["permission"]["edit"], "ask");
    assert_eq!(v["mcp"]["hespa"]["codemode"], false);
    // The ACP `mcpServers` entry is then skipped (OpenCode would wrap it in Code Mode).
    assert!(
        cfg.extra_env
            .iter()
            .any(|(k, v)| k == presets::PROFILE_MCP_SERVER_ENV && v == "hespa")
    );

    // Endpoint bots define Hespa's server in their generated profile already; the
    // agent's own OPENCODE_CONFIG_CONTENT is merged, not replaced.
    let mut cfg = launch(tmp.path(), "", PermissionMode::Manual);
    cfg.extra_env.push((
        presets::PROFILE_MCP_SERVER_ENV.to_owned(),
        "hespa".to_owned(),
    ));
    let mut a = agent();
    a.env.insert(
        presets::OPENCODE_CONFIG_CONTENT_VAR.to_owned(),
        r#"{"share":"disabled"}"#.to_owned(),
    );
    add_opencode_inline_config(&mut cfg, &mut a, Some("http://127.0.0.1:7420/mcp"));
    let v = content(&cfg);
    assert_eq!(v["share"], "disabled");
    assert_eq!(v["permission"]["bash"], "ask");
    assert!(v.get("mcp").is_none());
    assert!(a.env.is_empty());
}
