//! Official, untouched Codex CLI adapter (`codex exec --json` / `codex exec resume --json`).
//!
//! Spawns the official `codex` binary per turn using its structured JSONL event
//! stream, captures the native Codex `thread_id` from `thread.started`, and
//! resumes that thread on subsequent turns so multi-turn memory persists
//! natively without replacing Codex's prompts, tools, or skills.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use hespa_proto::{
    Attachment, AuthMode, EngineKind, EngineModelInfo, EventPayload, PermissionBehavior,
    PermissionMode, ReasoningEffort, SandboxMode, TaskListItem, TaskListStatus, TurnUsage,
};
use serde_json::{Value, json};
use tokio::process::Command;
use tokio::sync::{Mutex, mpsc, watch};
use tracing::debug;
use uuid::Uuid;

use crate::env::EnvProfile;
use crate::sandbox;
use crate::util::{
    CancelSlot, build_prompt_with_attachments, collect_auth_env, compute_loopback_no_proxy,
    configure_auth_env, configure_loopback_no_proxy, interrupt_cancel_slot, load_native_session_id,
    native_session_sidecar_path, prepend_first_turn_context, read_binary_version,
    read_hespa_mcp_config, run_turn_subprocess, str_field,
};
use crate::{
    EngineCapabilities, EngineError, EngineFactory, EngineHandle, EngineHealth, LaunchConfig,
};

/// Environment variable carrying Hespa's loopback MCP Bearer token into Codex CLI.
pub const HESPA_MCP_TOKEN_ENV: &str = "HESPA_MCP_TOKEN";

/// Factory spawning the official `codex` CLI binary.
#[derive(Debug, Clone)]
pub struct CodexEngineFactory {
    pub binary: String,
}

impl Default for CodexEngineFactory {
    fn default() -> Self {
        Self {
            binary: "codex".to_owned(),
        }
    }
}

impl CodexEngineFactory {
    pub fn new(binary: impl Into<String>) -> Self {
        Self {
            binary: binary.into(),
        }
    }

    /// Builds the exact argument list for an untouched Codex CLI turn.
    ///
    /// - Initial turn (`thread_id == None`):
    ///   `codex exec --json --skip-git-repo-check -C <workspace> [--model <m>] [--dangerously-bypass-approvals-and-sandbox] [-i <img_path>...] -`
    /// - Follow-up turn (`thread_id == Some(tid)`):
    ///   `codex exec resume --json --skip-git-repo-check [--model <m>] [--dangerously-bypass-approvals-and-sandbox] [-i <img_path>...] <tid> -`
    pub fn build_args(
        config: &LaunchConfig,
        thread_id: Option<&str>,
        attachments: &[Attachment],
    ) -> Vec<String> {
        let mut args = Vec::new();
        match thread_id.map(str::trim).filter(|s| !s.is_empty()) {
            None => {
                args.push("exec".to_owned());
                args.push("--json".to_owned());
                args.push("--skip-git-repo-check".to_owned());
                args.push("-C".to_owned());
                args.push(config.workspace_path.to_string_lossy().into_owned());

                push_shared_codex_flags(&mut args, config, attachments);
                args.push("-".to_owned());
            }
            Some(tid) => {
                args.push("exec".to_owned());
                args.push("resume".to_owned());
                args.push("--json".to_owned());
                args.push("--skip-git-repo-check".to_owned());

                push_shared_codex_flags(&mut args, config, attachments);
                args.push(tid.to_owned());
                args.push("-".to_owned());
            }
        }
        args
    }

    /// Applies strict environment hygiene to the child `Command` according to `AuthMode`.
    fn configure_env(cmd: &mut Command, auth_mode: &AuthMode) -> Result<(), EngineError> {
        crate::env::apply_filtered_env(cmd, EnvProfile::Engine(EngineKind::Codex));
        configure_loopback_no_proxy(cmd);
        configure_auth_env(cmd, auth_mode, "OPENAI_API_KEY", &[], "OPENAI_BASE_URL")
    }

    /// Collects only the explicit scoped environment variables forwarded into a container sandbox.
    pub(crate) fn scoped_sandbox_env(
        config: &LaunchConfig,
    ) -> Result<Vec<(String, String)>, EngineError> {
        let no_proxy = compute_loopback_no_proxy(!config.sandbox_network_none);
        let mut env = vec![
            ("NO_PROXY".to_owned(), no_proxy.clone()),
            ("no_proxy".to_owned(), no_proxy),
        ];
        env.extend(collect_auth_env(
            &config.auth_mode,
            "OPENAI_API_KEY",
            "OPENAI_BASE_URL",
        )?);
        if let Some(mcp) = read_hespa_mcp_config(config.mcp_config_path.as_deref())
            && let Some(token) = mcp.bearer_token
        {
            env.push((HESPA_MCP_TOKEN_ENV.to_owned(), token));
        }
        Ok(env)
    }

    async fn read_version(&self) -> Result<String, EngineError> {
        read_binary_version(&self.binary, EngineKind::Codex).await
    }
}

/// Maps Hespa's [`ReasoningEffort`] to Codex CLI's accepted `model_reasoning_effort` values,
/// clamping `Max` -> `"high"` so Codex CLI never rejects `"max"`.
fn codex_reasoning_effort(effort: ReasoningEffort) -> Option<&'static str> {
    match effort {
        ReasoningEffort::Default => None,
        ReasoningEffort::Low => Some("low"),
        ReasoningEffort::Medium => Some("medium"),
        ReasoningEffort::High => Some("high"),
        ReasoningEffort::XHigh => Some("xhigh"),
        ReasoningEffort::Max => Some("high"),
    }
}

fn toml_string_literal(raw: &str) -> String {
    serde_json::to_string(raw).unwrap_or_else(|_| format!("\"{}\"", raw.replace('"', "")))
}

fn push_shared_codex_flags(
    args: &mut Vec<String>,
    config: &LaunchConfig,
    attachments: &[Attachment],
) {
    if let Some(model) = &config.model
        && !model.trim().is_empty()
    {
        args.push("--model".to_owned());
        args.push(model.clone());
    }

    if let Some(arg) = codex_reasoning_effort(config.effort) {
        args.push("-c".to_owned());
        args.push(format!("model_reasoning_effort=\"{arg}\""));
    }

    if let Some(mcp) = read_hespa_mcp_config(config.mcp_config_path.as_deref()) {
        args.push("-c".to_owned());
        args.push(format!(
            "mcp_servers.hespa.url={}",
            toml_string_literal(&mcp.url)
        ));
        if mcp.bearer_token.is_some() {
            args.push("-c".to_owned());
            args.push(format!(
                "mcp_servers.hespa.bearer_token_env_var={}",
                toml_string_literal(HESPA_MCP_TOKEN_ENV)
            ));
        }
    }

    if config.permissions == PermissionMode::BypassPermissions {
        args.push("--dangerously-bypass-approvals-and-sandbox".to_owned());
    }

    for attachment in attachments {
        if let Attachment::Image { path, .. } = attachment {
            args.push("-i".to_owned());
            args.push(path.clone());
        }
    }
}

#[async_trait]
impl EngineFactory for CodexEngineFactory {
    async fn spawn(
        &self,
        config: LaunchConfig,
    ) -> Result<(Box<dyn EngineHandle>, mpsc::Receiver<EventPayload>), EngineError> {
        // Fail closed immediately if container sandboxing is configured and runtime is missing.
        sandbox::ensure_runtime_available(config.sandbox)?;

        let (tx, rx) = mpsc::channel::<EventPayload>(256);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let native_id_sidecar = native_session_sidecar_path(
            config.mcp_config_path.as_deref(),
            config.engine_session_id,
        );
        let initial_thread_id = if config.resume {
            load_native_session_id(native_id_sidecar.as_deref())
        } else {
            None
        };
        let context_prepended = Arc::new(AtomicBool::new(initial_thread_id.is_some()));
        let handle = CodexHandle {
            binary: self.binary.clone(),
            config,
            thread_id: Arc::new(Mutex::new(initial_thread_id)),
            native_id_sidecar,
            context_prepended,
            tx: Arc::new(Mutex::new(Some(tx))),
            active_cancel: Arc::new(Mutex::new(None)),
            shutdown_tx,
            shutdown_rx,
        };
        Ok((Box::new(handle), rx))
    }

    async fn check_health(&self) -> Result<EngineHealth, EngineError> {
        let version = self.read_version().await?;
        let mut status_cmd = Command::new(&self.binary);
        status_cmd.args(["login", "status"]);
        crate::env::apply_filtered_env(&mut status_cmd, EnvProfile::Engine(EngineKind::Codex));
        let status_out = crate::util::output_with_busy_retry(&mut status_cmd).await;

        let (logged_in, auth_method) = match status_out {
            Ok(out) => {
                let mut combined = String::from_utf8_lossy(&out.stdout).into_owned();
                if !out.stderr.is_empty() {
                    if !combined.is_empty() {
                        combined.push(' ');
                    }
                    combined.push_str(&String::from_utf8_lossy(&out.stderr));
                }
                let lower = combined.to_ascii_lowercase();
                let ok = out.status.success() && lower.contains("logged in");
                let method = if !ok {
                    None
                } else if lower.contains("chatgpt") {
                    Some("chatgpt".to_owned())
                } else if lower.contains("api") {
                    Some("api_key".to_owned())
                } else {
                    Some("codex".to_owned())
                };
                (ok, method)
            }
            Err(_) => (false, None),
        };

        Ok(EngineHealth {
            binary_path: self.binary.clone(),
            version,
            logged_in,
            auth_method,
            subscription_type: None,
        })
    }

    async fn list_models(&self) -> Vec<EngineModelInfo> {
        let Some(path) = resolve_codex_models_cache_path() else {
            return Vec::new();
        };
        load_codex_models_from_file(&path)
    }
}

fn resolve_codex_models_cache_path() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("CODEX_HOME")
        && !dir.is_empty()
    {
        return Some(PathBuf::from(dir).join("models_cache.json"));
    }
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".codex").join("models_cache.json"))
}

/// Parses Codex CLI's local `models_cache.json`, excluding `visibility == "hide"`,
/// sorting by ascending `priority`, and deduplicating by `slug`.
pub fn load_codex_models_from_file(path: &Path) -> Vec<EngineModelInfo> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    let Some(entries) = val.get("models").and_then(Value::as_array) else {
        return Vec::new();
    };

    let mut parsed: Vec<(i64, EngineModelInfo)> = Vec::new();
    for entry in entries {
        if entry
            .get("visibility")
            .and_then(Value::as_str)
            .is_some_and(|v| v.eq_ignore_ascii_case("hide"))
        {
            continue;
        }
        let Some(slug) = entry
            .get("slug")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let display_name = entry
            .get("display_name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(slug);
        let priority = entry
            .get("priority")
            .and_then(Value::as_i64)
            .unwrap_or(i64::MAX);
        parsed.push((
            priority,
            EngineModelInfo {
                id: slug.to_owned(),
                display_name: display_name.to_owned(),
            },
        ));
    }

    parsed.sort_by_key(|(priority, _)| *priority);

    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(parsed.len());
    for (_, model) in parsed {
        if seen.insert(model.id.clone()) {
            out.push(model);
        }
    }
    out
}

/// Pure, deterministic parser for a single JSONL line from `codex exec --json`.
///
/// Returns `(captured_thread_id, normalized_events)`. Unknown event shapes and
/// non-JSON lines degrade safely to `(None, Vec::new())`.
pub fn parse_codex_jsonl_line(line: &str) -> (Option<String>, Vec<EventPayload>) {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return (None, Vec::new());
    }
    let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
        return (None, Vec::new());
    };
    let Some(kind) = val.get("type").and_then(Value::as_str) else {
        return (None, Vec::new());
    };

    match kind {
        "thread.started" => {
            let thread_id = str_field(&val, "thread_id").filter(|s| !s.trim().is_empty());
            let model = str_field(&val, "model").unwrap_or_else(|| "codex".to_owned());
            let version = str_field(&val, "version").unwrap_or_else(|| "codex-cli".to_owned());
            let init = EventPayload::SessionInit {
                model,
                claude_code_version: version,
                permission_mode: String::new(),
                api_key_source: String::new(),
                tools: Vec::new(),
                mcp_servers: Vec::new(),
                slash_commands: Vec::new(),
            };
            (thread_id, vec![init])
        }
        "item.started" => (None, parse_codex_item_started(&val)),
        "item.updated" => (None, parse_codex_item_updated(&val)),
        "item.completed" => (None, parse_codex_item_completed(&val)),
        "item.agentMessage.delta" | "agent_message.delta" | "response.output_text.delta" => {
            let text = str_field(&val, "delta").or_else(|| str_field(&val, "text"));
            let evs = text
                .filter(|s| !s.is_empty())
                .map(|text| EventPayload::TextDelta { text })
                .into_iter()
                .collect();
            (None, evs)
        }
        "item.reasoning.delta" | "item.reasoning.summaryTextDelta" | "reasoning.delta" => {
            let text = str_field(&val, "delta").or_else(|| str_field(&val, "text"));
            let evs = text
                .filter(|s| !s.is_empty())
                .map(|text| EventPayload::ThinkingDelta { text })
                .into_iter()
                .collect();
            (None, evs)
        }
        "item.delta" => (None, parse_codex_item_delta(&val)),
        "turn.completed" => (None, parse_codex_turn_completed(&val)),
        "error" | "turn.failed" => (None, parse_codex_error(&val)),
        _ => (None, Vec::new()),
    }
}

fn parse_codex_item_delta(val: &Value) -> Vec<EventPayload> {
    let text = str_field(val, "delta")
        .or_else(|| str_field(val, "text"))
        .or_else(|| {
            val.get("item")
                .and_then(|it| str_field(it, "delta").or_else(|| str_field(it, "text")))
        });
    let Some(text) = text.filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    let item_type = val
        .get("item_type")
        .and_then(Value::as_str)
        .or_else(|| {
            val.get("item")
                .and_then(|it| it.get("type"))
                .and_then(Value::as_str)
        })
        .unwrap_or("agent_message");
    if item_type == "reasoning" {
        vec![EventPayload::ThinkingDelta { text }]
    } else {
        vec![EventPayload::TextDelta { text }]
    }
}

fn parse_codex_item_started(val: &Value) -> Vec<EventPayload> {
    let Some(item) = val.get("item") else {
        return Vec::new();
    };
    let Some(item_type) = item.get("type").and_then(Value::as_str) else {
        return Vec::new();
    };

    match item_type {
        "command_execution" => {
            let tool_use_id = str_field(item, "id").unwrap_or_default();
            let command = str_field(item, "command").unwrap_or_default();
            vec![EventPayload::ToolCall {
                tool_use_id,
                tool_name: "command_execution".to_owned(),
                input: json!({ "command": command }),
            }]
        }
        "mcp_tool_call" => {
            let tool_use_id = str_field(item, "id").unwrap_or_default();
            let tool_name = str_field(item, "tool")
                .or_else(|| str_field(item, "name"))
                .unwrap_or_else(|| "mcp_tool_call".to_owned());
            let input = item
                .get("arguments")
                .or_else(|| item.get("input"))
                .cloned()
                .unwrap_or(Value::Null);
            vec![EventPayload::ToolCall {
                tool_use_id,
                tool_name,
                input,
            }]
        }
        "file_change" => {
            let tool_use_id = str_field(item, "id").unwrap_or_default();
            let input = if let Some(changes) = item.get("changes") {
                json!({ "changes": changes })
            } else if let Some(path) = str_field(item, "path") {
                let kind = str_field(item, "kind").unwrap_or_else(|| "update".to_owned());
                json!({ "changes": [{ "path": path, "kind": kind }] })
            } else {
                json!({})
            };
            vec![EventPayload::ToolCall {
                tool_use_id,
                tool_name: "file_change".to_owned(),
                input,
            }]
        }
        "web_search" => {
            let tool_use_id = str_field(item, "id").unwrap_or_default();
            let query = str_field(item, "query").unwrap_or_default();
            let input = item
                .get("action")
                .cloned()
                .unwrap_or_else(|| json!({ "query": query }));
            vec![EventPayload::ToolCall {
                tool_use_id,
                tool_name: "web_search".to_owned(),
                input,
            }]
        }
        "todo_list" => codex_task_list(item).into_iter().collect(),
        _ => Vec::new(),
    }
}

/// `item.updated` is only meaningful for the plan checklist today.
fn parse_codex_item_updated(val: &Value) -> Vec<EventPayload> {
    let Some(item) = val.get("item") else {
        return Vec::new();
    };
    match item.get("type").and_then(Value::as_str) {
        Some("todo_list") => codex_task_list(item).into_iter().collect(),
        _ => Vec::new(),
    }
}

/// Maps a Codex `todo_list` item (`items: [{text, completed}]`) to `TaskListUpdated`.
fn codex_task_list(item: &Value) -> Option<EventPayload> {
    let entries = item.get("items").and_then(Value::as_array)?;
    let items = entries
        .iter()
        .filter_map(|entry| {
            let content = str_field(entry, "text")
                .or_else(|| str_field(entry, "step"))
                .or_else(|| str_field(entry, "content"))
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())?;
            let status = str_field(entry, "status")
                .as_deref()
                .and_then(TaskListStatus::parse_lenient)
                .unwrap_or_else(|| {
                    if entry
                        .get("completed")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                    {
                        TaskListStatus::Completed
                    } else {
                        TaskListStatus::Pending
                    }
                });
            Some(TaskListItem {
                content,
                status,
                active_form: None,
            })
        })
        .collect();
    Some(EventPayload::TaskListUpdated { items })
}

fn parse_codex_item_completed(val: &Value) -> Vec<EventPayload> {
    let Some(item) = val.get("item") else {
        return Vec::new();
    };
    let Some(item_type) = item.get("type").and_then(Value::as_str) else {
        return Vec::new();
    };

    match item_type {
        "agent_message" => str_field(item, "text")
            .filter(|s| !s.is_empty())
            .map(|text| EventPayload::AssistantText {
                text,
                thinking_duration_ms: None,
            })
            .into_iter()
            .collect(),
        "reasoning" => str_field(item, "text")
            .filter(|s| !s.is_empty())
            .map(|text| EventPayload::AssistantThinking {
                text,
                duration_ms: None,
            })
            .into_iter()
            .collect(),
        "command_execution" => {
            let tool_use_id = str_field(item, "id").unwrap_or_default();
            let content = str_field(item, "aggregated_output")
                .or_else(|| str_field(item, "output"))
                .unwrap_or_default();
            let exit_code = item.get("exit_code").and_then(Value::as_i64);
            let status = item.get("status").and_then(Value::as_str).unwrap_or("");
            let is_error = status.eq_ignore_ascii_case("failed")
                || status.eq_ignore_ascii_case("error")
                || exit_code.is_some_and(|code| code != 0);
            vec![EventPayload::ToolResult {
                tool_use_id,
                content,
                is_error,
            }]
        }
        "mcp_tool_call" => {
            let tool_use_id = str_field(item, "id").unwrap_or_default();
            let status = item.get("status").and_then(Value::as_str).unwrap_or("");
            let is_error = status.eq_ignore_ascii_case("failed")
                || status.eq_ignore_ascii_case("error")
                || item.get("error").is_some_and(|e| !e.is_null());
            let content = item
                .get("result")
                .or_else(|| item.get("error"))
                .map(value_to_text)
                .unwrap_or_default();
            vec![EventPayload::ToolResult {
                tool_use_id,
                content,
                is_error,
            }]
        }
        "file_change" => {
            let tool_use_id = str_field(item, "id").unwrap_or_default();
            let status = item.get("status").and_then(Value::as_str).unwrap_or("");
            let is_error = status.eq_ignore_ascii_case("failed")
                || status.eq_ignore_ascii_case("error")
                || item.get("error").is_some_and(|e| !e.is_null());
            let content = format_file_changes(item).unwrap_or_else(|| status.to_owned());
            vec![EventPayload::ToolResult {
                tool_use_id,
                content,
                is_error,
            }]
        }
        "web_search" => {
            let tool_use_id = str_field(item, "id").unwrap_or_default();
            let status = item.get("status").and_then(Value::as_str).unwrap_or("");
            let is_error = status.eq_ignore_ascii_case("failed")
                || status.eq_ignore_ascii_case("error")
                || item.get("error").is_some_and(|e| !e.is_null());
            let content = item
                .get("results")
                .or_else(|| item.get("output"))
                .or_else(|| item.get("error"))
                .map(value_to_text)
                .filter(|s| !s.is_empty())
                .or_else(|| str_field(item, "query").map(|q| format!("web_search: {q}")))
                .unwrap_or_default();
            vec![EventPayload::ToolResult {
                tool_use_id,
                content,
                is_error,
            }]
        }
        "todo_list" => codex_task_list(item).into_iter().collect(),
        _ => Vec::new(),
    }
}

fn format_file_changes(item: &Value) -> Option<String> {
    if let Some(changes) = item.get("changes").and_then(Value::as_array) {
        let lines: Vec<String> = changes
            .iter()
            .filter_map(|c| {
                let path = c.get("path").and_then(Value::as_str)?;
                let kind = c.get("kind").and_then(Value::as_str).unwrap_or("update");
                Some(format!("{kind}: {path}"))
            })
            .collect();
        if !lines.is_empty() {
            return Some(lines.join("\n"));
        }
    }
    str_field(item, "path").map(|p| {
        let kind = str_field(item, "kind").unwrap_or_else(|| "update".to_owned());
        format!("{kind}: {p}")
    })
}

fn parse_codex_turn_completed(val: &Value) -> Vec<EventPayload> {
    let usage = val.get("usage");
    let input_tokens = usage
        .and_then(|u| u.get("input_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output_tokens = usage
        .and_then(|u| u.get("output_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_read_tokens = usage
        .and_then(|u| {
            u.get("cached_input_tokens")
                .or_else(|| u.get("cache_read_input_tokens"))
        })
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let thinking_tokens = usage
        .and_then(|u| {
            u.get("reasoning_output_tokens")
                .or_else(|| u.get("thinking_tokens"))
        })
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let duration_ms = val.get("duration_ms").and_then(Value::as_u64).unwrap_or(0);
    let cost_usd = val
        .get("total_cost_usd")
        .or_else(|| val.get("cost_usd"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0);

    vec![EventPayload::TurnComplete {
        usage: TurnUsage {
            context: None,
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_creation_tokens: 0,
            thinking_tokens,
            cost_usd,
            duration_ms,
        },
        is_error: false,
        result_text: None,
    }]
}

fn parse_codex_error(val: &Value) -> Vec<EventPayload> {
    let message = str_field(val, "message")
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            val.get("error").and_then(|err| {
                err.as_str()
                    .map(str::to_owned)
                    .or_else(|| str_field(err, "message"))
            })
        })
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "codex turn failed".to_owned());

    vec![EventPayload::Error { message }]
}

fn value_to_text(val: &Value) -> String {
    match val {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Active multi-turn handle backed by `codex exec` / `codex exec resume`.
#[derive(Debug)]
pub struct CodexHandle {
    binary: String,
    config: LaunchConfig,
    thread_id: Arc<Mutex<Option<String>>>,
    native_id_sidecar: Option<PathBuf>,
    context_prepended: Arc<AtomicBool>,
    tx: Arc<Mutex<Option<mpsc::Sender<EventPayload>>>>,
    active_cancel: CancelSlot,
    shutdown_tx: watch::Sender<bool>,
    shutdown_rx: watch::Receiver<bool>,
}

impl Drop for CodexHandle {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
    }
}

#[async_trait]
impl EngineHandle for CodexHandle {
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

        let existing_thread_id = { self.thread_id.lock().await.clone() };
        let args = CodexEngineFactory::build_args(
            &self.config,
            existing_thread_id.as_deref(),
            attachments,
        );
        debug!(
            binary = %self.binary,
            cwd = %self.config.workspace_path.display(),
            ?args,
            "spawning codex turn"
        );

        let (spawned_binary, mut cmd) = if self.config.sandbox != SandboxMode::Off {
            let scoped = CodexEngineFactory::scoped_sandbox_env(&self.config)?;
            sandbox::build_container_command(&self.config, &self.binary, &args, &scoped)?
        } else {
            let mut cmd = Command::new(&self.binary);
            cmd.args(&args)
                .current_dir(&self.config.workspace_path)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);
            CodexEngineFactory::configure_env(&mut cmd, &self.config.auth_mode)?;
            if let Some(mcp) = read_hespa_mcp_config(self.config.mcp_config_path.as_deref())
                && let Some(token) = mcp.bearer_token
            {
                cmd.env(HESPA_MCP_TOKEN_ENV, token);
            }
            (self.binary.clone(), cmd)
        };

        let child =
            crate::util::spawn_with_busy_retry(&mut cmd).map_err(|source| EngineError::Spawn {
                binary: spawned_binary,
                source,
            })?;

        let mut prompt = build_prompt_with_attachments(text, attachments, false, false).await;
        if !self.context_prepended.swap(true, Ordering::AcqRel) {
            prompt =
                prepend_first_turn_context(prompt, self.config.append_system_prompt.as_deref());
        }

        run_turn_subprocess(
            child,
            prompt.into_bytes(),
            tx,
            Arc::clone(&self.thread_id),
            self.native_id_sidecar.clone(),
            Arc::clone(&self.active_cancel),
            self.shutdown_rx.clone(),
            "codex",
            parse_codex_jsonl_line,
        )
        .await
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
    use hespa_proto::{EngineKind, ReasoningEffort, SandboxMode};
    use std::path::PathBuf;

    fn sample_codex_config(permissions: PermissionMode) -> LaunchConfig {
        LaunchConfig {
            engine: EngineKind::Codex,
            engine_session_id: Uuid::new_v4(),
            resume: false,
            fork_from_session_id: None,
            workspace_path: PathBuf::from("/tmp/codex-ws"),
            model: Some("gpt-5-codex".to_owned()),
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions,
            mcp_config_path: None,
            append_system_prompt: None,
            sandbox: SandboxMode::Off,
            sandbox_image: None,
            sandbox_network_none: false,
            session_name: None,
        }
    }

    #[test]
    fn build_args_first_turn_and_resume_turn() {
        let cfg = sample_codex_config(PermissionMode::BypassPermissions);
        let img = vec![Attachment::Image {
            path: "/tmp/shot.png".to_owned(),
            media_type: "image/png".to_owned(),
        }];

        let first = CodexEngineFactory::build_args(&cfg, None, &img);
        assert_eq!(first[0], "exec");
        assert!(first.iter().any(|a| a == "--json"));
        assert!(first.iter().any(|a| a == "--skip-git-repo-check"));
        assert!(first.windows(2).any(|w| w == ["-C", "/tmp/codex-ws"]));
        assert!(first.windows(2).any(|w| w == ["--model", "gpt-5-codex"]));
        assert!(!first.iter().any(|a| a == "-c"));
        assert!(
            first
                .iter()
                .any(|a| a == "--dangerously-bypass-approvals-and-sandbox")
        );
        assert!(first.windows(2).any(|w| w == ["-i", "/tmp/shot.png"]));
        assert_eq!(first.last().map(String::as_str), Some("-"));

        let second = CodexEngineFactory::build_args(&cfg, Some("thread_abc123"), &img);
        assert_eq!(&second[0..3], &["exec", "resume", "--json"]);
        assert!(second.windows(2).any(|w| w == ["-i", "/tmp/shot.png"]));
        assert_eq!(
            &second[second.len() - 2..],
            &["thread_abc123".to_owned(), "-".to_owned()]
        );
    }

    #[test]
    fn build_args_emits_reasoning_effort_config_override() {
        let mut cfg = sample_codex_config(PermissionMode::Manual);
        cfg.effort = ReasoningEffort::High;

        let first = CodexEngineFactory::build_args(&cfg, None, &[]);
        assert!(
            first
                .windows(2)
                .any(|w| w == ["-c", "model_reasoning_effort=\"high\""])
        );

        let second = CodexEngineFactory::build_args(&cfg, Some("thread_abc123"), &[]);
        assert!(
            second
                .windows(2)
                .any(|w| w == ["-c", "model_reasoning_effort=\"high\""])
        );
    }

    #[test]
    fn parses_codex_jsonl_stream_events() {
        let (tid, evs) =
            parse_codex_jsonl_line(r#"{"type":"thread.started","thread_id":"0199a213-81c0"}"#);
        assert_eq!(tid.as_deref(), Some("0199a213-81c0"));
        assert!(matches!(evs.as_slice(), [EventPayload::SessionInit { .. }]));

        let (tid, evs) = parse_codex_jsonl_line(
            r#"{"type":"item.completed","item":{"id":"item_1","type":"reasoning","text":"Checking Cargo.toml"}}"#,
        );
        assert!(tid.is_none());
        assert!(matches!(
            evs.as_slice(),
            [EventPayload::AssistantThinking { text, .. }] if text == "Checking Cargo.toml"
        ));

        let (_, evs) = parse_codex_jsonl_line(
            r#"{"type":"item.started","item":{"id":"cmd_1","type":"command_execution","command":"cargo test"}}"#,
        );
        assert!(matches!(
            evs.as_slice(),
            [EventPayload::ToolCall { tool_use_id, tool_name, .. }]
                if tool_use_id == "cmd_1" && tool_name == "command_execution"
        ));

        let (_, evs) = parse_codex_jsonl_line(
            r#"{"type":"item.completed","item":{"id":"cmd_1","type":"command_execution","aggregated_output":"ok","exit_code":0,"status":"completed"}}"#,
        );
        assert!(matches!(
            evs.as_slice(),
            [EventPayload::ToolResult { tool_use_id, content, is_error: false }]
                if tool_use_id == "cmd_1" && content == "ok"
        ));

        let (_, evs) = parse_codex_jsonl_line(
            r#"{"type":"item.completed","item":{"id":"msg_1","type":"agent_message","text":"All tests pass."}}"#,
        );
        assert!(matches!(
            evs.as_slice(),
            [EventPayload::AssistantText { text, .. }] if text == "All tests pass."
        ));

        let (_, evs) = parse_codex_jsonl_line(
            r#"{"type":"turn.completed","usage":{"input_tokens":120,"cached_input_tokens":40,"output_tokens":35}}"#,
        );
        assert!(matches!(
            evs.as_slice(),
            [EventPayload::TurnComplete { usage, is_error: false, .. }]
                if usage.input_tokens == 120
                    && usage.cache_read_tokens == 40
                    && usage.output_tokens == 35
        ));

        let (_, evs) = parse_codex_jsonl_line(
            r#"{"type":"turn.failed","error":{"message":"rate limit exceeded"}}"#,
        );
        assert!(matches!(
            evs.as_slice(),
            [EventPayload::Error { message }] if message == "rate limit exceeded"
        ));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn dropping_codex_handle_terminates_in_flight_turn_subprocess() {
        use std::os::unix::fs::PermissionsExt;
        use std::time::Duration;

        let tmp = tempfile::tempdir().unwrap();
        let pid_file = tmp.path().join("codex.pid");
        let fake_codex = tmp.path().join("fake-codex-slow");
        std::fs::write(
            &fake_codex,
            format!(
                "#!/bin/sh\necho $$ > {}\necho '{{\"type\":\"thread.started\",\"thread_id\":\"tid_drop\"}}'\nexec sleep 30\n",
                pid_file.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake_codex, std::fs::Permissions::from_mode(0o755)).unwrap();

        let factory = CodexEngineFactory::new(fake_codex.to_string_lossy());
        let mut cfg = sample_codex_config(PermissionMode::Manual);
        cfg.workspace_path = tmp.path().to_path_buf();
        let (handle, mut rx) = factory.spawn(cfg).await.unwrap();
        handle
            .send_user_message(Uuid::new_v4(), "hi")
            .await
            .unwrap();

        // Wait until the subprocess emits thread.started so we know it is running.
        let started = tokio::time::timeout(Duration::from_secs(3), rx.recv())
            .await
            .ok()
            .flatten();
        assert!(matches!(started, Some(EventPayload::SessionInit { .. })));

        let pid: i32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();

        // Dropping the handle (without calling stop()) must kill the in-flight subprocess.
        drop(handle);

        let mut exited = false;
        for _ in 0..30 {
            let alive = std::process::Command::new("kill")
                .args(["-0", &pid.to_string()])
                .status()
                .is_ok_and(|s| s.success());
            if !alive {
                exited = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            exited,
            "expected codex subprocess {pid} to exit on handle drop"
        );
    }

    #[test]
    fn build_args_clamps_max_reasoning_effort_and_wires_hespa_mcp() {
        let tmp = tempfile::tempdir().unwrap();
        let mcp_path = tmp.path().join("mcp-123.json");
        std::fs::write(
            &mcp_path,
            r#"{
  "mcpServers": {
    "hespa": {
      "type": "http",
      "url": "http://127.0.0.1:7420/mcp",
      "headers": {
        "Authorization": "Bearer tok_secret"
      }
    }
  }
}"#,
        )
        .unwrap();

        let mut cfg = sample_codex_config(PermissionMode::Manual);
        cfg.effort = ReasoningEffort::Max;
        cfg.mcp_config_path = Some(mcp_path);

        let args = CodexEngineFactory::build_args(&cfg, None, &[]);
        assert!(
            args.windows(2)
                .any(|w| w == ["-c", "model_reasoning_effort=\"high\""]),
            "expected Max effort to clamp to high, got {args:?}"
        );
        assert!(
            !args.iter().any(|a| a.contains("\"max\"")),
            "Codex CLI must never receive unsupported max effort"
        );
        assert!(
            args.windows(2)
                .any(|w| w == ["-c", "mcp_servers.hespa.url=\"http://127.0.0.1:7420/mcp\""])
        );
        assert!(args.windows(2).any(|w| w
            == [
                "-c",
                "mcp_servers.hespa.bearer_token_env_var=\"HESPA_MCP_TOKEN\""
            ]));
        assert!(
            !args.iter().any(|a| a.contains("tok_secret")),
            "bearer token must never be passed on CLI argv"
        );
    }

    #[test]
    fn parses_file_change_web_search_todo_list_and_streaming_deltas() {
        let (_, fc_start) = parse_codex_jsonl_line(
            r#"{"type":"item.started","item":{"id":"fc_1","type":"file_change","changes":[{"path":"src/lib.rs","kind":"update"}]}}"#,
        );
        assert!(matches!(
            fc_start.as_slice(),
            [EventPayload::ToolCall { tool_use_id, tool_name, .. }]
                if tool_use_id == "fc_1" && tool_name == "file_change"
        ));

        let (_, fc_done) = parse_codex_jsonl_line(
            r#"{"type":"item.completed","item":{"id":"fc_1","type":"file_change","changes":[{"path":"src/lib.rs","kind":"update"}],"status":"completed"}}"#,
        );
        assert!(matches!(
            fc_done.as_slice(),
            [EventPayload::ToolResult { tool_use_id, content, is_error: false }]
                if tool_use_id == "fc_1" && content == "update: src/lib.rs"
        ));

        let (_, ws_start) = parse_codex_jsonl_line(
            r#"{"type":"item.started","item":{"id":"ws_1","type":"web_search","query":"codex mcp"}}"#,
        );
        assert!(matches!(
            ws_start.as_slice(),
            [EventPayload::ToolCall { tool_use_id, tool_name, .. }]
                if tool_use_id == "ws_1" && tool_name == "web_search"
        ));

        let (_, ws_done) = parse_codex_jsonl_line(
            r#"{"type":"item.completed","item":{"id":"ws_1","type":"web_search","query":"codex mcp","status":"completed"}}"#,
        );
        assert!(matches!(
            ws_done.as_slice(),
            [EventPayload::ToolResult { tool_use_id, content, is_error: false }]
                if tool_use_id == "ws_1" && content.contains("codex mcp")
        ));

        let (_, td_start) = parse_codex_jsonl_line(
            r#"{"type":"item.started","item":{"id":"td_1","type":"todo_list","items":[{"text":"Add tests","completed":false}]}}"#,
        );
        assert!(matches!(
            td_start.as_slice(),
            [EventPayload::TaskListUpdated { items }]
                if items.len() == 1 && items[0].content == "Add tests"
                    && items[0].status == TaskListStatus::Pending
        ));

        let (_, td_update) = parse_codex_jsonl_line(
            r#"{"type":"item.updated","item":{"id":"td_1","type":"todo_list","items":[{"text":"Add tests","status":"in_progress"},{"text":"Ship","completed":false}]}}"#,
        );
        assert!(matches!(
            td_update.as_slice(),
            [EventPayload::TaskListUpdated { items }]
                if items[0].status == TaskListStatus::InProgress && items.len() == 2
        ));

        let (_, td_done) = parse_codex_jsonl_line(
            r#"{"type":"item.completed","item":{"id":"td_1","type":"todo_list","items":[{"text":"Add tests","completed":true},{"text":"Ship","completed":false}],"status":"completed"}}"#,
        );
        assert_eq!(
            td_done,
            vec![EventPayload::TaskListUpdated {
                items: vec![
                    TaskListItem {
                        content: "Add tests".to_owned(),
                        status: TaskListStatus::Completed,
                        active_form: None,
                    },
                    TaskListItem {
                        content: "Ship".to_owned(),
                        status: TaskListStatus::Pending,
                        active_form: None,
                    },
                ],
            }]
        );

        let (_, text_delta) =
            parse_codex_jsonl_line(r#"{"type":"item.agentMessage.delta","delta":"Hello "}"#);
        assert!(matches!(
            text_delta.as_slice(),
            [EventPayload::TextDelta { text }] if text == "Hello "
        ));

        let (_, think_delta) =
            parse_codex_jsonl_line(r#"{"type":"item.reasoning.delta","delta":"Checking..."}"#);
        assert!(matches!(
            think_delta.as_slice(),
            [EventPayload::ThinkingDelta { text }] if text == "Checking..."
        ));

        let (_, item_delta) = parse_codex_jsonl_line(
            r#"{"type":"item.delta","item_type":"agent_message","delta":"world"}"#,
        );
        assert!(matches!(
            item_delta.as_slice(),
            [EventPayload::TextDelta { text }] if text == "world"
        ));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn codex_persists_thread_id_across_restart_and_prepends_context_once() {
        use std::os::unix::fs::PermissionsExt;
        use std::time::Duration;

        let tmp = tempfile::tempdir().unwrap();
        let mcp_path = tmp.path().join("mcp-sess.json");
        std::fs::write(
            &mcp_path,
            r#"{"mcpServers":{"hespa":{"type":"http","url":"http://127.0.0.1:7420/mcp","headers":{"Authorization":"Bearer tok_99"}}}}"#,
        )
        .unwrap();

        let args_log = tmp.path().join("args.log");
        let stdin_log = tmp.path().join("stdin.log");
        let token_log = tmp.path().join("token.log");
        let fake_codex = tmp.path().join("fake-codex-resume");
        std::fs::write(
            &fake_codex,
            format!(
                r#"#!/bin/sh
echo "$@" >> "{args}"
echo "$HESPA_MCP_TOKEN" >> "{tok}"
cat >> "{stdin}"
echo "---TURN---" >> "{stdin}"
echo '{{"type":"thread.started","thread_id":"codex_thread_persist_42"}}'
echo '{{"type":"item.completed","item":{{"id":"m1","type":"agent_message","text":"ok"}}}}'
echo '{{"type":"turn.completed","usage":{{"input_tokens":5,"output_tokens":2}}}}'
"#,
                args = args_log.display(),
                tok = token_log.display(),
                stdin = stdin_log.display(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake_codex, std::fs::Permissions::from_mode(0o755)).unwrap();

        let factory = CodexEngineFactory::new(fake_codex.to_string_lossy());
        let engine_session_id = Uuid::new_v4();
        let mut cfg1 = sample_codex_config(PermissionMode::Manual);
        cfg1.engine_session_id = engine_session_id;
        cfg1.workspace_path = tmp.path().to_path_buf();
        cfg1.mcp_config_path = Some(mcp_path.clone());
        cfg1.append_system_prompt = Some("Persona note for Codex.".to_owned());

        let (h1, mut rx1) = factory.spawn(cfg1.clone()).await.unwrap();
        h1.send_user_message(Uuid::new_v4(), "turn one")
            .await
            .unwrap();
        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(3), rx1.recv()).await {
            if matches!(ev, EventPayload::TurnComplete { .. }) {
                break;
            }
        }
        h1.stop().await.unwrap();

        // Simulate daemon restart: spawn a fresh handle with `resume = true`.
        let mut cfg2 = cfg1;
        cfg2.resume = true;
        let (h2, mut rx2) = factory.spawn(cfg2).await.unwrap();
        h2.send_user_message(Uuid::new_v4(), "turn two")
            .await
            .unwrap();
        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(3), rx2.recv()).await {
            if matches!(ev, EventPayload::TurnComplete { .. }) {
                break;
            }
        }
        h2.stop().await.unwrap();

        let logged_args = std::fs::read_to_string(&args_log).unwrap();
        let lines: Vec<&str> = logged_args.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("exec --json"));
        assert!(lines[1].starts_with("exec resume --json"));
        assert!(lines[1].contains("codex_thread_persist_42"));

        let logged_tokens = std::fs::read_to_string(&token_log).unwrap();
        assert!(logged_tokens.lines().all(|l| l == "tok_99"));

        let logged_stdin = std::fs::read_to_string(&stdin_log).unwrap();
        let turns: Vec<&str> = logged_stdin.split("---TURN---").collect();
        assert!(turns[0].contains("<hespa_context>\nPersona note for Codex.\n</hespa_context>"));
        assert!(turns[0].contains("turn one"));
        assert!(!turns[1].contains("<hespa_context>"));
        assert!(turns[1].contains("turn two"));
    }

    #[test]
    fn load_codex_models_from_file_filters_hidden_sorts_by_priority_and_deduplicates() {
        let tmp = tempfile::tempdir().unwrap();
        let cache_path = tmp.path().join("models_cache.json");
        std::fs::write(
            &cache_path,
            r#"{
  "models": [
    {"slug": "gpt-hidden", "display_name": "Hidden Model", "visibility": "hide", "priority": 1},
    {"slug": "gpt-second", "display_name": "GPT Second", "visibility": "list", "priority": 20},
    {"slug": "gpt-first", "display_name": "GPT First", "visibility": "list", "priority": 5},
    {"slug": "gpt-no-display", "priority": 10},
    {"slug": "gpt-first", "display_name": "Duplicate Should Drop", "visibility": "list", "priority": 15},
    {"slug": "gpt-no-priority", "display_name": "No Priority"}
  ]
}"#,
        )
        .unwrap();

        let models = load_codex_models_from_file(&cache_path);
        assert_eq!(
            models,
            vec![
                EngineModelInfo {
                    id: "gpt-first".to_owned(),
                    display_name: "GPT First".to_owned(),
                },
                EngineModelInfo {
                    id: "gpt-no-display".to_owned(),
                    display_name: "gpt-no-display".to_owned(),
                },
                EngineModelInfo {
                    id: "gpt-second".to_owned(),
                    display_name: "GPT Second".to_owned(),
                },
                EngineModelInfo {
                    id: "gpt-no-priority".to_owned(),
                    display_name: "No Priority".to_owned(),
                },
            ]
        );

        // Missing file degrades cleanly to empty vec.
        assert!(load_codex_models_from_file(&tmp.path().join("missing.json")).is_empty());
    }
}
