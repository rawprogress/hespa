//! JSON-RPC 2.0 framing and lenient Agent Client Protocol (ACP) wire helpers.
//!
//! ACP runs newline-delimited JSON-RPC 2.0 over the agent's stdio. Messages are parsed
//! leniently: unknown fields are ignored, and agents that log plain text to stdout do not
//! break the stream (such lines are skipped).

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Map, Value, json};

/// ACP protocol version Hespa speaks as a client.
pub const PROTOCOL_VERSION: u64 = 1;

/// JSON-RPC error codes used by ACP.
pub mod codes {
    /// ACP `auth_required`.
    pub const AUTH_REQUIRED: i64 = -32000;
    /// ACP `resource_not_found`.
    pub const RESOURCE_NOT_FOUND: i64 = -32002;
    pub const INVALID_REQUEST: i64 = -32600;
    pub const METHOD_NOT_FOUND: i64 = -32601;
    pub const INVALID_PARAMS: i64 = -32602;
    pub const INTERNAL_ERROR: i64 = -32603;
}

/// A JSON-RPC error object.
#[derive(Debug, Clone, PartialEq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

impl RpcError {
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    fn from_value(val: &Value) -> Self {
        let code = val
            .get("code")
            .and_then(Value::as_i64)
            .unwrap_or(codes::INTERNAL_ERROR);
        let message = val
            .get("message")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| val.to_string());
        Self {
            code,
            message,
            data: val.get("data").cloned(),
        }
    }

    /// The message plus a short `data` detail when the agent sent one.
    pub fn display(&self) -> String {
        let detail = match &self.data {
            Some(Value::String(s)) if !s.trim().is_empty() => Some(s.trim().to_owned()),
            Some(Value::Object(obj)) => obj
                .get("details")
                .or_else(|| obj.get("message"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            _ => None,
        };
        match detail {
            Some(d) if d != self.message => format!("{} ({d})", self.message),
            _ => self.message.clone(),
        }
    }
}

/// One message received from the agent.
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    /// Agent-to-client request (`fs/read_text_file`, `session/request_permission`, ...).
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    /// Agent notification (`session/update`, `$/cancel_request`).
    Notification { method: String, params: Value },
    /// Response to one of our requests.
    Response {
        id: Value,
        result: Result<Value, RpcError>,
    },
}

/// Parses one stdout line. Returns `None` for blank lines, non-JSON output and frames
/// that are neither requests, notifications nor responses.
pub fn parse_incoming(line: &str) -> Option<Incoming> {
    let trimmed = line.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    let val: Value = serde_json::from_str(trimmed).ok()?;
    let obj = val.as_object()?;
    let id = obj.get("id").filter(|v| !v.is_null()).cloned();
    match (obj.get("method").and_then(Value::as_str), id) {
        (Some(method), Some(id)) => Some(Incoming::Request {
            id,
            method: method.to_owned(),
            params: obj.get("params").cloned().unwrap_or(Value::Null),
        }),
        (Some(method), None) => Some(Incoming::Notification {
            method: method.to_owned(),
            params: obj.get("params").cloned().unwrap_or(Value::Null),
        }),
        (None, Some(id)) => {
            let result = match obj.get("error").filter(|e| !e.is_null()) {
                Some(err) => Err(RpcError::from_value(err)),
                None => Ok(obj.get("result").cloned().unwrap_or(Value::Null)),
            };
            Some(Incoming::Response { id, result })
        }
        (None, None) => None,
    }
}

/// Normalizes a JSON-RPC id to the `u64` Hespa uses for its own requests.
pub fn id_as_u64(id: &Value) -> Option<u64> {
    match id {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

pub fn request_frame(id: u64, method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

pub fn notification_frame(method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "method": method, "params": params})
}

pub fn response_frame(id: &Value, result: Result<Value, RpcError>) -> Value {
    match result {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err(err) => {
            let mut error = json!({"code": err.code, "message": err.message});
            if let (Some(data), Some(obj)) = (err.data, error.as_object_mut()) {
                obj.insert("data".to_owned(), data);
            }
            json!({"jsonrpc": "2.0", "id": id, "error": error})
        }
    }
}

/// Client capabilities sent in `initialize`.
pub fn initialize_params(fs_enabled: bool) -> Value {
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "clientCapabilities": {
            "fs": {"readTextFile": fs_enabled, "writeTextFile": fs_enabled},
            "terminal": false,
        },
        "clientInfo": {
            "name": "hespa",
            "title": "Hespa",
            "version": env!("CARGO_PKG_VERSION"),
        },
    })
}

/// Reads a boolean capability that agents spell in camelCase or snake_case.
fn flag(obj: &Value, camel: &str, snake: &str) -> bool {
    obj.get(camel)
        .or_else(|| obj.get(snake))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// Whether a capability object (`{}` or `true`) is present.
fn present(obj: &Value, camel: &str, snake: &str) -> bool {
    match obj.get(camel).or_else(|| obj.get(snake)) {
        Some(Value::Bool(b)) => *b,
        Some(Value::Object(_)) => true,
        _ => false,
    }
}

/// The parts of the agent's `initialize` result Hespa uses.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AgentInfo {
    pub protocol_version: u64,
    pub name: String,
    pub version: String,
    pub load_session: bool,
    /// `sessionCapabilities.resume` (`session/resume`, no history replay).
    pub resume_session: bool,
    /// `sessionCapabilities.fork` (`session/fork`: a new session continuing a copy of an
    /// existing one).
    pub fork_session: bool,
    pub prompt_image: bool,
    pub prompt_embedded_context: bool,
    pub mcp_http: bool,
    pub mcp_sse: bool,
    /// `(id, name)` of the advertised `authMethods`.
    pub auth_methods: Vec<(String, String)>,
    /// `agentCapabilities._meta.antigravity.systemPrompt.append` (Antigravity CLI): the
    /// agent appends `_meta.antigravity.systemPrompt.append` of `session/new` to its own
    /// system prompt (it never replaces it) and keeps it for the whole conversation.
    pub system_prompt_append: bool,
}

impl AgentInfo {
    pub fn from_initialize(result: &Value) -> Self {
        let caps = result
            .get("agentCapabilities")
            .or_else(|| result.get("agent_capabilities"))
            .cloned()
            .unwrap_or(Value::Null);
        let prompt = caps
            .get("promptCapabilities")
            .or_else(|| caps.get("prompt_capabilities"))
            .cloned()
            .unwrap_or(Value::Null);
        let mcp = caps
            .get("mcpCapabilities")
            .or_else(|| caps.get("mcp_capabilities"))
            .cloned()
            .unwrap_or(Value::Null);
        let session = caps
            .get("sessionCapabilities")
            .or_else(|| caps.get("session_capabilities"))
            .cloned()
            .unwrap_or(Value::Null);
        let info = result
            .get("agentInfo")
            .or_else(|| result.get("agent_info"))
            .cloned()
            .unwrap_or(Value::Null);
        let auth_methods = result
            .get("authMethods")
            .and_then(Value::as_array)
            .map(|methods| {
                methods
                    .iter()
                    .filter_map(|m| {
                        let id = m.get("id").and_then(Value::as_str)?.to_owned();
                        let name = m
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or(&id)
                            .to_owned();
                        Some((id, name))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self {
            protocol_version: result
                .get("protocolVersion")
                .and_then(Value::as_u64)
                .unwrap_or(PROTOCOL_VERSION),
            name: info
                .get("title")
                .or_else(|| info.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("ACP agent")
                .to_owned(),
            version: info
                .get("version")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            load_session: flag(&caps, "loadSession", "load_session")
                || present(&session, "load", "load"),
            resume_session: present(&session, "resume", "resume"),
            fork_session: present(&session, "fork", "fork"),
            prompt_image: flag(&prompt, "image", "image"),
            prompt_embedded_context: flag(&prompt, "embeddedContext", "embedded_context"),
            mcp_http: flag(&mcp, "http", "http"),
            mcp_sse: flag(&mcp, "sse", "sse"),
            auth_methods,
            system_prompt_append: caps
                .get("_meta")
                .and_then(|m| m.get("antigravity"))
                .and_then(|a| a.get("systemPrompt"))
                .and_then(|sp| sp.get("append"))
                .and_then(Value::as_bool)
                .unwrap_or(false),
        }
    }

    /// `name version` label for `SessionInit`.
    pub fn label(&self) -> String {
        if self.version.is_empty() {
            self.name.clone()
        } else {
            format!("{} {}", self.name, self.version)
        }
    }
}

/// One selectable value of a session mode, model or config option.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub id: String,
    pub name: String,
}

/// A `select` session config option (`configOptions`), e.g. model or thought level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigOption {
    pub id: String,
    pub category: String,
    pub current: Option<String>,
    pub values: Vec<Choice>,
}

/// Session state reported by `session/new`, `session/load` and `session/resume`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionSetup {
    pub session_id: Option<String>,
    pub current_mode: Option<String>,
    pub modes: Vec<Choice>,
    pub current_model: Option<String>,
    pub models: Vec<Choice>,
    pub config_options: Vec<ConfigOption>,
}

fn choices(list: Option<&Value>, id_key: &str) -> Vec<Choice> {
    list.and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let id = item
                        .get(id_key)
                        .or_else(|| item.get("id"))
                        .or_else(|| item.get("value"))
                        .and_then(Value::as_str)?
                        .to_owned();
                    let name = item
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or(&id)
                        .to_owned();
                    Some(Choice { id, name })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Parses `configOptions` (also used by `config_option_update`).
pub fn parse_config_options(val: Option<&Value>) -> Vec<ConfigOption> {
    val.and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let id = item.get("id").and_then(Value::as_str)?.to_owned();
                    Some(ConfigOption {
                        category: item
                            .get("category")
                            .and_then(Value::as_str)
                            .unwrap_or(&id)
                            .to_owned(),
                        current: item
                            .get("currentValue")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        values: choices(item.get("options"), "value"),
                        id,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

impl SessionSetup {
    pub fn from_result(result: &Value) -> Self {
        let modes = result.get("modes").cloned().unwrap_or(Value::Null);
        let models = result.get("models").cloned().unwrap_or(Value::Null);
        Self {
            session_id: result
                .get("sessionId")
                .and_then(Value::as_str)
                .map(str::to_owned),
            current_mode: modes
                .get("currentModeId")
                .and_then(Value::as_str)
                .map(str::to_owned),
            modes: choices(modes.get("availableModes"), "id"),
            current_model: models
                .get("currentModelId")
                .and_then(Value::as_str)
                .map(str::to_owned),
            models: choices(models.get("availableModels"), "modelId"),
            config_options: parse_config_options(result.get("configOptions")),
        }
    }

    /// The config option of `category` (`model`, `thought_level`, `mode`).
    pub fn config_option(&self, category: &str) -> Option<&ConfigOption> {
        self.config_options
            .iter()
            .find(|o| o.category == category || o.id == category)
    }
}

/// A permission option offered in `session/request_permission`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionOption {
    pub id: String,
    pub name: String,
    /// `allow_once`, `allow_always`, `reject_once` or `reject_always`.
    pub kind: String,
}

pub fn parse_permission_options(params: &Value) -> Vec<PermissionOption> {
    params
        .get("options")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let id = item
                        .get("optionId")
                        .or_else(|| item.get("id"))
                        .and_then(Value::as_str)?
                        .to_owned();
                    Some(PermissionOption {
                        name: item
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or(&id)
                            .to_owned(),
                        kind: item
                            .get("kind")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                        id,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Picks the option answering a Hespa decision: the preferred kinds in order, `None`
/// when the agent offered none of them.
pub fn pick_option<'a>(
    options: &'a [PermissionOption],
    preferred: &[&str],
) -> Option<&'a PermissionOption> {
    preferred
        .iter()
        .find_map(|kind| options.iter().find(|o| o.kind == *kind))
}

/// `session/request_permission` result selecting `option_id`, or cancelling.
pub fn permission_outcome(option_id: Option<&str>) -> Value {
    match option_id {
        Some(id) => json!({"outcome": {"outcome": "selected", "optionId": id}}),
        None => json!({"outcome": {"outcome": "cancelled"}}),
    }
}

/// `session/new` params. `system_prompt_append` (only for agents announcing
/// [`AgentInfo::system_prompt_append`]) is sent as `_meta.antigravity.systemPrompt.append`.
pub fn session_new_params(
    cwd: &str,
    mcp_servers: &[Value],
    system_prompt_append: Option<&str>,
) -> Value {
    let mut params = json!({"cwd": cwd, "mcpServers": mcp_servers});
    if let (Some(note), Some(obj)) = (system_prompt_append, params.as_object_mut()) {
        obj.insert(
            "_meta".to_owned(),
            json!({"antigravity": {"systemPrompt": {"append": note}}}),
        );
    }
    params
}

/// Converts Claude-style MCP server entries (`.mcp.json` `mcpServers` values) into ACP
/// `McpServer` objects. Entries the agent cannot connect to (HTTP/SSE without the
/// capability, unknown shapes) are returned as skipped names.
pub fn mcp_servers_for_agent(
    servers: &BTreeMap<String, Value>,
    agent: &AgentInfo,
) -> (Vec<Value>, Vec<String>) {
    let mut out = Vec::new();
    let mut skipped = Vec::new();
    for (name, entry) in servers {
        match acp_mcp_server(name, entry, agent) {
            Some(server) => out.push(server),
            None => skipped.push(name.clone()),
        }
    }
    (out, skipped)
}

fn name_value_list(obj: Option<&Value>) -> Vec<Value> {
    obj.and_then(Value::as_object)
        .map(|map| {
            map.iter()
                .filter_map(|(k, v)| {
                    let value = match v {
                        Value::String(s) => s.clone(),
                        Value::Null => return None,
                        other => other.to_string(),
                    };
                    Some(json!({"name": k, "value": value}))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn acp_mcp_server(name: &str, entry: &Value, agent: &AgentInfo) -> Option<Value> {
    let kind = entry
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if let Some(command) = entry.get("command").and_then(Value::as_str) {
        if !(kind.is_empty() || kind == "stdio") {
            return None;
        }
        let args: Vec<Value> = entry
            .get("args")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(|s| Value::String(s.to_owned()))
                    .collect()
            })
            .unwrap_or_default();
        return Some(json!({
            "name": name,
            "command": command,
            "args": args,
            "env": name_value_list(entry.get("env")),
        }));
    }
    let url = entry.get("url").and_then(Value::as_str)?;
    let transport = match kind {
        "sse" => "sse",
        _ => "http",
    };
    let supported = match transport {
        "sse" => agent.mcp_sse,
        _ => agent.mcp_http,
    };
    if !supported {
        return None;
    }
    Some(json!({
        "type": transport,
        "name": name,
        "url": url,
        "headers": name_value_list(entry.get("headers")),
    }))
}

/// `file://` URI for `path`.
pub fn file_uri(path: &Path) -> String {
    format!("file://{}", path.display())
}

/// Text of an ACP `ContentBlock` (`text`, embedded text `resource`, `resource_link`).
pub fn content_block_text(block: &Value) -> Option<String> {
    match block.get("type").and_then(Value::as_str).unwrap_or("text") {
        "text" => block.get("text").and_then(Value::as_str).map(str::to_owned),
        "resource" => block
            .get("resource")
            .and_then(|r| r.get("text"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        "resource_link" => block
            .get("uri")
            .or_else(|| block.get("name"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        _ => None,
    }
}

/// Merges `extra` into a JSON object (used to build tool inputs).
pub fn object_with(base: Option<&Value>, extra: &[(&str, Value)]) -> Value {
    let mut map = match base {
        Some(Value::Object(m)) => m.clone(),
        _ => Map::new(),
    };
    for (k, v) in extra {
        if !v.is_null() {
            map.insert((*k).to_owned(), v.clone());
        }
    }
    Value::Object(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_requests_notifications_and_responses() {
        assert_eq!(
            parse_incoming(
                r#"{"jsonrpc":"2.0","id":"7","method":"fs/read_text_file","params":{"path":"/a"}}"#
            ),
            Some(Incoming::Request {
                id: json!("7"),
                method: "fs/read_text_file".to_owned(),
                params: json!({"path": "/a"}),
            })
        );
        assert!(matches!(
            parse_incoming(r#"{"jsonrpc":"2.0","method":"session/update","params":{}}"#),
            Some(Incoming::Notification { ref method, .. }) if method == "session/update"
        ));
        assert_eq!(
            parse_incoming(r#"{"jsonrpc":"2.0","id":3,"result":{"ok":true}}"#),
            Some(Incoming::Response {
                id: json!(3),
                result: Ok(json!({"ok": true})),
            })
        );
        let Some(Incoming::Response {
            result: Err(err), ..
        }) = parse_incoming(
            r#"{"jsonrpc":"2.0","id":4,"error":{"code":-32002,"message":"Session not found","data":"abc"}}"#,
        )
        else {
            panic!("expected error response");
        };
        assert_eq!(err.code, codes::RESOURCE_NOT_FOUND);
        assert_eq!(err.display(), "Session not found (abc)");
        // A response with `result: null` (fs/write_text_file) is still a success.
        assert_eq!(
            parse_incoming(r#"{"jsonrpc":"2.0","id":5,"result":null}"#),
            Some(Incoming::Response {
                id: json!(5),
                result: Ok(Value::Null),
            })
        );
    }

    #[test]
    fn skips_plain_text_and_malformed_lines() {
        assert_eq!(parse_incoming(""), None);
        assert_eq!(parse_incoming("Loaded cached credentials."), None);
        assert_eq!(parse_incoming("{not json"), None);
        assert_eq!(parse_incoming(r#"{"jsonrpc":"2.0"}"#), None);
        assert_eq!(parse_incoming("[1,2]"), None);
    }

    #[test]
    fn frames_round_trip() {
        assert_eq!(
            request_frame(1, "initialize", json!({})),
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}})
        );
        assert_eq!(
            response_frame(&json!("x"), Err(RpcError::new(-32601, "nope"))),
            json!({"jsonrpc":"2.0","id":"x","error":{"code":-32601,"message":"nope"}})
        );
        assert_eq!(
            response_frame(&json!(2), Ok(Value::Null)),
            json!({"jsonrpc":"2.0","id":2,"result":null})
        );
        assert_eq!(id_as_u64(&json!("12")), Some(12));
        assert_eq!(id_as_u64(&json!(12)), Some(12));
        assert_eq!(id_as_u64(&json!("abc")), None);
    }

    #[test]
    fn parses_agent_capabilities_in_both_spellings() {
        // Shape recorded from `agy acp` 1.5.27.
        let agy = json!({
            "protocolVersion": 1,
            "agentCapabilities": {
                "loadSession": true,
                "promptCapabilities": {"image": true, "audio": true, "embeddedContext": true},
                "sessionCapabilities": {"resume": {}, "close": {}, "load": {}, "list": {}, "fork": {}},
                "mcpCapabilities": {"http": true}
            },
            "agentInfo": {"name": "Antigravity ACP Server", "version": "1.5.27"},
            "authMethods": [{"id": "oauth-personal", "name": "Log in with Google"}]
        });
        let info = AgentInfo::from_initialize(&agy);
        assert!(info.load_session && info.resume_session && info.prompt_image);
        assert!(info.mcp_http && !info.mcp_sse);
        assert_eq!(info.label(), "Antigravity ACP Server 1.5.27");
        assert!(!info.system_prompt_append);
        // agy 1.5.28 announces its system-prompt append under `_meta`.
        let mut agy_meta = agy.clone();
        agy_meta["agentCapabilities"]["_meta"] =
            json!({"antigravity": {"systemPrompt": {"append": true}}});
        assert!(AgentInfo::from_initialize(&agy_meta).system_prompt_append);
        assert_eq!(
            info.auth_methods,
            vec![("oauth-personal".to_owned(), "Log in with Google".to_owned())]
        );

        let minimal = AgentInfo::from_initialize(&json!({"protocolVersion": 1}));
        assert!(!minimal.load_session && !minimal.resume_session && !minimal.mcp_http);
        assert_eq!(minimal.label(), "ACP agent");

        let snake = AgentInfo::from_initialize(&json!({
            "agent_capabilities": {"load_session": true, "mcp_capabilities": {"sse": true}}
        }));
        assert!(snake.load_session && snake.mcp_sse);
    }

    #[test]
    fn session_new_params_carry_the_append_only_when_given() {
        let servers = vec![json!({"type": "http", "name": "hespa", "url": "u", "headers": []})];
        assert_eq!(
            session_new_params("/ws", &servers, None),
            json!({"cwd": "/ws", "mcpServers": servers})
        );
        assert_eq!(
            session_new_params("/ws", &[], Some("note")),
            json!({"cwd": "/ws", "mcpServers": [],
                "_meta": {"antigravity": {"systemPrompt": {"append": "note"}}}})
        );
    }

    #[test]
    fn parses_session_setup_modes_models_and_config_options() {
        let result = json!({
            "sessionId": "s1",
            "modes": {"currentModeId": "default", "availableModes": [
                {"id": "default", "name": "Default"}, {"id": "accept-edits", "name": "Accept edits"}
            ]},
            "models": {"currentModelId": "m-high", "availableModels": [
                {"modelId": "m-high", "name": "M (High)"}, {"modelId": "m-low", "name": "M (Low)"}
            ]},
            "configOptions": [
                {"id": "thought_level", "name": "Thinking Level", "category": "thought_level",
                 "type": "select", "currentValue": "high",
                 "options": [{"value": "low", "name": "Low"}, {"value": "high", "name": "High"}]}
            ]
        });
        let setup = SessionSetup::from_result(&result);
        assert_eq!(setup.session_id.as_deref(), Some("s1"));
        assert_eq!(setup.current_mode.as_deref(), Some("default"));
        assert_eq!(setup.modes.len(), 2);
        assert_eq!(setup.models[1].id, "m-low");
        let thought = setup
            .config_option("thought_level")
            .cloned()
            .unwrap_or_else(|| {
                panic!("thought level option missing");
            });
        assert_eq!(thought.current.as_deref(), Some("high"));
        assert_eq!(thought.values[0].id, "low");
    }

    #[test]
    fn picks_permission_options_by_kind_preference() {
        let params = json!({"options": [
            {"optionId": "allow", "name": "Allow", "kind": "allow_once"},
            {"optionId": "deny", "name": "Deny", "kind": "reject_once"}
        ]});
        let options = parse_permission_options(&params);
        assert_eq!(
            pick_option(&options, &["allow_always", "allow_once"]).map(|o| o.id.as_str()),
            Some("allow")
        );
        assert_eq!(
            pick_option(&options, &["reject_once", "reject_always"]).map(|o| o.id.as_str()),
            Some("deny")
        );
        assert!(pick_option(&options, &["allow_always"]).is_none());
        assert_eq!(
            permission_outcome(Some("allow")),
            json!({"outcome": {"outcome": "selected", "optionId": "allow"}})
        );
        assert_eq!(
            permission_outcome(None),
            json!({"outcome": {"outcome": "cancelled"}})
        );
    }

    #[test]
    fn converts_mcp_servers_by_agent_capability() {
        let mut servers = BTreeMap::new();
        servers.insert(
            "hespa".to_owned(),
            json!({"type": "http", "url": "http://127.0.0.1:7420/mcp",
                   "headers": {"Authorization": "Bearer t"}}),
        );
        servers.insert(
            "github".to_owned(),
            json!({"command": "npx", "args": ["gh-mcp"], "env": {"TOKEN_FILE": "/x"}}),
        );
        servers.insert(
            "events".to_owned(),
            json!({"type": "sse", "url": "https://example.invalid/sse"}),
        );
        servers.insert("broken".to_owned(), json!({"foo": 1}));

        let http_agent = AgentInfo {
            mcp_http: true,
            ..AgentInfo::default()
        };
        let (out, skipped) = mcp_servers_for_agent(&servers, &http_agent);
        assert_eq!(skipped, vec!["broken".to_owned(), "events".to_owned()]);
        assert!(out.contains(&json!({
            "name": "github", "command": "npx", "args": ["gh-mcp"],
            "env": [{"name": "TOKEN_FILE", "value": "/x"}]
        })));
        assert!(out.contains(&json!({
            "type": "http", "name": "hespa", "url": "http://127.0.0.1:7420/mcp",
            "headers": [{"name": "Authorization", "value": "Bearer t"}]
        })));

        let stdio_only = AgentInfo::default();
        let (out, skipped) = mcp_servers_for_agent(&servers, &stdio_only);
        assert_eq!(out.len(), 1);
        assert_eq!(skipped.len(), 3);
    }

    #[test]
    fn extracts_content_block_text() {
        assert_eq!(
            content_block_text(&json!({"type": "text", "text": "hi"})).as_deref(),
            Some("hi")
        );
        assert_eq!(
            content_block_text(
                &json!({"type": "resource", "resource": {"uri": "file:///a", "text": "body"}})
            )
            .as_deref(),
            Some("body")
        );
        assert_eq!(
            content_block_text(&json!({"type": "resource_link", "uri": "file:///a", "name": "a"}))
                .as_deref(),
            Some("file:///a")
        );
        assert_eq!(
            content_block_text(&json!({"type": "image", "data": "x"})),
            None
        );
    }
}
