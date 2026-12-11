//! Official, untouched Claude Code CLI adapter.
//!
//! Runs `claude -p --input-format stream-json --output-format stream-json` as a
//! long-lived subprocess per active session. Never replaces the system prompt,
//! never disables native tools, and scrubs environment variables strictly
//! according to the bot's explicit `AuthMode`.

pub mod control;
pub mod parser;
#[cfg(test)]
mod prompt_tests;
pub mod stream;
pub mod task_list;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use base64::Engine as _;
use hespa_proto::{
    Attachment, AuthMode, EngineKind, EngineModelInfo, EventPayload, PermissionBehavior,
    PermissionMode, SandboxMode,
};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{Mutex, mpsc};
use tracing::{debug, warn};
use uuid::Uuid;

use crate::env::EnvProfile;
use crate::pin::parse_auth_status_json;
use crate::sandbox;
use crate::util::{
    MAX_INLINE_BINARY_BYTES, collect_auth_env, compute_loopback_no_proxy, configure_auth_env,
    configure_loopback_no_proxy, format_file_attachment_text, format_human_bytes,
    is_inline_raster_image_mime, read_binary_version, spawn_stderr_drain,
};
use crate::{
    EngineCapabilities, EngineError, EngineFactory, EngineHandle, EngineHealth, LaunchConfig,
    ToolHooks,
};
use control::ControlChannel;

/// Environment variable telling Claude Code which MCP tools terminate a turn
/// without forcing a follow-up text reply.
pub const TERMINAL_MCP_TOOLS: &str = "nothing_to_do,thread_done";

/// Maximum byte budget for Hespa's default `--append-system-prompt` harness note
/// so Claude Code's native prompt surface remains untouched and lean.
pub const MAX_APPEND_SYSTEM_PROMPT_BYTES: usize = 512;

/// Builds Hespa's compact, deterministic `--append-system-prompt` note for a session.
pub fn default_append_system_prompt(bot_name: &str, session_title: &str) -> String {
    format!(
        "You are running inside Hespa as bot `{bot_name}` (session `{session_title}`). Hespa MCP tools (`thread_open`, `thread_done`, `bot_message`, `history_search`, `bot_list`, `bot_create`, `nothing_to_do`) are available when needed."
    )
}

/// Startup probe window when launching `claude --resume <id>` to catch fast
/// non-zero exits (e.g. missing/corrupt transcript) and gracefully fall back to a fresh session.
const RESUME_STARTUP_PROBE_TIMEOUT: Duration = Duration::from_millis(500);

/// Factory spawning the official `claude` binary.
#[derive(Debug, Clone)]
pub struct ClaudeEngineFactory {
    pub binary: String,
    /// Optional pinned version prefix (e.g. "2.1.336"). When set, spawn fails
    /// if `claude --version` does not match.
    pub pinned_version: Option<String>,
    /// Optional override for Claude Code's config/transcript directory (defaults
    /// to `$CLAUDE_CONFIG_DIR` or `$HOME/.claude`).
    pub claude_config_dir: Option<PathBuf>,
    /// How long a `--resume` start may take to print its first line before Hespa
    /// treats the resume as accepted. A child that exits non-zero within this window
    /// falls back to a fresh session.
    pub resume_probe_timeout: Duration,
}

impl Default for ClaudeEngineFactory {
    fn default() -> Self {
        Self {
            binary: "claude".to_owned(),
            pinned_version: None,
            claude_config_dir: None,
            resume_probe_timeout: RESUME_STARTUP_PROBE_TIMEOUT,
        }
    }
}

impl ClaudeEngineFactory {
    pub fn new(binary: impl Into<String>, pinned_version: Option<String>) -> Self {
        Self {
            binary: binary.into(),
            pinned_version,
            claude_config_dir: None,
            resume_probe_timeout: RESUME_STARTUP_PROBE_TIMEOUT,
        }
    }

    /// Overrides the `--resume` startup probe window (tests use a generous value so a
    /// loaded machine cannot turn a fast failure into an assumed success).
    pub fn with_resume_probe_timeout(mut self, timeout: Duration) -> Self {
        self.resume_probe_timeout = timeout;
        self
    }

    /// Overrides the local Claude config directory used for pre-resume transcript checks.
    pub fn with_claude_config_dir(mut self, dir: PathBuf) -> Self {
        self.claude_config_dir = Some(dir);
        self
    }

    /// Builds the exact argument list for an untouched Claude Code session.
    pub fn build_args(config: &LaunchConfig) -> Vec<String> {
        let mut args = vec![
            "-p".to_owned(),
            "--input-format".to_owned(),
            "stream-json".to_owned(),
            "--output-format".to_owned(),
            "stream-json".to_owned(),
            "--verbose".to_owned(),
            "--include-partial-messages".to_owned(),
            "--replay-user-messages".to_owned(),
            "--setting-sources".to_owned(),
            "project,local".to_owned(),
            "--permission-mode".to_owned(),
            config.permissions.as_cli_arg().to_owned(),
            "--permission-prompt-tool".to_owned(),
            "stdio".to_owned(),
        ];

        if config.resume {
            args.push("--resume".to_owned());
            args.push(config.engine_session_id.to_string());
        } else if let Some(parent_id) = config.fork_from_session_id {
            // Pin the fork to the persisted engine session id: without `--session-id`
            // Claude Code picks a random id, and the first later `--resume <id>` would
            // miss the forked transcript and silently drop its context.
            args.push("--fork-session".to_owned());
            args.push("--resume".to_owned());
            args.push(parent_id.to_string());
            args.push("--session-id".to_owned());
            args.push(config.engine_session_id.to_string());
        } else {
            args.push("--session-id".to_owned());
            args.push(config.engine_session_id.to_string());
        }

        if let Some(model) = &config.model
            && !model.trim().is_empty()
        {
            args.push("--model".to_owned());
            args.push(model.clone());
        }

        if let Some(arg) = config.effort.as_cli_arg() {
            args.push("--effort".to_owned());
            args.push(arg.to_owned());
        }

        if let Some(mcp_path) = &config.mcp_config_path {
            args.push("--mcp-config".to_owned());
            args.push(mcp_path.to_string_lossy().into_owned());
        }

        if let Some(note) = &config.append_system_prompt
            && !note.trim().is_empty()
        {
            args.push("--append-system-prompt".to_owned());
            args.push(note.clone());
        }

        // Label the engine session so it is recognizable in `claude --resume`.
        if let Some(name) = config
            .session_name
            .as_deref()
            .map(session_display_name)
            .filter(|n| !n.is_empty())
        {
            args.push("--name".to_owned());
            args.push(name);
        }

        args
    }

    /// Applies strict environment hygiene to the child `Command`.
    fn configure_env(cmd: &mut Command, auth_mode: &AuthMode) -> Result<(), EngineError> {
        crate::env::apply_filtered_env(cmd, EnvProfile::Engine(EngineKind::ClaudeCode));
        cmd.env("DISABLE_AUTOUPDATER", "1");
        cmd.env("CLAUDE_CODE_TERMINAL_MCP_TOOLS", TERMINAL_MCP_TOOLS);
        cmd.env("MCP_TOOL_TIMEOUT", "120000");
        cmd.env_remove("CLAUDE_CODE_SIMPLE");

        // Guarantee loopback MCP traffic bypasses any system/corporate HTTP proxy.
        configure_loopback_no_proxy(cmd);

        configure_auth_env(
            cmd,
            auth_mode,
            "ANTHROPIC_API_KEY",
            &[],
            "ANTHROPIC_BASE_URL",
        )
    }

    /// Collects only the explicit scoped environment variables forwarded into a container sandbox.
    pub(crate) fn scoped_sandbox_env(
        config: &LaunchConfig,
    ) -> Result<Vec<(String, String)>, EngineError> {
        let no_proxy = compute_loopback_no_proxy(!config.sandbox_network_none);
        let mut env = vec![
            ("DISABLE_AUTOUPDATER".to_owned(), "1".to_owned()),
            (
                "CLAUDE_CODE_TERMINAL_MCP_TOOLS".to_owned(),
                TERMINAL_MCP_TOOLS.to_owned(),
            ),
            ("MCP_TOOL_TIMEOUT".to_owned(), "120000".to_owned()),
            ("NO_PROXY".to_owned(), no_proxy.clone()),
            ("no_proxy".to_owned(), no_proxy),
        ];
        env.extend(collect_auth_env(
            &config.auth_mode,
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_BASE_URL",
        )?);
        Ok(env)
    }

    fn resolve_claude_config_dir(&self) -> Option<PathBuf> {
        if let Some(dir) = &self.claude_config_dir {
            return Some(dir.clone());
        }
        if let Some(dir) = std::env::var_os("CLAUDE_CONFIG_DIR")
            && !dir.is_empty()
        {
            return Some(PathBuf::from(dir));
        }
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".claude"))
    }

    fn spawn_child(&self, config: &LaunchConfig) -> Result<SpawnedClaudeChild, EngineError> {
        let args = Self::build_args(config);
        debug!(
            binary = %self.binary,
            sandbox = %config.sandbox.as_str(),
            cwd = %config.workspace_path.display(),
            ?args,
            "spawning claude session"
        );

        let (spawned_binary, mut cmd) = if config.sandbox != SandboxMode::Off {
            let scoped = Self::scoped_sandbox_env(config)?;
            sandbox::build_container_command(config, &self.binary, &args, &scoped)?
        } else {
            let mut cmd = Command::new(&self.binary);
            cmd.args(&args)
                .current_dir(&config.workspace_path)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);
            Self::configure_env(&mut cmd, &config.auth_mode)?;
            cmd.envs(config.extra_env.iter().map(|(k, v)| (k, v)));
            (self.binary.clone(), cmd)
        };

        let mut child =
            crate::util::spawn_with_busy_retry(&mut cmd).map_err(|source| EngineError::Spawn {
                binary: spawned_binary,
                source,
            })?;

        let stdin = child.stdin.take().ok_or(EngineError::StdinClosed)?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| EngineError::HealthCheck("missing stdout pipe".to_owned()))?;
        let stderr_buf = spawn_stderr_drain(child.stderr.take());
        Ok(SpawnedClaudeChild {
            child,
            stdin,
            stdout,
            stderr_buf,
        })
    }

    async fn read_version(&self) -> Result<String, EngineError> {
        read_binary_version(&self.binary, EngineKind::ClaudeCode).await
    }
}

struct SpawnedClaudeChild {
    child: Child,
    stdin: ChildStdin,
    stdout: ChildStdout,
    stderr_buf: Arc<Mutex<String>>,
}

/// Checks whether Claude Code's local transcript directory (`<claude_dir>/projects/*/`
/// or `<claude_dir>/sessions/`) contains a non-empty JSONL transcript for `session_id`.
pub fn has_claude_transcript(claude_dir: &Path, session_id: Uuid) -> bool {
    let filename = format!("{session_id}.jsonl");
    let is_non_empty_file = |path: &Path| {
        std::fs::metadata(path)
            .map(|m| m.is_file() && m.len() > 0)
            .unwrap_or(false)
    };

    let projects_dir = claude_dir.join("projects");
    if is_non_empty_file(&projects_dir.join(&filename)) {
        return true;
    }
    if let Ok(entries) = std::fs::read_dir(&projects_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() && is_non_empty_file(&path.join(&filename)) {
                return true;
            }
        }
    }

    let sessions_dir = claude_dir.join("sessions");
    is_non_empty_file(&sessions_dir.join(&filename))
}

fn is_missing_transcript_result_line(line: &str) -> Option<String> {
    let events = parser::parse_stream_line(line).ok()?;
    for ev in events {
        if let EventPayload::TurnComplete {
            is_error: true,
            result_text: Some(msg),
            ..
        } = ev
        {
            let lower = msg.to_ascii_lowercase();
            if lower.contains("no conversation found")
                || lower.contains("session not found")
                || lower.contains("transcript")
            {
                return Some(msg);
            }
        }
    }
    None
}

async fn write_initialize_frame(
    stdin: &mut ChildStdin,
    hooks: Option<&ToolHooks>,
) -> Result<(), EngineError> {
    let req = control::build_initialize_request(&format!("hespa_init_{}", Uuid::new_v4()), hooks);
    let mut line = serde_json::to_string(&req)?;
    line.push('\n');
    stdin.write_all(line.as_bytes()).await?;
    stdin.flush().await?;
    Ok(())
}

async fn read_stderr_briefly(stderr_buf: &Arc<Mutex<String>>) -> String {
    let first = { stderr_buf.lock().await.trim().to_owned() };
    if !first.is_empty() {
        return first;
    }
    tokio::time::sleep(Duration::from_millis(30)).await;
    stderr_buf.lock().await.trim().to_owned()
}

#[async_trait]
impl EngineFactory for ClaudeEngineFactory {
    async fn spawn(
        &self,
        config: LaunchConfig,
    ) -> Result<(Box<dyn EngineHandle>, mpsc::Receiver<EventPayload>), EngineError> {
        self.spawn_with_tool_hooks(config, None).await
    }

    fn supports_tool_hooks(&self, engine: EngineKind) -> bool {
        engine == EngineKind::ClaudeCode
    }

    async fn spawn_with_tool_hooks(
        &self,
        config: LaunchConfig,
        hooks: Option<ToolHooks>,
    ) -> Result<(Box<dyn EngineHandle>, mpsc::Receiver<EventPayload>), EngineError> {
        if config.sandbox == SandboxMode::Off
            && let Some(pinned) = &self.pinned_version
        {
            let actual = self.read_version().await?;
            if !actual.starts_with(pinned) {
                return Err(EngineError::VersionMismatch {
                    pinned: pinned.clone(),
                    actual,
                });
            }
        }

        let mut effective_config = config;
        let mut startup_notice: Option<String> = None;

        // Pre-resume check (host mode): if Claude's local projects directory exists on
        // disk yet contains no transcript for this session ID, avoid a doomed `--resume`
        // failure and start a fresh session with an explicit notice.
        if effective_config.resume
            && effective_config.sandbox == SandboxMode::Off
            && let Some(claude_dir) = self.resolve_claude_config_dir()
            && claude_dir.join("projects").is_dir()
            && !has_claude_transcript(&claude_dir, effective_config.engine_session_id)
        {
            warn!(
                session_id = %effective_config.engine_session_id,
                claude_dir = %claude_dir.display(),
                "claude transcript missing locally before --resume; starting fresh session"
            );
            startup_notice = Some(format!(
                "No local Claude transcript found for session {} in {}; started a fresh session instead of running --resume.",
                effective_config.engine_session_id,
                claude_dir.display()
            ));
            effective_config.resume = false;
            effective_config.fork_from_session_id = None;
        }

        let SpawnedClaudeChild {
            mut child,
            mut stdin,
            stdout,
            mut stderr_buf,
        } = self.spawn_child(&effective_config)?;
        let mut lines = BufReader::new(stdout).lines();
        let mut prefetched_line: Option<String> = None;

        if effective_config.resume {
            // Best-effort initialize write: a fast-failing `--resume` child may close stdin
            // before accepting the handshake.
            let _ = write_initialize_frame(&mut stdin, hooks.as_ref()).await;

            let resume_failure_reason: Option<String> =
                match tokio::time::timeout(self.resume_probe_timeout, lines.next_line()).await {
                    Ok(Ok(Some(first_line))) => {
                        if let Some(msg) = is_missing_transcript_result_line(&first_line) {
                            let _ = child.kill().await;
                            let _ = child.wait().await;
                            Some(msg)
                        } else {
                            prefetched_line = Some(first_line);
                            None
                        }
                    }
                    Ok(Ok(None)) | Ok(Err(_)) => match child.wait().await {
                        Ok(status) if !status.success() => {
                            let err_text = read_stderr_briefly(&stderr_buf).await;
                            Some(if err_text.is_empty() {
                                format!("exit status {status}")
                            } else {
                                err_text
                            })
                        }
                        _ => None,
                    },
                    Err(_) => match child.try_wait() {
                        Ok(Some(status)) if !status.success() => {
                            let err_text = read_stderr_briefly(&stderr_buf).await;
                            Some(if err_text.is_empty() {
                                format!("exit status {status}")
                            } else {
                                err_text
                            })
                        }
                        _ => None,
                    },
                };

            if let Some(reason) = resume_failure_reason {
                warn!(
                    session_id = %effective_config.engine_session_id,
                    reason = %reason,
                    "claude --resume exited non-zero during startup; retrying as fresh session"
                );
                startup_notice = Some(format!(
                    "Claude --resume {} failed ({reason}); started a fresh session instead.",
                    effective_config.engine_session_id
                ));
                effective_config.resume = false;
                effective_config.fork_from_session_id = None;
                let SpawnedClaudeChild {
                    child: fresh_child,
                    stdin: mut fresh_stdin,
                    stdout: fresh_stdout,
                    stderr_buf: fresh_stderr,
                } = self.spawn_child(&effective_config)?;
                write_initialize_frame(&mut fresh_stdin, hooks.as_ref()).await?;
                child = fresh_child;
                stdin = fresh_stdin;
                lines = BufReader::new(fresh_stdout).lines();
                stderr_buf = fresh_stderr;
                prefetched_line = None;
            }
        } else {
            write_initialize_frame(&mut stdin, hooks.as_ref()).await?;
        }

        let (tx, rx) = mpsc::channel::<EventPayload>(256);
        if let Some(notice) = startup_notice {
            let _ = tx
                .send(EventPayload::SystemNotice { message: notice })
                .await;
        }
        let expected_model = Arc::new(StdMutex::new(effective_config.model.clone()));
        let control = ControlChannel::new(stdin);
        // A resumed session already showed the drift notice when it started.
        let mut drift_notice_pending = !effective_config.resume;
        let pinned_version = self.pinned_version.clone();

        // Parse stdout JSONL into normalized Hespa events.
        let tx_out = tx.clone();
        let err_for_exit = stderr_buf;
        let reader_control = control.clone();
        let reader_expected_model = Arc::clone(&expected_model);
        let open_prompts = OpenPrompts::default();
        let reader_prompts = open_prompts.clone();
        tokio::spawn(async move {
            let control = reader_control;
            let mut init_commands: Vec<hespa_proto::SlashCommandInfo> = Vec::new();
            let mut stream = stream::StreamParser::new();
            let mut next_line = prefetched_line;
            loop {
                let line = match next_line.take() {
                    Some(l) => l,
                    None => match lines.next_line().await {
                        Ok(Some(l)) => l,
                        Ok(None) | Err(_) => break,
                    },
                };
                let parsed = serde_json::from_str::<Value>(line.trim());
                if let Ok(val) = &parsed {
                    // Responses to Hespa-initiated control requests never reach the parser.
                    if control.route_response(val) {
                        continue;
                    }
                    if let Some((request_id, call)) = control::parse_hook_callback(val) {
                        answer_hook_callback(&control, hooks.as_ref(), request_id, call);
                        continue;
                    }
                }
                let cmds = parser::parse_initialize_commands(&line);
                if !cmds.is_empty() {
                    init_commands = cmds;
                }
                let parsed = if line.trim().is_empty() {
                    Ok(Vec::new())
                } else {
                    parsed.map(|val| stream.parse_value(&val))
                };
                match parsed {
                    Ok(events) => {
                        let turn_completed = events
                            .iter()
                            .any(|ev| matches!(ev, EventPayload::TurnComplete { .. }));
                        for mut ev in events {
                            if let EventPayload::SessionInit {
                                ref model,
                                ref claude_code_version,
                                ref mut slash_commands,
                                ..
                            } = ev
                            {
                                if drift_notice_pending {
                                    drift_notice_pending = false;
                                    if let Some(message) = version_drift_notice(
                                        claude_code_version,
                                        pinned_version.as_deref(),
                                    ) && first_drift_notice(&message)
                                    {
                                        let _ = tx_out
                                            .send(EventPayload::SystemNotice { message })
                                            .await;
                                    }
                                }
                                if !init_commands.is_empty() {
                                    // Merge rich descriptions from `initialize` into `system/init`.
                                    *slash_commands = parser::merge_slash_commands(
                                        &init_commands,
                                        slash_commands,
                                    );
                                }
                                let wanted = reader_expected_model
                                    .lock()
                                    .map(|guard| guard.clone())
                                    .unwrap_or_default();
                                if let Some(ref wanted) = wanted
                                    && !model_matches(wanted, model)
                                {
                                    let _ = tx_out
                                        .send(EventPayload::Error {
                                            message: format!(
                                                "Model mismatch: configured `{wanted}`, Claude Code reported `{model}`"
                                            ),
                                        })
                                        .await;
                                }
                            }
                            reader_prompts.track(&ev);
                            if tx_out.send(ev).await.is_err() {
                                return;
                            }
                        }
                        if turn_completed {
                            refresh_context_usage(control.clone(), tx_out.clone());
                        }
                    }
                    Err(err) => {
                        warn!(error = %err, raw = %line.chars().take(200).collect::<String>(), "ignoring non-json stdout line from claude");
                    }
                }
            }
            control.fail_all();
            let err_text = err_for_exit.lock().await.trim().to_owned();
            if !err_text.is_empty() {
                let _ = tx_out
                    .send(EventPayload::Error {
                        message: format!("claude stderr: {err_text}"),
                    })
                    .await;
            }
        });

        let handle = ClaudeProcessHandle {
            session_id: effective_config.engine_session_id,
            control,
            child: Mutex::new(child),
            expected_model,
            open_prompts,
        };

        Ok((Box::new(handle), rx))
    }

    async fn check_health(&self) -> Result<EngineHealth, EngineError> {
        let version = self.read_version().await?;
        let mut auth_cmd = Command::new(&self.binary);
        auth_cmd.args(["auth", "status", "--json"]);
        crate::env::apply_filtered_env(&mut auth_cmd, EnvProfile::Engine(EngineKind::ClaudeCode));
        auth_cmd.env("DISABLE_AUTOUPDATER", "1");
        let auth_out = crate::util::output_with_busy_retry(&mut auth_cmd)
            .await
            .map_err(|source| EngineError::Spawn {
                binary: self.binary.clone(),
                source,
            })?;

        let raw = String::from_utf8_lossy(&auth_out.stdout);
        let (logged_in, auth_method, subscription_type, _) =
            parse_auth_status_json(raw.trim(), auth_out.status.success());

        Ok(EngineHealth {
            binary_path: self.binary.clone(),
            version,
            logged_in,
            auth_method,
            subscription_type,
        })
    }

    async fn list_models(&self) -> Vec<EngineModelInfo> {
        let discovered = self
            .resolve_claude_config_dir()
            .map(|dir| {
                load_claude_models_from_catalog_dir(&dir.join("cache").join("model-catalog"))
            })
            .unwrap_or_default();
        if discovered.is_empty() {
            claude_fallback_alias_models()
        } else {
            discovered
        }
    }
}

fn claude_fallback_alias_models() -> Vec<EngineModelInfo> {
    vec![
        EngineModelInfo {
            id: "opus".to_owned(),
            display_name: "Opus".to_owned(),
        },
        EngineModelInfo {
            id: "sonnet".to_owned(),
            display_name: "Sonnet".to_owned(),
        },
        EngineModelInfo {
            id: "haiku".to_owned(),
            display_name: "Haiku".to_owned(),
        },
    ]
}

/// Discovers Claude Code models from the most recently modified `*-cc.json` file
/// (excluding `*.badges.json`) inside `<claude_config_dir>/cache/model-catalog`.
pub fn load_claude_models_from_catalog_dir(catalog_dir: &Path) -> Vec<EngineModelInfo> {
    let Ok(entries) = std::fs::read_dir(catalog_dir) else {
        return Vec::new();
    };

    let mut newest: Option<(SystemTime, String, PathBuf)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name.ends_with("-cc.json") || name.ends_with(".badges.json") {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        let replace = match &newest {
            None => true,
            Some((best_mtime, best_name, _)) => {
                mtime > *best_mtime || (mtime == *best_mtime && name > best_name.as_str())
            }
        };
        if replace {
            newest = Some((mtime, name.to_owned(), path));
        }
    }

    let Some((_, _, catalog_path)) = newest else {
        return Vec::new();
    };
    let Ok(raw) = std::fs::read_to_string(&catalog_path) else {
        return Vec::new();
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    let Some(models_arr) = val
        .get("catalog")
        .and_then(|c| c.get("config"))
        .and_then(|c| c.get("models"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };

    let mut main_models = Vec::new();
    let mut all_models = Vec::new();
    let mut has_section_field = false;

    for entry in models_arr {
        let Some(id) = entry
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let display_name = entry
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                entry
                    .get("short_name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or(id);

        let info = EngineModelInfo {
            id: id.to_owned(),
            display_name: display_name.to_owned(),
        };

        if let Some(section) = entry
            .get("section")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            has_section_field = true;
            if section.eq_ignore_ascii_case("main") {
                main_models.push(info.clone());
            }
        }
        all_models.push(info);
    }

    let chosen = if has_section_field && !main_models.is_empty() {
        main_models
    } else {
        all_models
    };

    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(chosen.len());
    for model in chosen {
        if seen.insert(model.id.clone()) {
            out.push(model);
        }
    }
    out
}

/// Single-line, length-bounded session name for `--name`.
fn session_display_name(title: &str) -> String {
    let flat = title.split_whitespace().collect::<Vec<_>>().join(" ");
    flat.chars().take(80).collect()
}

/// Claude Code model aliases that resolve to "the latest model of a family".
const MODEL_FAMILY_ALIASES: &[&str] = &["opus", "sonnet", "haiku", "fable"];

/// Aliases whose resolved model depends on account, plan or mode; never flagged.
const MODEL_DYNAMIC_ALIASES: &[&str] = &["default", "best", "opusplan"];

/// Reduces a model id to its comparable core: lowercase, without the `claude-` prefix,
/// provider prefixes (`us.anthropic.`), context suffixes (`[1m]`), Vertex `@date` and
/// Bedrock `-v1:0` suffixes.
fn normalize_model_id(raw: &str) -> String {
    let mut s = raw.trim().to_ascii_lowercase();
    if let Some(idx) = s.find('[') {
        s.truncate(idx);
    }
    if let Some(idx) = s.find('@') {
        s.truncate(idx);
    }
    if let Some(idx) = s.rfind("anthropic.") {
        s = s[idx + "anthropic.".len()..].to_owned();
    }
    if let Some(idx) = s.rfind("-v")
        && s[idx + 2..].chars().all(|c| c.is_ascii_digit() || c == ':')
        && s.len() > idx + 2
    {
        s.truncate(idx);
    }
    s.strip_prefix("claude-").map(str::to_owned).unwrap_or(s)
}

/// Strips a trailing `-YYYYMMDD` snapshot date.
fn strip_snapshot_date(id: &str) -> &str {
    match id.rsplit_once('-') {
        Some((base, date)) if date.len() == 8 && date.chars().all(|c| c.is_ascii_digit()) => base,
        _ => id,
    }
}

/// Checks that the model Claude Code reports is the one the bot is configured with.
///
/// Family aliases (`opus`, `sonnet`, `haiku`, `fable`) match any model of that family;
/// full ids must match exactly, ignoring the `claude-` prefix, snapshot dates and
/// provider decorations. There is no substring matching: `opus` never matches a
/// `sonnet` model and `opus-5` never matches `opus-5-5`.
pub fn model_matches(configured: &str, reported: &str) -> bool {
    let c = normalize_model_id(configured);
    let r = normalize_model_id(reported);
    if c.is_empty() || MODEL_DYNAMIC_ALIASES.contains(&c.as_str()) {
        return true;
    }
    if MODEL_FAMILY_ALIASES.contains(&c.as_str()) {
        return r == c || r.starts_with(&format!("{c}-"));
    }
    strip_snapshot_date(&c) == strip_snapshot_date(&r)
}

/// Claude Code versions whose `stream-json` output is covered by recorded fixtures.
pub const TESTED_CLAUDE_VERSIONS: &[&str] = &["2.1.336", "2.1.340"];

/// Whether `message` is shown for the first time by this daemon. Every new Claude Code
/// process (after `/clear`, a model switch, an idle reap) reports its version again; the
/// drift notice is posted once per daemon run, not into every session restart.
fn first_drift_notice(message: &str) -> bool {
    static SHOWN: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
        std::sync::OnceLock::new();
    SHOWN
        .get_or_init(Default::default)
        .lock()
        .map(|mut shown| shown.insert(message.to_owned()))
        .unwrap_or(true)
}

/// Notice for a Claude Code version outside the pinned/tested set, if any.
pub fn version_drift_notice(reported: &str, pinned: Option<&str>) -> Option<String> {
    let version = reported.trim();
    if version.is_empty() {
        return None;
    }
    match pinned.map(str::trim).filter(|p| !p.is_empty()) {
        Some(pin) if version.starts_with(pin) => None,
        Some(pin) => Some(format!(
            "Claude Code {version} is running, but Hespa is pinned to {pin}. Event rendering may differ."
        )),
        None if TESTED_CLAUDE_VERSIONS.contains(&version) => None,
        None => Some(format!(
            "Claude Code {version} has not been tested with this Hespa release (tested: {}). Event rendering may differ.",
            TESTED_CLAUDE_VERSIONS.join(", ")
        )),
    }
}

/// Answers a `hook_callback` without blocking the stdout reader. When the handler misses
/// its timeout the call is denied, unless the hooks are registered `fail_open`; the
/// per-hook policy for failing hooks is applied by the handler itself.
fn answer_hook_callback(
    control: &ControlChannel,
    hooks: Option<&ToolHooks>,
    request_id: String,
    call: Option<crate::ToolHookCall>,
) {
    let control = control.clone();
    let hooks = hooks.cloned();
    tokio::spawn(async move {
        let decision = match (hooks, call) {
            (Some(hooks), Some(call)) => {
                let tool_name = call.tool_name.clone();
                match tokio::time::timeout(hooks.timeout, hooks.handler.on_tool_hook(call)).await {
                    Ok(decision) => decision,
                    Err(_) if hooks.fail_open => {
                        warn!(tool = %tool_name, "tool hook timed out; letting the tool continue");
                        crate::ToolHookDecision::default()
                    }
                    Err(_) => {
                        warn!(tool = %tool_name, "tool hook timed out; denying the tool call");
                        crate::ToolHookDecision {
                            verdict: Some(crate::ToolHookVerdict::Deny),
                            reason: Some(format!(
                                "Hespa tool hooks did not answer within {}s",
                                hooks.timeout.as_secs()
                            )),
                            additional_context: None,
                        }
                    }
                }
            }
            _ => crate::ToolHookDecision::default(),
        };
        let frame = control::hook_callback_response(&request_id, &decision);
        if let Err(err) = control.write(&frame).await {
            warn!(error = %err, "failed answering claude hook_callback");
        }
    });
}

/// Asks the CLI for its own context-window accounting after a turn (`get_context_usage`,
/// a local control request without a model call) and forwards it as `ContextUsage`.
/// It reflects the effective window (e.g. an auto-compact window smaller than the
/// model's raw `contextWindow`), so it refines the estimate carried by `TurnComplete`.
fn refresh_context_usage(control: ControlChannel, tx: mpsc::Sender<EventPayload>) {
    tokio::spawn(async move {
        match control
            .request(
                json!({ "subtype": "get_context_usage" }),
                control::CONTROL_REQUEST_TIMEOUT,
            )
            .await
        {
            Ok(body) => {
                if let Some(usage) = parser::parse_context_usage_response(&body) {
                    let _ = tx.send(EventPayload::ContextUsage { usage }).await;
                }
            }
            Err(err) => debug!(error = %err, "claude get_context_usage unavailable"),
        }
    });
}

#[derive(Debug)]
struct ClaudeProcessHandle {
    session_id: Uuid,
    control: ControlChannel,
    child: Mutex<Child>,
    /// Model the running process is expected to report (updated by `set_model`).
    expected_model: Arc<StdMutex<Option<String>>>,
    open_prompts: OpenPrompts,
}

/// Tool name and `permission_suggestions` of a `can_use_tool` request awaiting an answer.
#[derive(Debug, Clone)]
struct OpenPrompt {
    tool_name: String,
    suggestions: Vec<Value>,
}

/// `can_use_tool` requests Claude Code is waiting on, keyed by `request_id`, so an answer
/// can apply exactly the permission updates Claude suggested for that request.
#[derive(Debug, Clone, Default)]
struct OpenPrompts(Arc<std::sync::Mutex<std::collections::HashMap<String, OpenPrompt>>>);

impl OpenPrompts {
    fn track(&self, ev: &EventPayload) {
        let Ok(mut map) = self.0.lock() else {
            return;
        };
        match ev {
            EventPayload::PermissionRequest {
                request_id,
                tool_name,
                suggestions,
                ..
            } => {
                map.insert(
                    request_id.clone(),
                    OpenPrompt {
                        tool_name: tool_name.clone(),
                        suggestions: suggestions.clone(),
                    },
                );
            }
            EventPayload::PermissionCancelled { request_id, .. } => {
                map.remove(request_id);
            }
            _ => {}
        }
    }

    fn take(&self, request_id: &str) -> Option<OpenPrompt> {
        self.0
            .lock()
            .ok()
            .and_then(|mut map| map.remove(request_id))
    }
}

/// Builds the `can_use_tool` decision body for `behavior`.
///
/// - `AllowAlways` applies exactly the `permission_suggestions` Claude sent with the
///   request; without suggestions it is an allow-once.
/// - For `ExitPlanMode`, `AllowAlways` approves the plan and switches the session to
///   `acceptEdits`; `AllowOnce` approves it and returns to `default` (edits reviewed).
fn permission_response_body(
    prompt: Option<&OpenPrompt>,
    behavior: PermissionBehavior,
    updated_input: Value,
) -> Value {
    let set_mode =
        |mode: &str| json!([{ "type": "setMode", "mode": mode, "destination": "session" }]);
    let is_plan = prompt.is_some_and(|p| p.tool_name == hespa_proto::prompts::EXIT_PLAN_MODE_TOOL);
    let updated_permissions = match &behavior {
        PermissionBehavior::Reject { reason } => {
            return json!({
                "behavior": "deny",
                "message": reason.clone().unwrap_or_else(|| "Denied by user in Hespa".to_owned()),
            });
        }
        PermissionBehavior::AllowOnce if is_plan => Some(set_mode("default")),
        PermissionBehavior::AllowOnce => None,
        PermissionBehavior::AllowAlways if is_plan => Some(set_mode("acceptEdits")),
        PermissionBehavior::AllowAlways => prompt
            .filter(|p| !p.suggestions.is_empty())
            .map(|p| Value::Array(p.suggestions.clone())),
    };
    let mut body = json!({ "behavior": "allow", "updatedInput": updated_input });
    if let (Some(perms), Some(obj)) = (updated_permissions, body.as_object_mut()) {
        obj.insert("updatedPermissions".to_owned(), perms);
    }
    body
}

impl ClaudeProcessHandle {
    async fn write_frame(&self, frame: &Value) -> Result<(), EngineError> {
        self.control.write(frame).await
    }
}

/// Builds a Claude Code `stream-json` user message frame.
///
/// When `attachments` is empty, `message.content` is encoded as a plain string.
/// When `attachments` is non-empty:
/// - `Attachment::Image` (`png`/`jpeg`/`webp`/`gif` <= 20 MiB) is base64-encoded
///   into Claude's native `image` content block (with graceful text fallback if
///   missing or oversized).
/// - `Attachment::File` with `application/pdf` (<= 20 MiB) is base64-encoded
///   into Claude's native `document` content block alongside a path reference note.
/// - All other `Attachment::File` items emit a structured metadata text block,
///   inlining valid UTF-8 text/code files <= 32 KiB in a fenced block.
pub async fn build_user_message_frame(
    session_id: Uuid,
    delivery_id: Uuid,
    text: &str,
    attachments: &[Attachment],
) -> Result<Value, EngineError> {
    if attachments.is_empty() {
        return Ok(json!({
            "type": "user",
            "uuid": delivery_id.to_string(),
            "session_id": session_id.to_string(),
            "message": {
                "role": "user",
                "content": text
            }
        }));
    }

    let mut content = Vec::with_capacity(attachments.len() * 2 + 1);
    for attachment in attachments {
        match attachment {
            Attachment::Image { path, media_type } => {
                if !is_inline_raster_image_mime(media_type) {
                    let note =
                        format_file_attachment_text(path, attachment.filename(), media_type, 0)
                            .await;
                    content.push(json!({ "type": "text", "text": note }));
                    continue;
                }

                match read_bounded_binary(path, MAX_INLINE_BINARY_BYTES).await {
                    Ok(bytes) => {
                        let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
                        content.push(json!({
                            "type": "image",
                            "source": {
                                "type": "base64",
                                "media_type": media_type,
                                "data": encoded
                            }
                        }));
                    }
                    Err(reason) => {
                        let note = format!(
                            "[Attached image: {} ({media_type}) at {path} — fallback: {reason}]",
                            attachment.filename()
                        );
                        content.push(json!({ "type": "text", "text": note }));
                    }
                }
            }
            Attachment::File {
                path,
                filename,
                media_type,
                size_bytes,
            } => {
                if media_type.eq_ignore_ascii_case("application/pdf") {
                    match read_bounded_binary(path, MAX_INLINE_BINARY_BYTES).await {
                        Ok(bytes) => {
                            let size_label = format_human_bytes(bytes.len() as u64);
                            let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
                            content.push(json!({
                                "type": "document",
                                "source": {
                                    "type": "base64",
                                    "media_type": "application/pdf",
                                    "data": encoded
                                }
                            }));
                            content.push(json!({
                                "type": "text",
                                "text": format!("[Attached PDF: {filename} ({size_label}) at {path}]")
                            }));
                        }
                        Err(reason) => {
                            let size_label = format_human_bytes(*size_bytes);
                            content.push(json!({
                                "type": "text",
                                "text": format!(
                                    "[Attached PDF: {filename} ({size_label}) at {path} — fallback: {reason}]"
                                )
                            }));
                        }
                    }
                } else {
                    let note =
                        format_file_attachment_text(path, filename, media_type, *size_bytes).await;
                    content.push(json!({ "type": "text", "text": note }));
                }
            }
        }
    }

    if !text.is_empty() {
        content.push(json!({
            "type": "text",
            "text": text
        }));
    }

    Ok(json!({
        "type": "user",
        "uuid": delivery_id.to_string(),
        "session_id": session_id.to_string(),
        "message": {
            "role": "user",
            "content": content
        }
    }))
}

async fn read_bounded_binary(path: &str, max_bytes: u64) -> Result<Vec<u8>, String> {
    let meta = tokio::fs::metadata(path)
        .await
        .map_err(|err| format!("unreadable file: {err}"))?;
    if meta.len() > max_bytes {
        return Err(format!(
            "exceeds inline limit ({} > {})",
            format_human_bytes(meta.len()),
            format_human_bytes(max_bytes)
        ));
    }
    let bytes = tokio::fs::read(path)
        .await
        .map_err(|err| format!("read error: {err}"))?;
    if bytes.len() as u64 > max_bytes {
        return Err(format!(
            "exceeds inline limit ({} > {})",
            format_human_bytes(bytes.len() as u64),
            format_human_bytes(max_bytes)
        ));
    }
    Ok(bytes)
}

#[async_trait]
impl EngineHandle for ClaudeProcessHandle {
    async fn send_user_message(&self, delivery_id: Uuid, text: &str) -> Result<(), EngineError> {
        self.send_user_message_with_attachments(delivery_id, text, &[])
            .await
    }

    async fn send_user_message_with_attachments(
        &self,
        delivery_id: Uuid,
        text: &str,
        attachments: &[Attachment],
    ) -> Result<(), EngineError> {
        let frame =
            build_user_message_frame(self.session_id, delivery_id, text, attachments).await?;
        self.write_frame(&frame).await
    }

    async fn respond_permission(
        &self,
        request_id: &str,
        behavior: PermissionBehavior,
        original_input: Value,
    ) -> Result<(), EngineError> {
        let prompt = self.open_prompts.take(request_id);
        let body = permission_response_body(prompt.as_ref(), behavior, original_input);

        let frame = json!({
            "type": "control_response",
            "response": {
                "subtype": "success",
                "request_id": request_id,
                "response": body
            }
        });
        self.write_frame(&frame).await
    }

    async fn interrupt(&self) -> Result<(), EngineError> {
        let frame = json!({
            "type": "control_request",
            "request_id": format!("hespa_int_{}", Uuid::new_v4()),
            "request": { "subtype": "interrupt" }
        });
        self.write_frame(&frame).await
    }

    async fn set_permission_mode(&self, mode: PermissionMode) -> Result<(), EngineError> {
        self.control
            .request(
                json!({
                    "subtype": "set_permission_mode",
                    "mode": control::permission_mode_wire(mode)
                }),
                control::CONTROL_REQUEST_TIMEOUT,
            )
            .await
            .map(|_| ())
    }

    async fn set_model(&self, model: Option<&str>) -> Result<(), EngineError> {
        let body = self
            .control
            .request(
                control::set_model_request(model),
                control::CONTROL_REQUEST_TIMEOUT,
            )
            .await?;
        let requested = model.map(str::trim).filter(|m| !m.is_empty());
        let applied = requested.map(|requested| {
            body.get("model")
                .and_then(Value::as_str)
                .filter(|m| !m.trim().is_empty())
                .unwrap_or(requested)
                .to_owned()
        });
        if let Ok(mut guard) = self.expected_model.lock() {
            *guard = applied;
        }
        Ok(())
    }

    async fn stop(&self) -> Result<(), EngineError> {
        // Close stdin first to request clean exit.
        {
            let mut guard = self.control.stdin.lock().await;
            let _ = guard.take();
        }
        let mut child = self.child.lock().await;
        if tokio::time::timeout(Duration::from_secs(3), child.wait())
            .await
            .is_err()
        {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
        Ok(())
    }

    fn capabilities(&self) -> EngineCapabilities {
        EngineCapabilities {
            supports_streaming: true,
            supports_resume: true,
            supports_interrupt: true,
            supports_interactive_permissions: true,
        }
    }

    fn supports_mid_turn_steer(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hespa_proto::{EngineKind, PermissionMode, ReasoningEffort, SandboxMode};
    use std::path::PathBuf;

    #[test]
    fn build_args_keeps_claude_code_intact() {
        let sid = Uuid::new_v4();
        let cfg = LaunchConfig {
            acp: None,
            extra_env: Vec::new(),
            engine: EngineKind::ClaudeCode,
            engine_session_id: sid,
            resume: false,
            fork_from_session_id: None,
            workspace_path: PathBuf::from("/tmp/bot"),
            model: Some("opus".to_owned()),
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
            mcp_config_path: None,
            append_system_prompt: None,
            sandbox: SandboxMode::Off,
            sandbox_image: None,
            sandbox_network_none: false,
            session_name: None,
            state_dir: None,
            extra_mcp_servers: Default::default(),
            antigravity_profile_dir: None,
        };
        let args = ClaudeEngineFactory::build_args(&cfg);

        // Must NEVER replace system prompt or strip built-in tools.
        assert!(!args.iter().any(|a| a == "--system-prompt"));
        assert!(!args.iter().any(|a| a == "--strict-mcp-config"));
        assert!(!args.iter().any(|a| a == "--tools"));
        assert!(!args.iter().any(|a| a == "--effort"));
        assert!(
            args.windows(2)
                .any(|w| w == ["--setting-sources", "project,local"])
        );
        assert!(
            args.windows(2)
                .any(|w| w == ["--session-id", &sid.to_string()])
        );
        assert!(
            args.windows(2)
                .any(|w| w == ["--permission-prompt-tool", "stdio"])
        );
    }

    #[test]
    fn build_args_emits_effort_for_every_reasoning_level() {
        let cases = [
            (ReasoningEffort::Default, None),
            (ReasoningEffort::Low, Some("low")),
            (ReasoningEffort::Medium, Some("medium")),
            (ReasoningEffort::High, Some("high")),
            (ReasoningEffort::XHigh, Some("xhigh")),
            (ReasoningEffort::Max, Some("max")),
        ];
        for (effort, expected) in cases {
            let cfg = LaunchConfig {
                acp: None,
                extra_env: Vec::new(),
                engine: EngineKind::ClaudeCode,
                engine_session_id: Uuid::new_v4(),
                resume: false,
                fork_from_session_id: None,
                workspace_path: PathBuf::from("/tmp/bot"),
                model: Some("opus".to_owned()),
                effort,
                auth_mode: AuthMode::Subscription,
                permissions: PermissionMode::Manual,
                mcp_config_path: None,
                append_system_prompt: None,
                sandbox: SandboxMode::Off,
                sandbox_image: None,
                sandbox_network_none: false,
                session_name: None,
                state_dir: None,
                extra_mcp_servers: Default::default(),
                antigravity_profile_dir: None,
            };
            let args = ClaudeEngineFactory::build_args(&cfg);
            match expected {
                None => assert!(!args.iter().any(|a| a == "--effort")),
                Some(val) => assert!(args.windows(2).any(|w| w == ["--effort", val])),
            }
        }
    }

    #[test]
    fn build_args_supports_native_fork_session_and_resume_precedence() {
        let sid = Uuid::new_v4();
        let parent_id = Uuid::new_v4();
        let mut cfg = LaunchConfig {
            acp: None,
            extra_env: Vec::new(),
            engine: EngineKind::ClaudeCode,
            engine_session_id: sid,
            resume: false,
            fork_from_session_id: Some(parent_id),
            workspace_path: PathBuf::from("/tmp/bot"),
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
            extra_mcp_servers: Default::default(),
            antigravity_profile_dir: None,
        };
        let args = ClaudeEngineFactory::build_args(&cfg);
        assert!(
            args.windows(3)
                .any(|w| { w == ["--fork-session", "--resume", parent_id.to_string().as_str()] })
        );
        // The fork must be created under the persisted id so a later resume finds it.
        assert!(
            args.windows(2)
                .any(|w| w == ["--session-id", sid.to_string().as_str()])
        );

        // Once the forked session is persisted, `resume: true` resumes `sid` directly.
        cfg.resume = true;
        let resumed = ClaudeEngineFactory::build_args(&cfg);
        assert!(
            resumed
                .windows(2)
                .any(|w| w == ["--resume", sid.to_string().as_str()])
        );
        assert!(!resumed.iter().any(|a| a == "--fork-session"));
    }

    #[tokio::test]
    async fn build_user_message_frame_handles_plain_multimodal_and_missing_attachment() {
        let sid = Uuid::new_v4();
        let did = Uuid::new_v4();

        let plain = build_user_message_frame(sid, did, "hello", &[])
            .await
            .unwrap();
        assert_eq!(plain["message"]["content"], json!("hello"));

        let tmp = tempfile::tempdir().unwrap();
        let img1 = tmp.path().join("pixel.png");
        let img2 = tmp.path().join("photo.jpg");
        let raw_png = [0x89u8, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        let raw_jpg = [0xffu8, 0xd8, 0xff, 0xe0];
        std::fs::write(&img1, raw_png).unwrap();
        std::fs::write(&img2, raw_jpg).unwrap();

        let attachments = vec![
            Attachment::Image {
                path: img1.to_string_lossy().into_owned(),
                media_type: "image/png".to_owned(),
            },
            Attachment::Image {
                path: img2.to_string_lossy().into_owned(),
                media_type: "image/jpeg".to_owned(),
            },
        ];
        let multimodal = build_user_message_frame(sid, did, "inspect these", &attachments)
            .await
            .unwrap();
        let blocks = multimodal["message"]["content"].as_array().unwrap();
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[0]["type"], "image");
        assert_eq!(blocks[0]["source"]["type"], "base64");
        assert_eq!(blocks[0]["source"]["media_type"], "image/png");
        assert_eq!(
            blocks[0]["source"]["data"],
            base64::engine::general_purpose::STANDARD.encode(raw_png)
        );
        assert_eq!(blocks[1]["type"], "image");
        assert_eq!(blocks[1]["source"]["media_type"], "image/jpeg");
        assert_eq!(
            blocks[1]["source"]["data"],
            base64::engine::general_purpose::STANDARD.encode(raw_jpg)
        );
        assert_eq!(blocks[2]["type"], "text");
        assert_eq!(blocks[2]["text"], "inspect these");

        // Image-only prompt with empty text omits empty text block.
        let image_only = build_user_message_frame(sid, did, "", &attachments[..1])
            .await
            .unwrap();
        let img_blocks = image_only["message"]["content"].as_array().unwrap();
        assert_eq!(img_blocks.len(), 1);
        assert_eq!(img_blocks[0]["type"], "image");

        // Missing attachment degrades gracefully to a text fallback note instead of failing the turn.
        let missing = build_user_message_frame(
            sid,
            did,
            "missing",
            &[Attachment::Image {
                path: tmp.path().join("nope.png").to_string_lossy().into_owned(),
                media_type: "image/png".to_owned(),
            }],
        )
        .await
        .unwrap();
        let miss_blocks = missing["message"]["content"].as_array().unwrap();
        assert_eq!(miss_blocks.len(), 2);
        assert_eq!(miss_blocks[0]["type"], "text");
        assert!(
            miss_blocks[0]["text"]
                .as_str()
                .unwrap()
                .contains("fallback:")
        );
        assert_eq!(miss_blocks[1]["text"], "missing");
    }

    #[tokio::test]
    async fn build_user_message_frame_handles_pdf_text_binary_and_empty_prompt() {
        let sid = Uuid::new_v4();
        let did = Uuid::new_v4();
        let tmp = tempfile::tempdir().unwrap();

        // 1. PDF -> native base64 `document` block + path reference note (with empty text prompt).
        let pdf_path = tmp.path().join("spec.pdf");
        let pdf_bytes = b"%PDF-1.4\n%fake-pdf-payload";
        std::fs::write(&pdf_path, pdf_bytes).unwrap();
        let pdf_att = Attachment::from_path(pdf_path.to_string_lossy(), pdf_bytes.len() as u64);

        let pdf_frame = build_user_message_frame(sid, did, "", &[pdf_att])
            .await
            .unwrap();
        let pdf_blocks = pdf_frame["message"]["content"].as_array().unwrap();
        assert_eq!(pdf_blocks.len(), 2);
        assert_eq!(pdf_blocks[0]["type"], "document");
        assert_eq!(pdf_blocks[0]["source"]["type"], "base64");
        assert_eq!(pdf_blocks[0]["source"]["media_type"], "application/pdf");
        assert_eq!(
            pdf_blocks[0]["source"]["data"],
            base64::engine::general_purpose::STANDARD.encode(pdf_bytes)
        );
        assert_eq!(pdf_blocks[1]["type"], "text");
        let pdf_note = pdf_blocks[1]["text"].as_str().unwrap();
        assert!(pdf_note.contains("[Attached PDF: spec.pdf"));
        assert!(pdf_note.contains(&pdf_path.to_string_lossy().to_string()));

        // 2. Small CSV (<= 32 KiB) -> metadata header + fenced UTF-8 inline preview.
        let csv_path = tmp.path().join("metrics.csv");
        let csv_body = "name,score\nalpha,99\nbeta,87\n";
        std::fs::write(&csv_path, csv_body).unwrap();
        let csv_att = Attachment::from_path(csv_path.to_string_lossy(), csv_body.len() as u64);

        let csv_frame = build_user_message_frame(sid, did, "summarize", &[csv_att])
            .await
            .unwrap();
        let csv_blocks = csv_frame["message"]["content"].as_array().unwrap();
        assert_eq!(csv_blocks.len(), 2);
        let csv_text = csv_blocks[0]["text"].as_str().unwrap();
        assert!(csv_text.contains("[Attached file: metrics.csv (text/csv,"));
        assert!(csv_text.contains("```csv\nname,score\nalpha,99\nbeta,87\n```"));
        assert_eq!(csv_blocks[1]["text"], "summarize");

        // 3. Binary archive & large (>32 KiB) text file -> metadata block only (no raw inline).
        let zip_path = tmp.path().join("bundle.zip");
        std::fs::write(&zip_path, [0x50u8, 0x4b, 0x03, 0x04, 0x00, 0x00]).unwrap();
        let zip_att = Attachment::from_path(zip_path.to_string_lossy(), 6);

        let big_txt_path = tmp.path().join("huge.txt");
        let big_body = "x".repeat(40 * 1024);
        std::fs::write(&big_txt_path, &big_body).unwrap();
        let big_att = Attachment::from_path(big_txt_path.to_string_lossy(), big_body.len() as u64);

        let mixed = build_user_message_frame(sid, did, "", &[zip_att, big_att])
            .await
            .unwrap();
        let mixed_blocks = mixed["message"]["content"].as_array().unwrap();
        assert_eq!(mixed_blocks.len(), 2);
        let zip_note = mixed_blocks[0]["text"].as_str().unwrap();
        assert!(zip_note.contains("[Attached file: bundle.zip (application/zip, 6 B)"));
        assert!(!zip_note.contains("```"));
        let big_note = mixed_blocks[1]["text"].as_str().unwrap();
        assert!(big_note.contains("[Attached file: huge.txt (text/plain, 40.0 KB)"));
        assert!(!big_note.contains("```"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn spawn_merges_initialize_commands_into_session_init_and_checks_model() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let fake_claude = tmp.path().join("fake-claude-init");
        std::fs::write(
            &fake_claude,
            r#"#!/bin/sh
IFS= read -r _init_req || true
echo '{"type":"control_response","response":{"subtype":"success","request_id":"init_1","response":{"commands":[{"name":"compact","menuDescription":"Compact conversation","argumentHint":"[notes]"}]}}}'
echo '{"type":"system","subtype":"init","model":"claude-sonnet-4-6","claude_code_version":"2.1.336","permissionMode":"manual","apiKeySource":"none","tools":["Bash"],"mcp_servers":[],"slash_commands":["compact","review"]}'
"#,
        )
        .unwrap();
        std::fs::set_permissions(&fake_claude, std::fs::Permissions::from_mode(0o755)).unwrap();

        let factory = ClaudeEngineFactory::new(fake_claude.to_string_lossy(), None);
        let (handle, mut rx) = factory
            .spawn(LaunchConfig {
                acp: None,
                extra_env: Vec::new(),
                engine: EngineKind::ClaudeCode,
                engine_session_id: Uuid::new_v4(),
                resume: false,
                fork_from_session_id: None,
                workspace_path: tmp.path().to_path_buf(),
                model: Some("opus".to_owned()),
                effort: ReasoningEffort::High,
                auth_mode: AuthMode::Subscription,
                permissions: PermissionMode::Manual,
                mcp_config_path: None,
                append_system_prompt: None,
                sandbox: SandboxMode::Off,
                sandbox_image: None,
                sandbox_network_none: false,
                session_name: None,
                state_dir: None,
                extra_mcp_servers: Default::default(),
                antigravity_profile_dir: None,
            })
            .await
            .unwrap();

        let mut events = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(3), async {
            while let Some(ev) = rx.recv().await {
                events.push(ev);
                if events.len() >= 2 {
                    break;
                }
            }
        })
        .await;
        handle.stop().await.unwrap();

        // Model mismatch error should be emitted alongside SessionInit.
        assert!(events.iter().any(|e| matches!(
            e,
            EventPayload::Error { message } if message.contains("Model mismatch")
        )));

        let init = events.iter().find_map(|e| match e {
            EventPayload::SessionInit { slash_commands, .. } => Some(slash_commands),
            _ => None,
        });
        let cmds = init.expect("expected SessionInit event");
        assert_eq!(cmds.len(), 2);
        assert_eq!(cmds[0].name, "compact");
        assert_eq!(cmds[0].description, "Compact conversation");
        assert_eq!(cmds[0].argument_hint, "[notes]");
        assert_eq!(cmds[1].name, "review");
    }

    struct DenyBashHooks {
        calls: Arc<StdMutex<Vec<crate::ToolHookCall>>>,
    }

    #[async_trait]
    impl crate::ToolHookHandler for DenyBashHooks {
        async fn on_tool_hook(&self, call: crate::ToolHookCall) -> crate::ToolHookDecision {
            let deny = call.tool_name == "Bash";
            if let Ok(mut calls) = self.calls.lock() {
                calls.push(call);
            }
            if deny {
                crate::ToolHookDecision {
                    verdict: Some(crate::ToolHookVerdict::Deny),
                    reason: Some("blocked by operator hook".to_owned()),
                    additional_context: None,
                }
            } else {
                crate::ToolHookDecision::default()
            }
        }
    }

    /// Full control-protocol round trip against a scripted CLI: hook registration in
    /// `initialize`, a `hook_callback` answered with a deny, `set_permission_mode`
    /// success, `set_model` error (caller falls back to a restart), and the
    /// `get_context_usage` refresh after a turn.
    #[cfg(unix)]
    #[tokio::test]
    async fn control_protocol_round_trip_hooks_mode_model_and_context() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().display().to_string();
        let fake_claude = tmp.path().join("fake-claude-control");
        let script = r#"#!/bin/sh
reply_id() { printf '%s' "$1" | sed -n 's/.*"request_id":"\([^"]*\)".*/\1/p'; }
IFS= read -r init_req; printf '%s\n' "$init_req" > "DIR/init.json"
echo '{"type":"control_request","request_id":"hook-1","flush":true,"request":{"subtype":"hook_callback","callback_id":"hespa_pre_tool_use","input":{"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"rm -rf build"},"tool_use_id":"toolu_1","permission_mode":"bypassPermissions"},"tool_use_id":"toolu_1"}}'
IFS= read -r hook_resp; printf '%s\n' "$hook_resp" > "DIR/hook.json"
IFS= read -r mode_req; printf '%s\n' "$mode_req" > "DIR/mode.json"
echo "{\"type\":\"control_response\",\"response\":{\"subtype\":\"success\",\"request_id\":\"$(reply_id "$mode_req")\",\"response\":{\"mode\":\"plan\"}}}"
IFS= read -r model_req; printf '%s\n' "$model_req" > "DIR/model.json"
echo "{\"type\":\"control_response\",\"response\":{\"subtype\":\"error\",\"request_id\":\"$(reply_id "$model_req")\",\"error\":\"model not available\"}}"
echo '{"type":"system","subtype":"init","model":"claude-haiku-5-5","claude_code_version":"2.1.340","permissionMode":"plan","apiKeySource":"none","tools":["Bash"],"mcp_servers":[],"slash_commands":[]}'
echo '{"type":"result","subtype":"success","is_error":false,"result":"done","duration_ms":5,"total_cost_usd":0,"usage":{"input_tokens":4,"output_tokens":20,"cache_read_input_tokens":900,"cache_creation_input_tokens":100,"iterations":[{"input_tokens":2,"output_tokens":10,"cache_read_input_tokens":800,"cache_creation_input_tokens":50}]},"modelUsage":{"claude-haiku-5-5":{"inputTokens":4,"cacheReadInputTokens":900,"cacheCreationInputTokens":100,"contextWindow":200000}}}'
IFS= read -r ctx_req; printf '%s\n' "$ctx_req" > "DIR/ctx.json"
echo "{\"type\":\"control_response\",\"response\":{\"subtype\":\"success\",\"request_id\":\"$(reply_id "$ctx_req")\",\"response\":{\"totalTokens\":24702,\"maxTokens\":400000,\"rawMaxTokens\":400000}}}"
cat > /dev/null
"#
        .replace("DIR", &dir);
        std::fs::write(&fake_claude, script).unwrap();
        std::fs::set_permissions(&fake_claude, std::fs::Permissions::from_mode(0o755)).unwrap();

        let calls = Arc::new(StdMutex::new(Vec::new()));
        let hooks = crate::ToolHooks {
            handler: Arc::new(DenyBashHooks {
                calls: Arc::clone(&calls),
            }),
            timeout: Duration::from_secs(5),
            fail_open: false,
        };
        let factory = ClaudeEngineFactory::new(fake_claude.to_string_lossy(), None);
        let (handle, mut rx) = factory
            .spawn_with_tool_hooks(
                LaunchConfig {
                    acp: None,
                    extra_env: Vec::new(),
                    engine: EngineKind::ClaudeCode,
                    engine_session_id: Uuid::new_v4(),
                    resume: false,
                    fork_from_session_id: None,
                    workspace_path: tmp.path().to_path_buf(),
                    model: Some("haiku".to_owned()),
                    effort: ReasoningEffort::Default,
                    auth_mode: AuthMode::Subscription,
                    permissions: PermissionMode::BypassPermissions,
                    mcp_config_path: None,
                    append_system_prompt: None,
                    sandbox: SandboxMode::Off,
                    sandbox_image: None,
                    sandbox_network_none: false,
                    session_name: None,
                    state_dir: None,
                    extra_mcp_servers: Default::default(),
                    antigravity_profile_dir: None,
                },
                Some(hooks),
            )
            .await
            .unwrap();

        // The hook answer is written before the CLI reads the next request.
        let wait_for_file = |name: &str| {
            let path = tmp.path().join(name);
            async move {
                for _ in 0..200 {
                    if let Ok(text) = std::fs::read_to_string(&path)
                        && !text.trim().is_empty()
                    {
                        return serde_json::from_str::<Value>(text.trim()).unwrap();
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                panic!("fake claude never wrote {}", path.display());
            }
        };
        let hook_resp = wait_for_file("hook.json").await;
        assert_eq!(
            hook_resp,
            json!({
                "type": "control_response",
                "response": {
                    "subtype": "success",
                    "request_id": "hook-1",
                    "response": { "hookSpecificOutput": {
                        "hookEventName": "PreToolUse",
                        "permissionDecision": "deny",
                        "permissionDecisionReason": "blocked by operator hook"
                    }}
                }
            })
        );

        handle
            .set_permission_mode(PermissionMode::Plan)
            .await
            .unwrap();
        let err = handle.set_model(Some("opus")).await.unwrap_err();
        assert!(matches!(
            &err,
            EngineError::ControlRequest { subtype, message }
                if subtype == "set_model" && message == "model not available"
        ));

        let mut events = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(ev) = rx.recv().await {
                let done = matches!(ev, EventPayload::ContextUsage { .. });
                events.push(ev);
                if done {
                    break;
                }
            }
        })
        .await;
        handle.stop().await.unwrap();

        let init = wait_for_file("init.json").await;
        assert_eq!(
            init["request"]["hooks"],
            json!({ "PreToolUse": [{ "hookCallbackIds": ["hespa_pre_tool_use"], "timeout": 10 }] })
        );
        let mode = wait_for_file("mode.json").await;
        assert_eq!(
            mode["request"],
            json!({ "subtype": "set_permission_mode", "mode": "plan" })
        );
        let model = wait_for_file("model.json").await;
        assert_eq!(
            model["request"],
            json!({ "subtype": "set_model", "model": "opus" })
        );
        let ctx = wait_for_file("ctx.json").await;
        assert_eq!(ctx["request"], json!({ "subtype": "get_context_usage" }));

        let recorded = calls.lock().unwrap().clone();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].tool_name, "Bash");
        assert_eq!(recorded[0].input["command"], json!("rm -rf build"));

        // The failed `set_model` keeps the launch model: haiku still matches, no mismatch.
        assert!(!events.iter().any(
            |e| matches!(e, EventPayload::Error { message } if message.contains("Model mismatch"))
        ));
        // Control responses never leak into the event stream.
        let turn_context = events.iter().find_map(|e| match e {
            EventPayload::TurnComplete { usage, .. } => Some(usage.context),
            _ => None,
        });
        assert_eq!(
            turn_context,
            Some(Some(hespa_proto::ContextUsage {
                used_tokens: 862,
                window_tokens: 200_000
            }))
        );
        assert_eq!(
            events.last(),
            Some(&EventPayload::ContextUsage {
                usage: hespa_proto::ContextUsage {
                    used_tokens: 24_702,
                    window_tokens: 400_000
                }
            })
        );
    }

    #[test]
    fn model_matching_accepts_alias_and_rejects_wrong_family() {
        assert!(model_matches("opus", "claude-opus-5-5"));
        assert!(model_matches("claude-opus-5-5", "claude-opus-5-5"));
        assert!(!model_matches("sonnet", "claude-opus-5-5"));
    }

    #[test]
    fn model_matching_has_no_substring_false_positives() {
        // Family aliases match their family only.
        assert!(model_matches("opus", "claude-opus-5-5"));
        assert!(model_matches("Opus", "claude-opus-5-5-20261101"));
        assert!(model_matches("opus[1m]", "claude-opus-5-5"));
        assert!(!model_matches("opus", "claude-sonnet-5-5"));
        assert!(!model_matches("haiku", "claude-opus-5-5"));
        // Full ids match exactly, modulo `claude-` prefix and snapshot dates.
        assert!(model_matches("opus-5-5", "claude-opus-5-5"));
        assert!(model_matches("claude-opus-5-5", "claude-opus-5-5-20261101"));
        assert!(!model_matches("opus-5", "claude-opus-5-5"));
        assert!(!model_matches("claude-opus-5-5", "claude-opus-5"));
        assert!(!model_matches("opus-5-5", "claude-sonnet-5-5"));
        // Provider decorations are ignored.
        assert!(model_matches(
            "us.anthropic.claude-opus-5-5-v1:0",
            "claude-opus-5-5"
        ));
        assert!(model_matches("claude-opus-5-5@20261101", "claude-opus-5-5"));
        // Dynamic aliases and empty config never flag.
        assert!(model_matches("default", "claude-sonnet-5-5"));
        assert!(model_matches("", "claude-sonnet-5-5"));
    }

    #[test]
    fn version_drift_notice_respects_pin_and_tested_set() {
        assert!(version_drift_notice("2.1.340", None).is_none());
        assert!(version_drift_notice("", None).is_none());
        let untested = version_drift_notice("2.9.0", None).unwrap_or_default();
        assert!(untested.contains("2.9.0") && untested.contains("2.1.340"));
        assert!(version_drift_notice("2.1.340", Some("2.1.340")).is_none());
        let pinned = version_drift_notice("2.1.340", Some("2.1.336")).unwrap_or_default();
        assert!(pinned.contains("pinned to 2.1.336"));
    }

    #[test]
    fn session_name_is_passed_as_single_line_name() {
        let mut cfg = LaunchConfig {
            acp: None,
            extra_env: Vec::new(),
            engine: EngineKind::ClaudeCode,
            engine_session_id: Uuid::nil(),
            resume: false,
            fork_from_session_id: None,
            workspace_path: PathBuf::from("/tmp"),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::Auto,
            mcp_config_path: None,
            append_system_prompt: None,
            sandbox: SandboxMode::Off,
            sandbox_image: None,
            sandbox_network_none: false,
            session_name: Some("  Fix the\n  login bug ".to_owned()),
            state_dir: None,
            extra_mcp_servers: Default::default(),
            antigravity_profile_dir: None,
        };
        let args = ClaudeEngineFactory::build_args(&cfg);
        let pos = args.iter().position(|a| a == "--name");
        assert_eq!(
            pos.and_then(|p| args.get(p + 1)).map(String::as_str),
            Some("Fix the login bug")
        );
        let mode = args.iter().position(|a| a == "--permission-mode");
        assert_eq!(
            mode.and_then(|p| args.get(p + 1)).map(String::as_str),
            Some("auto")
        );
        cfg.session_name = Some("   ".to_owned());
        assert!(!ClaudeEngineFactory::build_args(&cfg).contains(&"--name".to_owned()));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn ephemeral_turn_stop_and_drop_terminate_subprocess_cleanly() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let pid_file = tmp.path().join("claude.pid");
        let fake_claude = tmp.path().join("fake-claude-ephemeral");
        std::fs::write(
            &fake_claude,
            format!(
                "#!/bin/sh\necho $$ > {}\necho '{{\"type\":\"assistant\",\"message\":{{\"content\":[{{\"type\":\"text\",\"text\":\"quick answer\"}}]}}}}'\necho '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"duration_ms\":5,\"result\":\"quick answer\"}}'\nexec sleep 30\n",
                pid_file.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake_claude, std::fs::Permissions::from_mode(0o755)).unwrap();

        let factory = ClaudeEngineFactory::new(fake_claude.to_string_lossy(), None);
        let (handle, mut rx) = factory
            .spawn(LaunchConfig {
                acp: None,
                extra_env: Vec::new(),
                engine: EngineKind::ClaudeCode,
                engine_session_id: Uuid::new_v4(),
                resume: false,
                fork_from_session_id: None,
                workspace_path: tmp.path().to_path_buf(),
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
                extra_mcp_servers: Default::default(),
                antigravity_profile_dir: None,
            })
            .await
            .unwrap();

        let got_complete = tokio::time::timeout(Duration::from_secs(3), async {
            while let Some(ev) = rx.recv().await {
                if matches!(ev, EventPayload::TurnComplete { .. }) {
                    return true;
                }
            }
            false
        })
        .await
        .unwrap_or(false);
        assert!(got_complete);

        let pid: i32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();

        // Dropping handle without explicit stop() triggers kill_on_drop.
        drop(handle);
        drop(rx);

        // Wait briefly for OS process cleanup and verify PID is no longer alive.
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
            "expected ephemeral claude subprocess {pid} to exit on drop"
        );
    }

    #[test]
    fn has_claude_transcript_detects_non_empty_project_and_session_files() {
        let tmp = tempfile::tempdir().unwrap();
        let sid = Uuid::new_v4();
        let projects = tmp.path().join("projects").join("-tmp-demo-ws");
        std::fs::create_dir_all(&projects).unwrap();

        // Missing file -> false
        assert!(!has_claude_transcript(tmp.path(), sid));

        // Empty 0-byte file -> false
        let transcript = projects.join(format!("{sid}.jsonl"));
        std::fs::write(&transcript, "").unwrap();
        assert!(!has_claude_transcript(tmp.path(), sid));

        // Non-empty JSONL file -> true
        std::fs::write(&transcript, "{\"type\":\"user\"}\n").unwrap();
        assert!(has_claude_transcript(tmp.path(), sid));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn pre_resume_missing_transcript_starts_fresh_session_with_system_notice() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let claude_dir = tmp.path().join("claude-home");
        std::fs::create_dir_all(claude_dir.join("projects")).unwrap();

        let args_log = tmp.path().join("args.log");
        let fake_claude = tmp.path().join("fake-claude-preresume");
        std::fs::write(
            &fake_claude,
            format!(
                r#"#!/bin/sh
echo "$@" >> "{args}"
IFS= read -r _init_req || true
echo '{{"type":"system","subtype":"init","model":"claude-opus-5-5","claude_code_version":"2.1.336","permissionMode":"manual","apiKeySource":"none","tools":[],"mcp_servers":[{{"name":"hespa","status":"failed","error":"ECONNREFUSED"}}],"slash_commands":[]}}'
"#,
                args = args_log.display(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake_claude, std::fs::Permissions::from_mode(0o755)).unwrap();

        let sid = Uuid::new_v4();
        let factory = ClaudeEngineFactory::new(fake_claude.to_string_lossy(), None)
            .with_claude_config_dir(claude_dir);
        let (handle, mut rx) = factory
            .spawn(LaunchConfig {
                acp: None,
                extra_env: Vec::new(),
                engine: EngineKind::ClaudeCode,
                engine_session_id: sid,
                resume: true,
                fork_from_session_id: None,
                workspace_path: tmp.path().to_path_buf(),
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
                extra_mcp_servers: Default::default(),
                antigravity_profile_dir: None,
            })
            .await
            .unwrap();

        let mut events = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(3), async {
            while let Some(ev) = rx.recv().await {
                events.push(ev);
                if events.len() >= 3 {
                    break;
                }
            }
        })
        .await;
        handle.stop().await.unwrap();

        // Must have skipped `--resume` and launched `--session-id <sid>`.
        let logged = std::fs::read_to_string(&args_log).unwrap();
        assert!(
            !logged.contains("--resume"),
            "unexpected --resume in {logged}"
        );
        assert!(
            logged.contains(&format!("--session-id {sid}")),
            "expected --session-id {sid} in {logged}"
        );

        // Must emit a SystemNotice for missing transcript AND a SystemNotice for failed Hespa MCP.
        assert!(events.iter().any(|e| matches!(
            e,
            EventPayload::SystemNotice { message }
                if message.contains("No local Claude transcript found")
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            EventPayload::SystemNotice { message }
                if message.contains("Hespa MCP server") && message.contains("ECONNREFUSED")
        )));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn fast_nonzero_resume_failure_falls_back_to_fresh_session_with_notice() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let sid = Uuid::new_v4();

        // Plant a transcript file so pre-resume check passes, then make fake claude fail `--resume`.
        let claude_dir = tmp.path().join("claude-home");
        let proj_dir = claude_dir.join("projects").join("-tmp-ws");
        std::fs::create_dir_all(&proj_dir).unwrap();
        std::fs::write(
            proj_dir.join(format!("{sid}.jsonl")),
            "{\"corrupt\":true}\n",
        )
        .unwrap();

        let args_log = tmp.path().join("args.log");
        let fake_claude = tmp.path().join("fake-claude-resume-fail");
        std::fs::write(
            &fake_claude,
            format!(
                r#"#!/bin/sh
echo "$@" >> "{args}"
case "$*" in
  *"--resume"*)
    echo "No conversation found with session ID: {sid}" >&2
    exit 1
    ;;
  *)
    IFS= read -r _init_req || true
    echo '{{"type":"system","subtype":"init","model":"claude-opus-5-5","claude_code_version":"2.1.336","permissionMode":"manual","apiKeySource":"none","tools":[],"mcp_servers":[{{"name":"hespa","status":"connected"}}],"slash_commands":[]}}'
    ;;
esac
"#,
                args = args_log.display(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake_claude, std::fs::Permissions::from_mode(0o755)).unwrap();

        let factory = ClaudeEngineFactory::new(fake_claude.to_string_lossy(), None)
            .with_claude_config_dir(claude_dir)
            .with_resume_probe_timeout(Duration::from_secs(10));
        let (handle, mut rx) = factory
            .spawn(LaunchConfig {
                acp: None,
                extra_env: Vec::new(),
                engine: EngineKind::ClaudeCode,
                engine_session_id: sid,
                resume: true,
                fork_from_session_id: None,
                workspace_path: tmp.path().to_path_buf(),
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
                extra_mcp_servers: Default::default(),
                antigravity_profile_dir: None,
            })
            .await
            .unwrap();

        let mut events = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(3), async {
            while let Some(ev) = rx.recv().await {
                events.push(ev);
                if events.len() >= 2 {
                    break;
                }
            }
        })
        .await;
        handle.stop().await.unwrap();

        let logged = std::fs::read_to_string(&args_log).unwrap();
        let invocations: Vec<&str> = logged.lines().collect();
        assert_eq!(
            invocations.len(),
            2,
            "expected --resume attempt then fresh fallback: {logged}"
        );
        assert!(invocations[0].contains(&format!("--resume {sid}")));
        assert!(invocations[1].contains(&format!("--session-id {sid}")));

        assert!(events.iter().any(|e| matches!(
            e,
            EventPayload::SystemNotice { message }
                if message.contains("No conversation found")
                    && message.contains("started a fresh session")
        )));
        assert!(
            events
                .iter()
                .any(|e| matches!(e, EventPayload::SessionInit { .. }))
        );
    }

    #[tokio::test]
    async fn claude_model_catalog_reads_newest_cc_file_and_falls_back_to_aliases() {
        let tmp = tempfile::tempdir().unwrap();
        let claude_dir = tmp.path().join("claude-cfg");
        let catalog_dir = claude_dir.join("cache").join("model-catalog");
        std::fs::create_dir_all(&catalog_dir).unwrap();

        // 1. Fresh machine with empty catalog falls back cleanly to built-in aliases.
        let factory = ClaudeEngineFactory::default().with_claude_config_dir(claude_dir.clone());
        let fallback = factory.list_models().await;
        assert_eq!(
            fallback,
            vec![
                EngineModelInfo {
                    id: "opus".to_owned(),
                    display_name: "Opus".to_owned(),
                },
                EngineModelInfo {
                    id: "sonnet".to_owned(),
                    display_name: "Sonnet".to_owned(),
                },
                EngineModelInfo {
                    id: "haiku".to_owned(),
                    display_name: "Haiku".to_owned(),
                },
            ]
        );

        // 2. Older catalog, newer catalog, badges file (ignored), and non-cc file (ignored).
        let older = catalog_dir.join("aaa-cc.json");
        std::fs::write(
            &older,
            r#"{"catalog":{"config":{"models":[{"id":"old-model","name":"Old","section":"main"}]}}}"#,
        )
        .unwrap();
        // Ensure distinct mtime between older and newer catalog files.
        std::thread::sleep(Duration::from_millis(20));

        let newer = catalog_dir.join("bbb-cc.json");
        std::fs::write(
            &newer,
            r#"{
  "catalog": {
    "config": {
      "models": [
        {"id": "claude-opus-5-5", "name": "Opus 5.5", "short_name": "Opus", "section": "main"},
        {"id": "claude-sonnet-5-5", "short_name": "Sonnet", "section": "main"},
        {"id": "claude-haiku-5-5", "section": "main"},
        {"id": "claude-opus-5-5", "name": "Duplicate", "section": "main"},
        {"id": "claude-legacy-4", "name": "Legacy 4", "section": "overflow"}
      ]
    }
  }
}"#,
        )
        .unwrap();

        // Ignored sibling files (even if written later).
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(
            catalog_dir.join("zzz-cc.badges.json"),
            r#"{"catalog":{"config":{"models":[{"id":"badge-only","name":"Badge","section":"main"}]}}}"#,
        )
        .unwrap();
        std::fs::write(
            catalog_dir.join("published-other.json"),
            r#"{"catalog":{"config":{"models":[{"id":"other","name":"Other","section":"main"}]}}}"#,
        )
        .unwrap();

        let models = factory.list_models().await;
        assert_eq!(
            models,
            vec![
                EngineModelInfo {
                    id: "claude-opus-5-5".to_owned(),
                    display_name: "Opus 5.5".to_owned(),
                },
                EngineModelInfo {
                    id: "claude-sonnet-5-5".to_owned(),
                    display_name: "Sonnet".to_owned(),
                },
                EngineModelInfo {
                    id: "claude-haiku-5-5".to_owned(),
                    display_name: "claude-haiku-5-5".to_owned(),
                },
            ]
        );

        // 3. Catalog with no `section` field keeps all models.
        let no_section_dir = tmp.path().join("no-section");
        std::fs::create_dir_all(&no_section_dir).unwrap();
        std::fs::write(
            no_section_dir.join("only-cc.json"),
            r#"{"catalog":{"config":{"models":[{"id":"m1","name":"Model 1"},{"id":"m2","short_name":"M2"}]}}}"#,
        )
        .unwrap();
        assert_eq!(
            load_claude_models_from_catalog_dir(&no_section_dir),
            vec![
                EngineModelInfo {
                    id: "m1".to_owned(),
                    display_name: "Model 1".to_owned(),
                },
                EngineModelInfo {
                    id: "m2".to_owned(),
                    display_name: "M2".to_owned(),
                },
            ]
        );
    }
}
