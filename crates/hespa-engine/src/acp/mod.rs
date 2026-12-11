//! Generic Agent Client Protocol (ACP) client engine.
//!
//! Runs any ACP agent (OpenCode, Gemini CLI `--acp`, Antigravity `agy acp`, Goose, ...)
//! as a warm stdio JSON-RPC process per session, exactly as an ACP editor would:
//!
//! - `initialize` advertises workspace-jailed `fs/read_text_file` / `fs/write_text_file`
//!   (only when the agent runs on the host; sandboxed agents keep their own file tools)
//!   and no terminal capability, so agents keep using their native shell tools.
//! - `session/new` passes Hespa's loopback MCP server plus the bot's library MCP servers;
//!   `session/resume` (no replay) or `session/load` (replay suppressed) continue a
//!   session after a daemon restart. The ACP session id is persisted in the same `0o600`
//!   sidecar file the other adapters use.
//! - `session/prompt` turns stream `session/update` notifications that [`mapping`] turns
//!   into Hespa events; `session/cancel` interrupts.
//! - `session/request_permission` becomes Hespa's interactive `PermissionRequest`
//!   (`bypassPermissions` answers "allow" and `dontAsk` answers "reject" without asking).
//! - `session/set_mode`, `session/set_model` and `session/set_config_option` apply the
//!   bot's permission mode, model and reasoning effort when the agent offers them.
//!
//! Hespa never replaces the agent's system prompt or tools. The harness note is prepended
//! to the first prompt of a new session as a framed context block, except for agents that
//! announce an official system-prompt append (`agentCapabilities._meta.antigravity
//! .systemPrompt.append`, Antigravity CLI): those get it in `session/new` as
//! `_meta.antigravity.systemPrompt.append`, where it survives context compaction.

pub mod fs;
pub mod mapping;
pub mod presets;
pub mod wire;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use base64::Engine as _;
use hespa_proto::prompts::ACP_PERMISSION_OPTION;
use hespa_proto::{
    AcpAgentConfig, AcpPresetInfo, Attachment, AuthMode, EngineKind, EventPayload,
    PermissionBehavior, PermissionMode, ReasoningEffort, SandboxMode, SlashCommandInfo,
};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{Mutex, mpsc, oneshot, watch};
use tracing::{debug, warn};
use uuid::Uuid;

use self::mapping::{UpdateMapper, fallback_input};
use self::presets::{AcpPreset, find_preset, preset_for_command, probe_preset};
use self::wire::{
    AgentInfo, Choice, Incoming, PermissionOption, RpcError, SessionSetup, codes,
    initialize_params, mcp_servers_for_agent, notification_frame, parse_config_options,
    parse_incoming, parse_permission_options, permission_outcome, pick_option, request_frame,
    response_frame,
};
use crate::env::EnvProfile;
use crate::sandbox;
use crate::util::{
    MAX_INLINE_BINARY_BYTES, build_prompt_with_attachments, compute_loopback_no_proxy,
    configure_loopback_no_proxy, is_inline_raster_image_mime, load_native_session_id,
    native_session_sidecar_path, native_session_sidecar_path_for, persist_native_session_id,
    prepend_first_turn_context, read_hespa_mcp_config, spawn_stderr_drain_tracked,
};
use crate::{
    EngineCapabilities, EngineError, EngineFactory, EngineHandle, EngineHealth, LaunchConfig,
};

/// Time allowed for `initialize` (agents started through `npx` may install first).
const INIT_TIMEOUT: Duration = Duration::from_secs(90);
/// Time allowed for `session/new`, `session/load` and `session/resume` (MCP startup).
const SESSION_TIMEOUT: Duration = Duration::from_secs(120);
/// Time allowed for mode/model/config requests.
const CONTROL_TIMEOUT: Duration = Duration::from_secs(30);
/// How long an interrupted turn waits for the agent's `cancelled` stop reason before
/// Hespa ends it locally.
#[cfg(not(test))]
const CANCEL_GRACE: Duration = Duration::from_secs(10);
#[cfg(test)]
const CANCEL_GRACE: Duration = Duration::from_millis(500);
/// Event channel capacity (also buffers updates sent during the handshake).
const EVENT_CHANNEL: usize = 1024;
/// Environment variable carrying the session's MCP Bearer token.
pub const MCP_TOKEN_ENV: &str = "HESPA_MCP_BEARER_TOKEN";

/// The agent command line a session runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedAgent {
    pub binary: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub preset: Option<&'static AcpPreset>,
}

/// Preset name of the Antigravity CLI (`agy acp`).
const ANTIGRAVITY_PRESET: &str = "agy";

/// Factory spawning ACP agents. Also used by the Gemini and Antigravity engines to run
/// their CLIs over ACP when supported.
#[derive(Debug, Clone, Default)]
pub struct AcpEngineFactory {
    /// Binary overrides per preset name (`gemini_bin`, `agy_bin` from `config.toml`).
    binary_overrides: BTreeMap<String, String>,
    /// Successful ACP probes per binary: the ACP arguments it accepts.
    probe_cache: Arc<std::sync::Mutex<HashMap<String, Vec<String>>>>,
}

impl AcpEngineFactory {
    /// Uses `binary` instead of the preset's default binary for preset `name`.
    pub fn with_preset_binary(mut self, name: &str, binary: impl Into<String>) -> Self {
        self.binary_overrides.insert(name.to_owned(), binary.into());
        self
    }

    fn preset_binary(&self, preset: &AcpPreset) -> String {
        self.binary_overrides
            .get(preset.name)
            .cloned()
            .unwrap_or_else(|| preset.binary.to_owned())
    }

    fn cached_args(&self, binary: &str) -> Option<Vec<String>> {
        self.probe_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(binary)
            .cloned()
    }

    fn cache_args(&self, binary: &str, args: &[String]) {
        self.probe_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(binary.to_owned(), args.to_vec());
    }

    /// ACP arguments for `preset` run from `binary`, probing (and caching) `--help`.
    pub async fn preset_args(&self, preset: &AcpPreset, binary: &str) -> Option<Vec<String>> {
        if let Some(args) = self.cached_args(binary) {
            return Some(args);
        }
        let (args, _) = probe_preset(preset, Some(binary)).await?;
        self.cache_args(binary, &args);
        Some(args)
    }

    /// Detects all built-in presets (using binary overrides) for engine health listings.
    pub async fn detect_presets(&self) -> Vec<AcpPresetInfo> {
        let probes = presets::PRESETS.iter().map(|preset| {
            let binary = self.preset_binary(preset);
            async move {
                (
                    preset,
                    binary.clone(),
                    probe_preset(preset, Some(&binary)).await,
                )
            }
        });
        let mut out = Vec::new();
        for (preset, binary, probed) in futures_join(probes).await {
            let (args, version, available) = match probed {
                Some((args, version)) => {
                    self.cache_args(&binary, &args);
                    (args, version, true)
                }
                None => (
                    preset.args.iter().map(|a| (*a).to_owned()).collect(),
                    None,
                    false,
                ),
            };
            out.push(AcpPresetInfo {
                name: preset.name.to_owned(),
                display_name: preset.display_name.to_owned(),
                command: binary,
                args,
                available,
                version,
            });
        }
        out
    }

    /// Resolves a bot's ACP config into the command line to run.
    pub async fn resolve(&self, cfg: &AcpAgentConfig) -> Result<ResolvedAgent, EngineError> {
        if !cfg.command.trim().is_empty() {
            let preset = cfg
                .preset_name()
                .and_then(find_preset)
                .or_else(|| preset_for_command(&cfg.command));
            return Ok(ResolvedAgent {
                binary: cfg.command.trim().to_owned(),
                args: cfg.args.clone(),
                env: cfg.env.clone(),
                preset,
            });
        }
        let Some(name) = cfg.preset_name() else {
            return Err(EngineError::HealthCheck(
                "ACP bot has no agent configured: set a preset or a command".to_owned(),
            ));
        };
        let Some(preset) = find_preset(name) else {
            let known: Vec<&str> = presets::PRESETS.iter().map(|p| p.name).collect();
            return Err(EngineError::HealthCheck(format!(
                "unknown ACP preset `{name}` (known: {})",
                known.join(", ")
            )));
        };
        let binary = self.preset_binary(preset);
        if !crate::util::binary_exists_on_path(&binary) {
            return Err(EngineError::Spawn {
                binary,
                source: std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("{} is not installed or not on PATH", preset.display_name),
                ),
            });
        }
        let args = match self.preset_args(preset, &binary).await {
            Some(args) => args,
            None => {
                return Err(EngineError::HealthCheck(format!(
                    "`{binary}` does not support the Agent Client Protocol; update {}",
                    preset.display_name
                )));
            }
        };
        Ok(ResolvedAgent {
            binary,
            args: if cfg.args.is_empty() {
                args
            } else {
                cfg.args.clone()
            },
            env: cfg.env.clone(),
            preset: Some(preset),
        })
    }

    /// Spawns `agent` for `config` and performs the ACP handshake.
    pub async fn spawn_agent(
        &self,
        mut config: LaunchConfig,
        mut agent: ResolvedAgent,
    ) -> Result<(Box<dyn EngineHandle>, mpsc::Receiver<EventPayload>), EngineError> {
        sandbox::ensure_runtime_available(config.sandbox)?;
        let mcp = read_hespa_mcp_config(config.mcp_config_path.as_deref());
        if agent.preset.map(|p| p.name) == Some("opencode") {
            // Hespa's loopback MCP URL is not reachable from a sandbox container.
            let hespa_mcp_url = mcp
                .as_ref()
                .filter(|_| config.sandbox == SandboxMode::Off)
                .map(|m| m.url.as_str());
            add_opencode_inline_config(&mut config, &mut agent, hespa_mcp_url);
        }
        let token_env: Vec<(String, String)> = mcp
            .as_ref()
            .and_then(|m| m.bearer_token.clone())
            .map(|t| vec![(MCP_TOKEN_ENV.to_owned(), t)])
            .unwrap_or_default();
        let auth_env = auth_env(&config.auth_mode, agent.preset)?;

        let (spawned_binary, mut cmd) = if config.sandbox == SandboxMode::Off {
            let mut cmd = Command::new(&agent.binary);
            cmd.args(&agent.args)
                .current_dir(&config.workspace_path)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);
            crate::env::apply_filtered_env(&mut cmd, EnvProfile::Engine(EngineKind::Acp));
            if let Some(preset) = agent.preset {
                crate::env::inherit_prefixes(&mut cmd, preset.env_prefixes);
            }
            configure_loopback_no_proxy(&mut cmd);
            cmd.envs(config.extra_env.iter().map(|(k, v)| (k, v)));
            for (k, v) in auth_env.iter().chain(token_env.iter()) {
                cmd.env(k, v);
            }
            for (k, v) in &agent.env {
                cmd.env(k, v);
            }
            (agent.binary.clone(), cmd)
        } else {
            let no_proxy = compute_loopback_no_proxy(!config.sandbox_network_none);
            let mut scoped = vec![
                ("NO_PROXY".to_owned(), no_proxy.clone()),
                ("no_proxy".to_owned(), no_proxy),
            ];
            scoped.extend(auth_env.iter().cloned());
            scoped.extend(token_env.iter().cloned());
            scoped.extend(agent.env.iter().map(|(k, v)| (k.clone(), v.clone())));
            scoped.extend(
                config
                    .extra_env
                    .iter()
                    .filter(|(k, _)| k == presets::OPENCODE_CONFIG_CONTENT_VAR)
                    .cloned(),
            );
            sandbox::build_container_command(&config, &agent.binary, &agent.args, &scoped)?
        };

        let mut child =
            crate::util::spawn_with_busy_retry(&mut cmd).map_err(|source| EngineError::Spawn {
                binary: spawned_binary.clone(),
                source,
            })?;
        let stdin = child.stdin.take().ok_or(EngineError::StdinClosed)?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| EngineError::HealthCheck("missing stdout pipe".to_owned()))?;
        let (stderr, stderr_done) = spawn_stderr_drain_tracked(child.stderr.take());

        let (tx, rx) = mpsc::channel(EVENT_CHANNEL);
        let shared = Arc::new(Shared {
            label: agent.binary.clone(),
            writer: Mutex::new(Some(stdin)),
            pending: std::sync::Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            events: std::sync::Mutex::new(Some(tx)),
            state: std::sync::Mutex::new(State {
                permissions: config.permissions,
                mapper: match agent.preset.map(|p| p.name) {
                    Some(ANTIGRAVITY_PRESET) => UpdateMapper::antigravity(),
                    Some("opencode") => UpdateMapper::opencode(),
                    _ => UpdateMapper::default(),
                },
                ..State::default()
            }),
            workspace: config.workspace_path.clone(),
            fs_enabled: config.sandbox == SandboxMode::Off,
            stderr,
            stderr_done,
            closed: AtomicBool::new(false),
        });
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        tokio::spawn(supervise(child, shutdown_rx));
        tokio::spawn(read_loop(Arc::clone(&shared), stdout));

        let handle = AcpHandle {
            shared: Arc::clone(&shared),
            shutdown_tx,
            context_note: std::sync::Mutex::new(None),
        };
        match handshake(&shared, &config, mcp).await {
            Ok(HandshakeOutcome {
                resumed,
                note_in_system_prompt,
            }) => {
                // The note goes into the agent's system prompt when it offers that
                // (Antigravity); otherwise it is prepended to the first prompt.
                if !resumed && !note_in_system_prompt {
                    *handle
                        .context_note
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner) = config
                        .append_system_prompt
                        .clone()
                        .filter(|s| !s.trim().is_empty());
                }
                Ok((Box::new(handle), rx))
            }
            Err(err) => {
                let _ = handle.shutdown_tx.send(true);
                Err(err)
            }
        }
    }
}

/// `tokio::spawn`-based join for a set of `'static` futures.
async fn futures_join<F, T>(futures: impl IntoIterator<Item = F>) -> Vec<T>
where
    F: std::future::Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    let handles: Vec<_> = futures.into_iter().map(tokio::spawn).collect();
    let mut out = Vec::with_capacity(handles.len());
    for handle in handles {
        if let Ok(v) = handle.await {
            out.push(v);
        }
    }
    out
}

/// Auth variables for the agent process from the bot's auth mode. API keys go to the
/// preset's key variable, or keep their own name for custom agents.
fn auth_env(
    auth_mode: &AuthMode,
    preset: Option<&AcpPreset>,
) -> Result<Vec<(String, String)>, EngineError> {
    let read = |var: &str| {
        crate::secrets::resolve_env_secret(var)
            .ok_or_else(|| EngineError::MissingEnvVar(var.to_owned()))
    };
    match auth_mode {
        AuthMode::Subscription => Ok(Vec::new()),
        AuthMode::ApiKey { env_var } => {
            let target = preset.and_then(|p| p.api_key_var).unwrap_or(env_var);
            Ok(vec![(target.to_owned(), read(env_var)?)])
        }
        AuthMode::CustomEndpoint {
            base_url,
            api_key_env,
        } => {
            let target = preset
                .and_then(|p| p.endpoint_key_var.or(p.api_key_var))
                .unwrap_or(api_key_env);
            let mut out = Vec::with_capacity(2);
            // An empty `api_key_env` means the endpoint needs no key (local servers).
            if !api_key_env.trim().is_empty() {
                out.push((target.to_owned(), read(api_key_env)?));
            }
            if let Some(var) = preset.and_then(|p| p.base_url_var) {
                out.push((var.to_owned(), base_url.clone()));
            }
            Ok(out)
        }
    }
}

async fn supervise(mut child: Child, mut shutdown: watch::Receiver<bool>) {
    let exited = tokio::select! {
        _ = child.wait() => true,
        _ = wait_for_shutdown(&mut shutdown) => false,
    };
    if !exited {
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
}

async fn wait_for_shutdown(rx: &mut watch::Receiver<bool>) {
    loop {
        if *rx.borrow() {
            return;
        }
        if rx.changed().await.is_err() {
            return;
        }
    }
}

type Reply = oneshot::Sender<Result<Value, RpcError>>;

#[derive(Debug)]
struct PendingPermission {
    rpc_id: Value,
    options: Vec<PermissionOption>,
}

#[derive(Debug, Clone, Copy)]
struct ActiveTurn {
    generation: u64,
    started: Instant,
    interrupted: bool,
}

#[derive(Debug, Default)]
struct State {
    session_id: Option<String>,
    agent: AgentInfo,
    setup: SessionSetup,
    commands: Vec<SlashCommandInfo>,
    mcp_names: Vec<String>,
    mapper: UpdateMapper,
    /// Id of a pending `session/load`: its history replay is not re-emitted.
    replay_request: Option<u64>,
    turn: Option<ActiveTurn>,
    turn_counter: u64,
    permissions: PermissionMode,
    perms: HashMap<String, PendingPermission>,
    perm_counter: u64,
    init_emitted: bool,
}

impl State {
    fn session_init(&self, configured_model: Option<&str>) -> EventPayload {
        EventPayload::SessionInit {
            model: self
                .setup
                .current_model
                .clone()
                .or_else(|| configured_model.map(str::to_owned))
                .unwrap_or_default(),
            claude_code_version: self.agent.label(),
            permission_mode: self
                .setup
                .current_mode
                .clone()
                .unwrap_or_else(|| self.permissions.as_cli_arg().to_owned()),
            api_key_source: String::new(),
            tools: Vec::new(),
            mcp_servers: self.mcp_names.clone(),
            slash_commands: self.commands.clone(),
        }
    }
}

#[derive(Debug)]
struct Shared {
    label: String,
    writer: Mutex<Option<ChildStdin>>,
    pending: std::sync::Mutex<HashMap<u64, Reply>>,
    next_id: AtomicU64,
    events: std::sync::Mutex<Option<mpsc::Sender<EventPayload>>>,
    state: std::sync::Mutex<State>,
    workspace: PathBuf,
    fs_enabled: bool,
    stderr: Arc<Mutex<String>>,
    /// Becomes `true` once the agent's stderr hit EOF (see `exit_detail`).
    stderr_done: watch::Receiver<bool>,
    closed: AtomicBool,
}

impl Shared {
    fn with_state<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        f(&mut guard)
    }

    async fn emit(&self, events: Vec<EventPayload>) {
        if events.is_empty() {
            return;
        }
        let sender = self
            .events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let Some(tx) = sender else {
            return;
        };
        for ev in events {
            if tx.send(ev).await.is_err() {
                return;
            }
        }
    }

    async fn write(&self, frame: &Value) -> Result<(), EngineError> {
        let mut line = serde_json::to_vec(frame)?;
        line.push(b'\n');
        let mut guard = self.writer.lock().await;
        let stdin = guard.as_mut().ok_or(EngineError::StdinClosed)?;
        stdin.write_all(&line).await?;
        stdin.flush().await?;
        Ok(())
    }

    fn allocate_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    async fn request_with_id(
        &self,
        id: u64,
        method: &str,
        params: Value,
    ) -> Result<oneshot::Receiver<Result<Value, RpcError>>, EngineError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(EngineError::StdinClosed);
        }
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, tx);
        if let Err(err) = self.write(&request_frame(id, method, params)).await {
            self.pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&id);
            return Err(err);
        }
        Ok(rx)
    }

    async fn exit_detail(&self) -> String {
        // The agent usually prints its crash reason right before exiting; give the stderr
        // drain a moment to reach EOF so that reason is part of the report.
        let mut done = self.stderr_done.clone();
        let _ = tokio::time::timeout(Duration::from_secs(1), done.wait_for(|d| *d)).await;
        let stderr = self.stderr.lock().await.trim().to_owned();
        let tail: String = stderr
            .lines()
            .rev()
            .take(8)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join("\n");
        if tail.is_empty() {
            format!("ACP agent `{}` exited", self.label)
        } else {
            format!("ACP agent `{}` exited: {tail}", self.label)
        }
    }

    async fn await_reply(
        &self,
        method: &str,
        rx: oneshot::Receiver<Result<Value, RpcError>>,
        timeout: Duration,
    ) -> Result<Value, EngineError> {
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(Ok(value))) => Ok(value),
            Ok(Ok(Err(err))) => Err(rpc_engine_error(method, &err)),
            Ok(Err(_)) => Err(EngineError::HealthCheck(self.exit_detail().await)),
            Err(_) => Err(EngineError::ControlRequest {
                subtype: method.to_owned(),
                message: format!("no response within {}s", timeout.as_secs()),
            }),
        }
    }

    async fn call(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, EngineError> {
        let rx = self
            .request_with_id(self.allocate_id(), method, params)
            .await?;
        self.await_reply(method, rx, timeout).await
    }

    async fn respond(&self, id: &Value, result: Result<Value, RpcError>) {
        if let Err(err) = self.write(&response_frame(id, result)).await {
            debug!(agent = %self.label, error = %err, "failed answering ACP agent request");
        }
    }

    fn on_response(&self, id: &Value, result: Result<Value, RpcError>) {
        let Some(id) = wire::id_as_u64(id) else {
            return;
        };
        self.with_state(|st| {
            if st.replay_request == Some(id) {
                st.replay_request = None;
            }
        });
        let reply = self
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&id);
        if let Some(reply) = reply {
            let _ = reply.send(result);
        }
    }

    async fn on_notification(&self, method: &str, params: &Value) {
        match method {
            "session/update" => {
                let Some(update) = params.get("update") else {
                    return;
                };
                let events = self.with_state(|st| {
                    if let (Some(ours), Some(theirs)) = (
                        st.session_id.as_deref(),
                        params.get("sessionId").and_then(Value::as_str),
                    ) && ours != theirs
                    {
                        return Vec::new();
                    }
                    let kind = update
                        .get("sessionUpdate")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let replaying = st.replay_request.is_some();
                    if replaying
                        && matches!(
                            kind,
                            "user_message_chunk"
                                | "agent_message_chunk"
                                | "agent_thought_chunk"
                                | "tool_call"
                                | "tool_call_update"
                                | "plan"
                        )
                    {
                        return Vec::new();
                    }
                    let (mut events, facts) = st.mapper.on_update(update);
                    if let Some(commands) = facts.commands
                        && commands != st.commands
                    {
                        st.commands = commands;
                        if st.init_emitted {
                            events.push(st.session_init(None));
                        }
                    }
                    if let Some(mode) = facts.current_mode
                        && st.setup.current_mode.as_deref() != Some(mode.as_str())
                    {
                        if st.turn.is_some() && !replaying {
                            events.push(EventPayload::SystemNotice {
                                message: format!("Agent switched to mode `{mode}`"),
                            });
                        }
                        st.setup.current_mode = Some(mode);
                    }
                    if let Some(options) = facts.config_options {
                        st.setup.config_options = parse_config_options(Some(&options));
                    }
                    events
                });
                self.emit(events).await;
            }
            "$/cancel_request" => {
                let Some(request_id) = params.get("requestId").or_else(|| params.get("id")) else {
                    return;
                };
                let withdrawn = self.with_state(|st| {
                    let key = st
                        .perms
                        .iter()
                        .find(|(_, p)| same_id(&p.rpc_id, request_id))
                        .map(|(k, _)| k.clone());
                    key.inspect(|k| {
                        st.perms.remove(k);
                    })
                });
                if let Some(request_id) = withdrawn {
                    self.emit(vec![EventPayload::PermissionCancelled {
                        request_id,
                        reason: "Withdrawn by the agent".to_owned(),
                    }])
                    .await;
                }
            }
            other => debug!(agent = %self.label, method = other, "ignoring ACP notification"),
        }
    }

    async fn on_request(self: &Arc<Self>, id: Value, method: String, params: Value) {
        match method.as_str() {
            "session/request_permission" => self.on_permission_request(id, &params).await,
            "fs/read_text_file" | "fs/write_text_file" if self.fs_enabled => {
                let shared = Arc::clone(self);
                tokio::spawn(async move {
                    let result = if method == "fs/read_text_file" {
                        fs::read_text_file(&shared.workspace, &params).await
                    } else {
                        fs::write_text_file(&shared.workspace, &params).await
                    };
                    shared.respond(&id, result).await;
                });
            }
            _ => {
                self.respond(
                    &id,
                    Err(RpcError::new(
                        codes::METHOD_NOT_FOUND,
                        format!("method `{method}` is not supported by Hespa"),
                    )),
                )
                .await;
            }
        }
    }

    async fn on_permission_request(&self, id: Value, params: &Value) {
        let options = parse_permission_options(params);
        let tool_call = params.get("toolCall").cloned().unwrap_or(Value::Null);
        enum Decision {
            Answer(Option<String>),
            Ask(EventPayload),
        }
        let (announced, decision) = self.with_state(|st| {
            let (tool_use_id, tool_name, title, input) = if tool_call.is_object() {
                st.mapper.permission_view(&tool_call)
            } else {
                (None, "Tool".to_owned(), String::new(), fallback_input(""))
            };
            let announced = st.mapper.announce_for_permission(tool_use_id.as_deref());
            let decision = match st.permissions {
                PermissionMode::BypassPermissions => Decision::Answer(
                    pick_option(&options, &["allow_once", "allow_always"]).map(|o| o.id.clone()),
                ),
                PermissionMode::DontAsk => Decision::Answer(
                    pick_option(&options, &["reject_once", "reject_always"]).map(|o| o.id.clone()),
                ),
                _ => {
                    st.perm_counter += 1;
                    let request_id = format!("acp-{}", st.perm_counter);
                    let suggestions: Vec<Value> = options
                        .iter()
                        .filter(|o| o.kind == "allow_always")
                        .take(1)
                        .map(|o| {
                            json!({
                                "type": ACP_PERMISSION_OPTION,
                                "optionId": o.id,
                                "name": o.name,
                            })
                        })
                        .collect();
                    st.perms.insert(
                        request_id.clone(),
                        PendingPermission {
                            rpc_id: id.clone(),
                            options: options.clone(),
                        },
                    );
                    Decision::Ask(EventPayload::PermissionRequest {
                        request_id,
                        tool_use_id,
                        tool_name,
                        description: (!title.trim().is_empty()).then_some(title),
                        input,
                        suggestions,
                    })
                }
            };
            (announced, decision)
        });
        if !announced.is_empty() {
            self.emit(announced).await;
        }
        match decision {
            Decision::Answer(option) => {
                self.respond(&id, Ok(permission_outcome(option.as_deref())))
                    .await;
            }
            Decision::Ask(event) => self.emit(vec![event]).await,
        }
    }

    /// Ends turn `generation` (no-op when it already ended) with the prompt outcome.
    async fn finish_turn(&self, generation: u64, outcome: Result<Value, String>) {
        let events = self.with_state(|st| {
            let Some(turn) = st.turn.filter(|t| t.generation == generation) else {
                return Vec::new();
            };
            st.turn = None;
            let mut events: Vec<EventPayload> = st
                .perms
                .drain()
                .map(|(request_id, _)| EventPayload::PermissionCancelled {
                    request_id,
                    reason: "Turn ended".to_owned(),
                })
                .collect();
            let duration = u64::try_from(turn.started.elapsed().as_millis()).unwrap_or(u64::MAX);
            let outcome_ref = match &outcome {
                Ok(v) => Ok(v),
                Err(e) => Err(e.as_str()),
            };
            events.extend(
                st.mapper
                    .finish_turn(outcome_ref, duration, turn.interrupted),
            );
            events
        });
        self.emit(events).await;
    }

    async fn on_exit(&self) {
        self.closed.store(true, Ordering::Release);
        let replies: Vec<Reply> = self
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain()
            .map(|(_, r)| r)
            .collect();
        drop(replies);
        let generation = self.with_state(|st| st.turn.map(|t| t.generation));
        if let Some(generation) = generation {
            let detail = self.exit_detail().await;
            self.finish_turn(generation, Err(detail)).await;
        }
        let _ = self.writer.lock().await.take();
        let _ = self
            .events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
    }
}

fn same_id(a: &Value, b: &Value) -> bool {
    a == b || matches!((wire::id_as_u64(a), wire::id_as_u64(b)), (Some(x), Some(y)) if x == y)
}

fn rpc_engine_error(method: &str, err: &RpcError) -> EngineError {
    EngineError::ControlRequest {
        subtype: method.to_owned(),
        message: err.display(),
    }
}

async fn read_loop(shared: Arc<Shared>, stdout: ChildStdout) {
    let mut lines = BufReader::new(stdout).lines();
    loop {
        match lines.next_line().await {
            Ok(Some(line)) => match parse_incoming(&line) {
                Some(Incoming::Response { id, result }) => shared.on_response(&id, result),
                Some(Incoming::Notification { method, params }) => {
                    shared.on_notification(&method, &params).await;
                }
                Some(Incoming::Request { id, method, params }) => {
                    shared.on_request(id, method, params).await;
                }
                None => {
                    if !line.trim().is_empty() {
                        debug!(agent = %shared.label, line = %line.trim(), "skipping non-JSON-RPC ACP output");
                    }
                }
            },
            Ok(None) => break,
            Err(err) => {
                warn!(agent = %shared.label, error = %err, "failed reading ACP agent output");
                break;
            }
        }
    }
    shared.on_exit().await;
}

/// Adds OpenCode's inline configuration (permission prompts, Hespa's MCP server without
/// Code Mode) to the launch environment of an OpenCode session. Endpoint bots already
/// define Hespa's server in their generated profile (`PROFILE_MCP_SERVER_ENV`).
fn add_opencode_inline_config(
    config: &mut LaunchConfig,
    agent: &mut ResolvedAgent,
    hespa_mcp_url: Option<&str>,
) {
    let var = presets::OPENCODE_CONFIG_CONTENT_VAR;
    // Same precedence as the launch: the agent's own `env` over the bot's extra env. The
    // merged value replaces both.
    let explicit = agent.env.remove(var).or_else(|| {
        config
            .extra_env
            .iter()
            .rev()
            .find(|(k, _)| k == var)
            .map(|(_, v)| v.clone())
    });
    let existing = explicit.or_else(|| std::env::var(var).ok());
    let profile_defines_hespa = config
        .extra_env
        .iter()
        .any(|(k, v)| k == presets::PROFILE_MCP_SERVER_ENV && !v.trim().is_empty());
    let hespa = hespa_mcp_url
        .filter(|_| !profile_defines_hespa)
        .map(|url| (HESPA_MCP_SERVER_NAME, url, MCP_TOKEN_ENV));
    let content = presets::opencode_inline_config(existing.as_deref(), hespa);
    config.extra_env.retain(|(k, _)| k != var);
    config.extra_env.push((var.to_owned(), content));
    if hespa.is_some() {
        config.extra_env.push((
            presets::PROFILE_MCP_SERVER_ENV.to_owned(),
            HESPA_MCP_SERVER_NAME.to_owned(),
        ));
    }
}

/// Name of Hespa's MCP server in agent configurations.
const HESPA_MCP_SERVER_NAME: &str = "hespa";

/// Normalizes a mode id for loose comparison (`accept-edits` == `acceptEdits`).
fn norm_id(id: &str) -> String {
    id.chars()
        .filter(char::is_ascii_alphanumeric)
        .collect::<String>()
        .to_ascii_lowercase()
}

/// The agent session mode that matches a Hespa permission mode, if the agent offers one.
pub fn mode_for_permission(mode: PermissionMode, available: &[Choice]) -> Option<String> {
    // Every mode but `plan` falls back to the agent's normal mode (`default`, OpenCode
    // `build`), so leaving plan mode never keeps the agent in it; Hespa answers the
    // agent's permission requests per mode itself.
    let candidates: &[&str] = match mode {
        PermissionMode::BypassPermissions => &[
            "bypassPermissions",
            "yolo",
            "bypass",
            "fullAccess",
            "autoApprove",
            "default",
            "build",
        ],
        PermissionMode::AcceptEdits => {
            &["acceptEdits", "autoEdit", "autoEdits", "default", "build"]
        }
        PermissionMode::Plan => &["plan"],
        PermissionMode::Auto => &["auto", "default", "build"],
        PermissionMode::Manual | PermissionMode::DontAsk => &["default", "ask", "manual", "build"],
    };
    candidates.iter().find_map(|c| {
        let want = norm_id(c);
        available
            .iter()
            .find(|m| norm_id(&m.id) == want)
            .map(|m| m.id.clone())
    })
}

/// Thought-level config values for a reasoning effort, most specific first.
fn effort_values(effort: ReasoningEffort) -> &'static [&'static str] {
    match effort {
        ReasoningEffort::Default => &[],
        ReasoningEffort::Low => &["low"],
        ReasoningEffort::Medium => &["medium"],
        ReasoningEffort::High => &["high"],
        ReasoningEffort::XHigh => &["xhigh", "extra", "max"],
        ReasoningEffort::Max => &["max", "xhigh"],
    }
}

/// `initialize` + session setup + bot settings. Returns whether an existing session was
/// resumed (its context is already known to the agent).
/// Result of the ACP handshake.
struct HandshakeOutcome {
    /// An earlier session was resumed or loaded (its first prompt already carried the
    /// harness note, or its system prompt keeps it).
    resumed: bool,
    /// The harness note was passed in `session/new` as a system-prompt append.
    note_in_system_prompt: bool,
}

async fn handshake(
    shared: &Arc<Shared>,
    config: &LaunchConfig,
    mcp: Option<crate::util::HespaMcpConfig>,
) -> Result<HandshakeOutcome, EngineError> {
    let init = shared
        .call(
            "initialize",
            initialize_params(shared.fs_enabled),
            INIT_TIMEOUT,
        )
        .await?;
    let agent = AgentInfo::from_initialize(&init);
    if agent.protocol_version != wire::PROTOCOL_VERSION {
        return Err(EngineError::HealthCheck(format!(
            "ACP agent `{}` speaks protocol version {}, Hespa supports {}",
            shared.label,
            agent.protocol_version,
            wire::PROTOCOL_VERSION
        )));
    }
    if !matches!(config.auth_mode, AuthMode::Subscription)
        && let Some((method_id, _)) = agent.auth_methods.iter().find(|(id, _)| {
            let n = norm_id(id);
            n.contains("apikey")
        })
        && let Err(err) = shared
            .call(
                "authenticate",
                json!({ "methodId": method_id }),
                CONTROL_TIMEOUT,
            )
            .await
    {
        warn!(agent = %shared.label, error = %err, "ACP authenticate with API key failed");
    }

    let mut servers = config.extra_mcp_servers.clone();
    // A generated agent profile (OpenCode endpoint bots) may define Hespa's server itself.
    let profile_server = config
        .extra_env
        .iter()
        .find(|(k, _)| k == presets::PROFILE_MCP_SERVER_ENV)
        .map(|(_, v)| v.clone())
        .filter(|v| !v.trim().is_empty());
    if let Some(mcp) = mcp.as_ref().filter(|_| profile_server.is_none()) {
        let mut entry = json!({"type": "http", "url": mcp.url});
        if let (Some(token), Some(obj)) = (&mcp.bearer_token, entry.as_object_mut()) {
            obj.insert(
                "headers".to_owned(),
                json!({"Authorization": format!("Bearer {token}")}),
            );
        }
        servers.insert("hespa".to_owned(), entry);
    }
    let (mcp_servers, skipped) = mcp_servers_for_agent(&servers, &agent);
    let mcp_names: Vec<String> = mcp_servers
        .iter()
        .filter_map(|s| s.get("name").and_then(Value::as_str).map(str::to_owned))
        .chain(profile_server)
        .collect();
    shared.with_state(|st| {
        st.agent = agent.clone();
        st.mapper.set_mcp_servers(mcp_names.clone());
        st.mcp_names = mcp_names;
    });

    let mut notices = Vec::new();
    if !skipped.is_empty() {
        notices.push(format!(
            "ACP agent cannot connect to MCP server(s) {} (HTTP/SSE MCP not supported by the agent)",
            skipped.join(", ")
        ));
    }
    let cwd = config.workspace_path.to_string_lossy().into_owned();
    let sidecar = native_session_sidecar_path(config);
    let stored = if config.resume {
        load_native_session_id(sidecar.as_deref())
    } else {
        None
    };

    let mut resumed: Option<SessionSetup> = None;
    if let Some(sid) = stored.as_deref() {
        let params = json!({"sessionId": sid, "cwd": cwd, "mcpServers": mcp_servers});
        if agent.resume_session {
            shared.with_state(|st| st.session_id = Some(sid.to_owned()));
            match shared
                .call("session/resume", params.clone(), SESSION_TIMEOUT)
                .await
            {
                Ok(result) => resumed = Some(SessionSetup::from_result(&result)),
                Err(err) => debug!(error = %err, "ACP session/resume failed"),
            }
        }
        if resumed.is_none() && agent.load_session {
            shared.with_state(|st| st.session_id = Some(sid.to_owned()));
            let id = shared.allocate_id();
            shared.with_state(|st| st.replay_request = Some(id));
            let result = match shared.request_with_id(id, "session/load", params).await {
                Ok(rx) => {
                    shared
                        .await_reply("session/load", rx, SESSION_TIMEOUT)
                        .await
                }
                Err(err) => Err(err),
            };
            shared.with_state(|st| st.replay_request = None);
            match result {
                Ok(result) => resumed = Some(SessionSetup::from_result(&result)),
                Err(err) => debug!(error = %err, "ACP session/load failed"),
            }
        }
        if let Some(setup) = resumed.as_mut() {
            setup.session_id = Some(sid.to_owned());
        } else {
            shared.with_state(|st| st.session_id = None);
            notices
                .push("Could not resume the previous ACP session; started a new one.".to_owned());
        }
    } else if let Some(parent) = config.fork_from_session_id {
        let parent_sid = native_session_sidecar_path_for(config, parent)
            .and_then(|path| load_native_session_id(Some(&path)));
        match parent_sid {
            Some(parent_sid) if agent.fork_session => {
                let params =
                    json!({"sessionId": parent_sid, "cwd": cwd, "mcpServers": mcp_servers});
                match shared.call("session/fork", params, SESSION_TIMEOUT).await {
                    Ok(result) => {
                        let setup = SessionSetup::from_result(&result);
                        if setup.session_id.is_some() {
                            resumed = Some(setup);
                        } else {
                            notices.push(
                                "The ACP agent returned no session from `session/fork`; started a new session."
                                    .to_owned(),
                            );
                        }
                    }
                    Err(err) => {
                        debug!(error = %err, "ACP session/fork failed");
                        notices.push(format!(
                            "Could not fork the ACP session ({err}); started a new session."
                        ));
                    }
                }
            }
            Some(_) => notices
                .push("This ACP agent cannot fork sessions; started a new session.".to_owned()),
            None => notices.push(
                "The parent session has no ACP conversation yet; started a new session.".to_owned(),
            ),
        }
    }

    let was_resumed = resumed.is_some();
    // Antigravity keeps a `session/new` system-prompt append for the whole conversation
    // (also across `session/resume` / `session/load`, where a second append would be
    // added next to it), so it is sent for new sessions only.
    let system_note = config
        .append_system_prompt
        .as_deref()
        .map(str::trim)
        .filter(|n| agent.system_prompt_append && !n.is_empty());
    let mut note_in_system_prompt = false;
    let setup = match resumed {
        Some(setup) => setup,
        None => {
            note_in_system_prompt = system_note.is_some();
            let result = shared
                .call(
                    "session/new",
                    wire::session_new_params(&cwd, &mcp_servers, system_note),
                    SESSION_TIMEOUT,
                )
                .await
                .map_err(|err| auth_hint(err, &agent, &shared.label))?;
            let setup = SessionSetup::from_result(&result);
            if setup.session_id.is_none() {
                return Err(EngineError::HealthCheck(
                    "ACP agent returned no sessionId from session/new".to_owned(),
                ));
            }
            setup
        }
    };
    if let Some(sid) = setup.session_id.as_deref() {
        persist_native_session_id(sidecar.as_deref(), sid);
    }
    shared.with_state(|st| {
        st.session_id = setup.session_id.clone();
        st.setup = setup;
    });

    apply_permission_mode(shared, config.permissions).await;
    if let Some(model) = config
        .model
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())
        && let Err(err) = apply_model(shared, model).await
    {
        notices.push(format!("Could not select model `{model}`: {err}"));
    }
    apply_effort(shared, config.effort).await;

    let mut events: Vec<EventPayload> = notices
        .into_iter()
        .map(|message| EventPayload::SystemNotice { message })
        .collect();
    let init = shared.with_state(|st| {
        st.init_emitted = true;
        st.session_init(config.model.as_deref())
    });
    events.insert(0, init);
    shared.emit(events).await;
    Ok(HandshakeOutcome {
        resumed: was_resumed,
        note_in_system_prompt,
    })
}

fn auth_hint(err: EngineError, agent: &AgentInfo, label: &str) -> EngineError {
    let EngineError::ControlRequest { subtype, message } = &err else {
        return err;
    };
    let lower = message.to_ascii_lowercase();
    if lower.contains("auth") || lower.contains("login") || lower.contains("credential") {
        let methods: Vec<&str> = agent.auth_methods.iter().map(|(_, n)| n.as_str()).collect();
        let how = if methods.is_empty() {
            String::new()
        } else {
            format!(" (agent offers: {})", methods.join(", "))
        };
        return EngineError::ControlRequest {
            subtype: subtype.clone(),
            message: format!(
                "{message}. Log in once by running `{label}` interactively in a terminal{how}."
            ),
        };
    }
    err
}

async fn apply_permission_mode(shared: &Arc<Shared>, mode: PermissionMode) {
    // Agents list their modes in `modes` (`session/set_mode`) or, like OpenCode 2.5, only
    // as a `configOptions` entry of category `mode` (`session/set_config_option`).
    let target = shared.with_state(|st| {
        st.permissions = mode;
        if !st.setup.modes.is_empty() {
            let target = mode_for_permission(mode, &st.setup.modes)?;
            return (st.setup.current_mode.as_deref() != Some(target.as_str()))
                .then(|| (st.session_id.clone(), None, target));
        }
        let option = st.setup.config_option("mode")?;
        let target = mode_for_permission(mode, &option.values)?;
        (option.current.as_deref() != Some(target.as_str()))
            .then(|| (st.session_id.clone(), Some(option.id.clone()), target))
    });
    let Some((Some(sid), config_id, mode_id)) = target else {
        return;
    };
    match config_id {
        None => match shared
            .call(
                "session/set_mode",
                json!({"sessionId": sid, "modeId": mode_id}),
                CONTROL_TIMEOUT,
            )
            .await
        {
            Ok(_) => shared.with_state(|st| st.setup.current_mode = Some(mode_id)),
            Err(err) => warn!(agent = %shared.label, error = %err, "ACP session/set_mode failed"),
        },
        Some(config_id) => match shared
            .call(
                "session/set_config_option",
                json!({"sessionId": sid, "configId": config_id, "value": mode_id}),
                CONTROL_TIMEOUT,
            )
            .await
        {
            Ok(result) => shared.with_state(|st| match result.get("configOptions") {
                Some(options) => st.setup.config_options = parse_config_options(Some(options)),
                None => {
                    if let Some(opt) = st
                        .setup
                        .config_options
                        .iter_mut()
                        .find(|o| o.id == config_id)
                    {
                        opt.current = Some(mode_id);
                    }
                }
            }),
            Err(err) => {
                warn!(agent = %shared.label, error = %err, "ACP mode config option not applied");
            }
        },
    }
}

/// The agent's id for `model`: an exact match, else the single id whose last
/// `provider/` segment equals it (OpenCode lists `hespa/<model>` for endpoint bots, while
/// the bot stores the endpoint's own model id).
fn resolve_model_id(ids: &[&str], model: &str) -> Option<String> {
    if ids.contains(&model) {
        return Some(model.to_owned());
    }
    let mut suffixed = ids.iter().filter(|id| {
        id.strip_suffix(model)
            .is_some_and(|head| head.ends_with('/'))
    });
    let first = suffixed.next()?;
    suffixed.next().is_none().then(|| (*first).to_owned())
}

async fn apply_model(shared: &Arc<Shared>, model: &str) -> Result<(), EngineError> {
    enum Route {
        SetModel,
        ConfigOption(String),
    }
    let (sid, route, resolved) = shared.with_state(|st| {
        let sid = st.session_id.clone();
        let model_ids: Vec<&str> = st.setup.models.iter().map(|m| m.id.as_str()).collect();
        if let Some(id) = resolve_model_id(&model_ids, model) {
            return (sid, Some(Route::SetModel), id);
        }
        if let Some(opt) = st.setup.config_option("model") {
            let values: Vec<&str> = opt.values.iter().map(|v| v.id.as_str()).collect();
            if let Some(id) = resolve_model_id(&values, model) {
                return (sid, Some(Route::ConfigOption(opt.id.clone())), id);
            }
        }
        if !st.setup.models.is_empty() {
            return (sid, Some(Route::SetModel), model.to_owned());
        }
        (sid, None, model.to_owned())
    });
    let requested = model;
    let model = resolved.as_str();
    let Some(sid) = sid else {
        return Err(EngineError::StdinClosed);
    };
    match route {
        Some(Route::SetModel) => {
            shared
                .call(
                    "session/set_model",
                    json!({"sessionId": sid, "modelId": model}),
                    CONTROL_TIMEOUT,
                )
                .await?;
        }
        Some(Route::ConfigOption(config_id)) => {
            let result = shared
                .call(
                    "session/set_config_option",
                    json!({"sessionId": sid, "configId": config_id, "value": model}),
                    CONTROL_TIMEOUT,
                )
                .await?;
            if let Some(options) = result.get("configOptions") {
                shared.with_state(|st| {
                    st.setup.config_options = parse_config_options(Some(options));
                });
            }
        }
        None => return Err(EngineError::Unsupported("set_model")),
    }
    shared.with_state(|st| st.setup.current_model = Some(requested.to_owned()));
    Ok(())
}

async fn apply_effort(shared: &Arc<Shared>, effort: ReasoningEffort) {
    let target = shared.with_state(|st| {
        let opt = st.setup.config_option("thought_level")?;
        let value = effort_values(effort)
            .iter()
            .find(|v| opt.values.iter().any(|o| o.id == **v))?;
        (opt.current.as_deref() != Some(*value))
            .then(|| (st.session_id.clone(), opt.id.clone(), (*value).to_owned()))
    });
    let Some((Some(sid), config_id, value)) = target else {
        return;
    };
    if let Err(err) = shared
        .call(
            "session/set_config_option",
            json!({"sessionId": sid, "configId": config_id, "value": value}),
            CONTROL_TIMEOUT,
        )
        .await
    {
        warn!(agent = %shared.label, error = %err, "ACP reasoning effort not applied");
    }
}

/// Builds the ACP prompt content blocks for one user message.
async fn prompt_blocks(
    text: &str,
    attachments: &[Attachment],
    image_support: bool,
    context_note: Option<&str>,
) -> Result<Vec<Value>, EngineError> {
    let (images, others): (Vec<&Attachment>, Vec<&Attachment>) =
        attachments.iter().partition(|a| {
            image_support
                && matches!(a, Attachment::Image { media_type, .. } if is_inline_raster_image_mime(media_type))
        });
    let others: Vec<Attachment> = others.into_iter().cloned().collect();
    let mut body = build_prompt_with_attachments(text, &others, true, false).await;
    if images.is_empty() && body.trim().is_empty() {
        body = text.to_owned();
    }
    let body = prepend_first_turn_context(body, context_note);
    let mut blocks = Vec::new();
    if !body.trim().is_empty() {
        blocks.push(json!({"type": "text", "text": body}));
    }
    for image in images {
        let Attachment::Image { path, media_type } = image else {
            continue;
        };
        let meta =
            tokio::fs::metadata(path)
                .await
                .map_err(|source| EngineError::AttachmentRead {
                    path: path.clone(),
                    source,
                })?;
        if meta.len() > MAX_INLINE_BINARY_BYTES {
            blocks.push(
                json!({"type": "text", "text": format!("[Image too large to attach: {path}]")}),
            );
            continue;
        }
        let bytes = tokio::fs::read(path)
            .await
            .map_err(|source| EngineError::AttachmentRead {
                path: path.clone(),
                source,
            })?;
        blocks.push(json!({
            "type": "image",
            "mimeType": media_type,
            "data": base64::engine::general_purpose::STANDARD.encode(bytes),
            "uri": wire::file_uri(std::path::Path::new(path)),
        }));
    }
    if blocks.is_empty() {
        blocks.push(json!({"type": "text", "text": text}));
    }
    Ok(blocks)
}

/// Handle to one warm ACP agent process and its session.
#[derive(Debug)]
pub struct AcpHandle {
    shared: Arc<Shared>,
    shutdown_tx: watch::Sender<bool>,
    /// Harness note prepended to the first prompt of a new session.
    context_note: std::sync::Mutex<Option<String>>,
}

impl Drop for AcpHandle {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
    }
}

impl AcpHandle {
    /// The ACP session id (for tests and diagnostics).
    pub fn session_id(&self) -> Option<String> {
        self.shared.with_state(|st| st.session_id.clone())
    }
}

#[async_trait]
impl EngineHandle for AcpHandle {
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
        if self.shared.closed.load(Ordering::Acquire) {
            return Err(EngineError::StdinClosed);
        }
        let (session_id, image_support) = self
            .shared
            .with_state(|st| (st.session_id.clone(), st.agent.prompt_image));
        let Some(session_id) = session_id else {
            return Err(EngineError::StdinClosed);
        };
        let note = self
            .context_note
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let blocks = prompt_blocks(text, attachments, image_support, note.as_deref()).await?;

        let generation = self.shared.with_state(|st| {
            if st.turn.is_some() {
                return None;
            }
            st.turn_counter += 1;
            st.turn = Some(ActiveTurn {
                generation: st.turn_counter,
                started: Instant::now(),
                interrupted: false,
            });
            Some(st.turn_counter)
        });
        let Some(generation) = generation else {
            return Err(EngineError::Unsupported(
                "a second prompt while a turn is running",
            ));
        };
        let id = self.shared.allocate_id();
        let rx = match self
            .shared
            .request_with_id(
                id,
                "session/prompt",
                json!({"sessionId": session_id, "prompt": blocks}),
            )
            .await
        {
            Ok(rx) => rx,
            Err(err) => {
                self.shared.with_state(|st| {
                    if st.turn.is_some_and(|t| t.generation == generation) {
                        st.turn = None;
                    }
                });
                return Err(err);
            }
        };
        if note.is_some() {
            *self
                .context_note
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = None;
        }
        let shared = Arc::clone(&self.shared);
        tokio::spawn(async move {
            let outcome = match rx.await {
                Ok(Ok(value)) => Ok(value),
                Ok(Err(err)) => Err(err.display()),
                Err(_) => Err(shared.exit_detail().await),
            };
            shared.finish_turn(generation, outcome).await;
        });
        Ok(())
    }

    async fn respond_permission(
        &self,
        request_id: &str,
        behavior: PermissionBehavior,
        _original_input: Value,
    ) -> Result<(), EngineError> {
        let Some(pending) = self.shared.with_state(|st| st.perms.remove(request_id)) else {
            debug!(request_id, "ACP permission already answered or withdrawn");
            return Ok(());
        };
        let preferred: &[&str] = match behavior {
            PermissionBehavior::AllowOnce => &["allow_once", "allow_always"],
            PermissionBehavior::AllowAlways => &["allow_always", "allow_once"],
            PermissionBehavior::Reject { .. } => &["reject_once", "reject_always"],
        };
        let option = pick_option(&pending.options, preferred).map(|o| o.id.clone());
        self.shared
            .write(&response_frame(
                &pending.rpc_id,
                Ok(permission_outcome(option.as_deref())),
            ))
            .await
    }

    async fn interrupt(&self) -> Result<(), EngineError> {
        let (session_id, generation, perms) = self.shared.with_state(|st| {
            let generation = st.turn.as_mut().map(|t| {
                t.interrupted = true;
                t.generation
            });
            let perms: Vec<PendingPermission> = st.perms.drain().map(|(_, p)| p).collect();
            (st.session_id.clone(), generation, perms)
        });
        // ACP: the client answers pending permission requests with `cancelled`.
        for perm in perms {
            self.shared
                .respond(&perm.rpc_id, Ok(permission_outcome(None)))
                .await;
        }
        let Some(session_id) = session_id else {
            return Ok(());
        };
        self.shared
            .write(&notification_frame(
                "session/cancel",
                json!({ "sessionId": session_id }),
            ))
            .await?;
        if let Some(generation) = generation {
            let shared = Arc::clone(&self.shared);
            tokio::spawn(async move {
                tokio::time::sleep(CANCEL_GRACE).await;
                shared
                    .finish_turn(generation, Ok(json!({"stopReason": "cancelled"})))
                    .await;
            });
        }
        Ok(())
    }

    async fn set_permission_mode(&self, mode: PermissionMode) -> Result<(), EngineError> {
        if self.shared.closed.load(Ordering::Acquire) {
            return Err(EngineError::StdinClosed);
        }
        apply_permission_mode(&self.shared, mode).await;
        Ok(())
    }

    async fn set_model(&self, model: Option<&str>) -> Result<(), EngineError> {
        match model.map(str::trim).filter(|m| !m.is_empty()) {
            Some(model) => apply_model(&self.shared, model).await,
            None => Err(EngineError::Unsupported("set_model")),
        }
    }

    async fn stop(&self) -> Result<(), EngineError> {
        let _ = self.shutdown_tx.send(true);
        let _ = self.shared.writer.lock().await.take();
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
}

#[async_trait]
impl EngineFactory for AcpEngineFactory {
    async fn spawn(
        &self,
        config: LaunchConfig,
    ) -> Result<(Box<dyn EngineHandle>, mpsc::Receiver<EventPayload>), EngineError> {
        let cfg = config.acp.clone().unwrap_or_default();
        let agent = self.resolve(&cfg).await?;
        self.spawn_agent(config, agent).await
    }

    async fn check_health(&self) -> Result<EngineHealth, EngineError> {
        let presets = self.detect_presets().await;
        let available: Vec<String> = presets
            .iter()
            .filter(|p| p.available)
            .map(|p| p.name.clone())
            .collect();
        if available.is_empty() {
            return Err(EngineError::HealthCheck(
                "no ACP agent preset found on PATH".to_owned(),
            ));
        }
        Ok(EngineHealth {
            binary_path: available.join(", "),
            version: format!("ACP v{}", wire::PROTOCOL_VERSION),
            logged_in: true,
            auth_method: None,
            subscription_type: None,
        })
    }
}
