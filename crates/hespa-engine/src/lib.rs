//! Engine abstraction and untouched native CLI adapters for Hespa
//! (Claude Code, Codex CLI, Gemini CLI, Antigravity CLI, and any Agent Client
//! Protocol agent).
//!
//! Core invariant: Hespa wraps official engine binaries over their documented
//! structured JSON protocols without replacing system prompts, tools, skills,
//! memory, or hooks.

pub mod acp;
pub mod antigravity;
pub mod claude;
pub mod codex;
pub mod env;
pub mod gemini;
pub mod pin;
pub mod quota;
pub mod replay;
pub mod router;
pub mod sandbox;
pub mod scenario;
pub mod secrets;
pub mod secure_file;
pub(crate) mod util;

pub use acp::AcpEngineFactory;
pub use antigravity::AntigravityEngineFactory;
pub use util::{binary_exists_on_path, output_with_busy_retry};

use std::collections::BTreeMap;
use std::path::PathBuf;

use async_trait::async_trait;
use hespa_proto::{
    AcpAgentConfig, Attachment, AuthMode, EngineKind, EngineModelInfo, EventPayload,
    PermissionBehavior, PermissionMode, ReasoningEffort, SandboxMode,
};
use serde_json::Value;
use thiserror::Error;
use tokio::sync::mpsc;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum EngineError {
    #[error("failed to spawn engine binary `{binary}`: {source}")]
    Spawn {
        binary: String,
        #[source]
        source: std::io::Error,
    },
    #[error("engine process stdin is closed")]
    StdinClosed,
    #[error("failed to write to engine stdin: {0}")]
    Write(#[from] std::io::Error),
    #[error("failed to serialize engine wire frame: {0}")]
    Serialize(#[from] serde_json::Error),
    #[error("missing required environment variable `{0}` for bot auth mode")]
    MissingEnvVar(String),
    #[error("configured model `{expected}` did not match engine reported model `{actual}`")]
    ModelMismatch { expected: String, actual: String },
    #[error("engine binary check failed: {0}")]
    HealthCheck(String),
    #[error("engine version `{actual}` does not match pinned prefix `{pinned}`")]
    VersionMismatch { pinned: String, actual: String },
    #[error("engine does not support `{0}` on a running process")]
    Unsupported(&'static str),
    #[error("engine rejected control request `{subtype}`: {message}")]
    ControlRequest { subtype: String, message: String },
    #[error("engine quota read failed: {0}")]
    Quota(String),
    #[error("failed to read attachment `{path}`: {source}")]
    AttachmentRead {
        path: String,
        #[source]
        source: std::io::Error,
    },
}

/// Capabilities exposed by a concrete engine adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineCapabilities {
    pub supports_streaming: bool,
    pub supports_resume: bool,
    pub supports_interrupt: bool,
    pub supports_interactive_permissions: bool,
}

/// Health snapshot returned by `EngineFactory::check_health`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineHealth {
    pub binary_path: String,
    pub version: String,
    pub logged_in: bool,
    pub auth_method: Option<String>,
    pub subscription_type: Option<String>,
}

/// Parameters for launching or resuming a single engine session process.
#[derive(Debug, Clone)]
pub struct LaunchConfig {
    pub engine: EngineKind,
    pub engine_session_id: Uuid,
    pub resume: bool,
    /// When set, forks from an existing engine session ID (`--fork-session --resume <id>`).
    pub fork_from_session_id: Option<Uuid>,
    pub workspace_path: PathBuf,
    pub model: Option<String>,
    pub effort: ReasoningEffort,
    pub auth_mode: AuthMode,
    pub permissions: PermissionMode,
    pub mcp_config_path: Option<PathBuf>,
    pub append_system_prompt: Option<String>,
    /// Optional container sandboxing backend (`Off`, `Docker`, or `Podman`).
    /// Fail-closed: when enabled, missing container runtimes return `EngineError::Spawn`.
    pub sandbox: SandboxMode,
    /// Optional container image override (defaults to `"hespa-sandbox:latest"`).
    pub sandbox_image: Option<String>,
    /// When `true` and sandboxed, passes `--network none` to isolate container networking.
    pub sandbox_network_none: bool,
    /// Human-readable session title, passed to engines that can label their own session
    /// (Claude Code `--name`, shown in `claude --resume`).
    pub session_name: Option<String>,
    /// Directory for Hespa's own per-session engine state files, such as the persisted
    /// native thread/session id used to resume after a daemon restart (the daemon passes
    /// `<data_dir>/run`). `None` falls back to the directory of `mcp_config_path`.
    pub state_dir: Option<PathBuf>,
    /// Extra MCP servers for the engine (the bot's library MCP servers), name → entry in
    /// the Claude Code `.mcp.json` entry format (`command`/`args`/`env` or
    /// `type`/`url`/`headers`). Claude Code reads them from the workspace `.mcp.json`;
    /// other engines receive them through their own configuration surfaces (Codex
    /// `-c mcp_servers.*`, ACP agents in `session/new`).
    pub extra_mcp_servers: BTreeMap<String, Value>,
    /// ACP agent launch settings (`EngineKind::Acp`).
    pub acp: Option<AcpAgentConfig>,
    /// Explicit, non-secret variables for the engine process (and its tools), e.g. the
    /// per-worktree port block (`HESPA_PORT`, `COMPOSE_PROJECT_NAME`). Applied after the
    /// filtered environment; forwarded with `-e NAME` into sandbox containers.
    pub extra_env: Vec<(String, String)>,
    /// Antigravity CLI over ACP only: profile directory passed as `agy acp --gemini-dir`
    /// (the bot's isolated profile). `None` uses the user's shared profile.
    pub antigravity_profile_dir: Option<PathBuf>,
}

/// Handle to a running engine process for one active session.
#[async_trait]
pub trait EngineHandle: Send + Sync {
    async fn send_user_message(&self, delivery_id: Uuid, text: &str) -> Result<(), EngineError>;

    async fn send_user_message_with_attachments(
        &self,
        delivery_id: Uuid,
        text: &str,
        _attachments: &[Attachment],
    ) -> Result<(), EngineError> {
        self.send_user_message(delivery_id, text).await
    }

    async fn respond_permission(
        &self,
        request_id: &str,
        behavior: PermissionBehavior,
        original_input: Value,
    ) -> Result<(), EngineError>;

    async fn interrupt(&self) -> Result<(), EngineError>;

    /// Switches the permission mode of the running process without restarting it
    /// (Claude Code `set_permission_mode` control request). Callers fall back to a
    /// restart when this returns an error.
    async fn set_permission_mode(&self, _mode: PermissionMode) -> Result<(), EngineError> {
        Err(EngineError::Unsupported("set_permission_mode"))
    }

    /// Switches the model of the running process without restarting it (Claude Code
    /// `set_model` control request; `None` selects the engine default). Callers fall
    /// back to a restart when this returns an error.
    async fn set_model(&self, _model: Option<&str>) -> Result<(), EngineError> {
        Err(EngineError::Unsupported("set_model"))
    }

    async fn stop(&self) -> Result<(), EngineError>;

    fn capabilities(&self) -> EngineCapabilities;

    /// Whether a message sent while a turn is running joins that turn (Claude Code
    /// stream-json stdin, Codex `turn/steer`) instead of needing a turn of its own.
    /// The daemon queues steer messages for handles that return `false`.
    fn supports_mid_turn_steer(&self) -> bool {
        false
    }
}

/// Phase of a tool hook callback raised by the engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolHookPhase {
    /// Before the tool runs (Claude Code `PreToolUse`); fires in every permission
    /// mode, including `bypassPermissions`.
    PreToolUse,
}

/// One tool hook callback raised by the engine.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolHookCall {
    pub phase: ToolHookPhase,
    pub tool_name: String,
    pub tool_use_id: Option<String>,
    pub input: Value,
    /// Engine permission mode at the time of the call (e.g. `bypassPermissions`).
    pub permission_mode: Option<String>,
}

/// Permission verdict of a tool hook.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolHookVerdict {
    /// Let the tool run and skip the engine's own permission prompt.
    Allow,
    /// Block the tool; the reason is shown to the model.
    Deny,
    /// Force an interactive permission prompt, even in `bypassPermissions`.
    Ask,
}

/// Outcome of a tool hook. The default (no verdict, no context) lets the engine
/// continue exactly as it would without the hook.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolHookDecision {
    pub verdict: Option<ToolHookVerdict>,
    pub reason: Option<String>,
    /// Extra text the engine adds to the model's context for this tool call.
    pub additional_context: Option<String>,
}

/// Evaluates tool hooks on behalf of a running engine process (implemented by the daemon).
#[async_trait]
pub trait ToolHookHandler: Send + Sync {
    async fn on_tool_hook(&self, call: ToolHookCall) -> ToolHookDecision;
}

/// Tool hooks to register with an engine process at startup.
#[derive(Clone)]
pub struct ToolHooks {
    pub handler: std::sync::Arc<dyn ToolHookHandler>,
    /// Upper bound for one callback.
    pub timeout: std::time::Duration,
    /// What to answer when the handler misses `timeout`: `false` denies the tool call
    /// (the default), `true` lets it continue.
    pub fail_open: bool,
}

impl std::fmt::Debug for ToolHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolHooks")
            .field("timeout", &self.timeout)
            .field("fail_open", &self.fail_open)
            .finish_non_exhaustive()
    }
}

/// Factory that spawns engine processes for sessions.
#[async_trait]
pub trait EngineFactory: Send + Sync {
    async fn spawn(
        &self,
        config: LaunchConfig,
    ) -> Result<(Box<dyn EngineHandle>, mpsc::Receiver<EventPayload>), EngineError>;

    /// Like [`EngineFactory::spawn`], additionally registering tool hook callbacks with
    /// engines that support them (Claude Code `initialize` `hooks`). Engines without
    /// hook callbacks ignore `hooks`.
    async fn spawn_with_tool_hooks(
        &self,
        config: LaunchConfig,
        hooks: Option<ToolHooks>,
    ) -> Result<(Box<dyn EngineHandle>, mpsc::Receiver<EventPayload>), EngineError> {
        let _ = hooks;
        self.spawn(config).await
    }

    /// Whether [`EngineFactory::spawn_with_tool_hooks`] registers tool hooks for `engine`.
    fn supports_tool_hooks(&self, engine: EngineKind) -> bool {
        let _ = engine;
        false
    }

    async fn check_health(&self) -> Result<EngineHealth, EngineError>;

    /// Discovers models natively exposed by this engine CLI (via CLI subcommand or local cache).
    async fn list_models(&self) -> Vec<EngineModelInfo> {
        Vec::new()
    }

    /// Whether [`EngineFactory::read_quota`] can fetch `engine`'s usage limits on demand.
    fn can_read_quota(&self, engine: EngineKind) -> bool {
        let _ = engine;
        false
    }

    /// Fetches `engine`'s account usage limits through an official CLI surface
    /// (see [`crate::quota`]). `Ok(None)` when the engine has no such surface.
    async fn read_quota(
        &self,
        engine: EngineKind,
    ) -> Result<Option<hespa_proto::EngineQuota>, EngineError> {
        let _ = engine;
        Ok(None)
    }
}
