//! Official, untouched Google Antigravity CLI adapter (`agy --print=<prompt> --output-format stream-json`).
//!
//! Spawns the official `agy` binary per turn inside the bot workspace, streams
//! structured NDJSON events (`init`, `step_update`, `result`), captures and
//! persists the native `conversation_id` to a `0o600` sidecar file, and passes
//! `--resume <conversation_id>` on subsequent turns without modifying `agy`'s
//! native system prompts, tools, or skills.

use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use hespa_proto::{
    Attachment, EngineKind, EngineModelInfo, EventPayload, PermissionBehavior, PermissionMode,
    ReasoningEffort, SandboxMode, TurnUsage,
};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{Mutex, mpsc, oneshot, watch};
use tracing::{debug, warn};
use uuid::Uuid;

use crate::env::EnvProfile;
use crate::sandbox;
use crate::util::{
    CancelSlot, build_prompt_with_attachments, compute_loopback_no_proxy,
    configure_loopback_no_proxy, interrupt_cancel_slot, load_native_session_id,
    native_session_sidecar_path, persist_native_session_id, prepend_first_turn_context,
    read_binary_version, spawn_stderr_drain, str_field,
};
use crate::{
    EngineCapabilities, EngineError, EngineFactory, EngineHandle, EngineHealth, LaunchConfig,
};

/// Factory spawning the official Google Antigravity CLI (`agy`) binary.
#[derive(Debug, Clone)]
pub struct AntigravityEngineFactory {
    pub binary: String,
}

impl Default for AntigravityEngineFactory {
    fn default() -> Self {
        Self {
            binary: "agy".to_owned(),
        }
    }
}

impl AntigravityEngineFactory {
    pub fn new(binary: impl Into<String>) -> Self {
        Self {
            binary: binary.into(),
        }
    }

    /// Builds the exact argument list for an untouched Antigravity CLI turn.
    ///
    /// Always encodes `--print=<prompt>` with `=` so prompts beginning with `-`
    /// or CLI-like flags are never misparsed by `agy`.
    pub fn build_args(
        config: &LaunchConfig,
        resume_conversation_id: Option<&str>,
        prompt: &str,
    ) -> Vec<String> {
        let mut args = vec![
            format!("--print={prompt}"),
            "--output-format".to_owned(),
            "stream-json".to_owned(),
            "--disable-slash-commands".to_owned(),
        ];

        if let Some(model) = &config.model
            && !model.trim().is_empty()
        {
            args.push("--model".to_owned());
            args.push(model.clone());
        }

        if let Some(effort) = agy_reasoning_effort(config.effort) {
            args.push("--effort".to_owned());
            args.push(effort.to_owned());
        }

        match config.permissions {
            PermissionMode::BypassPermissions => {
                args.push("--dangerously-skip-permissions".to_owned());
            }
            PermissionMode::AcceptEdits => {
                args.push("--mode".to_owned());
                args.push("accept-edits".to_owned());
            }
            PermissionMode::Plan => {
                args.push("--mode".to_owned());
                args.push("plan".to_owned());
            }
            PermissionMode::Manual | PermissionMode::DontAsk | PermissionMode::Auto => {
                args.push("--mode".to_owned());
                args.push("auto".to_owned());
            }
        }

        if let Some(cid) = resume_conversation_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            args.push("--resume".to_owned());
            args.push(cid.to_owned());
        }

        args
    }

    /// Applies loopback `NO_PROXY` hygiene so HTTP proxies never intercept
    /// Hespa's loopback MCP server.
    fn configure_env(cmd: &mut Command) {
        crate::env::apply_filtered_env(cmd, EnvProfile::Engine(EngineKind::Antigravity));
        configure_loopback_no_proxy(cmd);
    }

    /// Collects only the explicit scoped environment variables forwarded into a container sandbox.
    pub(crate) fn scoped_sandbox_env(config: &LaunchConfig) -> Vec<(String, String)> {
        let no_proxy = compute_loopback_no_proxy(!config.sandbox_network_none);
        vec![
            ("NO_PROXY".to_owned(), no_proxy.clone()),
            ("no_proxy".to_owned(), no_proxy),
        ]
    }

    async fn read_version(&self) -> Result<String, EngineError> {
        read_binary_version(&self.binary, EngineKind::Antigravity).await
    }
}

/// Maps Hespa's [`ReasoningEffort`] to Antigravity CLI's `--effort` levels
/// (`low`, `medium`, `high`, `xhigh`, `max`).
fn agy_reasoning_effort(effort: ReasoningEffort) -> Option<&'static str> {
    match effort {
        ReasoningEffort::Default => None,
        ReasoningEffort::Low => Some("low"),
        ReasoningEffort::Medium => Some("medium"),
        ReasoningEffort::High => Some("high"),
        ReasoningEffort::XHigh => Some("xhigh"),
        ReasoningEffort::Max => Some("max"),
    }
}

/// Timeout for discovering models via `agy models`.
const MODEL_LIST_TIMEOUT: Duration = Duration::from_secs(5);

/// Strips ANSI CSI/OSC escape sequences from CLI output without external crates.
fn strip_ansi_codes(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\x1b' {
            out.push(ch);
            continue;
        }
        match chars.peek().copied() {
            Some('[') => {
                chars.next();
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            Some(']') => {
                chars.next();
                while let Some(c) = chars.next() {
                    if c == '\x07' {
                        break;
                    }
                    if c == '\x1b' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            Some(_) => {
                chars.next();
            }
            None => {}
        }
    }
    out
}

fn is_valid_agy_model_id(token: &str) -> bool {
    if token.len() < 2 {
        return false;
    }
    let Some(first) = token.chars().next() else {
        return false;
    };
    let Some(last) = token.chars().next_back() else {
        return false;
    };
    if !first.is_ascii_alphanumeric() || !last.is_ascii_alphanumeric() {
        return false;
    }
    if !token
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
    {
        return false;
    }
    let lower = token.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "id" | "model"
            | "models"
            | "name"
            | "fetching"
            | "loading"
            | "available"
            | "error"
            | "warning"
            | "usage"
            | "default"
            | "none"
    ) {
        return false;
    }
    let has_upper = token.chars().any(|c| c.is_ascii_uppercase());
    let has_id_marker = token
        .chars()
        .any(|c| c.is_ascii_digit() || matches!(c, '-' | '.' | '_'));
    !has_upper || has_id_marker
}

/// Parses raw stdout/stderr from `agy models`, stripping ANSI escapes and terminal
/// carriage-return (`\r`) spinner prefixes and deduplicating model IDs in order.
pub fn parse_agy_models_output(raw: &str) -> Vec<EngineModelInfo> {
    let cleaned = strip_ansi_codes(raw);
    let mut seen = HashSet::new();
    let mut models = Vec::new();

    for raw_line in cleaned.split('\n') {
        let without_trailing_cr = raw_line.trim_end_matches('\r');
        let visible = without_trailing_cr.rsplit('\r').next().unwrap_or("");
        let trimmed = visible.trim();
        if trimmed.is_empty() || trimmed.ends_with("...") || trimmed.ends_with(':') {
            continue;
        }

        let (id, rest) = match trimmed.find(char::is_whitespace) {
            Some(idx) => (&trimmed[..idx], trimmed[idx..].trim()),
            None => (trimmed, ""),
        };

        if !is_valid_agy_model_id(id) || rest.ends_with("...") {
            continue;
        }

        if seen.insert(id.to_owned()) {
            let display_name = if rest.is_empty() {
                id.to_owned()
            } else {
                rest.to_owned()
            };
            models.push(EngineModelInfo {
                id: id.to_owned(),
                display_name,
            });
        }
    }

    models
}

async fn discover_agy_models(binary: &str) -> Vec<EngineModelInfo> {
    let mut cmd = Command::new(binary);
    cmd.arg("models")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    AntigravityEngineFactory::configure_env(&mut cmd);

    let Ok(Ok(output)) = tokio::time::timeout(
        MODEL_LIST_TIMEOUT,
        crate::util::output_with_busy_retry(&mut cmd),
    )
    .await
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }

    let stdout_models = parse_agy_models_output(&String::from_utf8_lossy(&output.stdout));
    if !stdout_models.is_empty() {
        return stdout_models;
    }
    parse_agy_models_output(&String::from_utf8_lossy(&output.stderr))
}

/// Parsed loopback Hespa MCP server URL and optional raw `Authorization` header.
#[derive(Debug, Clone, PartialEq, Eq)]
struct AgyHespaMcpEntry {
    url: String,
    authorization: Option<String>,
}

fn read_hespa_mcp_entry(mcp_config_path: Option<&Path>) -> Option<AgyHespaMcpEntry> {
    let path = mcp_config_path?;
    let raw = std::fs::read_to_string(path).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    let hespa = val.get("mcpServers")?.get("hespa")?;
    let url = hespa.get("url")?.as_str()?.trim();
    if url.is_empty() {
        return None;
    }
    let authorization = hespa
        .get("headers")
        .and_then(|h| h.get("Authorization").or_else(|| h.get("authorization")))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    Some(AgyHespaMcpEntry {
        url: url.to_owned(),
        authorization,
    })
}

/// Workspace-scoped RAII guard for Hespa's Antigravity MCP plugin at
/// `<workspace>/.agents/plugins/hespa/`.
///
/// Writes `plugin.json` and `mcp_config.json` (`0o600` on Unix) without touching
/// any sibling plugins in `.agents/plugins/`, and removes ONLY the `hespa`
/// plugin directory on `Drop` or explicit [`Self::cleanup`].
#[derive(Debug)]
pub struct AgyMcpPluginGuard {
    plugin_dir: PathBuf,
    cleaned: bool,
}

impl AgyMcpPluginGuard {
    /// Installs (or refreshes) `<workspace>/.agents/plugins/hespa/{plugin.json,mcp_config.json}`.
    ///
    /// Returns `Ok(None)` when `mcp_config_path` is absent or contains no `"hespa"` server entry.
    pub fn install(
        workspace_path: &Path,
        mcp_config_path: Option<&Path>,
    ) -> std::io::Result<Option<Self>> {
        let Some(plugin_dir) = write_agy_mcp_plugin_files(workspace_path, mcp_config_path)? else {
            return Ok(None);
        };
        Ok(Some(Self {
            plugin_dir,
            cleaned: false,
        }))
    }

    /// Returns the managed `<workspace>/.agents/plugins/hespa` directory path.
    pub fn plugin_dir(&self) -> &Path {
        &self.plugin_dir
    }

    /// Removes `<workspace>/.agents/plugins/hespa` immediately (idempotent).
    pub fn cleanup(&mut self) {
        if self.cleaned {
            return;
        }
        self.cleaned = true;
        if self.plugin_dir.exists() {
            let _ = std::fs::remove_dir_all(&self.plugin_dir);
        }
    }
}

impl Drop for AgyMcpPluginGuard {
    fn drop(&mut self) {
        self.cleanup();
    }
}

fn write_agy_mcp_plugin_files(
    workspace_path: &Path,
    mcp_config_path: Option<&Path>,
) -> std::io::Result<Option<PathBuf>> {
    let Some(entry) = read_hespa_mcp_entry(mcp_config_path) else {
        return Ok(None);
    };

    let plugin_dir = workspace_path.join(".agents").join("plugins").join("hespa");
    std::fs::create_dir_all(&plugin_dir)?;

    let plugin_manifest = json!({
        "name": "hespa",
        "version": "0.4.0",
        "description": "Hespa loopback MCP bridge"
    });
    let plugin_serialized =
        serde_json::to_string_pretty(&plugin_manifest).map_err(std::io::Error::other)?;
    write_atomic_file(
        &plugin_dir,
        "plugin.json",
        &format!("{plugin_serialized}\n"),
        false,
    )?;

    let mut hespa_server = Map::new();
    hespa_server.insert("url".to_owned(), Value::String(entry.url));
    if let Some(auth) = entry.authorization {
        hespa_server.insert("headers".to_owned(), json!({ "Authorization": auth }));
    }
    let mcp_doc = json!({
        "mcpServers": {
            "hespa": Value::Object(hespa_server)
        }
    });
    let mcp_serialized = serde_json::to_string_pretty(&mcp_doc).map_err(std::io::Error::other)?;
    write_atomic_file(
        &plugin_dir,
        "mcp_config.json",
        &format!("{mcp_serialized}\n"),
        true,
    )?;

    Ok(Some(plugin_dir))
}

fn write_atomic_file(
    dir: &Path,
    filename: &str,
    content: &str,
    secret_mode: bool,
) -> std::io::Result<()> {
    let target = dir.join(filename);
    let tmp_path = dir.join(format!(".{filename}.{}.tmp", Uuid::new_v4()));

    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mode = if secret_mode { 0o600 } else { 0o644 };
        let mut file = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(mode)
            .open(&tmp_path)?;
        file.write_all(content.as_bytes())?;
        if secret_mode {
            let _ = std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o600));
        }
    }
    #[cfg(not(unix))]
    {
        let _ = secret_mode;
        let mut file = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&tmp_path)?;
        file.write_all(content.as_bytes())?;
    }

    std::fs::rename(&tmp_path, &target)?;
    Ok(())
}

#[async_trait]
impl EngineFactory for AntigravityEngineFactory {
    async fn spawn(
        &self,
        config: LaunchConfig,
    ) -> Result<(Box<dyn EngineHandle>, mpsc::Receiver<EventPayload>), EngineError> {
        // Fail closed immediately if container sandboxing is configured and runtime is missing.
        sandbox::ensure_runtime_available(config.sandbox)?;

        let mcp_plugin_guard = if config.workspace_path.is_dir() {
            match AgyMcpPluginGuard::install(
                &config.workspace_path,
                config.mcp_config_path.as_deref(),
            ) {
                Ok(guard) => guard,
                Err(err) => {
                    warn!(
                        workspace = %config.workspace_path.display(),
                        error = %err,
                        "failed installing Hespa loopback MCP plugin in .agents/plugins/hespa"
                    );
                    None
                }
            }
        } else {
            None
        };

        let (tx, rx) = mpsc::channel::<EventPayload>(256);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let native_id_sidecar = native_session_sidecar_path(&config);
        let initial_conversation_id = if config.resume {
            load_native_session_id(native_id_sidecar.as_deref())
        } else {
            None
        };
        let context_prepended = Arc::new(AtomicBool::new(initial_conversation_id.is_some()));

        let handle = AntigravityHandle {
            binary: self.binary.clone(),
            config,
            conversation_id: Arc::new(Mutex::new(initial_conversation_id)),
            native_id_sidecar,
            context_prepended,
            init_emitted: Arc::new(AtomicBool::new(false)),
            tx: Arc::new(Mutex::new(Some(tx))),
            active_cancel: Arc::new(Mutex::new(None)),
            shutdown_tx,
            shutdown_rx,
            mcp_plugin_guard: std::sync::Mutex::new(mcp_plugin_guard),
        };
        Ok((Box::new(handle), rx))
    }

    async fn check_health(&self) -> Result<EngineHealth, EngineError> {
        let version = self.read_version().await?;
        Ok(EngineHealth {
            binary_path: self.binary.clone(),
            version,
            logged_in: true,
            auth_method: Some("subscription".to_owned()),
            subscription_type: None,
        })
    }

    async fn list_models(&self) -> Vec<EngineModelInfo> {
        discover_agy_models(&self.binary).await
    }
}

/// Stateful, deterministic NDJSON parser for a single turn of
/// `agy --output-format stream-json`.
///
/// Tracks `SessionInit` once-per-session emission, per-step tool call/result
/// deduplication, buffered streaming deltas (`pending_text` / `pending_thinking`),
/// and whether `AssistantText` was already finalized before `result` arrives.
#[derive(Debug, Default)]
pub struct AgyStreamParser {
    session_init_emitted: bool,
    emitted_tool_calls: HashSet<u64>,
    emitted_tool_results: HashSet<u64>,
    pending_text: String,
    pending_thinking: String,
    emitted_assistant_text: bool,
    version_fallback: String,
}

impl AgyStreamParser {
    pub fn new(session_init_emitted: bool, version_fallback: impl Into<String>) -> Self {
        Self {
            session_init_emitted,
            emitted_tool_calls: HashSet::new(),
            emitted_tool_results: HashSet::new(),
            pending_text: String::new(),
            pending_thinking: String::new(),
            emitted_assistant_text: false,
            version_fallback: version_fallback.into(),
        }
    }

    pub fn session_init_emitted(&self) -> bool {
        self.session_init_emitted
    }

    /// Flushes any buffered thinking/text deltas into final durable events
    /// (called on `result` and on abrupt EOF).
    pub fn finish(&mut self) -> Vec<EventPayload> {
        let mut events = Vec::new();
        self.flush_pending(&mut events, None, None);
        events
    }

    fn flush_pending(
        &mut self,
        events: &mut Vec<EventPayload>,
        thinking_duration_ms: Option<u64>,
        text_thinking_duration_ms: Option<u64>,
    ) {
        if !self.pending_thinking.is_empty() {
            events.push(EventPayload::AssistantThinking {
                text: std::mem::take(&mut self.pending_thinking),
                duration_ms: thinking_duration_ms,
            });
        }
        if !self.pending_text.is_empty() {
            self.emitted_assistant_text = true;
            events.push(EventPayload::AssistantText {
                text: std::mem::take(&mut self.pending_text),
                thinking_duration_ms: text_thinking_duration_ms,
            });
        }
    }

    /// Parses one NDJSON line from `agy --output-format stream-json`.
    ///
    /// Returns `(captured_conversation_id, normalized_events)`. Unknown event
    /// shapes and malformed/empty lines degrade safely to `(None, Vec::new())`.
    pub fn parse_line(&mut self, line: &str) -> (Option<String>, Vec<EventPayload>) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return (None, Vec::new());
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            return (None, Vec::new());
        };
        let Some(event) = val.get("event").and_then(Value::as_str) else {
            return (None, Vec::new());
        };

        match event {
            "init" => self.parse_init(&val),
            "step_update" => self.parse_step_update(&val),
            "result" => self.parse_result(&val),
            _ => (None, Vec::new()),
        }
    }

    fn parse_init(&mut self, val: &Value) -> (Option<String>, Vec<EventPayload>) {
        let init = val.get("init").unwrap_or(&Value::Null);
        let conversation_id = extract_non_empty_str(val, "conversation_id")
            .or_else(|| extract_non_empty_str(init, "conversation_id"));

        if self.session_init_emitted {
            return (conversation_id, Vec::new());
        }
        self.session_init_emitted = true;

        let model =
            extract_non_empty_str(init, "model").unwrap_or_else(|| "antigravity".to_owned());
        let version = extract_non_empty_str(init, "version")
            .or_else(|| extract_non_empty_str(val, "version"))
            .unwrap_or_else(|| {
                if self.version_fallback.trim().is_empty() {
                    "agy".to_owned()
                } else {
                    self.version_fallback.clone()
                }
            });
        let permission_mode = str_field(init, "permission_mode").unwrap_or_default();
        let tools = extract_string_array(init.get("tools"));

        (
            conversation_id,
            vec![EventPayload::SessionInit {
                model,
                claude_code_version: version,
                permission_mode,
                api_key_source: "subscription".to_owned(),
                tools,
                mcp_servers: Vec::new(),
                slash_commands: Vec::new(),
            }],
        )
    }

    fn parse_step_update(&mut self, val: &Value) -> (Option<String>, Vec<EventPayload>) {
        let Some(su) = val.get("step_update") else {
            return (None, Vec::new());
        };
        let conversation_id = extract_non_empty_str(su, "conversation_id")
            .or_else(|| extract_non_empty_str(val, "conversation_id"));

        let step_index = su.get("step_index").and_then(Value::as_u64).unwrap_or(0);
        let state = su.get("state").and_then(Value::as_str).unwrap_or("");
        let step_type = su.get("step_type").and_then(Value::as_str).unwrap_or("");

        let mut events = Vec::new();
        match step_type {
            "agent_response" => {
                if let Some(thinking) = str_field(su, "thinking_delta").filter(|s| !s.is_empty()) {
                    self.pending_thinking.push_str(&thinking);
                    events.push(EventPayload::ThinkingDelta { text: thinking });
                }
                if let Some(text) = str_field(su, "text_delta").filter(|s| !s.is_empty()) {
                    self.pending_text.push_str(&text);
                    events.push(EventPayload::TextDelta { text });
                }
                if state.eq_ignore_ascii_case("DONE") {
                    let thinking_ms = su.get("thinking_duration_ms").and_then(Value::as_u64);
                    self.flush_pending(&mut events, thinking_ms, thinking_ms);
                }
            }
            "thinking" => {
                let thinking_delta = str_field(su, "thinking_delta").filter(|s| !s.is_empty());
                let text_delta = str_field(su, "text_delta").filter(|s| !s.is_empty());
                match (thinking_delta, text_delta) {
                    (Some(thinking), Some(text)) if thinking != text => {
                        self.pending_thinking.push_str(&thinking);
                        events.push(EventPayload::ThinkingDelta { text: thinking });
                        self.pending_thinking.push_str(&text);
                        events.push(EventPayload::ThinkingDelta { text });
                    }
                    (Some(thinking), _) => {
                        self.pending_thinking.push_str(&thinking);
                        events.push(EventPayload::ThinkingDelta { text: thinking });
                    }
                    (None, Some(text)) => {
                        self.pending_thinking.push_str(&text);
                        events.push(EventPayload::ThinkingDelta { text });
                    }
                    (None, None) => {}
                }
                if state.eq_ignore_ascii_case("DONE") && !self.pending_thinking.is_empty() {
                    let duration_ms = su
                        .get("thinking_duration_ms")
                        .or_else(|| su.get("duration_ms"))
                        .and_then(Value::as_u64);
                    events.push(EventPayload::AssistantThinking {
                        text: std::mem::take(&mut self.pending_thinking),
                        duration_ms,
                    });
                }
            }
            "tool" => {
                let tool_use_id = format!("agy-step-{step_index}");
                let tool_info = su.get("tool_info");
                let tool_name = extract_non_empty_str(su, "tool_name")
                    .or_else(|| {
                        tool_info.and_then(|ti| {
                            extract_non_empty_str(ti, "name")
                                .or_else(|| extract_non_empty_str(ti, "tool_name"))
                        })
                    })
                    .unwrap_or_else(|| "unknown".to_owned());
                let input = tool_info
                    .and_then(|ti| {
                        ti.get("parameters")
                            .or_else(|| ti.get("input"))
                            .or_else(|| ti.get("args"))
                    })
                    .or_else(|| su.get("parameters").or_else(|| su.get("input")))
                    .cloned()
                    .unwrap_or(Value::Null);

                if state.eq_ignore_ascii_case("ACTIVE") {
                    if self.emitted_tool_calls.insert(step_index) {
                        events.push(EventPayload::ToolCall {
                            tool_use_id,
                            tool_name,
                            input,
                        });
                    }
                } else if state.eq_ignore_ascii_case("DONE") {
                    if self.emitted_tool_calls.insert(step_index) {
                        events.push(EventPayload::ToolCall {
                            tool_use_id: tool_use_id.clone(),
                            tool_name,
                            input,
                        });
                    }
                    if self.emitted_tool_results.insert(step_index) {
                        let (content, is_error) = extract_tool_result(su, tool_info);
                        events.push(EventPayload::ToolResult {
                            tool_use_id,
                            content,
                            is_error,
                        });
                    }
                }
            }
            "user_input" | "system_message" => {}
            _ => {}
        }

        (conversation_id, events)
    }

    fn parse_result(&mut self, val: &Value) -> (Option<String>, Vec<EventPayload>) {
        let res = val.get("result").unwrap_or(&Value::Null);
        let conversation_id = extract_non_empty_str(res, "conversation_id")
            .or_else(|| extract_non_empty_str(val, "conversation_id"));

        let status = res
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("SUCCESS");
        let error_msg = extract_error_message(res.get("error"));
        let status_is_error =
            status.eq_ignore_ascii_case("ERROR") || status.eq_ignore_ascii_case("FAILED");
        let is_error = status_is_error || error_msg.is_some();

        let mut events = Vec::new();
        self.flush_pending(&mut events, None, None);

        if is_error {
            events.push(EventPayload::Error {
                message: error_msg
                    .clone()
                    .unwrap_or_else(|| "antigravity turn failed".to_owned()),
            });
        }

        let response = str_field(res, "response").filter(|s| !s.is_empty());
        if !self.emitted_assistant_text
            && let Some(ref text) = response
            && !text.trim().is_empty()
        {
            self.emitted_assistant_text = true;
            events.push(EventPayload::AssistantText {
                text: text.clone(),
                thinking_duration_ms: None,
            });
        }

        let usage = res.get("usage");
        let input_tokens = usage
            .and_then(|u| u.get("input_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let output_tokens = usage
            .and_then(|u| u.get("output_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let thinking_tokens = usage
            .and_then(|u| u.get("thinking_tokens").or_else(|| u.get("thought_tokens")))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let cache_read_tokens = usage
            .and_then(|u| {
                u.get("cache_read_tokens")
                    .or_else(|| u.get("cache_read_input_tokens"))
                    .or_else(|| u.get("cached_tokens"))
            })
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let cache_creation_tokens = usage
            .and_then(|u| {
                u.get("cache_creation_tokens")
                    .or_else(|| u.get("cache_creation_input_tokens"))
            })
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let duration_ms = res
            .get("duration_seconds")
            .and_then(Value::as_f64)
            .filter(|s| s.is_finite() && *s >= 0.0)
            .map(|secs| (secs * 1000.0) as u64)
            .or_else(|| res.get("duration_ms").and_then(Value::as_u64))
            .unwrap_or(0);

        let result_text = response.filter(|s| !s.trim().is_empty()).or(error_msg);

        events.push(EventPayload::TurnComplete {
            usage: TurnUsage {
                context: None,
                input_tokens,
                output_tokens,
                cache_read_tokens,
                cache_creation_tokens,
                thinking_tokens,
                cost_usd: 0.0,
                duration_ms,
            },
            is_error,
            result_text,
        });

        (conversation_id, events)
    }
}

/// Convenience helper for deterministic golden NDJSON tests parsing a full sequence
/// of `agy --output-format stream-json` lines through a fresh [`AgyStreamParser`].
pub fn parse_agy_jsonl_lines<'a>(
    lines: impl IntoIterator<Item = &'a str>,
) -> (Option<String>, Vec<EventPayload>) {
    let mut parser = AgyStreamParser::new(false, "agy");
    let mut last_cid = None;
    let mut out = Vec::new();
    for line in lines {
        let (cid, events) = parser.parse_line(line);
        if cid.is_some() {
            last_cid = cid;
        }
        out.extend(events);
    }
    (last_cid, out)
}

fn extract_non_empty_str(val: &Value, key: &str) -> Option<String> {
    str_field(val, key).filter(|s| !s.trim().is_empty())
}

fn extract_error_message(val: Option<&Value>) -> Option<String> {
    match val {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            }
        }
        Some(Value::Object(map)) => map
            .get("message")
            .or_else(|| map.get("error"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| Some(Value::Object(map.clone()).to_string())),
        Some(other) => {
            let rendered = other.to_string();
            if rendered.trim().is_empty() {
                None
            } else {
                Some(rendered)
            }
        }
    }
}

fn extract_tool_result(su: &Value, tool_info: Option<&Value>) -> (String, bool) {
    let error_val = tool_info
        .and_then(|ti| ti.get("error"))
        .or_else(|| su.get("error"));
    let error_text = extract_text_content(error_val);

    let output_val = tool_info
        .and_then(|ti| {
            ti.get("output")
                .or_else(|| ti.get("result"))
                .or_else(|| ti.get("content"))
        })
        .or_else(|| {
            su.get("output")
                .or_else(|| su.get("result"))
                .or_else(|| su.get("content"))
        });
    let output_text = extract_text_content(output_val);

    let explicit_is_error = tool_info
        .and_then(|ti| ti.get("is_error"))
        .or_else(|| su.get("is_error"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let status_is_error = tool_info
        .and_then(|ti| ti.get("status"))
        .or_else(|| su.get("status"))
        .and_then(Value::as_str)
        .is_some_and(|s| s.eq_ignore_ascii_case("error") || s.eq_ignore_ascii_case("failed"));

    let is_error = explicit_is_error || status_is_error || !error_text.trim().is_empty();
    let content = if !error_text.trim().is_empty() {
        error_text
    } else {
        output_text
    };
    (content, is_error)
}

fn extract_text_content(val: Option<&Value>) -> String {
    match val {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| {
                item.as_str()
                    .map(str::to_owned)
                    .or_else(|| str_field(item, "text"))
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Some(Value::Object(map)) => map
            .get("message")
            .or_else(|| map.get("text"))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| Value::Object(map.clone()).to_string()),
        Some(other) => other.to_string(),
    }
}

fn extract_string_array(val: Option<&Value>) -> Vec<String> {
    val.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    item.as_str()
                        .map(str::to_owned)
                        .or_else(|| str_field(item, "name"))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Active multi-turn handle backed by `agy --print=<prompt> --output-format stream-json`.
#[derive(Debug)]
pub struct AntigravityHandle {
    binary: String,
    config: LaunchConfig,
    conversation_id: Arc<Mutex<Option<String>>>,
    native_id_sidecar: Option<PathBuf>,
    context_prepended: Arc<AtomicBool>,
    init_emitted: Arc<AtomicBool>,
    tx: Arc<Mutex<Option<mpsc::Sender<EventPayload>>>>,
    active_cancel: CancelSlot,
    shutdown_tx: watch::Sender<bool>,
    shutdown_rx: watch::Receiver<bool>,
    mcp_plugin_guard: std::sync::Mutex<Option<AgyMcpPluginGuard>>,
}

impl AntigravityHandle {
    fn cleanup_mcp_plugin(&self) {
        if let Ok(mut guard) = self.mcp_plugin_guard.lock() {
            let _ = guard.take();
        }
    }
}

impl Drop for AntigravityHandle {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        self.cleanup_mcp_plugin();
    }
}

#[async_trait]
impl EngineHandle for AntigravityHandle {
    async fn send_user_message(&self, delivery_id: Uuid, text: &str) -> Result<(), EngineError> {
        self.send_user_message_with_attachments(delivery_id, text, &[])
            .await
    }

    async fn send_user_message_with_attachments(
        &self,
        _delivery_id: Uuid,
        text: &str,
        attachments: &[Attachment],
    ) -> Result<(), EngineError> {
        let sender = { self.tx.lock().await.clone() };
        let Some(tx) = sender else {
            return Err(EngineError::StdinClosed);
        };

        // Build prompt body (with attached local paths + inline UTF-8 previews)
        // and prepend first-turn harness context when not resuming.
        let mut prompt = build_prompt_with_attachments(text, attachments, true, true).await;
        if !self.context_prepended.swap(true, Ordering::AcqRel) {
            prompt =
                prepend_first_turn_context(prompt, self.config.append_system_prompt.as_deref());
        }

        // Refresh workspace-scoped loopback MCP plugin files before spawning the turn.
        if self.config.workspace_path.is_dir() && self.config.mcp_config_path.is_some() {
            match AgyMcpPluginGuard::install(
                &self.config.workspace_path,
                self.config.mcp_config_path.as_deref(),
            ) {
                Ok(Some(new_guard)) => {
                    if let Ok(mut guard) = self.mcp_plugin_guard.lock() {
                        // Replace without dropping a pre-existing guard that points to the same dir
                        // (disarm previous guard first so it doesn't delete the directory we just wrote).
                        if let Some(mut prev) = guard.take() {
                            prev.cleaned = true;
                        }
                        *guard = Some(new_guard);
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    warn!(
                        workspace = %self.config.workspace_path.display(),
                        error = %err,
                        "failed refreshing Hespa loopback MCP plugin in .agents/plugins/hespa"
                    );
                }
            }
        }

        let existing_cid = { self.conversation_id.lock().await.clone() };
        let args =
            AntigravityEngineFactory::build_args(&self.config, existing_cid.as_deref(), &prompt);
        debug!(
            binary = %self.binary,
            cwd = %self.config.workspace_path.display(),
            resuming = existing_cid.is_some(),
            "spawning antigravity turn"
        );

        let (spawned_binary, mut cmd) = if self.config.sandbox != SandboxMode::Off {
            let scoped = AntigravityEngineFactory::scoped_sandbox_env(&self.config);
            sandbox::build_container_command(&self.config, &self.binary, &args, &scoped)?
        } else {
            let mut cmd = Command::new(&self.binary);
            cmd.args(&args)
                .current_dir(&self.config.workspace_path)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);
            AntigravityEngineFactory::configure_env(&mut cmd);
            cmd.envs(self.config.extra_env.iter().map(|(k, v)| (k, v)));
            (self.binary.clone(), cmd)
        };

        let mut child =
            crate::util::spawn_with_busy_retry(&mut cmd).map_err(|source| EngineError::Spawn {
                binary: spawned_binary,
                source,
            })?;

        // Close stdin immediately if container sandbox attached a pipe so `agy` never blocks on stdin.
        let _ = child.stdin.take();
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| EngineError::HealthCheck("missing stdout pipe".to_owned()))?;
        let stderr_buf = spawn_stderr_drain(child.stderr.take());

        let turn_id = Uuid::new_v4();
        let (cancel_tx, mut cancel_rx) = oneshot::channel::<()>();
        {
            let mut guard = self.active_cancel.lock().await;
            if let Some((_, prev)) = guard.replace((turn_id, cancel_tx)) {
                let _ = prev.send(());
            }
        }

        let conversation_id_slot = Arc::clone(&self.conversation_id);
        let native_id_sidecar = self.native_id_sidecar.clone();
        let cancel_slot = Arc::clone(&self.active_cancel);
        let mut shutdown_rx = self.shutdown_rx.clone();
        let init_emitted = Arc::clone(&self.init_emitted);
        let initial_init_done = init_emitted.load(Ordering::Acquire);

        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout).lines();
            let mut parser = AgyStreamParser::new(initial_init_done, "agy");
            let mut saw_turn_complete = false;
            let mut saw_error = false;
            let mut cancelled = false;

            if *shutdown_rx.borrow() {
                let _ = child.kill().await;
                let _ = child.wait().await;
                return;
            }

            loop {
                tokio::select! {
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            let _ = child.kill().await;
                            let _ = child.wait().await;
                            let mut guard = cancel_slot.lock().await;
                            if guard.as_ref().is_some_and(|(id, _)| *id == turn_id) {
                                let _ = guard.take();
                            }
                            return;
                        }
                    }
                    res = &mut cancel_rx => {
                        if res.is_ok() && !saw_turn_complete {
                            cancelled = true;
                            let _ = child.kill().await;
                            let _ = child.wait().await;
                            break;
                        }
                        break;
                    }
                    line_res = reader.next_line() => {
                        match line_res {
                            Ok(Some(line)) => {
                                let (captured_id, events) = parser.parse_line(&line);
                                if parser.session_init_emitted() {
                                    init_emitted.store(true, Ordering::Release);
                                }
                                if let Some(id) = captured_id {
                                    persist_native_session_id(native_id_sidecar.as_deref(), &id);
                                    *conversation_id_slot.lock().await = Some(id);
                                }
                                for ev in events {
                                    if matches!(ev, EventPayload::TurnComplete { .. }) {
                                        saw_turn_complete = true;
                                    }
                                    if matches!(ev, EventPayload::Error { .. }) {
                                        saw_error = true;
                                    }
                                    if tx.send(ev).await.is_err() {
                                        let _ = child.kill().await;
                                        let _ = child.wait().await;
                                        return;
                                    }
                                }
                            }
                            Ok(None) | Err(_) => break,
                        }
                    }
                }
            }

            let exit_ok = if cancelled {
                false
            } else {
                child.wait().await.is_ok_and(|s| s.success())
            };

            for ev in parser.finish() {
                if tx.send(ev).await.is_err() {
                    break;
                }
            }

            let err_text = { stderr_buf.lock().await.trim().to_owned() };
            if !exit_ok && !cancelled && !err_text.is_empty() && !saw_error {
                let _ = tx
                    .send(EventPayload::Error {
                        message: format!("antigravity stderr: {err_text}"),
                    })
                    .await;
            }

            if !saw_turn_complete {
                let is_error = cancelled || !exit_ok || saw_error;
                let result_text = if cancelled {
                    Some("Interrupted".to_owned())
                } else if !exit_ok && !err_text.is_empty() {
                    Some(err_text)
                } else {
                    None
                };
                let _ = tx
                    .send(EventPayload::TurnComplete {
                        usage: TurnUsage::default(),
                        is_error,
                        result_text,
                    })
                    .await;
            }

            let mut guard = cancel_slot.lock().await;
            if guard.as_ref().is_some_and(|(id, _)| *id == turn_id) {
                let _ = guard.take();
            }
        });

        Ok(())
    }

    async fn respond_permission(
        &self,
        _request_id: &str,
        _behavior: PermissionBehavior,
        _original_input: Value,
    ) -> Result<(), EngineError> {
        Ok(())
    }

    async fn interrupt(&self) -> Result<(), EngineError> {
        interrupt_cancel_slot(&self.active_cancel).await;
        Ok(())
    }

    async fn stop(&self) -> Result<(), EngineError> {
        let _ = self.shutdown_tx.send(true);
        self.interrupt().await?;
        let mut guard = self.tx.lock().await;
        let _ = guard.take();
        drop(guard);
        self.cleanup_mcp_plugin();
        Ok(())
    }

    fn capabilities(&self) -> EngineCapabilities {
        EngineCapabilities {
            supports_streaming: true,
            supports_resume: true,
            supports_interrupt: true,
            supports_interactive_permissions: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hespa_proto::{AuthMode, EngineKind};
    use std::time::Duration;

    fn sample_agy_config(
        permissions: PermissionMode,
        effort: ReasoningEffort,
        model: Option<&str>,
    ) -> LaunchConfig {
        LaunchConfig {
            acp: None,
            extra_env: Vec::new(),
            engine: EngineKind::Antigravity,
            engine_session_id: Uuid::new_v4(),
            resume: false,
            fork_from_session_id: None,
            workspace_path: PathBuf::from("/tmp/agy-ws"),
            model: model.map(str::to_owned),
            effort,
            auth_mode: AuthMode::Subscription,
            permissions,
            mcp_config_path: None,
            append_system_prompt: None,
            sandbox: SandboxMode::Off,
            sandbox_image: None,
            sandbox_network_none: false,
            session_name: None,
            state_dir: None,
            extra_mcp_servers: Default::default(),
            antigravity_profile_dir: None,
        }
    }

    #[test]
    fn build_args_encodes_print_with_equals_and_maps_all_flags() {
        // Prompt starting with `-` must stay attached via `--print=<prompt>` so flags are never misparsed.
        let cfg = sample_agy_config(
            PermissionMode::BypassPermissions,
            ReasoningEffort::High,
            Some("gemini-2.5-pro"),
        );
        let args = AntigravityEngineFactory::build_args(&cfg, None, "--help check this");
        assert_eq!(args[0], "--print=--help check this");
        assert_eq!(
            &args[1..4],
            &["--output-format", "stream-json", "--disable-slash-commands"]
        );
        assert!(args.windows(2).any(|w| w == ["--model", "gemini-2.5-pro"]));
        assert!(args.windows(2).any(|w| w == ["--effort", "high"]));
        assert!(args.iter().any(|a| a == "--dangerously-skip-permissions"));
        assert!(!args.iter().any(|a| a == "--mode"));
        assert!(!args.iter().any(|a| a == "--resume"));

        // Follow-up turn passes `--resume <conversation_id>`.
        let resumed =
            AntigravityEngineFactory::build_args(&cfg, Some("conv-uuid-1234"), "next step");
        assert!(
            resumed
                .windows(2)
                .any(|w| w == ["--resume", "conv-uuid-1234"])
        );
    }

    #[test]
    fn build_args_maps_every_permission_mode_and_effort_level() {
        let cases = [
            (
                PermissionMode::AcceptEdits,
                ReasoningEffort::Low,
                Some("accept-edits"),
                Some("low"),
            ),
            (
                PermissionMode::Plan,
                ReasoningEffort::Medium,
                Some("plan"),
                Some("medium"),
            ),
            (
                PermissionMode::Manual,
                ReasoningEffort::High,
                Some("auto"),
                Some("high"),
            ),
            (
                PermissionMode::Manual,
                ReasoningEffort::XHigh,
                Some("auto"),
                Some("xhigh"),
            ),
            (
                PermissionMode::DontAsk,
                ReasoningEffort::Max,
                Some("auto"),
                Some("max"),
            ),
            (
                PermissionMode::BypassPermissions,
                ReasoningEffort::Default,
                None,
                None,
            ),
        ];

        for (perm, effort, expected_mode, expected_effort) in cases {
            let cfg = sample_agy_config(perm, effort, None);
            let args = AntigravityEngineFactory::build_args(&cfg, None, "hello");
            assert!(!args.iter().any(|a| a == "--model"));

            match expected_mode {
                Some(m) => {
                    assert!(args.windows(2).any(|w| w == ["--mode", m]));
                    assert!(!args.iter().any(|a| a == "--dangerously-skip-permissions"));
                }
                None => {
                    assert!(args.iter().any(|a| a == "--dangerously-skip-permissions"));
                    assert!(!args.iter().any(|a| a == "--mode"));
                }
            }

            match expected_effort {
                Some(e) => assert!(args.windows(2).any(|w| w == ["--effort", e])),
                None => assert!(!args.iter().any(|a| a == "--effort")),
            }
        }
    }

    #[test]
    fn golden_ndjson_parser_handles_init_thinking_tools_text_and_result() {
        let lines = [
            r#"{"event":"init","conversation_id":"conv-abc-123","init":{"model":"gemini-3-pro","cwd":"/tmp/ws","tools":["read_file","run_command"],"permission_mode":"auto"}}"#,
            // Duplicate init in same session is deduplicated.
            r#"{"event":"init","conversation_id":"conv-abc-123","init":{"model":"gemini-3-pro","cwd":"/tmp/ws","tools":["read_file"],"permission_mode":"auto"}}"#,
            // User input & system messages are ignored.
            r#"{"event":"step_update","step_update":{"conversation_id":"conv-abc-123","step_index":0,"state":"DONE","step_type":"user_input","text_delta":"hi"}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"conv-abc-123","step_index":1,"state":"DONE","step_type":"system_message","text_delta":"sys"}}"#,
            // Dedicated thinking step.
            r#"{"event":"step_update","step_update":{"conversation_id":"conv-abc-123","step_index":2,"state":"DONE","step_type":"thinking","thinking_delta":"Planning the read."}}"#,
            // Tool step with ACTIVE followed by DONE.
            r#"{"event":"step_update","step_update":{"conversation_id":"conv-abc-123","step_index":3,"state":"ACTIVE","step_type":"tool","tool_name":"read_file","tool_info":{"name":"read_file","parameters":{"path":"Cargo.toml"}}}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"conv-abc-123","step_index":3,"state":"DONE","step_type":"tool","tool_name":"read_file","tool_info":{"name":"read_file","parameters":{"path":"Cargo.toml"},"output":"[package]\nname = \"hespa\""}}}"#,
            // Tool step arriving straight at DONE (no prior ACTIVE) must emit ToolCall then ToolResult.
            r#"{"event":"step_update","step_update":{"conversation_id":"conv-abc-123","step_index":4,"state":"DONE","step_type":"tool","tool_info":{"name":"run_command","parameters":{"cmd":"false"},"error":"exit code 1"}}}"#,
            // Agent response with both thinking_delta and text_delta.
            r#"{"event":"step_update","step_update":{"conversation_id":"conv-abc-123","step_index":5,"state":"DONE","step_type":"agent_response","thinking_delta":"Final check.","text_delta":"All done!"}}"#,
            // Final result event (since AssistantText already streamed, must NOT duplicate AssistantText).
            r#"{"event":"result","result":{"conversation_id":"conv-abc-123","status":"SUCCESS","response":"All done!","duration_seconds":1.75,"num_turns":1,"usage":{"input_tokens":120,"output_tokens":45,"thinking_tokens":18,"cache_read_tokens":60}}}"#,
            // Non-JSON / empty lines degrade safely.
            "not valid json",
            "",
        ];

        let (cid, events) = parse_agy_jsonl_lines(lines);
        assert_eq!(cid.as_deref(), Some("conv-abc-123"));

        // Exactly 1 SessionInit.
        let inits: Vec<_> = events
            .iter()
            .filter(|e| matches!(e, EventPayload::SessionInit { .. }))
            .collect();
        assert_eq!(inits.len(), 1);
        assert!(matches!(
            inits[0],
            EventPayload::SessionInit {
                model,
                permission_mode,
                api_key_source,
                tools,
                mcp_servers,
                slash_commands,
                ..
            } if model == "gemini-3-pro"
                && permission_mode == "auto"
                && api_key_source == "subscription"
                && tools == &vec!["read_file".to_owned(), "run_command".to_owned()]
                && mcp_servers.is_empty()
                && slash_commands.is_empty()
        ));

        // Thinking events.
        let thinkings: Vec<&str> = events
            .iter()
            .filter_map(|e| match e {
                EventPayload::AssistantThinking { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(thinkings, vec!["Planning the read.", "Final check."]);

        // ToolCall + ToolResult pairs for step 3 (ACTIVE -> DONE) and step 4 (DONE-only with error).
        let tool_calls: Vec<(&str, &str)> = events
            .iter()
            .filter_map(|e| match e {
                EventPayload::ToolCall {
                    tool_use_id,
                    tool_name,
                    ..
                } => Some((tool_use_id.as_str(), tool_name.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(
            tool_calls,
            vec![("agy-step-3", "read_file"), ("agy-step-4", "run_command")]
        );

        let tool_results: Vec<(&str, &str, bool)> = events
            .iter()
            .filter_map(|e| match e {
                EventPayload::ToolResult {
                    tool_use_id,
                    content,
                    is_error,
                } => Some((tool_use_id.as_str(), content.as_str(), *is_error)),
                _ => None,
            })
            .collect();
        assert_eq!(
            tool_results,
            vec![
                ("agy-step-3", "[package]\nname = \"hespa\"", false),
                ("agy-step-4", "exit code 1", true),
            ]
        );

        // AssistantText emitted exactly once (not duplicated by result.response).
        let texts: Vec<&str> = events
            .iter()
            .filter_map(|e| match e {
                EventPayload::AssistantText { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(texts, vec!["All done!"]);

        // TurnComplete carries full token usage and duration_ms.
        assert!(matches!(
            events.last(),
            Some(EventPayload::TurnComplete {
                usage: TurnUsage {
                    input_tokens: 120,
                    output_tokens: 45,
                    cache_read_tokens: 60,
                    thinking_tokens: 18,
                    duration_ms: 1750,
                    ..
                },
                is_error: false,
                result_text: Some(rt),
            }) if rt == "All done!"
        ));
    }

    #[test]
    fn result_event_falls_back_to_response_text_and_emits_error_on_failure() {
        // Fallback AssistantText when no agent_response step streamed text.
        let (_, ok_events) = parse_agy_jsonl_lines([
            r#"{"event":"result","result":{"conversation_id":"conv-2","status":"SUCCESS","response":"Fallback answer","duration_seconds":0.5,"usage":{"input_tokens":10,"output_tokens":5}}}"#,
        ]);
        assert!(ok_events.iter().any(|e| matches!(
            e,
            EventPayload::AssistantText { text, .. } if text == "Fallback answer"
        )));
        assert!(ok_events.iter().any(|e| matches!(
            e,
            EventPayload::TurnComplete {
                usage: TurnUsage {
                    duration_ms: 500,
                    ..
                },
                is_error: false,
                ..
            }
        )));

        // Error result emits EventPayload::Error + TurnComplete(is_error: true).
        let (_, err_events) = parse_agy_jsonl_lines([
            r#"{"event":"result","result":{"conversation_id":"conv-3","status":"ERROR","error":"rate limit exceeded","duration_seconds":0.25}}"#,
        ]);
        assert!(err_events.iter().any(|e| matches!(
            e,
            EventPayload::Error { message } if message == "rate limit exceeded"
        )));
        assert!(
            err_events
                .iter()
                .any(|e| matches!(e, EventPayload::TurnComplete { is_error: true, .. }))
        );
    }

    #[test]
    fn mcp_plugin_raii_installs_with_0600_and_cleans_up_without_touching_sibling_plugins() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("workspace");
        std::fs::create_dir_all(&ws).unwrap();

        // Pre-existing sibling plugin must remain untouched after install & drop.
        let other_plugin = ws.join(".agents").join("plugins").join("other-plugin");
        std::fs::create_dir_all(&other_plugin).unwrap();
        let other_manifest = other_plugin.join("plugin.json");
        std::fs::write(&other_manifest, r#"{"name":"other"}"#).unwrap();

        let mcp_path = tmp.path().join("mcp.json");
        std::fs::write(
            &mcp_path,
            r#"{"mcpServers":{"hespa":{"type":"http","url":"http://127.0.0.1:7420/mcp","headers":{"Authorization":"Bearer tok_agy_secret"}}}}"#,
        )
        .unwrap();

        let hespa_dir = ws.join(".agents").join("plugins").join("hespa");
        {
            let guard = AgyMcpPluginGuard::install(&ws, Some(&mcp_path))
                .unwrap()
                .expect("guard installed");
            assert_eq!(guard.plugin_dir(), hespa_dir.as_path());

            let plugin_json: Value = serde_json::from_str(
                &std::fs::read_to_string(hespa_dir.join("plugin.json")).unwrap(),
            )
            .unwrap();
            assert_eq!(plugin_json["name"], "hespa");
            assert_eq!(plugin_json["version"], "0.4.0");
            assert_eq!(plugin_json["description"], "Hespa loopback MCP bridge");

            let mcp_file = hespa_dir.join("mcp_config.json");
            let mcp_json: Value =
                serde_json::from_str(&std::fs::read_to_string(&mcp_file).unwrap()).unwrap();
            assert_eq!(
                mcp_json["mcpServers"]["hespa"]["url"],
                "http://127.0.0.1:7420/mcp"
            );
            assert_eq!(
                mcp_json["mcpServers"]["hespa"]["headers"]["Authorization"],
                "Bearer tok_agy_secret"
            );

            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(&mcp_file).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o600);
            }
        }

        // Guard dropped: `hespa` plugin directory removed, sibling plugin preserved!
        assert!(!hespa_dir.exists());
        assert!(other_manifest.exists());
        assert_eq!(
            std::fs::read_to_string(&other_manifest).unwrap(),
            r#"{"name":"other"}"#
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn fake_agy_multi_turn_resume_sidecar_and_stop_cleanup() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();

        let mcp_path = tmp.path().join("mcp-agy.json");
        std::fs::write(
            &mcp_path,
            r#"{"mcpServers":{"hespa":{"type":"http","url":"http://127.0.0.1:7420/mcp","headers":{"Authorization":"Bearer tok_live"}}}}"#,
        )
        .unwrap();

        let args_log = tmp.path().join("args.log");
        let env_log = tmp.path().join("env.log");
        let fake_agy = tmp.path().join("fake-agy");
        std::fs::write(
            &fake_agy,
            format!(
                r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo "agy 1.5.25"
  exit 0
fi
printf '===TURN===\n%s\n' "$*" >> "{log}"
printf 'NO_PROXY=%s\nno_proxy=%s\n' "$NO_PROXY" "$no_proxy" > "{env_log}"
case "$*" in
  *"--resume agy-conv-99"*)
    echo '{{"event":"init","conversation_id":"agy-conv-99","init":{{"model":"gemini-3-pro","permission_mode":"auto","tools":["read_file"]}}}}'
    echo '{{"event":"step_update","step_update":{{"conversation_id":"agy-conv-99","step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"turn-2-resumed"}}}}'
    echo '{{"event":"result","result":{{"conversation_id":"agy-conv-99","status":"SUCCESS","response":"turn-2-resumed","duration_seconds":0.2,"usage":{{"input_tokens":15,"output_tokens":7}}}}}}'
    ;;
  *)
    echo '{{"event":"init","conversation_id":"agy-conv-99","init":{{"model":"gemini-3-pro","permission_mode":"auto","tools":["read_file"]}}}}'
    echo '{{"event":"step_update","step_update":{{"conversation_id":"agy-conv-99","step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"turn-1-ok"}}}}'
    echo '{{"event":"result","result":{{"conversation_id":"agy-conv-99","status":"SUCCESS","response":"turn-1-ok","duration_seconds":0.4,"usage":{{"input_tokens":10,"output_tokens":4}}}}}}'
    ;;
esac
"#,
                log = args_log.display(),
                env_log = env_log.display(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake_agy, std::fs::Permissions::from_mode(0o755)).unwrap();

        let factory = AntigravityEngineFactory::new(fake_agy.to_string_lossy());
        let health = factory.check_health().await.unwrap();
        assert_eq!(health.version, "agy 1.5.25");
        assert!(health.logged_in);

        let sid = Uuid::new_v4();
        let cfg = LaunchConfig {
            acp: None,
            extra_env: Vec::new(),
            engine: EngineKind::Antigravity,
            engine_session_id: sid,
            resume: false,
            fork_from_session_id: None,
            workspace_path: ws.clone(),
            model: Some("gemini-3-pro".to_owned()),
            effort: ReasoningEffort::Medium,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
            mcp_config_path: Some(mcp_path.clone()),
            append_system_prompt: Some("Always stay concise.".to_owned()),
            sandbox: SandboxMode::Off,
            sandbox_image: None,
            sandbox_network_none: false,
            session_name: None,
            state_dir: None,
            extra_mcp_servers: Default::default(),
            antigravity_profile_dir: None,
        };

        let (handle, mut rx) = factory.spawn(cfg.clone()).await.unwrap();
        let plugin_dir = ws.join(".agents").join("plugins").join("hespa");
        assert!(plugin_dir.join("mcp_config.json").exists());

        // Turn 1 with a prompt starting with `-` and a file attachment.
        let note_file = tmp.path().join("note.txt");
        std::fs::write(&note_file, "hello attachment").unwrap();
        let att = Attachment::from_path(note_file.to_string_lossy(), 16);
        handle
            .send_user_message_with_attachments(Uuid::new_v4(), "-dash prompt", &[att])
            .await
            .unwrap();
        let mut t1 = Vec::new();
        tokio::time::timeout(Duration::from_secs(3), async {
            while let Some(ev) = rx.recv().await {
                let done = matches!(ev, EventPayload::TurnComplete { .. });
                t1.push(ev);
                if done {
                    break;
                }
            }
        })
        .await
        .unwrap();
        assert!(
            t1.iter()
                .any(|e| matches!(e, EventPayload::SessionInit { .. }))
        );
        assert!(
            t1.iter().any(
                |e| matches!(e, EventPayload::AssistantText { text, .. } if text == "turn-1-ok")
            )
        );

        // NO_PROXY / no_proxy must bypass proxies for loopback MCP traffic.
        let env_recorded = std::fs::read_to_string(&env_log).unwrap();
        for host in ["127.0.0.1", "localhost", "::1"] {
            assert!(
                env_recorded.contains(host),
                "expected {host} in env log: {env_recorded}"
            );
        }

        // Sidecar persisted with 0o600
        let sidecar = native_session_sidecar_path(&cfg).unwrap();
        assert_eq!(
            sidecar,
            mcp_path.with_file_name(format!("native-session-{sid}.txt"))
        );
        assert_eq!(
            load_native_session_id(Some(&sidecar)).as_deref(),
            Some("agy-conv-99")
        );

        // Turn 2: must pass `--resume agy-conv-99`, must NOT duplicate SessionInit or system prompt
        handle
            .send_user_message(Uuid::new_v4(), "follow up")
            .await
            .unwrap();
        let mut t2 = Vec::new();
        tokio::time::timeout(Duration::from_secs(3), async {
            while let Some(ev) = rx.recv().await {
                let done = matches!(ev, EventPayload::TurnComplete { .. });
                t2.push(ev);
                if done {
                    break;
                }
            }
        })
        .await
        .unwrap();
        assert!(
            !t2.iter()
                .any(|e| matches!(e, EventPayload::SessionInit { .. }))
        );
        assert!(t2.iter().any(
            |e| matches!(e, EventPayload::AssistantText { text, .. } if text == "turn-2-resumed")
        ));

        let recorded_args = std::fs::read_to_string(&args_log).unwrap();
        let turns: Vec<&str> = recorded_args
            .split("===TURN===\n")
            .filter(|s| !s.is_empty())
            .collect();
        assert_eq!(turns.len(), 2);
        assert!(turns[0].contains("--print=<hespa_context>"));
        assert!(turns[0].contains("Always stay concise."));
        assert!(turns[0].contains("-dash prompt"));
        assert!(turns[0].contains("hello attachment"));
        assert!(turns[1].contains("--resume agy-conv-99"));
        assert!(!turns[1].contains("<hespa_context>"));

        // Stop cleans up `.agents/plugins/hespa` immediately.
        handle.stop().await.unwrap();
        assert!(!plugin_dir.exists());

        // Restarting with `resume: true` reloads conversation_id from sidecar and skips system prompt,
        // and dropping the handle without calling `stop()` still cleans up `.agents/plugins/hespa`.
        let mut resumed_cfg = cfg;
        resumed_cfg.resume = true;
        {
            let (resumed_handle, mut rx2) = factory.spawn(resumed_cfg).await.unwrap();
            assert!(plugin_dir.join("mcp_config.json").exists());
            resumed_handle
                .send_user_message(Uuid::new_v4(), "after restart")
                .await
                .unwrap();
            let mut t3 = Vec::new();
            tokio::time::timeout(Duration::from_secs(3), async {
                while let Some(ev) = rx2.recv().await {
                    let done = matches!(ev, EventPayload::TurnComplete { .. });
                    t3.push(ev);
                    if done {
                        break;
                    }
                }
            })
            .await
            .unwrap();
            assert!(t3.iter().any(|e| matches!(
                e,
                EventPayload::AssistantText { text, .. } if text == "turn-2-resumed"
            )));
        }
        assert!(!plugin_dir.exists());

        let recorded_after = std::fs::read_to_string(&args_log).unwrap();
        let turns_after: Vec<&str> = recorded_after
            .split("===TURN===\n")
            .filter(|s| !s.is_empty())
            .collect();
        assert_eq!(turns_after.len(), 3);
        assert!(turns_after[2].contains("--resume agy-conv-99"));
        assert!(!turns_after[2].contains("<hespa_context>"));
    }

    #[test]
    fn golden_multi_chunk_streaming_buffers_deltas_into_single_assistant_text() {
        let lines = [
            r#"{"event":"init","conversation_id":"conv-stream-1","init":{"model":"gemini-4-neon-high","permission_mode":"auto","tools":["read_file"]}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"conv-stream-1","step_index":1,"state":"ACTIVE","step_type":"thinking","thinking_delta":"Check"}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"conv-stream-1","step_index":1,"state":"ACTIVE","step_type":"thinking","thinking_delta":"ing context..."}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"conv-stream-1","step_index":1,"state":"DONE","step_type":"thinking","duration_ms":140}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"conv-stream-1","step_index":2,"state":"ACTIVE","step_type":"agent_response","text_delta":"I'm "}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"conv-stream-1","step_index":2,"state":"ACTIVE","step_type":"agent_response","text_delta":"ready — what would yo"}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"conv-stream-1","step_index":2,"state":"ACTIVE","step_type":"agent_response","text_delta":"u like to wo"}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"conv-stream-1","step_index":2,"state":"ACTIVE","step_type":"agent_response","text_delta":"rk on"}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"conv-stream-1","step_index":2,"state":"ACTIVE","step_type":"agent_response","text_delta":"?"}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"conv-stream-1","step_index":2,"state":"DONE","step_type":"agent_response"}}"#,
            r#"{"event":"result","result":{"conversation_id":"conv-stream-1","status":"SUCCESS","response":"I'm ready — what would you like to work on?","duration_seconds":0.9,"usage":{"input_tokens":42,"output_tokens":12}}}"#,
        ];

        let (cid, events) = parse_agy_jsonl_lines(lines);
        assert_eq!(cid.as_deref(), Some("conv-stream-1"));

        let thinking_deltas: Vec<&str> = events
            .iter()
            .filter_map(|e| match e {
                EventPayload::ThinkingDelta { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(thinking_deltas, vec!["Check", "ing context..."]);

        let thinkings: Vec<(&str, Option<u64>)> = events
            .iter()
            .filter_map(|e| match e {
                EventPayload::AssistantThinking { text, duration_ms } => {
                    Some((text.as_str(), *duration_ms))
                }
                _ => None,
            })
            .collect();
        assert_eq!(thinkings, vec![("Checking context...", Some(140))]);

        let text_deltas: Vec<&str> = events
            .iter()
            .filter_map(|e| match e {
                EventPayload::TextDelta { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            text_deltas,
            vec![
                "I'm ",
                "ready — what would yo",
                "u like to wo",
                "rk on",
                "?"
            ]
        );

        let assistant_texts: Vec<&str> = events
            .iter()
            .filter_map(|e| match e {
                EventPayload::AssistantText { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            assistant_texts,
            vec!["I'm ready — what would you like to work on?"]
        );

        // Also verify flushing buffered ACTIVE deltas when `result` arrives without a `DONE` step_update.
        let (_, flushed_on_result) = parse_agy_jsonl_lines([
            r#"{"event":"step_update","step_update":{"conversation_id":"conv-stream-2","step_index":1,"state":"ACTIVE","step_type":"agent_response","text_delta":"Hel"}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"conv-stream-2","step_index":1,"state":"ACTIVE","step_type":"agent_response","text_delta":"lo!"}}"#,
            r#"{"event":"result","result":{"conversation_id":"conv-stream-2","status":"SUCCESS","response":"Hello!","duration_seconds":0.3,"usage":{"input_tokens":5,"output_tokens":2}}}"#,
        ]);
        let flushed_texts: Vec<&str> = flushed_on_result
            .iter()
            .filter_map(|e| match e {
                EventPayload::AssistantText { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(flushed_texts, vec!["Hello!"]);
    }

    #[test]
    fn parse_agy_models_output_handles_spinner_cr_and_columns() {
        let sample = concat!(
            "\x1b[2K\r⠋ Fetching available models...\rgemini-4-neon-high   Gemini 4 Neon (High)\n",
            "Fetching available models...\n",
            "MODEL                DISPLAY NAME\n",
            "Available models:\n",
            "\x1b[32mgemini-4-neon-xhigh\x1b[0m\tGemini 4 Neon (XHigh)\r\n",
            "gemini-4-carbon-medium   Gemini 4 Carbon (Medium)\n",
            // Duplicate ID should be deduplicated preserving first occurrence.
            "gemini-4-neon-high\tDuplicate Display\n",
            "claude-opus-5-5-high\tClaude Opus 5.5 (High)\n",
            "standalone-model-id\n",
            "\r⠙ Loading...\r   \n",
        );

        let models = parse_agy_models_output(sample);
        assert_eq!(
            models,
            vec![
                EngineModelInfo {
                    id: "gemini-4-neon-high".to_owned(),
                    display_name: "Gemini 4 Neon (High)".to_owned(),
                },
                EngineModelInfo {
                    id: "gemini-4-neon-xhigh".to_owned(),
                    display_name: "Gemini 4 Neon (XHigh)".to_owned(),
                },
                EngineModelInfo {
                    id: "gemini-4-carbon-medium".to_owned(),
                    display_name: "Gemini 4 Carbon (Medium)".to_owned(),
                },
                EngineModelInfo {
                    id: "claude-opus-5-5-high".to_owned(),
                    display_name: "Claude Opus 5.5 (High)".to_owned(),
                },
                EngineModelInfo {
                    id: "standalone-model-id".to_owned(),
                    display_name: "standalone-model-id".to_owned(),
                },
            ]
        );
    }

    #[test]
    fn scoped_sandbox_env_includes_loopback_no_proxy() {
        let mut cfg = sample_agy_config(PermissionMode::Manual, ReasoningEffort::Default, None);
        cfg.sandbox = SandboxMode::Docker;
        cfg.sandbox_network_none = false;
        let env = AntigravityEngineFactory::scoped_sandbox_env(&cfg);
        assert!(env.iter().any(|(k, v)| k == "NO_PROXY"
            && v.contains("127.0.0.1")
            && v.contains("localhost")
            && v.contains("::1")
            && v.contains("host.docker.internal")));
        assert!(env.iter().any(|(k, _)| k == "no_proxy"));
    }
}
