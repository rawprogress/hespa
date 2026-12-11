//! Stdio JSON-RPC 2.0 Agent Client Protocol (ACP) adapter (`hespa acp`).
//!
//! Bridges ACP-compatible editors (Zed, JetBrains, Neovim) over newline-delimited
//! JSON-RPC 2.0 stdio directly to the Hespa daemon WebSocket v5 API without touching
//! or reimplementing any engine CLI agent loop.
//!
//! Supported methods:
//! - `initialize`
//! - `session/new`
//! - `session/prompt` (streams `session/update` notifications: `agent_message_chunk`,
//!   `agent_thought_chunk`, `tool_call`, `tool_call_update`, plus interactive
//!   `session/request_permission` handoffs)
//! - `session/cancel`

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, bail};
use hespa_proto::{
    Bot, ClientFrame, EventPayload, InboxMode, PermissionBehavior, ServerFrame, Session,
    SessionKind,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::client::{WsStream, connect_and_hello, recv_frame, send_frame};

/// ACP protocol version advertised by `hespa acp`.
pub const ACP_PROTOCOL_VERSION: u32 = 1;

static NEXT_AGENT_RPC_ID: AtomicU64 = AtomicU64::new(1);

// ============================================================================
// Pure JSON-RPC 2.0 & ACP Framing Helpers (Unit-Testable)
// ============================================================================

/// Incoming JSON-RPC 2.0 message from the editor client over stdin.
///
/// May be a client request (`id` + `method`), a notification (`method`, no `id`),
/// or a client response to an agent-initiated request such as `session/request_permission`
/// (`id` + `result`/`error`, no `method`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcMessage {
    #[serde(default)]
    pub jsonrpc: Option<String>,
    #[serde(default)]
    pub id: Option<Value>,
    #[serde(default)]
    pub method: Option<String>,
    #[serde(default)]
    pub params: Value,
    #[serde(default)]
    pub result: Option<Value>,
    #[serde(default)]
    pub error: Option<Value>,
}

/// Parses one newline-delimited JSON-RPC 2.0 message line.
pub fn parse_rpc_line(line: &str) -> Result<JsonRpcMessage> {
    let msg: JsonRpcMessage =
        serde_json::from_str(line.trim()).with_context(|| "invalid JSON-RPC 2.0 frame on stdin")?;
    Ok(msg)
}

/// Formats a JSON-RPC 2.0 success response frame.
#[must_use]
pub fn rpc_result(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

/// Formats a JSON-RPC 2.0 error response frame.
#[must_use]
pub fn rpc_error(id: Value, code: i32, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message.into(),
        }
    })
}

/// Formats a JSON-RPC 2.0 notification frame (no `id`).
#[must_use]
pub fn rpc_notification(method: &str, params: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": method,
        "params": params,
    })
}

/// Builds the ACP `initialize` result payload.
#[must_use]
pub fn build_initialize_result() -> Value {
    json!({
        "protocolVersion": ACP_PROTOCOL_VERSION,
        "agentInfo": {
            "name": "hespa",
            "title": "Hespa Agent Harness",
            "version": env!("CARGO_PKG_VERSION"),
        },
        "agentCapabilities": {
            "loadSession": false,
            "promptCapabilities": {
                "embeddedContext": true,
                "image": false,
                "audio": false,
            },
        },
    })
}

/// Extracts plain prompt text from ACP `session/prompt` params.
///
/// Accepts:
/// - `{ "prompt": [{ "type": "text", "text": "..." }, { "type": "resource", "resource": { "text": "..." } }] }`
/// - `{ "prompt": "plain string" }`
/// - `{ "content": [...] }`
#[must_use]
pub fn extract_prompt_text(params: &Value) -> String {
    let candidate = params
        .get("prompt")
        .or_else(|| params.get("content"))
        .unwrap_or(&Value::Null);
    if let Some(s) = candidate.as_str() {
        return s.trim().to_owned();
    }
    let Some(items) = candidate.as_array() else {
        return String::new();
    };
    let mut parts = Vec::new();
    for item in items {
        if let Some(s) = item.as_str() {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                parts.push(trimmed.to_owned());
            }
            continue;
        }
        let kind = item.get("type").and_then(Value::as_str).unwrap_or("text");
        match kind {
            "text" => {
                if let Some(text) = item.get("text").and_then(Value::as_str)
                    && !text.trim().is_empty()
                {
                    parts.push(text.to_owned());
                }
            }
            "resource" => {
                if let Some(res) = item.get("resource") {
                    let uri = res.get("uri").and_then(Value::as_str).unwrap_or("context");
                    if let Some(text) = res.get("text").and_then(Value::as_str)
                        && !text.trim().is_empty()
                    {
                        parts.push(format!("[Context: {uri}]\n{text}"));
                    }
                }
            }
            _ => {
                if let Some(text) = item.get("text").and_then(Value::as_str)
                    && !text.trim().is_empty()
                {
                    parts.push(text.to_owned());
                }
            }
        }
    }
    parts.join("\n\n")
}

/// Translates a Hespa `EventPayload` into an ACP `session/update` notification JSON frame.
///
/// Returns `None` for events that have no direct `session/update` streaming counterpart
/// (e.g. `TurnComplete` terminates the prompt RPC; `PermissionRequest` uses `session/request_permission`).
#[must_use]
pub fn translate_event_to_acp_update(
    session_id: Uuid,
    payload: &EventPayload,
    streamed_text_delta: bool,
    streamed_thought_delta: bool,
) -> Option<Value> {
    let sid = session_id.to_string();
    let update = match payload {
        EventPayload::TextDelta { text } if !text.is_empty() => json!({
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": text },
        }),
        EventPayload::AssistantText { text, .. } if !streamed_text_delta && !text.is_empty() => {
            json!({
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": text },
            })
        }
        EventPayload::ThinkingDelta { text } if !text.is_empty() => json!({
            "sessionUpdate": "agent_thought_chunk",
            "content": { "type": "text", "text": text },
        }),
        EventPayload::AssistantThinking { text, .. }
            if !streamed_thought_delta && !text.is_empty() =>
        {
            json!({
                "sessionUpdate": "agent_thought_chunk",
                "content": { "type": "text", "text": text },
            })
        }
        EventPayload::ToolCall {
            tool_use_id,
            tool_name,
            input,
        } => json!({
            "sessionUpdate": "tool_call",
            "toolCallId": tool_use_id,
            "title": tool_name,
            "kind": "other",
            "status": "in_progress",
            "rawInput": input,
        }),
        EventPayload::ToolResult {
            tool_use_id,
            content,
            is_error,
        } => json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": tool_use_id,
            "status": if *is_error { "failed" } else { "completed" },
            "content": [{
                "type": "content",
                "content": { "type": "text", "text": content },
            }],
        }),
        EventPayload::Error { message } if !message.trim().is_empty() => json!({
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": format!("\n[Error] {message}\n") },
        }),
        // The engine checklist maps onto ACP's native agent plan (full list each time).
        EventPayload::TaskListUpdated { items } => json!({
            "sessionUpdate": "plan",
            "entries": items
                .iter()
                .map(|item| json!({
                    "content": item.content,
                    "priority": "medium",
                    "status": match item.status {
                        hespa_proto::TaskListStatus::Pending => "pending",
                        hespa_proto::TaskListStatus::InProgress => "in_progress",
                        hespa_proto::TaskListStatus::Completed => "completed",
                    },
                }))
                .collect::<Vec<_>>(),
        }),
        // A stored tool-result image is attached to the tool call that produced it.
        EventPayload::ToolImage {
            tool_use_id,
            file: Some(file),
            width,
            height,
            ..
        } => json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": tool_use_id,
            "content": [{
                "type": "content",
                "content": {
                    "type": "resource_link",
                    "uri": format!("file://{}", file.path),
                    "name": hespa_proto::tool_image_label(&file.filename, *width, *height),
                    "mimeType": file.mime_type,
                },
            }],
        }),
        // Subagent tool calls become their own tool calls, tagged with the spawning `Agent`
        // call. Subagent text/thinking is never streamed as the agent's message: its outcome
        // arrives via the `Agent` tool result or the task's `TaskFinished` summary.
        EventPayload::SubagentActivity {
            parent_tool_use_id,
            event,
        } => {
            let meta = json!({ "hespa": { "parentToolCallId": parent_tool_use_id } });
            match event.as_ref() {
                EventPayload::ToolCall {
                    tool_use_id,
                    tool_name,
                    input,
                } => json!({
                    "sessionUpdate": "tool_call",
                    "toolCallId": tool_use_id,
                    "title": format!("{tool_name} (subagent)"),
                    "kind": "other",
                    "status": "in_progress",
                    "rawInput": input,
                    "_meta": meta,
                }),
                EventPayload::ToolResult {
                    tool_use_id,
                    content,
                    is_error,
                } => json!({
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": tool_use_id,
                    "status": if *is_error { "failed" } else { "completed" },
                    "content": [{
                        "type": "content",
                        "content": { "type": "text", "text": content },
                    }],
                    "_meta": meta,
                }),
                _ => return None,
            }
        }
        // A finished engine task (subagent, background shell, monitor) updates the tool call
        // that started it with its final status and summary.
        EventPayload::TaskFinished {
            tool_use_id: Some(tool_use_id),
            status,
            summary,
            ..
        } => {
            let mut update = json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": tool_use_id,
                "status": if status == "completed" { "completed" } else { "failed" },
            });
            if !summary.trim().is_empty() {
                update["content"] = json!([{
                    "type": "content",
                    "content": { "type": "text", "text": summary },
                }]);
            }
            update
        }
        _ => return None,
    };

    Some(rpc_notification(
        "session/update",
        json!({
            "sessionId": sid,
            "update": update,
        }),
    ))
}

/// Builds an agent-to-client ACP `session/request_permission` JSON-RPC request.
#[must_use]
pub fn build_permission_request_rpc(
    rpc_id: Value,
    session_id: Uuid,
    tool_use_id: Option<&str>,
    tool_name: &str,
    description: Option<&str>,
    input: &Value,
    suggestions: &[Value],
) -> Value {
    use hespa_proto::prompts::{self, PromptKind};
    let mut title = match description.map(str::trim).filter(|s| !s.is_empty()) {
        Some(desc) => format!("{tool_name}: {desc}"),
        None => tool_name.to_owned(),
    };
    let options = match PromptKind::of(tool_name, input) {
        PromptKind::Plan => {
            title = "Review plan".to_owned();
            json!([
                { "optionId": "allow_always", "name": "Approve & auto-accept edits", "kind": "allow_always" },
                { "optionId": "allow_once", "name": "Approve, review edits manually", "kind": "allow_once" },
                { "optionId": "reject_once", "name": "Keep planning", "kind": "reject_once" },
            ])
        }
        PromptKind::Question => {
            let questions = prompts::parse_questions(input);
            let mut opts = Vec::new();
            // ACP offers only buttons: a single single-select question maps onto them;
            // anything richer is answered in Hespa (TUI, Web, `hespa answer`).
            match questions.as_slice() {
                [q] if !q.multi_select && !q.options.is_empty() => {
                    title = q.question.clone();
                    for (i, opt) in q.options.iter().enumerate() {
                        opts.push(json!({ "optionId": format!("answer_{i}"), "name": opt.label, "kind": "allow_once" }));
                    }
                }
                _ => {
                    title = format!(
                        "{} question(s): answer in Hespa (TUI, Web or `hespa answer`)",
                        questions.len()
                    );
                }
            }
            opts.push(
                json!({ "optionId": "reject_once", "name": "Decline", "kind": "reject_once" }),
            );
            Value::Array(opts)
        }
        PromptKind::Permission => {
            let mut opts = vec![
                json!({ "optionId": "allow_once", "name": "Allow once", "kind": "allow_once" }),
            ];
            if let Some(rule) = prompts::describe_suggestions(suggestions) {
                opts.push(json!({ "optionId": "allow_always", "name": format!("Always allow {rule}"), "kind": "allow_always" }));
            }
            opts.push(json!({ "optionId": "reject_once", "name": "Deny", "kind": "reject_once" }));
            Value::Array(opts)
        }
    };
    json!({
        "jsonrpc": "2.0",
        "id": rpc_id,
        "method": "session/request_permission",
        "params": {
            "sessionId": session_id.to_string(),
            "toolCall": {
                "toolCallId": tool_use_id.unwrap_or("perm"),
                "title": title,
                "status": "pending",
                "rawInput": input,
            },
            "options": options,
        }
    })
}

/// Maps an `answer_<i>` option picked in the editor to the answers of a single-question
/// `AskUserQuestion` prompt; `None` for any other outcome.
fn selected_question_answer(
    question: &hespa_proto::prompts::QuestionSpec,
    result: Option<&Value>,
) -> Option<std::collections::BTreeMap<String, String>> {
    let outcome = result?.get("outcome").unwrap_or(result?);
    let option_id = outcome
        .get("optionId")
        .or_else(|| outcome.get("option_id"))
        .and_then(Value::as_str)?;
    let index: usize = option_id.strip_prefix("answer_")?.parse().ok()?;
    let label = question.options.get(index)?.label.clone();
    Some(std::collections::BTreeMap::from([(
        question.question.clone(),
        label,
    )]))
}

/// Parses an editor client's `session/request_permission` response into a Hespa [`PermissionBehavior`].
#[must_use]
pub fn parse_permission_decision(result: Option<&Value>) -> PermissionBehavior {
    let Some(res) = result else {
        return PermissionBehavior::Reject {
            reason: Some("Permission request cancelled by editor".to_owned()),
        };
    };
    let outcome = res.get("outcome").unwrap_or(res);
    let outcome_kind = outcome
        .get("outcome")
        .and_then(Value::as_str)
        .unwrap_or("selected");
    if outcome_kind.eq_ignore_ascii_case("cancelled") {
        return PermissionBehavior::Reject {
            reason: Some("Cancelled in ACP editor".to_owned()),
        };
    }
    let option_id = outcome
        .get("optionId")
        .or_else(|| outcome.get("option_id"))
        .and_then(Value::as_str)
        .unwrap_or("");
    match option_id {
        "allow_once" => PermissionBehavior::AllowOnce,
        "allow_always" => PermissionBehavior::AllowAlways,
        _ => PermissionBehavior::Reject {
            reason: Some("Denied in ACP editor".to_owned()),
        },
    }
}

// ============================================================================
// Live Stdio ACP Server Loop
// ============================================================================

/// Runs the stdio JSON-RPC 2.0 ACP server connected to the Hespa daemon over WebSocket.
pub async fn run_acp_server(ws_url: &str, default_bot: Option<String>) -> Result<()> {
    let mut ws = connect_and_hello(ws_url).await?;
    let mut stdout = tokio::io::stdout();

    // Spawn a dedicated stdin line reader so we can concurrently receive `session/cancel`
    // or `session/request_permission` responses while streaming a turn.
    let (in_tx, mut in_rx) = mpsc::channel::<String>(64);
    tokio::spawn(async move {
        let mut lines = BufReader::new(tokio::io::stdin()).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if !line.trim().is_empty() && in_tx.send(line).await.is_err() {
                break;
            }
        }
    });

    let mut sessions: HashMap<Uuid, Bot> = HashMap::new();

    while let Some(raw_line) = in_rx.recv().await {
        let msg = match parse_rpc_line(&raw_line) {
            Ok(m) => m,
            Err(err) => {
                write_rpc(
                    &mut stdout,
                    &rpc_error(Value::Null, -32700, err.to_string()),
                )
                .await?;
                continue;
            }
        };

        let Some(method) = msg.method.as_deref() else {
            // Stray response outside an active permission wait — ignore cleanly.
            continue;
        };

        match method {
            "initialize" => {
                if let Some(id) = msg.id {
                    write_rpc(&mut stdout, &rpc_result(id, build_initialize_result())).await?;
                }
            }
            "session/new" => {
                let Some(id) = msg.id else {
                    continue;
                };
                let requested_bot = msg
                    .params
                    .get("bot")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| default_bot.clone());
                let title = msg
                    .params
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| "ACP Editor Session".to_owned());

                match open_acp_session(&mut ws, requested_bot.as_deref(), &title).await {
                    Ok((bot, session)) => {
                        let sid = session.id;
                        sessions.insert(sid, bot);
                        write_rpc(
                            &mut stdout,
                            &rpc_result(id, json!({ "sessionId": sid.to_string() })),
                        )
                        .await?;
                    }
                    Err(err) => {
                        write_rpc(&mut stdout, &rpc_error(id, -32000, err.to_string())).await?;
                    }
                }
            }
            "session/prompt" => {
                let Some(id) = msg.id else {
                    continue;
                };
                let sid_str = msg
                    .params
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let Ok(session_id) = Uuid::parse_str(sid_str) else {
                    write_rpc(
                        &mut stdout,
                        &rpc_error(id, -32602, "missing or invalid sessionId"),
                    )
                    .await?;
                    continue;
                };
                let text = extract_prompt_text(&msg.params);
                if text.is_empty() {
                    write_rpc(&mut stdout, &rpc_error(id, -32602, "empty prompt")).await?;
                    continue;
                }

                match run_acp_prompt_turn(&mut ws, &mut stdout, &mut in_rx, session_id, text).await
                {
                    Ok(stop_reason) => {
                        write_rpc(
                            &mut stdout,
                            &rpc_result(id, json!({ "stopReason": stop_reason })),
                        )
                        .await?;
                    }
                    Err(err) => {
                        write_rpc(&mut stdout, &rpc_error(id, -32000, err.to_string())).await?;
                    }
                }
            }
            "session/cancel" => {
                if let Some(sid_str) = msg.params.get("sessionId").and_then(Value::as_str)
                    && let Ok(session_id) = Uuid::parse_str(sid_str)
                {
                    let _ = send_frame(&mut ws, &ClientFrame::Interrupt { session_id }).await;
                }
                if let Some(id) = msg.id {
                    write_rpc(&mut stdout, &rpc_result(id, json!({}))).await?;
                }
            }
            other => {
                if let Some(id) = msg.id {
                    write_rpc(
                        &mut stdout,
                        &rpc_error(id, -32601, format!("method not found: {other}")),
                    )
                    .await?;
                }
            }
        }
    }

    Ok(())
}

async fn write_rpc(stdout: &mut tokio::io::Stdout, frame: &Value) -> Result<()> {
    let mut line = serde_json::to_string(frame)?;
    line.push('\n');
    stdout.write_all(line.as_bytes()).await?;
    stdout.flush().await?;
    Ok(())
}

async fn open_acp_session(
    ws: &mut WsStream,
    requested_bot: Option<&str>,
    title: &str,
) -> Result<(Bot, Session)> {
    send_frame(ws, &ClientFrame::ListBots).await?;
    let bots = loop {
        match recv_frame(ws).await? {
            ServerFrame::Bots { bots } => break bots,
            ServerFrame::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
    };
    let bot = if let Some(name) = requested_bot {
        bots.into_iter()
            .find(|b| b.name.eq_ignore_ascii_case(name) || b.id.to_string() == name)
            .with_context(|| format!("bot `{name}` not found on Hespa daemon"))?
    } else {
        bots.into_iter().next().context(
            "no bots configured on Hespa daemon; create one first with `hespa bot create`",
        )?
    };

    send_frame(
        ws,
        &ClientFrame::CreateThread {
            bot_id: bot.id,
            title: title.to_owned(),
            worktree: false,
            id: None,
            untrusted: false,
        },
    )
    .await?;

    let session = loop {
        match crate::client::recv_matching(ws, |f| {
            matches!(
                f,
                ServerFrame::SessionUpdated { .. } | ServerFrame::Sessions { .. }
            )
        })
        .await?
        {
            ServerFrame::SessionUpdated { session } if session.bot_id == bot.id => break session,
            ServerFrame::Sessions { bot_id, sessions } if bot_id == bot.id => {
                if let Some(main) = sessions
                    .iter()
                    .find(|s| s.kind == SessionKind::Main)
                    .or_else(|| sessions.first())
                {
                    break main.clone();
                }
            }
            ServerFrame::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
    };

    send_frame(
        ws,
        &ClientFrame::Subscribe {
            session_id: session.id,
            after_seq: session.last_seq,
            tail: None,
        },
    )
    .await?;

    Ok((bot, session))
}

async fn run_acp_prompt_turn(
    ws: &mut WsStream,
    stdout: &mut tokio::io::Stdout,
    in_rx: &mut mpsc::Receiver<String>,
    session_id: Uuid,
    text: String,
) -> Result<&'static str> {
    send_frame(
        ws,
        &ClientFrame::SendMessage {
            session_id,
            delivery_id: Uuid::new_v4(),
            text,
            mode: InboxMode::Queue,
            attachments: Vec::new(),
            untrusted: false,
            origin: None,
        },
    )
    .await?;

    let mut streamed_text_delta = false;
    let mut streamed_thought_delta = false;
    let mut cancelled = false;
    // (rpc id, request id, question answered by `answer_<i>` options).
    let mut pending_perm: Option<(Value, String, Option<hespa_proto::prompts::QuestionSpec>)> =
        None;

    loop {
        tokio::select! {
            maybe_line = in_rx.recv() => {
                let Some(line) = maybe_line else {
                    break;
                };
                let Ok(msg) = parse_rpc_line(&line) else {
                    continue;
                };
                if msg.method.as_deref() == Some("session/cancel") {
                    cancelled = true;
                    let _ = send_frame(ws, &ClientFrame::Interrupt { session_id }).await;
                    if let Some(id) = msg.id {
                        write_rpc(stdout, &rpc_result(id, json!({}))).await?;
                    }
                    continue;
                }
                if msg.method.is_none()
                    && let Some(ref resp_id) = msg.id
                    && let Some((ref expected_id, ref req_id, ref question)) = pending_perm
                    && resp_id == expected_id
                {
                    let request_id = req_id.clone();
                    let frame = match question
                        .as_ref()
                        .and_then(|q| selected_question_answer(q, msg.result.as_ref()))
                    {
                        Some(answers) => ClientFrame::AnswerQuestion {
                            session_id,
                            request_id,
                            answers,
                        },
                        None => ClientFrame::RespondPermission {
                            session_id,
                            request_id,
                            behavior: parse_permission_decision(msg.result.as_ref()),
                        },
                    };
                    pending_perm = None;
                    send_frame(ws, &frame).await?;
                }
            }
            frame_res = recv_frame(ws) => {
                let frame = frame_res?;
                match frame {
                    ServerFrame::Event { event } if event.session_id == session_id => {
                        match &event.payload {
                            EventPayload::TextDelta { .. } => {
                                if let Some(notif) = translate_event_to_acp_update(
                                    session_id,
                                    &event.payload,
                                    streamed_text_delta,
                                    streamed_thought_delta,
                                ) {
                                    write_rpc(stdout, &notif).await?;
                                }
                                streamed_text_delta = true;
                            }
                            EventPayload::ThinkingDelta { .. } => {
                                if let Some(notif) = translate_event_to_acp_update(
                                    session_id,
                                    &event.payload,
                                    streamed_text_delta,
                                    streamed_thought_delta,
                                ) {
                                    write_rpc(stdout, &notif).await?;
                                }
                                streamed_thought_delta = true;
                            }
                            EventPayload::PermissionRequest {
                                request_id,
                                tool_use_id,
                                tool_name,
                                description,
                                input,
                                suggestions,
                            } => {
                                let rpc_id = json!(NEXT_AGENT_RPC_ID.fetch_add(1, Ordering::Relaxed));
                                let req = build_permission_request_rpc(
                                    rpc_id.clone(),
                                    session_id,
                                    tool_use_id.as_deref(),
                                    tool_name,
                                    description.as_deref(),
                                    input,
                                    suggestions,
                                );
                                let question = (tool_name == hespa_proto::prompts::ASK_USER_QUESTION_TOOL)
                                    .then(|| hespa_proto::prompts::parse_questions(input))
                                    .and_then(|qs| qs.into_iter().next());
                                pending_perm = Some((rpc_id, request_id.clone(), question));
                                write_rpc(stdout, &req).await?;
                            }
                            EventPayload::PermissionCancelled { request_id, .. } => {
                                // A late editor answer for a withdrawn prompt is ignored.
                                if pending_perm.as_ref().is_some_and(|(_, r, _)| r == request_id) {
                                    pending_perm = None;
                                }
                            }
                            EventPayload::TurnComplete { .. } => {
                                return Ok(if cancelled { "cancelled" } else { "end_turn" });
                            }
                            _ => {
                                if let Some(notif) = translate_event_to_acp_update(
                                    session_id,
                                    &event.payload,
                                    streamed_text_delta,
                                    streamed_thought_delta,
                                ) {
                                    write_rpc(stdout, &notif).await?;
                                }
                            }
                        }
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            }
        }
    }

    Ok(if cancelled { "cancelled" } else { "end_turn" })
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rpc_framing_and_initialize_payload_conform_to_jsonrpc_2() {
        let raw =
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1}}"#;
        let parsed = parse_rpc_line(raw).expect("parse rpc");
        assert_eq!(parsed.id, Some(json!(1)));
        assert_eq!(parsed.method.as_deref(), Some("initialize"));

        let res = rpc_result(json!(1), build_initialize_result());
        assert_eq!(res["jsonrpc"], "2.0");
        assert_eq!(res["id"], 1);
        assert_eq!(res["result"]["protocolVersion"], ACP_PROTOCOL_VERSION);
        assert_eq!(res["result"]["agentInfo"]["name"], "hespa");

        let err = rpc_error(json!(2), -32601, "method not found");
        assert_eq!(err["error"]["code"], -32601);
    }

    #[test]
    fn extract_prompt_text_supports_content_blocks_resources_and_plain_strings() {
        let blocks = json!({
            "sessionId": "abc",
            "prompt": [
                { "type": "text", "text": "Fix the bug" },
                { "type": "resource", "resource": { "uri": "file:///src/main.rs", "text": "fn main() {}" } }
            ]
        });
        assert_eq!(
            extract_prompt_text(&blocks),
            "Fix the bug\n\n[Context: file:///src/main.rs]\nfn main() {}"
        );

        let plain = json!({ "prompt": "  hello world  " });
        assert_eq!(extract_prompt_text(&plain), "hello world");
    }

    #[test]
    fn translate_hespa_events_to_acp_session_updates() {
        let sid = Uuid::new_v4();

        let text_ev = EventPayload::TextDelta {
            text: "Hello ".to_owned(),
        };
        let notif = translate_event_to_acp_update(sid, &text_ev, false, false).expect("text");
        assert_eq!(notif["method"], "session/update");
        assert_eq!(
            notif["params"]["update"]["sessionUpdate"],
            "agent_message_chunk"
        );
        assert_eq!(notif["params"]["update"]["content"]["text"], "Hello ");

        // AssistantText is suppressed if TextDelta already streamed.
        let full_text = EventPayload::AssistantText {
            text: "Hello ".to_owned(),
            thinking_duration_ms: None,
        };
        assert!(translate_event_to_acp_update(sid, &full_text, true, false).is_none());
        assert!(translate_event_to_acp_update(sid, &full_text, false, false).is_some());

        let thought = EventPayload::ThinkingDelta {
            text: "Checking...".to_owned(),
        };
        let t_notif = translate_event_to_acp_update(sid, &thought, false, false).expect("thought");
        assert_eq!(
            t_notif["params"]["update"]["sessionUpdate"],
            "agent_thought_chunk"
        );

        let tool_call = EventPayload::ToolCall {
            tool_use_id: "tu_1".to_owned(),
            tool_name: "Bash".to_owned(),
            input: json!({ "command": "cargo test" }),
        };
        let tc_notif = translate_event_to_acp_update(sid, &tool_call, false, false).expect("tool");
        assert_eq!(tc_notif["params"]["update"]["sessionUpdate"], "tool_call");
        assert_eq!(tc_notif["params"]["update"]["toolCallId"], "tu_1");
        assert_eq!(tc_notif["params"]["update"]["status"], "in_progress");

        let tool_res = EventPayload::ToolResult {
            tool_use_id: "tu_1".to_owned(),
            content: "ok".to_owned(),
            is_error: false,
        };
        let tr_notif = translate_event_to_acp_update(sid, &tool_res, false, false).expect("res");
        assert_eq!(
            tr_notif["params"]["update"]["sessionUpdate"],
            "tool_call_update"
        );
        assert_eq!(tr_notif["params"]["update"]["status"], "completed");
    }

    #[test]
    fn permission_request_rpc_and_decision_parsing() {
        let sid = Uuid::new_v4();
        let req = build_permission_request_rpc(
            json!(42),
            sid,
            Some("tu_9"),
            "Edit",
            Some("Update config.rs"),
            &json!({ "path": "config.rs" }),
            &[],
        );
        assert_eq!(req["method"], "session/request_permission");
        assert_eq!(req["id"], 42);
        // No engine suggestions: no always option.
        assert_eq!(req["params"]["options"].as_array().map(Vec::len), Some(2));
        let with_rule = build_permission_request_rpc(
            json!(43),
            sid,
            None,
            "Bash",
            None,
            &json!({ "command": "npm test" }),
            &[
                json!({"type":"addRules","rules":[{"toolName":"Bash","ruleContent":"npm test:*"}],"behavior":"allow","destination":"localSettings"}),
            ],
        );
        assert_eq!(
            with_rule["params"]["options"][1]["name"],
            "Always allow Bash(npm test:*)"
        );
        let plan = build_permission_request_rpc(
            json!(44),
            sid,
            None,
            "ExitPlanMode",
            None,
            &json!({ "plan": "# Plan" }),
            &[],
        );
        assert_eq!(
            plan["params"]["options"][0]["name"],
            "Approve & auto-accept edits"
        );
        let question_input = json!({"questions":[{"question":"Which color?","header":"Color","options":[{"label":"Red","description":""},{"label":"Blue","description":""}],"multiSelect":false}]});
        let question = build_permission_request_rpc(
            json!(45),
            sid,
            None,
            "AskUserQuestion",
            None,
            &question_input,
            &[],
        );
        assert_eq!(question["params"]["options"][1]["optionId"], "answer_1");
        let spec = hespa_proto::prompts::parse_questions(&question_input).remove(0);
        let answers = selected_question_answer(
            &spec,
            Some(&json!({ "outcome": { "outcome": "selected", "optionId": "answer_1" } })),
        )
        .unwrap();
        assert_eq!(answers["Which color?"], "Blue");
        assert!(
            selected_question_answer(
                &spec,
                Some(&json!({ "outcome": { "outcome": "selected", "optionId": "reject_once" } }))
            )
            .is_none()
        );

        assert_eq!(
            parse_permission_decision(Some(&json!({
                "outcome": { "outcome": "selected", "optionId": "allow_once" }
            }))),
            PermissionBehavior::AllowOnce
        );
        assert_eq!(
            parse_permission_decision(Some(&json!({
                "outcome": { "outcome": "selected", "optionId": "allow_always" }
            }))),
            PermissionBehavior::AllowAlways
        );
        assert!(matches!(
            parse_permission_decision(Some(&json!({
                "outcome": { "outcome": "cancelled" }
            }))),
            PermissionBehavior::Reject { .. }
        ));
    }

    #[test]
    fn subagent_steps_and_tasks_map_to_tool_updates_never_to_agent_messages() {
        let sid = Uuid::new_v4();
        let nested = |event: EventPayload| EventPayload::SubagentActivity {
            parent_tool_use_id: "toolu_agent".to_owned(),
            event: Box::new(event),
        };

        let call = translate_event_to_acp_update(
            sid,
            &nested(EventPayload::ToolCall {
                tool_use_id: "toolu_sub".to_owned(),
                tool_name: "Bash".to_owned(),
                input: json!({ "command": "ls" }),
            }),
            false,
            false,
        )
        .expect("nested tool call");
        let update = &call["params"]["update"];
        assert_eq!(update["sessionUpdate"], "tool_call");
        assert_eq!(update["toolCallId"], "toolu_sub");
        assert_eq!(update["title"], "Bash (subagent)");
        assert_eq!(update["_meta"]["hespa"]["parentToolCallId"], "toolu_agent");

        let result = translate_event_to_acp_update(
            sid,
            &nested(EventPayload::ToolResult {
                tool_use_id: "toolu_sub".to_owned(),
                content: "a.txt".to_owned(),
                is_error: true,
            }),
            false,
            false,
        )
        .expect("nested tool result");
        assert_eq!(
            result["params"]["update"]["sessionUpdate"],
            "tool_call_update"
        );
        assert_eq!(result["params"]["update"]["status"], "failed");

        // Subagent prose and thinking never become agent message/thought chunks.
        for inner in [
            EventPayload::AssistantText {
                text: "subagent answer".to_owned(),
                thinking_duration_ms: None,
            },
            EventPayload::AssistantThinking {
                text: "hmm".to_owned(),
                duration_ms: None,
            },
        ] {
            assert!(translate_event_to_acp_update(sid, &nested(inner), false, false).is_none());
        }

        // Task lifecycle: only the finish updates the originating tool call.
        let started = EventPayload::TaskStarted {
            task_id: "t1".to_owned(),
            tool_use_id: Some("toolu_agent".to_owned()),
            task_type: "local_agent".to_owned(),
            description: "Explore".to_owned(),
            subagent_type: Some("Explore".to_owned()),
            is_backgrounded: true,
        };
        assert!(translate_event_to_acp_update(sid, &started, false, false).is_none());
        let progress = EventPayload::TaskProgress {
            task_id: "t1".to_owned(),
            tool_use_id: Some("toolu_agent".to_owned()),
            description: "Running".to_owned(),
            last_tool_name: Some("Bash".to_owned()),
            usage: Default::default(),
        };
        assert!(translate_event_to_acp_update(sid, &progress, false, false).is_none());
        let finished = EventPayload::TaskFinished {
            task_id: "t1".to_owned(),
            tool_use_id: Some("toolu_agent".to_owned()),
            status: "completed".to_owned(),
            summary: "Found a.txt".to_owned(),
            output_file: None,
            usage: Default::default(),
        };
        let fin = translate_event_to_acp_update(sid, &finished, false, false).expect("finished");
        assert_eq!(fin["params"]["update"]["sessionUpdate"], "tool_call_update");
        assert_eq!(fin["params"]["update"]["toolCallId"], "toolu_agent");
        assert_eq!(fin["params"]["update"]["status"], "completed");
        assert_eq!(
            fin["params"]["update"]["content"][0]["content"]["text"],
            "Found a.txt"
        );
        let killed = EventPayload::TaskFinished {
            task_id: "t2".to_owned(),
            tool_use_id: Some("toolu_bash".to_owned()),
            status: "killed".to_owned(),
            summary: String::new(),
            output_file: None,
            usage: Default::default(),
        };
        let k = translate_event_to_acp_update(sid, &killed, false, false).expect("killed");
        assert_eq!(k["params"]["update"]["status"], "failed");
        assert!(k["params"]["update"].get("content").is_none());
    }

    #[test]
    fn task_list_maps_to_acp_plan_and_tool_image_to_resource_link() {
        use hespa_proto::{DeliverableFile, DeliverableKind, TaskListItem, TaskListStatus};
        let sid = Uuid::nil();
        let plan = translate_event_to_acp_update(
            sid,
            &EventPayload::TaskListUpdated {
                items: vec![TaskListItem {
                    content: "Write tests".to_owned(),
                    status: TaskListStatus::InProgress,
                    active_form: None,
                }],
            },
            false,
            false,
        )
        .expect("plan update");
        assert_eq!(plan["params"]["update"]["sessionUpdate"], "plan");
        assert_eq!(
            plan["params"]["update"]["entries"][0]["status"],
            "in_progress"
        );
        assert_eq!(
            plan["params"]["update"]["entries"][0]["content"],
            "Write tests"
        );

        let image = translate_event_to_acp_update(
            sid,
            &EventPayload::ToolImage {
                tool_use_id: "toolu_1".to_owned(),
                media_type: "image/png".to_owned(),
                width: Some(4),
                height: Some(3),
                size_bytes: 10,
                file: Some(DeliverableFile {
                    id: "abc".to_owned(),
                    path: "/data/abc.png".to_owned(),
                    filename: "image-abc.png".to_owned(),
                    kind: DeliverableKind::Image,
                    mime_type: "image/png".to_owned(),
                    size_bytes: 10,
                }),
                data_base64: None,
            },
            false,
            false,
        )
        .expect("image update");
        let content = &image["params"]["update"]["content"][0]["content"];
        assert_eq!(content["type"], "resource_link");
        assert_eq!(content["uri"], "file:///data/abc.png");
    }
}
