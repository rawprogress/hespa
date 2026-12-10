//! Official, untouched Gemini CLI adapter (`gemini -p --output-format stream-json`).
//!
//! Spawns the official `gemini` binary inside the bot workspace, streams
//! structured JSONL events, captures the native Gemini `session_id` from
//! `init`, and passes `--resume <id>` on subsequent turns.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use hespa_proto::{
    Attachment, AuthMode, EngineKind, EngineModelInfo, EventPayload, PermissionBehavior,
    PermissionMode, SandboxMode, TurnUsage,
};
use serde_json::{Map, Value, json};
use tokio::process::Command;
use tokio::sync::{Mutex, mpsc, watch};
use tracing::{debug, warn};
use uuid::Uuid;

use crate::acp::MCP_TOKEN_ENV;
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

/// Factory spawning the official `gemini` CLI binary.
#[derive(Debug, Clone)]
pub struct GeminiEngineFactory {
    pub binary: String,
}

impl Default for GeminiEngineFactory {
    fn default() -> Self {
        Self {
            binary: "gemini".to_owned(),
        }
    }
}

impl GeminiEngineFactory {
    pub fn new(binary: impl Into<String>) -> Self {
        Self {
            binary: binary.into(),
        }
    }

    /// Builds the exact argument list for an untouched Gemini CLI headless turn:
    /// `gemini -p --output-format stream-json [--model <m>] [--resume <id>] [--yolo]`
    pub fn build_args(config: &LaunchConfig, resume_session_id: Option<&str>) -> Vec<String> {
        let mut args = vec![
            "-p".to_owned(),
            "--output-format".to_owned(),
            "stream-json".to_owned(),
        ];

        if let Some(model) = &config.model
            && !model.trim().is_empty()
        {
            args.push("--model".to_owned());
            args.push(model.clone());
        }

        if let Some(sid) = resume_session_id.map(str::trim).filter(|s| !s.is_empty()) {
            args.push("--resume".to_owned());
            args.push(sid.to_owned());
        } else if config.resume {
            args.push("--resume".to_owned());
            args.push(config.engine_session_id.to_string());
        }

        if config.permissions == PermissionMode::BypassPermissions {
            args.push("--yolo".to_owned());
        }

        args
    }

    /// Applies strict environment hygiene to the child `Command` according to `AuthMode`.
    fn configure_env(cmd: &mut Command, auth_mode: &AuthMode) -> Result<(), EngineError> {
        crate::env::apply_filtered_env(cmd, EnvProfile::Engine(EngineKind::Gemini));
        configure_loopback_no_proxy(cmd);
        configure_auth_env(
            cmd,
            auth_mode,
            "GEMINI_API_KEY",
            &["GOOGLE_API_KEY"],
            "GOOGLE_GEMINI_BASE_URL",
        )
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
            "GEMINI_API_KEY",
            "GOOGLE_GEMINI_BASE_URL",
        )?);
        Ok(env)
    }

    async fn read_version(&self) -> Result<String, EngineError> {
        read_binary_version(&self.binary, EngineKind::Gemini).await
    }
}

/// `HESPA_MCP_BEARER_TOKEN=<token>` for the session's `gemini` process, which the
/// `.gemini/settings.json` entry written by [`sync_gemini_mcp_settings`] references.
fn mcp_token_env(mcp_config_path: Option<&Path>) -> Vec<(String, String)> {
    read_hespa_mcp_config(mcp_config_path)
        .and_then(|m| m.bearer_token)
        .map(|t| vec![(MCP_TOKEN_ENV.to_owned(), t)])
        .unwrap_or_default()
}

/// Non-destructively merges Hespa's loopback MCP server entry (`"hespa"`) into
/// `<workspace>/.gemini/settings.json` while preserving all existing user settings
/// and third-party `mcpServers` entries.
///
/// The entry never contains the session's Bearer token: its `Authorization` header
/// references `${HESPA_MCP_BEARER_TOKEN}`, which Gemini CLI expands from the environment
/// of each `gemini` process ([`MCP_TOKEN_ENV`]). The shared file is therefore identical
/// for every session (no cross-session token race) and no secret lands in the repository.
///
/// Returns `Ok(None)` when `mcp_config_path` is absent or does not contain a `"hespa"`
/// server entry. Never clobbers malformed or non-object existing `settings.json` files.
pub fn sync_gemini_mcp_settings(
    workspace_path: &Path,
    mcp_config_path: Option<&Path>,
) -> std::io::Result<Option<PathBuf>> {
    let Some(mcp) = read_hespa_mcp_config(mcp_config_path) else {
        return Ok(None);
    };

    let gemini_dir = workspace_path.join(".gemini");
    std::fs::create_dir_all(&gemini_dir)?;
    let settings_path = gemini_dir.join("settings.json");

    let mut root: Map<String, Value> = if settings_path.exists() {
        let raw = std::fs::read_to_string(&settings_path)?;
        if raw.trim().is_empty() {
            Map::new()
        } else {
            let parsed: Value = serde_json::from_str(&raw).map_err(|err| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!(
                        "refusing to overwrite malformed {}: {err}",
                        settings_path.display()
                    ),
                )
            })?;
            match parsed {
                Value::Object(obj) => obj,
                _ => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!(
                            "refusing to overwrite non-object {}",
                            settings_path.display()
                        ),
                    ));
                }
            }
        }
    } else {
        Map::new()
    };

    let mut servers: Map<String, Value> = match root.remove("mcpServers") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(obj)) => obj,
        Some(_) => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!(
                    "existing {} `mcpServers` field must be a JSON object",
                    settings_path.display()
                ),
            ));
        }
    };

    let mut hespa_entry = Map::new();
    hespa_entry.insert("httpUrl".to_owned(), Value::String(mcp.url));
    if mcp.bearer_token.is_some() {
        hespa_entry.insert(
            "headers".to_owned(),
            json!({ "Authorization": format!("Bearer ${{{MCP_TOKEN_ENV}}}") }),
        );
    }
    let desired = Value::Object(hespa_entry.clone());
    if servers.get("hespa") == Some(&desired) {
        // Already up to date: avoid rewriting a shared file on every turn.
        return Ok(Some(settings_path));
    }
    servers.insert("hespa".to_owned(), Value::Object(hespa_entry));
    root.insert("mcpServers".to_owned(), Value::Object(servers));

    let serialized =
        serde_json::to_string_pretty(&Value::Object(root)).map_err(std::io::Error::other)?;
    let tmp_path = gemini_dir.join(format!(".settings-{}.json.tmp", Uuid::new_v4()));

    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut file = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&tmp_path)?;
        file.write_all(serialized.as_bytes())?;
        file.write_all(b"\n")?;
        if mcp.bearer_token.is_some() {
            let _ = std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o600));
        }
    }
    #[cfg(not(unix))]
    {
        let mut file = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&tmp_path)?;
        file.write_all(serialized.as_bytes())?;
        file.write_all(b"\n")?;
    }

    std::fs::rename(&tmp_path, &settings_path)?;
    Ok(Some(settings_path))
}

#[async_trait]
impl EngineFactory for GeminiEngineFactory {
    async fn spawn(
        &self,
        config: LaunchConfig,
    ) -> Result<(Box<dyn EngineHandle>, mpsc::Receiver<EventPayload>), EngineError> {
        // Fail closed immediately if container sandboxing is configured and runtime is missing.
        sandbox::ensure_runtime_available(config.sandbox)?;

        if config.workspace_path.is_dir()
            && let Err(err) =
                sync_gemini_mcp_settings(&config.workspace_path, config.mcp_config_path.as_deref())
        {
            warn!(
                workspace = %config.workspace_path.display(),
                error = %err,
                "failed merging Hespa loopback MCP server into .gemini/settings.json"
            );
        }

        let (tx, rx) = mpsc::channel::<EventPayload>(256);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let native_id_sidecar = native_session_sidecar_path(&config);
        let initial_session_id = if config.resume {
            load_native_session_id(native_id_sidecar.as_deref())
        } else {
            None
        };
        let context_prepended = Arc::new(AtomicBool::new(initial_session_id.is_some()));
        let handle = GeminiHandle {
            binary: self.binary.clone(),
            config,
            session_id: Arc::new(Mutex::new(initial_session_id)),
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

        let gemini_key = std::env::var("GEMINI_API_KEY").ok();
        let google_key = std::env::var("GOOGLE_API_KEY").ok();
        let gemini_dir = gemini_home_dir();
        let (logged_in, auth_method) = detect_gemini_auth(
            gemini_dir.as_deref(),
            gemini_key.as_deref(),
            google_key.as_deref(),
        );

        Ok(EngineHealth {
            binary_path: self.binary.clone(),
            version,
            logged_in,
            auth_method,
            subscription_type: None,
        })
    }

    async fn list_models(&self) -> Vec<EngineModelInfo> {
        let Some(path) = resolve_gemini_settings_path() else {
            return Vec::new();
        };
        load_gemini_models_from_settings(&path)
    }
}

fn gemini_home_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("GEMINI_CLI_HOME")
        && !dir.is_empty()
    {
        return Some(PathBuf::from(dir).join(".gemini"));
    }
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".gemini"))
}

fn resolve_gemini_settings_path() -> Option<PathBuf> {
    gemini_home_dir().map(|dir| dir.join("settings.json"))
}

/// Inspects Gemini CLI's `settings.json` for a configured model (`model` string
/// or `model.name` object field), returning an empty `Vec` when none is set.
pub fn load_gemini_models_from_settings(path: &Path) -> Vec<EngineModelInfo> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    let configured = match val.get("model") {
        Some(Value::String(s)) => Some(s.as_str()),
        Some(Value::Object(obj)) => obj.get("name").and_then(Value::as_str),
        _ => None,
    };
    let Some(id) = configured.map(str::trim).filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    vec![EngineModelInfo {
        id: id.to_owned(),
        display_name: id.to_owned(),
    }]
}

fn has_valid_oauth_creds(gemini_dir: &Path) -> bool {
    let path = gemini_dir.join("oauth_creds.json");
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return false;
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return false;
    };
    val.as_object().is_some_and(|obj| {
        ["access_token", "refresh_token", "id_token"]
            .iter()
            .any(|k| {
                obj.get(*k)
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.trim().is_empty())
            })
    })
}

fn detect_gemini_auth(
    gemini_dir: Option<&Path>,
    gemini_api_key: Option<&str>,
    google_api_key: Option<&str>,
) -> (bool, Option<String>) {
    if gemini_dir.is_some_and(has_valid_oauth_creds) {
        return (true, Some("google_oauth".to_owned()));
    }
    let has_api_key = gemini_api_key.is_some_and(|v| !v.trim().is_empty())
        || google_api_key.is_some_and(|v| !v.trim().is_empty());
    if has_api_key {
        return (true, Some("api_key".to_owned()));
    }
    (false, None)
}

/// Pure, deterministic parser for a single JSONL line from
/// `gemini -p --output-format stream-json`.
///
/// Handles `init`, `message` (assistant delta & final), `tool_use`,
/// `tool_result`, `result`, and `error`. Unknown or malformed lines degrade
/// safely to an empty `Vec`.
pub fn parse_gemini_jsonl_line(line: &str) -> Vec<EventPayload> {
    parse_gemini_jsonl_line_with_session(line).1
}

fn parse_gemini_jsonl_line_with_session(line: &str) -> (Option<String>, Vec<EventPayload>) {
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
        "init" => {
            let session_id = str_field(&val, "session_id").filter(|s| !s.trim().is_empty());
            let model = str_field(&val, "model").unwrap_or_else(|| "gemini".to_owned());
            let version = str_field(&val, "version").unwrap_or_else(|| "gemini-cli".to_owned());
            let permission_mode = str_field(&val, "permission_mode").unwrap_or_default();
            let api_key_source = str_field(&val, "auth_type").unwrap_or_default();
            let tools = extract_string_array(val.get("tools"));
            let mcp_servers = extract_string_array(val.get("mcp_servers"));
            (
                session_id,
                vec![EventPayload::SessionInit {
                    model,
                    claude_code_version: version,
                    permission_mode,
                    api_key_source,
                    tools,
                    mcp_servers,
                    slash_commands: Vec::new(),
                }],
            )
        }
        "message" => (None, parse_gemini_message(&val)),
        "tool_use" => (None, parse_gemini_tool_use(&val)),
        "tool_result" => (None, parse_gemini_tool_result(&val)),
        "result" => (None, parse_gemini_result(&val)),
        "error" => (None, parse_gemini_error(&val)),
        _ => (None, Vec::new()),
    }
}

fn parse_gemini_message(val: &Value) -> Vec<EventPayload> {
    let role = val
        .get("role")
        .and_then(Value::as_str)
        .unwrap_or("assistant");
    if role.eq_ignore_ascii_case("user") || role.eq_ignore_ascii_case("system") {
        return Vec::new();
    }

    let text = extract_text_content(val.get("content").or_else(|| val.get("text")));
    if text.is_empty() {
        return Vec::new();
    }

    let is_delta = val.get("delta").and_then(Value::as_bool).unwrap_or(false);
    if is_delta {
        vec![EventPayload::TextDelta { text }]
    } else {
        vec![EventPayload::AssistantText {
            text,
            thinking_duration_ms: None,
        }]
    }
}

fn parse_gemini_tool_use(val: &Value) -> Vec<EventPayload> {
    let tool_use_id = str_field(val, "tool_id")
        .or_else(|| str_field(val, "id"))
        .or_else(|| str_field(val, "tool_use_id"))
        .unwrap_or_default();
    let tool_name = str_field(val, "tool_name")
        .or_else(|| str_field(val, "name"))
        .unwrap_or_else(|| "unknown".to_owned());
    let input = val
        .get("parameters")
        .or_else(|| val.get("input"))
        .or_else(|| val.get("args"))
        .cloned()
        .unwrap_or(Value::Null);

    vec![EventPayload::ToolCall {
        tool_use_id,
        tool_name,
        input,
    }]
}

fn parse_gemini_tool_result(val: &Value) -> Vec<EventPayload> {
    let tool_use_id = str_field(val, "tool_id")
        .or_else(|| str_field(val, "id"))
        .or_else(|| str_field(val, "tool_use_id"))
        .unwrap_or_default();
    let status = val.get("status").and_then(Value::as_str).unwrap_or("");
    let is_error = val
        .get("is_error")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || status.eq_ignore_ascii_case("error")
        || status.eq_ignore_ascii_case("failed");
    let content = extract_text_content(
        val.get("output")
            .or_else(|| val.get("content"))
            .or_else(|| val.get("result"))
            .or_else(|| val.get("error")),
    );

    vec![EventPayload::ToolResult {
        tool_use_id,
        content,
        is_error,
    }]
}

fn parse_gemini_result(val: &Value) -> Vec<EventPayload> {
    let status = val
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("success");
    let is_error = val
        .get("is_error")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || status.eq_ignore_ascii_case("error")
        || status.eq_ignore_ascii_case("failed");

    let stats = val.get("stats").or_else(|| val.get("usage"));
    let input_tokens = stats
        .and_then(|s| s.get("input_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output_tokens = stats
        .and_then(|s| s.get("output_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_read_tokens = stats
        .and_then(|s| {
            s.get("cached")
                .or_else(|| s.get("cached_tokens"))
                .or_else(|| s.get("cache_read_input_tokens"))
        })
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let thinking_tokens = stats
        .and_then(|s| s.get("thinking_tokens").or_else(|| s.get("thought_tokens")))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let duration_ms = stats
        .and_then(|s| s.get("duration_ms"))
        .or_else(|| val.get("duration_ms"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cost_usd = stats
        .and_then(|s| s.get("cost_usd"))
        .or_else(|| val.get("cost_usd"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0);

    let result_text = str_field(val, "response")
        .or_else(|| str_field(val, "result"))
        .or_else(|| {
            val.get("error").and_then(|e| {
                e.as_str()
                    .map(str::to_owned)
                    .or_else(|| str_field(e, "message"))
            })
        })
        .filter(|s| !s.trim().is_empty());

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
        is_error,
        result_text,
    }]
}

fn parse_gemini_error(val: &Value) -> Vec<EventPayload> {
    let message = str_field(val, "message")
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            val.get("error").and_then(|e| {
                e.as_str()
                    .map(str::to_owned)
                    .or_else(|| str_field(e, "message"))
            })
        })
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "gemini error".to_owned());

    vec![EventPayload::Error { message }]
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

/// Active multi-turn handle backed by `gemini -p --output-format stream-json`.
#[derive(Debug)]
pub struct GeminiHandle {
    binary: String,
    config: LaunchConfig,
    session_id: Arc<Mutex<Option<String>>>,
    native_id_sidecar: Option<PathBuf>,
    context_prepended: Arc<AtomicBool>,
    tx: Arc<Mutex<Option<mpsc::Sender<EventPayload>>>>,
    active_cancel: CancelSlot,
    shutdown_tx: watch::Sender<bool>,
    shutdown_rx: watch::Receiver<bool>,
}

impl Drop for GeminiHandle {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
    }
}

#[async_trait]
impl EngineHandle for GeminiHandle {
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

        let existing_sid = { self.session_id.lock().await.clone() };
        let args = GeminiEngineFactory::build_args(&self.config, existing_sid.as_deref());
        debug!(
            binary = %self.binary,
            cwd = %self.config.workspace_path.display(),
            ?args,
            "spawning gemini turn"
        );

        if self.config.workspace_path.is_dir()
            && let Err(err) = sync_gemini_mcp_settings(
                &self.config.workspace_path,
                self.config.mcp_config_path.as_deref(),
            )
        {
            warn!(
                workspace = %self.config.workspace_path.display(),
                error = %err,
                "failed merging Hespa loopback MCP server into .gemini/settings.json"
            );
        }

        let token_env = mcp_token_env(self.config.mcp_config_path.as_deref());
        let (spawned_binary, mut cmd) = if self.config.sandbox != SandboxMode::Off {
            let mut scoped = GeminiEngineFactory::scoped_sandbox_env(&self.config)?;
            scoped.extend(token_env);
            sandbox::build_container_command(&self.config, &self.binary, &args, &scoped)?
        } else {
            let mut cmd = Command::new(&self.binary);
            cmd.args(&args)
                .current_dir(&self.config.workspace_path)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);
            GeminiEngineFactory::configure_env(&mut cmd, &self.config.auth_mode)?;
            cmd.envs(self.config.extra_env.iter().map(|(k, v)| (k, v)));
            for (key, value) in token_env {
                cmd.env(key, value);
            }
            (self.binary.clone(), cmd)
        };

        let child =
            crate::util::spawn_with_busy_retry(&mut cmd).map_err(|source| EngineError::Spawn {
                binary: spawned_binary,
                source,
            })?;

        // Build prompt body (referencing attached local paths + inline UTF-8 file previews).
        let mut prompt = build_prompt_with_attachments(text, attachments, true, true).await;
        if !self.context_prepended.swap(true, Ordering::AcqRel) {
            prompt =
                prepend_first_turn_context(prompt, self.config.append_system_prompt.as_deref());
        }

        run_turn_subprocess(
            child,
            prompt.into_bytes(),
            tx,
            Arc::clone(&self.session_id),
            self.native_id_sidecar.clone(),
            Arc::clone(&self.active_cancel),
            self.shutdown_rx.clone(),
            "gemini",
            parse_gemini_jsonl_line_with_session,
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

    fn sample_gemini_config(resume: bool, permissions: PermissionMode) -> LaunchConfig {
        LaunchConfig {
            acp: None,
            extra_env: Vec::new(),
            engine: EngineKind::Gemini,
            engine_session_id: Uuid::new_v4(),
            resume,
            fork_from_session_id: None,
            workspace_path: PathBuf::from("/tmp/gemini-ws"),
            model: Some("gemini-2.5-pro".to_owned()),
            effort: ReasoningEffort::Default,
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
    fn build_args_supports_model_resume_and_yolo() {
        let cfg = sample_gemini_config(false, PermissionMode::BypassPermissions);
        let first = GeminiEngineFactory::build_args(&cfg, None);
        assert_eq!(&first[0..3], &["-p", "--output-format", "stream-json"]);
        assert!(first.windows(2).any(|w| w == ["--model", "gemini-2.5-pro"]));
        assert!(first.iter().any(|a| a == "--yolo"));
        assert!(!first.iter().any(|a| a == "--resume"));

        let resumed = GeminiEngineFactory::build_args(&cfg, Some("gem_sess_42"));
        assert!(resumed.windows(2).any(|w| w == ["--resume", "gem_sess_42"]));

        let manual = sample_gemini_config(true, PermissionMode::Manual);
        let manual_args = GeminiEngineFactory::build_args(&manual, None);
        assert!(!manual_args.iter().any(|a| a == "--yolo"));
        assert!(
            manual_args
                .windows(2)
                .any(|w| w == ["--resume", &manual.engine_session_id.to_string()])
        );
    }

    #[test]
    fn parses_gemini_stream_json_events() {
        let init = parse_gemini_jsonl_line(
            r#"{"type":"init","session_id":"gem_1","model":"gemini-2.5-pro"}"#,
        );
        assert!(matches!(
            init.as_slice(),
            [EventPayload::SessionInit { model, .. }] if model == "gemini-2.5-pro"
        ));

        // User echoes are ignored.
        assert!(
            parse_gemini_jsonl_line(r#"{"type":"message","role":"user","content":"hi"}"#)
                .is_empty()
        );

        let delta = parse_gemini_jsonl_line(
            r#"{"type":"message","role":"assistant","content":"Hel","delta":true}"#,
        );
        assert!(matches!(
            delta.as_slice(),
            [EventPayload::TextDelta { text }] if text == "Hel"
        ));

        let final_msg = parse_gemini_jsonl_line(
            r#"{"type":"message","role":"assistant","content":"Hello world"}"#,
        );
        assert!(matches!(
            final_msg.as_slice(),
            [EventPayload::AssistantText { text, .. }] if text == "Hello world"
        ));

        let tool_use = parse_gemini_jsonl_line(
            r#"{"type":"tool_use","tool_id":"call_1","tool_name":"read_file","parameters":{"path":"README.md"}}"#,
        );
        assert!(matches!(
            tool_use.as_slice(),
            [EventPayload::ToolCall { tool_use_id, tool_name, .. }]
                if tool_use_id == "call_1" && tool_name == "read_file"
        ));

        let tool_res = parse_gemini_jsonl_line(
            r##"{"type":"tool_result","tool_id":"call_1","status":"success","output":"# Hespa"}"##,
        );
        assert!(matches!(
            tool_res.as_slice(),
            [EventPayload::ToolResult { tool_use_id, content, is_error: false }]
                if tool_use_id == "call_1" && content == "# Hespa"
        ));

        let result = parse_gemini_jsonl_line(
            r#"{"type":"result","status":"success","stats":{"input_tokens":80,"output_tokens":20,"cached":15,"duration_ms":650}}"#,
        );
        assert!(matches!(
            result.as_slice(),
            [EventPayload::TurnComplete { usage, is_error: false, .. }]
                if usage.input_tokens == 80
                    && usage.output_tokens == 20
                    && usage.cache_read_tokens == 15
                    && usage.duration_ms == 650
        ));
    }

    #[test]
    fn detect_gemini_auth_requires_real_oauth_creds_or_api_key() {
        let tmp = tempfile::tempdir().unwrap();
        let gemini_dir = tmp.path().join(".gemini");
        std::fs::create_dir_all(&gemini_dir).unwrap();

        // Only `settings.json` present -> MUST NOT falsely report logged in.
        std::fs::write(gemini_dir.join("settings.json"), r#"{"theme":"default"}"#).unwrap();
        assert_eq!(
            detect_gemini_auth(Some(&gemini_dir), None, None),
            (false, None)
        );

        // Empty `{}` `oauth_creds.json` -> MUST NOT report logged in.
        std::fs::write(gemini_dir.join("oauth_creds.json"), "{}").unwrap();
        assert_eq!(
            detect_gemini_auth(Some(&gemini_dir), None, None),
            (false, None)
        );

        // API key env vars report `api_key`.
        assert_eq!(
            detect_gemini_auth(Some(&gemini_dir), Some("AIza-test"), None),
            (true, Some("api_key".to_owned()))
        );
        assert_eq!(
            detect_gemini_auth(Some(&gemini_dir), None, Some("AIza-google")),
            (true, Some("api_key".to_owned()))
        );

        // Valid `oauth_creds.json` with refresh_token reports `google_oauth`.
        std::fs::write(
            gemini_dir.join("oauth_creds.json"),
            r#"{"refresh_token":"1//valid-token"}"#,
        )
        .unwrap();
        assert_eq!(
            detect_gemini_auth(Some(&gemini_dir), None, None),
            (true, Some("google_oauth".to_owned()))
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn gemini_persists_session_id_across_restart_and_prepends_context_once() {
        use std::os::unix::fs::PermissionsExt;
        use std::time::Duration;

        let tmp = tempfile::tempdir().unwrap();
        let mcp_path = tmp.path().join("mcp-gem.json");
        std::fs::write(&mcp_path, r#"{"mcpServers":{}}"#).unwrap();

        let args_log = tmp.path().join("args.log");
        let stdin_log = tmp.path().join("stdin.log");
        let fake_gemini = tmp.path().join("fake-gemini-resume");
        std::fs::write(
            &fake_gemini,
            format!(
                r#"#!/bin/sh
echo "$@" >> "{args}"
cat >> "{stdin}"
echo "---TURN---" >> "{stdin}"
echo '{{"type":"init","session_id":"gem_native_77","model":"gemini-2.5-pro"}}'
echo '{{"type":"message","role":"assistant","content":"ok"}}'
echo '{{"type":"result","status":"success","stats":{{"input_tokens":5,"output_tokens":2}}}}'
"#,
                args = args_log.display(),
                stdin = stdin_log.display(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake_gemini, std::fs::Permissions::from_mode(0o755)).unwrap();

        let factory = GeminiEngineFactory::new(fake_gemini.to_string_lossy());
        let engine_session_id = Uuid::new_v4();
        let mut cfg1 = sample_gemini_config(false, PermissionMode::Manual);
        cfg1.engine_session_id = engine_session_id;
        cfg1.workspace_path = tmp.path().to_path_buf();
        cfg1.mcp_config_path = Some(mcp_path);
        cfg1.append_system_prompt = Some("Persona note for Gemini.".to_owned());

        let (h1, mut rx1) = factory.spawn(cfg1.clone()).await.unwrap();
        h1.send_user_message(Uuid::new_v4(), "first turn")
            .await
            .unwrap();
        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(3), rx1.recv()).await {
            if matches!(ev, EventPayload::TurnComplete { .. }) {
                break;
            }
        }
        h1.stop().await.unwrap();

        // Simulate daemon restart with `resume = true`.
        let mut cfg2 = cfg1;
        cfg2.resume = true;
        let (h2, mut rx2) = factory.spawn(cfg2).await.unwrap();
        h2.send_user_message(Uuid::new_v4(), "second turn")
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
        assert!(!lines[0].contains("--resume"));
        assert!(lines[1].contains("--resume gem_native_77"));

        let logged_stdin = std::fs::read_to_string(&stdin_log).unwrap();
        let turns: Vec<&str> = logged_stdin.split("---TURN---").collect();
        assert!(turns[0].contains("<hespa_context>\nPersona note for Gemini.\n</hespa_context>"));
        assert!(turns[0].contains("first turn"));
        assert!(!turns[1].contains("<hespa_context>"));
        assert!(turns[1].contains("second turn"));
    }

    #[test]
    fn sync_gemini_mcp_settings_merges_non_destructively_and_preserves_user_config() {
        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().join("workspace");
        let gemini_dir = workspace.join(".gemini");
        std::fs::create_dir_all(&gemini_dir).unwrap();

        // Pre-existing user settings + another MCP server must be preserved intact.
        let settings_path = gemini_dir.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{
  "theme": "GitHub Dark",
  "selectedAuthType": "oauth-personal",
  "mcpServers": {
    "github": {
      "command": "npx",
      "args": ["-y", "@modelcontextprotocol/server-github"]
    }
  }
}"#,
        )
        .unwrap();

        let mcp_path = tmp.path().join("mcp-session.json");
        std::fs::write(
            &mcp_path,
            r#"{
  "mcpServers": {
    "hespa": {
      "type": "http",
      "url": "http://127.0.0.1:7420/mcp",
      "headers": {
        "Authorization": "Bearer gem-secret-token"
      }
    }
  }
}"#,
        )
        .unwrap();

        let written = sync_gemini_mcp_settings(&workspace, Some(&mcp_path))
            .unwrap()
            .expect("expected settings.json path");
        assert_eq!(written, settings_path);

        let merged: Value =
            serde_json::from_str(&std::fs::read_to_string(&settings_path).unwrap()).unwrap();
        assert_eq!(merged["theme"], "GitHub Dark");
        assert_eq!(merged["selectedAuthType"], "oauth-personal");
        assert_eq!(merged["mcpServers"]["github"]["command"], "npx");
        assert_eq!(
            merged["mcpServers"]["hespa"]["httpUrl"],
            "http://127.0.0.1:7420/mcp"
        );
        assert_eq!(
            merged["mcpServers"]["hespa"]["headers"]["Authorization"],
            "Bearer ${HESPA_MCP_BEARER_TOKEN}"
        );
        let raw = std::fs::read_to_string(&settings_path).unwrap();
        assert!(
            !raw.contains("gem-secret-token"),
            "token leaked into the workspace"
        );

        // A second session with a different token leaves the shared file untouched.
        let other_mcp = tmp.path().join("mcp-other.json");
        std::fs::write(
            &other_mcp,
            r#"{"mcpServers":{"hespa":{"type":"http","url":"http://127.0.0.1:7420/mcp","headers":{"Authorization":"Bearer other-token"}}}}"#,
        )
        .unwrap();
        sync_gemini_mcp_settings(&workspace, Some(&other_mcp)).unwrap();
        assert_eq!(std::fs::read_to_string(&settings_path).unwrap(), raw);

        // Absent mcp_config_path is a clean no-op.
        assert!(
            sync_gemini_mcp_settings(&workspace, None)
                .unwrap()
                .is_none()
        );

        // Malformed existing settings.json must NOT be clobbered.
        let bad_ws = tmp.path().join("bad-workspace");
        std::fs::create_dir_all(bad_ws.join(".gemini")).unwrap();
        let bad_settings = bad_ws.join(".gemini").join("settings.json");
        std::fs::write(&bad_settings, "{ invalid json").unwrap();
        assert!(sync_gemini_mcp_settings(&bad_ws, Some(&mcp_path)).is_err());
        assert_eq!(
            std::fs::read_to_string(&bad_settings).unwrap(),
            "{ invalid json"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn gemini_spawn_writes_loopback_mcp_settings_and_sets_no_proxy() {
        use std::os::unix::fs::PermissionsExt;
        use std::time::Duration;

        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("repo");
        std::fs::create_dir_all(&ws).unwrap();

        let mcp_path = tmp.path().join("mcp-gem-loopback.json");
        std::fs::write(
            &mcp_path,
            r#"{"mcpServers":{"hespa":{"type":"http","url":"http://127.0.0.1:7420/mcp","headers":{"Authorization":"Bearer tok_gem_123"}}}}"#,
        )
        .unwrap();

        let env_log = tmp.path().join("env.log");
        let fake_gemini = tmp.path().join("fake-gemini-mcp");
        std::fs::write(
            &fake_gemini,
            format!(
                r#"#!/bin/sh
cat >/dev/null
printf 'NO_PROXY=%s\nTOKEN=%s\n' "$NO_PROXY" "$HESPA_MCP_BEARER_TOKEN" > "{env}"
echo '{{"type":"init","session_id":"gem_mcp_1","model":"gemini-2.5-pro"}}'
echo '{{"type":"message","role":"assistant","content":"mcp ready"}}'
echo '{{"type":"result","status":"success","stats":{{"input_tokens":1,"output_tokens":1}}}}'
"#,
                env = env_log.display(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake_gemini, std::fs::Permissions::from_mode(0o755)).unwrap();

        let factory = GeminiEngineFactory::new(fake_gemini.to_string_lossy());
        let mut cfg = sample_gemini_config(false, PermissionMode::Manual);
        cfg.workspace_path = ws.clone();
        cfg.mcp_config_path = Some(mcp_path);

        let (handle, mut rx) = factory.spawn(cfg).await.unwrap();

        // `.gemini/settings.json` should already be merged on spawn.
        let settings_raw = std::fs::read_to_string(ws.join(".gemini/settings.json")).unwrap();
        let settings: Value = serde_json::from_str(&settings_raw).unwrap();
        assert_eq!(
            settings["mcpServers"]["hespa"]["httpUrl"],
            "http://127.0.0.1:7420/mcp"
        );
        assert_eq!(
            settings["mcpServers"]["hespa"]["headers"]["Authorization"],
            "Bearer ${HESPA_MCP_BEARER_TOKEN}"
        );
        assert!(
            !settings_raw.contains("tok_gem_123"),
            "token leaked into the workspace"
        );

        handle
            .send_user_message(Uuid::new_v4(), "ping")
            .await
            .unwrap();
        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(3), rx.recv()).await {
            if matches!(ev, EventPayload::TurnComplete { .. }) {
                break;
            }
        }
        handle.stop().await.unwrap();

        let env_out = std::fs::read_to_string(&env_log).unwrap();
        assert!(
            env_out.contains("127.0.0.1"),
            "expected 127.0.0.1 in {env_out}"
        );
        assert!(
            env_out.contains("localhost"),
            "expected localhost in {env_out}"
        );
        assert!(env_out.contains("::1"), "expected ::1 in {env_out}");
        assert!(
            env_out.contains("TOKEN=tok_gem_123"),
            "expected the session token in the process env: {env_out}"
        );
    }

    #[test]
    fn load_gemini_models_from_settings_reads_string_object_or_empty() {
        let tmp = tempfile::tempdir().unwrap();
        let settings = tmp.path().join("settings.json");

        // Missing file -> empty
        assert!(load_gemini_models_from_settings(&settings).is_empty());

        // Settings without model -> empty
        std::fs::write(&settings, r#"{"theme":"default"}"#).unwrap();
        assert!(load_gemini_models_from_settings(&settings).is_empty());

        // Top-level string model
        std::fs::write(&settings, r#"{"model":"gemini-2.5-pro"}"#).unwrap();
        assert_eq!(
            load_gemini_models_from_settings(&settings),
            vec![EngineModelInfo {
                id: "gemini-2.5-pro".to_owned(),
                display_name: "gemini-2.5-pro".to_owned(),
            }]
        );

        // Nested object model.name
        std::fs::write(&settings, r#"{"model":{"name":"gemini-3-flash"}}"#).unwrap();
        assert_eq!(
            load_gemini_models_from_settings(&settings),
            vec![EngineModelInfo {
                id: "gemini-3-flash".to_owned(),
                display_name: "gemini-3-flash".to_owned(),
            }]
        );
    }
}
