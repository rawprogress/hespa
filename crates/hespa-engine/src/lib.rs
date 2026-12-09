//! Engine abstraction and untouched native CLI adapters for Hespa
//! (Claude Code, Codex CLI, Gemini CLI, and Antigravity CLI).
//!
//! Core invariant: Hespa wraps official engine binaries over their documented
//! structured JSON protocols without replacing system prompts, tools, skills,
//! memory, or hooks.

pub mod antigravity;
pub mod claude;
pub mod codex;
pub mod env;
pub mod gemini;
pub mod pin;
pub mod replay;
pub mod router;
pub mod sandbox;
pub mod secure_file;
pub(crate) mod util;

pub use antigravity::AntigravityEngineFactory;
pub use util::output_with_busy_retry;

use std::path::PathBuf;

use async_trait::async_trait;
use hespa_proto::{
    Attachment, AuthMode, EngineKind, EngineModelInfo, EventPayload, PermissionBehavior,
    PermissionMode, ReasoningEffort, SandboxMode,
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

    async fn stop(&self) -> Result<(), EngineError>;

    fn capabilities(&self) -> EngineCapabilities;
}

/// Factory that spawns engine processes for sessions.
#[async_trait]
pub trait EngineFactory: Send + Sync {
    async fn spawn(
        &self,
        config: LaunchConfig,
    ) -> Result<(Box<dyn EngineHandle>, mpsc::Receiver<EventPayload>), EngineError>;

    async fn check_health(&self) -> Result<EngineHealth, EngineError>;

    /// Discovers models natively exposed by this engine CLI (via CLI subcommand or local cache).
    async fn list_models(&self) -> Vec<EngineModelInfo> {
        Vec::new()
    }
}
