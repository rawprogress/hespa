//! Claude Code control-protocol plumbing over `stream-json` stdin/stdout:
//! the `initialize` handshake (incl. hook callback registration), Hespa-initiated
//! control requests with correlated responses (`set_permission_mode`, `set_model`,
//! `get_context_usage`), and answers to the CLI's `hook_callback` requests.
//!
//! Wire formats verified against Claude Code 2.1.340:
//! - request:  `{"type":"control_request","request_id":"…","request":{"subtype":"…",…}}`
//! - success:  `{"type":"control_response","response":{"subtype":"success","request_id":"…","response":{…}}}`
//! - error:    `{"type":"control_response","response":{"subtype":"error","request_id":"…","error":"…","error_code":"…"}}`
//! - hook:     `{"type":"control_request","request_id":"…","request":{"subtype":"hook_callback",
//!   "callback_id":"…","input":{"hook_event_name":"PreToolUse","tool_name":"…","tool_input":{…},
//!   "tool_use_id":"…","permission_mode":"…",…},"tool_use_id":"…"}}`

use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use hespa_proto::PermissionMode;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::process::ChildStdin;
use tokio::sync::{Mutex, oneshot};
use uuid::Uuid;

use crate::util::str_field;
use crate::{
    EngineError, ToolHookCall, ToolHookDecision, ToolHookPhase, ToolHookVerdict, ToolHooks,
};

/// Callback id Hespa registers for `PreToolUse` in the `initialize` request.
pub const PRE_TOOL_USE_CALLBACK_ID: &str = "hespa_pre_tool_use";

/// How long a Hespa-initiated control request may wait for its response.
pub const CONTROL_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Extra seconds granted to the CLI-side hook timeout on top of Hespa's own bound,
/// so Hespa always answers before the CLI gives up on the callback.
const CLI_HOOK_TIMEOUT_MARGIN_SECS: u64 = 5;

type PendingMap = HashMap<String, oneshot::Sender<Result<Value, String>>>;

/// Builds the `initialize` control request. Hook callbacks are registered only when
/// `hooks` is set, so sessions without operator hooks pay no per-tool round trip.
pub fn build_initialize_request(request_id: &str, hooks: Option<&ToolHooks>) -> Value {
    let mut request = json!({ "subtype": "initialize" });
    if let Some(hooks) = hooks {
        let timeout_secs = hooks
            .timeout
            .as_secs()
            .saturating_add(CLI_HOOK_TIMEOUT_MARGIN_SECS);
        request["hooks"] = json!({
            "PreToolUse": [{
                "hookCallbackIds": [PRE_TOOL_USE_CALLBACK_ID],
                "timeout": timeout_secs
            }]
        });
    }
    json!({
        "type": "control_request",
        "request_id": request_id,
        "request": request
    })
}

/// Permission-mode name accepted by `set_permission_mode`.
///
/// Claude Code accepts `acceptEdits`, `auto`, `bypassPermissions`, `default`, `dontAsk`
/// and `plan`; Hespa's `manual` mode is Claude Code's `default`.
pub const fn permission_mode_wire(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::BypassPermissions => "bypassPermissions",
        PermissionMode::Manual => "default",
        PermissionMode::AcceptEdits => "acceptEdits",
        PermissionMode::Plan => "plan",
        PermissionMode::DontAsk => "dontAsk",
        PermissionMode::Auto => "auto",
    }
}

/// Request body for `set_model`; `None` omits `model`, which selects the CLI default.
pub fn set_model_request(model: Option<&str>) -> Value {
    match model.map(str::trim).filter(|m| !m.is_empty()) {
        Some(model) => json!({ "subtype": "set_model", "model": model }),
        None => json!({ "subtype": "set_model" }),
    }
}

/// Extracts `(request_id, outcome)` from a `control_response` line.
pub fn parse_control_response(val: &Value) -> Option<(String, Result<Value, String>)> {
    if val.get("type").and_then(Value::as_str) != Some("control_response") {
        return None;
    }
    let response = val.get("response")?;
    let request_id = str_field(response, "request_id")?;
    match response.get("subtype").and_then(Value::as_str) {
        Some("success") => Some((
            request_id,
            Ok(response.get("response").cloned().unwrap_or(Value::Null)),
        )),
        _ => {
            let message = str_field(response, "error")
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "unknown control error".to_owned());
            Some((request_id, Err(message)))
        }
    }
}

/// Parses a `hook_callback` control request into `(request_id, call)`.
///
/// Returns `None` for any other line. Hook events other than `PreToolUse` are not
/// registered by Hespa; they still yield `Some` with `call = None` so the caller can
/// answer them neutrally instead of leaving the CLI waiting.
pub fn parse_hook_callback(val: &Value) -> Option<(String, Option<ToolHookCall>)> {
    if val.get("type").and_then(Value::as_str) != Some("control_request") {
        return None;
    }
    let request = val.get("request")?;
    if request.get("subtype").and_then(Value::as_str) != Some("hook_callback") {
        return None;
    }
    let request_id = str_field(val, "request_id")?;
    let input = request.get("input").cloned().unwrap_or(Value::Null);
    let call = match input.get("hook_event_name").and_then(Value::as_str) {
        Some("PreToolUse") => Some(ToolHookCall {
            phase: ToolHookPhase::PreToolUse,
            tool_name: str_field(&input, "tool_name").unwrap_or_else(|| "unknown".to_owned()),
            tool_use_id: str_field(&input, "tool_use_id")
                .or_else(|| str_field(request, "tool_use_id")),
            input: input.get("tool_input").cloned().unwrap_or(Value::Null),
            permission_mode: str_field(&input, "permission_mode"),
        }),
        _ => None,
    };
    Some((request_id, call))
}

/// Builds the `control_response` answering a `hook_callback`.
///
/// An empty decision answers `{}`, which lets the CLI continue unchanged.
pub fn hook_callback_response(request_id: &str, decision: &ToolHookDecision) -> Value {
    let mut specific = serde_json::Map::new();
    if let Some(verdict) = decision.verdict {
        let wire = match verdict {
            ToolHookVerdict::Allow => "allow",
            ToolHookVerdict::Deny => "deny",
            ToolHookVerdict::Ask => "ask",
        };
        specific.insert("permissionDecision".to_owned(), json!(wire));
        if let Some(reason) = decision.reason.as_deref().filter(|r| !r.trim().is_empty()) {
            specific.insert("permissionDecisionReason".to_owned(), json!(reason));
        }
    }
    if let Some(context) = decision
        .additional_context
        .as_deref()
        .filter(|c| !c.trim().is_empty())
    {
        specific.insert("additionalContext".to_owned(), json!(context));
    }
    let body = if specific.is_empty() {
        json!({})
    } else {
        specific.insert("hookEventName".to_owned(), json!("PreToolUse"));
        json!({ "hookSpecificOutput": Value::Object(specific) })
    };
    json!({
        "type": "control_response",
        "response": {
            "subtype": "success",
            "request_id": request_id,
            "response": body
        }
    })
}

/// Writes one JSON line to the engine's stdin.
pub async fn write_json_line(
    stdin: &Mutex<Option<ChildStdin>>,
    frame: &Value,
) -> Result<(), EngineError> {
    let mut line = serde_json::to_string(frame)?;
    line.push('\n');
    let mut guard = stdin.lock().await;
    let pipe = guard.as_mut().ok_or(EngineError::StdinClosed)?;
    pipe.write_all(line.as_bytes()).await?;
    pipe.flush().await?;
    Ok(())
}

/// Shared stdin plus the table of Hespa-initiated control requests awaiting a response.
/// Cloned into the stdout reader task, which routes responses back by `request_id`.
#[derive(Debug, Clone)]
pub struct ControlChannel {
    pub stdin: Arc<Mutex<Option<ChildStdin>>>,
    pending: Arc<StdMutex<PendingMap>>,
}

impl ControlChannel {
    pub fn new(stdin: ChildStdin) -> Self {
        Self {
            stdin: Arc::new(Mutex::new(Some(stdin))),
            pending: Arc::new(StdMutex::new(HashMap::new())),
        }
    }

    pub async fn write(&self, frame: &Value) -> Result<(), EngineError> {
        write_json_line(&self.stdin, frame).await
    }

    /// Sends a control request and waits for its correlated response.
    pub async fn request(&self, request: Value, timeout: Duration) -> Result<Value, EngineError> {
        let subtype = request
            .get("subtype")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_owned();
        let request_id = format!("hespa_ctl_{}", Uuid::new_v4());
        let (tx, rx) = oneshot::channel();
        self.lock_pending().insert(request_id.clone(), tx);
        let frame = json!({
            "type": "control_request",
            "request_id": request_id,
            "request": request
        });
        if let Err(err) = self.write(&frame).await {
            self.lock_pending().remove(&request_id);
            return Err(err);
        }
        let outcome = tokio::time::timeout(timeout, rx).await;
        self.lock_pending().remove(&request_id);
        match outcome {
            Ok(Ok(Ok(body))) => Ok(body),
            Ok(Ok(Err(message))) => Err(EngineError::ControlRequest { subtype, message }),
            Ok(Err(_)) => Err(EngineError::ControlRequest {
                subtype,
                message: "engine process exited before responding".to_owned(),
            }),
            Err(_) => Err(EngineError::ControlRequest {
                subtype,
                message: format!("no response within {}s", timeout.as_secs()),
            }),
        }
    }

    /// Routes a `control_response` to its waiter. Returns `true` when the line answered
    /// a Hespa-initiated request (and must not be parsed further).
    pub fn route_response(&self, val: &Value) -> bool {
        let Some((request_id, outcome)) = parse_control_response(val) else {
            return false;
        };
        match self.lock_pending().remove(&request_id) {
            Some(waiter) => {
                let _ = waiter.send(outcome);
                true
            }
            None => false,
        }
    }

    /// Fails every outstanding request (the engine's stdout closed).
    pub fn fail_all(&self) {
        self.lock_pending().clear();
    }

    fn lock_pending(&self) -> std::sync::MutexGuard<'_, PendingMap> {
        // A poisoned table only means another task panicked mid-insert; the map itself
        // is still consistent, so keep serving it.
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoopHooks;

    #[async_trait::async_trait]
    impl crate::ToolHookHandler for NoopHooks {
        async fn on_tool_hook(&self, _call: ToolHookCall) -> ToolHookDecision {
            ToolHookDecision::default()
        }
    }

    #[test]
    fn initialize_request_registers_pre_tool_use_only_when_hooks_exist() {
        assert_eq!(
            build_initialize_request("hespa_init_1", None),
            json!({
                "type": "control_request",
                "request_id": "hespa_init_1",
                "request": { "subtype": "initialize" }
            })
        );
        let hooks = ToolHooks {
            handler: Arc::new(NoopHooks),
            timeout: Duration::from_secs(20),
            fail_open: false,
        };
        assert_eq!(
            build_initialize_request("hespa_init_2", Some(&hooks)),
            json!({
                "type": "control_request",
                "request_id": "hespa_init_2",
                "request": {
                    "subtype": "initialize",
                    "hooks": {
                        "PreToolUse": [{
                            "hookCallbackIds": ["hespa_pre_tool_use"],
                            "timeout": 25
                        }]
                    }
                }
            })
        );
    }

    #[test]
    fn parses_real_hook_callback_and_builds_responses() {
        // Recorded from Claude Code 2.1.340 (paths sanitized).
        let line = r#"{"type":"control_request","request_id":"c3c32048-0155-48c5-93bc-c065080ab307","flush":true,"request":{"subtype":"hook_callback","callback_id":"hespa_pre_tool_use","input":{"session_id":"00000000-0000-0000-0000-000000000001","transcript_path":"/tmp/ws/transcript.jsonl","cwd":"/tmp/ws","permission_mode":"bypassPermissions","effort":{"level":"medium"},"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"echo first && echo second","description":"Echo first and second"},"tool_use_id":"toolu_01CrDe1ABMEwuV8FQhQoMkfP"},"tool_use_id":"toolu_01CrDe1ABMEwuV8FQhQoMkfP"}}"#;
        let val: Value = serde_json::from_str(line).unwrap();
        let (request_id, call) = parse_hook_callback(&val).unwrap();
        assert_eq!(request_id, "c3c32048-0155-48c5-93bc-c065080ab307");
        let call = call.unwrap();
        assert_eq!(call.phase, ToolHookPhase::PreToolUse);
        assert_eq!(call.tool_name, "Bash");
        assert_eq!(
            call.tool_use_id.as_deref(),
            Some("toolu_01CrDe1ABMEwuV8FQhQoMkfP")
        );
        assert_eq!(call.input["command"], json!("echo first && echo second"));
        assert_eq!(call.permission_mode.as_deref(), Some("bypassPermissions"));

        let deny = ToolHookDecision {
            verdict: Some(ToolHookVerdict::Deny),
            reason: Some("blocked by policy".to_owned()),
            additional_context: None,
        };
        assert_eq!(
            hook_callback_response(&request_id, &deny),
            json!({
                "type": "control_response",
                "response": {
                    "subtype": "success",
                    "request_id": "c3c32048-0155-48c5-93bc-c065080ab307",
                    "response": {
                        "hookSpecificOutput": {
                            "hookEventName": "PreToolUse",
                            "permissionDecision": "deny",
                            "permissionDecisionReason": "blocked by policy"
                        }
                    }
                }
            })
        );
        let annotate = ToolHookDecision {
            verdict: None,
            reason: None,
            additional_context: Some("Run tests after editing.".to_owned()),
        };
        assert_eq!(
            hook_callback_response("r2", &annotate)["response"]["response"],
            json!({ "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "additionalContext": "Run tests after editing."
            }})
        );
        assert_eq!(
            hook_callback_response("r3", &ToolHookDecision::default())["response"]["response"],
            json!({})
        );

        // Other hook events are recognised but carry no call; other lines are ignored.
        let post: Value = serde_json::from_str(
            r#"{"type":"control_request","request_id":"p1","request":{"subtype":"hook_callback","callback_id":"x","input":{"hook_event_name":"PostToolUse"}}}"#,
        )
        .unwrap();
        assert_eq!(parse_hook_callback(&post), Some(("p1".to_owned(), None)));
        let can_use: Value = serde_json::from_str(
            r#"{"type":"control_request","request_id":"q","request":{"subtype":"can_use_tool","tool_name":"Bash"}}"#,
        )
        .unwrap();
        assert_eq!(parse_hook_callback(&can_use), None);
    }

    #[test]
    fn parses_real_control_responses_and_mode_names() {
        let ok: Value = serde_json::from_str(
            r#"{"type":"control_response","response":{"subtype":"success","request_id":"mode1","response":{"mode":"plan"}}}"#,
        )
        .unwrap();
        assert_eq!(
            parse_control_response(&ok),
            Some(("mode1".to_owned(), Ok(json!({ "mode": "plan" }))))
        );
        let err: Value = serde_json::from_str(
            r#"{"type":"control_response","response":{"subtype":"error","request_id":"mode2","error":"Cannot set permission mode: must be one of acceptEdits, auto, bypassPermissions, default, dontAsk, plan","error_code":"invalid_mode"}}"#,
        )
        .unwrap();
        let (id, outcome) = parse_control_response(&err).unwrap();
        assert_eq!(id, "mode2");
        assert!(outcome.unwrap_err().contains("must be one of"));
        assert_eq!(parse_control_response(&json!({ "type": "result" })), None);

        assert_eq!(permission_mode_wire(PermissionMode::Manual), "default");
        assert_eq!(
            permission_mode_wire(PermissionMode::BypassPermissions),
            "bypassPermissions"
        );
        assert_eq!(
            set_model_request(Some("sonnet")),
            json!({ "subtype": "set_model", "model": "sonnet" })
        );
        assert_eq!(set_model_request(None), json!({ "subtype": "set_model" }));
        assert_eq!(
            set_model_request(Some("  ")),
            json!({ "subtype": "set_model" })
        );
    }
}
