//! Multi-engine router dispatching sessions to untouched Claude Code, Codex CLI,
//! Gemini CLI, or Antigravity CLI adapters based on `LaunchConfig::engine`.

use std::time::Duration;

use async_trait::async_trait;
use hespa_proto::{EngineAvailability, EngineKind, EventPayload};
use tokio::sync::mpsc;

use crate::antigravity::AntigravityEngineFactory;
use crate::claude::ClaudeEngineFactory;
use crate::codex::CodexEngineFactory;
use crate::gemini::GeminiEngineFactory;
use crate::util::binary_exists_on_path;
use crate::{EngineError, EngineFactory, EngineHandle, EngineHealth, LaunchConfig, ToolHooks};

/// Maximum time allowed per engine binary when probing availability in parallel.
const DETECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Routes `EngineFactory::spawn` calls to the configured untouched CLI backend
/// (`ClaudeCode`, `Codex`, `Gemini`, or `Antigravity`) and provides fast parallel binary detection.
#[derive(Debug, Clone, Default)]
pub struct MultiEngineFactory {
    pub claude: ClaudeEngineFactory,
    pub codex: CodexEngineFactory,
    pub gemini: GeminiEngineFactory,
    pub antigravity: AntigravityEngineFactory,
}

impl MultiEngineFactory {
    pub fn new(
        claude: ClaudeEngineFactory,
        codex: CodexEngineFactory,
        gemini: GeminiEngineFactory,
    ) -> Self {
        Self {
            claude,
            codex,
            gemini,
            antigravity: AntigravityEngineFactory::default(),
        }
    }

    pub fn from_binaries(
        claude_bin: impl Into<String>,
        pinned_claude_version: Option<String>,
        codex_bin: impl Into<String>,
        gemini_bin: impl Into<String>,
    ) -> Self {
        Self {
            claude: ClaudeEngineFactory::new(claude_bin, pinned_claude_version),
            codex: CodexEngineFactory::new(codex_bin),
            gemini: GeminiEngineFactory::new(gemini_bin),
            antigravity: AntigravityEngineFactory::default(),
        }
    }

    /// Selects the Codex transport (`[engine.codex] transport`).
    pub fn with_codex_transport(mut self, transport: hespa_proto::CodexTransport) -> Self {
        self.codex = self.codex.with_transport(transport);
        self
    }

    pub fn with_agy_bin(mut self, agy_bin: impl Into<String>) -> Self {
        self.antigravity = AntigravityEngineFactory::new(agy_bin);
        self
    }

    pub fn with_antigravity(mut self, antigravity: AntigravityEngineFactory) -> Self {
        self.antigravity = antigravity;
        self
    }

    /// Probes Claude Code, Codex CLI, Gemini CLI, and Antigravity CLI binaries in parallel for
    /// TUI Onboarding and `hespa doctor`.
    ///
    /// Checks binary presence on `PATH` (or direct filesystem path) before
    /// spawning so missing CLIs resolve in microseconds instead of failing slowly.
    pub async fn detect_all_engines(&self) -> Vec<EngineAvailability> {
        let (claude, codex, gemini, antigravity) = tokio::join!(
            probe_engine(EngineKind::ClaudeCode, &self.claude.binary, &self.claude),
            probe_engine(EngineKind::Codex, &self.codex.binary, &self.codex),
            probe_engine(EngineKind::Gemini, &self.gemini.binary, &self.gemini),
            probe_engine(
                EngineKind::Antigravity,
                &self.antigravity.binary,
                &self.antigravity
            ),
        );
        vec![claude, codex, gemini, antigravity]
    }
}

async fn probe_engine<F: EngineFactory>(
    engine: EngineKind,
    binary: &str,
    factory: &F,
) -> EngineAvailability {
    if !binary_exists_on_path(binary) {
        return EngineAvailability {
            engine,
            available: false,
            version: None,
            logged_in: false,
            models: Vec::new(),
        };
    }
    match tokio::time::timeout(DETECT_TIMEOUT, factory.check_health()).await {
        Ok(Ok(health)) => {
            let models = tokio::time::timeout(DETECT_TIMEOUT, factory.list_models())
                .await
                .unwrap_or_default();
            EngineAvailability {
                engine,
                available: true,
                version: Some(health.version),
                logged_in: health.logged_in,
                models,
            }
        }
        Ok(Err(_)) | Err(_) => EngineAvailability {
            engine,
            available: false,
            version: None,
            logged_in: false,
            models: Vec::new(),
        },
    }
}

#[async_trait]
impl EngineFactory for MultiEngineFactory {
    async fn spawn(
        &self,
        config: LaunchConfig,
    ) -> Result<(Box<dyn EngineHandle>, mpsc::Receiver<EventPayload>), EngineError> {
        match config.engine {
            EngineKind::ClaudeCode => self.claude.spawn(config).await,
            EngineKind::Codex => self.codex.spawn(config).await,
            EngineKind::Gemini => self.gemini.spawn(config).await,
            EngineKind::Antigravity => self.antigravity.spawn(config).await,
        }
    }

    async fn spawn_with_tool_hooks(
        &self,
        config: LaunchConfig,
        hooks: Option<ToolHooks>,
    ) -> Result<(Box<dyn EngineHandle>, mpsc::Receiver<EventPayload>), EngineError> {
        match config.engine {
            EngineKind::ClaudeCode => self.claude.spawn_with_tool_hooks(config, hooks).await,
            _ => self.spawn(config).await,
        }
    }

    fn supports_tool_hooks(&self, engine: EngineKind) -> bool {
        engine == EngineKind::ClaudeCode
    }

    async fn check_health(&self) -> Result<EngineHealth, EngineError> {
        match self.claude.check_health().await {
            Ok(health) => Ok(health),
            Err(claude_err) => {
                if binary_exists_on_path(&self.codex.binary)
                    && let Ok(codex_health) = self.codex.check_health().await
                {
                    return Ok(codex_health);
                }
                if binary_exists_on_path(&self.gemini.binary)
                    && let Ok(gemini_health) = self.gemini.check_health().await
                {
                    return Ok(gemini_health);
                }
                if binary_exists_on_path(&self.antigravity.binary)
                    && let Ok(agy_health) = self.antigravity.check_health().await
                {
                    return Ok(agy_health);
                }
                Err(claude_err)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hespa_proto::{AuthMode, PermissionMode, ReasoningEffort, SandboxMode};
    use std::path::PathBuf;
    use uuid::Uuid;

    #[cfg(unix)]
    #[tokio::test]
    async fn detect_all_engines_probes_all_four_in_parallel() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();

        let fake_claude = tmp.path().join("fake-claude");
        std::fs::write(
            &fake_claude,
            r#"#!/bin/sh
case "$1" in
  --version) echo "2.1.336 (Claude Code)" ;;
  auth) echo '{"loggedIn":true,"authMethod":"claude.ai"}' ;;
esac
"#,
        )
        .unwrap();
        std::fs::set_permissions(&fake_claude, std::fs::Permissions::from_mode(0o755)).unwrap();

        let fake_codex = tmp.path().join("fake-codex");
        std::fs::write(
            &fake_codex,
            r#"#!/bin/sh
case "$1" in
  --version) echo "codex-cli 0.160.0" ;;
  login) echo "Logged in using ChatGPT" ;;
esac
"#,
        )
        .unwrap();
        std::fs::set_permissions(&fake_codex, std::fs::Permissions::from_mode(0o755)).unwrap();

        let missing_gemini = tmp.path().join("missing-gemini");

        let fake_agy = tmp.path().join("fake-agy");
        std::fs::write(
            &fake_agy,
            r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo "agy 1.5.25"
elif [ "$1" = "models" ]; then
  printf 'gemini-4-neon-high\tGemini 4 Neon (High)\n'
fi
"#,
        )
        .unwrap();
        std::fs::set_permissions(&fake_agy, std::fs::Permissions::from_mode(0o755)).unwrap();

        let router = MultiEngineFactory::from_binaries(
            fake_claude.to_string_lossy(),
            None,
            fake_codex.to_string_lossy(),
            missing_gemini.to_string_lossy(),
        )
        .with_agy_bin(fake_agy.to_string_lossy());

        let detected = router.detect_all_engines().await;
        assert_eq!(detected.len(), 4);

        assert_eq!(detected[0].engine, EngineKind::ClaudeCode);
        assert!(detected[0].available);
        assert!(detected[0].logged_in);
        assert_eq!(
            detected[0].version.as_deref(),
            Some("2.1.336 (Claude Code)")
        );

        assert_eq!(detected[1].engine, EngineKind::Codex);
        assert!(detected[1].available);
        assert!(detected[1].logged_in);
        assert_eq!(detected[1].version.as_deref(), Some("codex-cli 0.160.0"));

        assert_eq!(detected[2].engine, EngineKind::Gemini);
        assert!(!detected[2].available);
        assert!(!detected[2].logged_in);
        assert!(detected[2].version.is_none());
        assert!(detected[2].models.is_empty());

        assert_eq!(detected[3].engine, EngineKind::Antigravity);
        assert!(detected[3].available);
        assert!(detected[3].logged_in);
        assert_eq!(detected[3].version.as_deref(), Some("agy 1.5.25"));
        assert_eq!(detected[3].models.len(), 1);
        assert_eq!(detected[3].models[0].id, "gemini-4-neon-high");
        assert_eq!(detected[3].models[0].display_name, "Gemini 4 Neon (High)");
    }

    #[tokio::test]
    async fn detect_all_engines_skips_missing_binaries_fast_without_spawning() {
        let router = MultiEngineFactory::from_binaries(
            "definitely-missing-claude-xyz",
            None,
            "definitely-missing-codex-xyz",
            "definitely-missing-gemini-xyz",
        )
        .with_agy_bin("definitely-missing-agy-xyz");

        let started = std::time::Instant::now();
        let detected = router.detect_all_engines().await;
        let elapsed = started.elapsed();

        assert_eq!(detected.len(), 4);
        assert!(detected.iter().all(|e| {
            !e.available && !e.logged_in && e.version.is_none() && e.models.is_empty()
        }));
        assert!(
            elapsed < Duration::from_millis(100),
            "expected PATH pre-check to resolve missing CLIs fast, took {elapsed:?}"
        );
    }

    #[tokio::test]
    async fn routes_spawn_to_requested_engine_backend() {
        let router = MultiEngineFactory::from_binaries(
            "/nonexistent-claude-bin",
            None,
            "/nonexistent-codex-bin",
            "/nonexistent-gemini-bin",
        )
        .with_agy_bin("/nonexistent-agy-bin");

        let claude_cfg = LaunchConfig {
            engine: EngineKind::ClaudeCode,
            engine_session_id: Uuid::new_v4(),
            resume: false,
            fork_from_session_id: None,
            workspace_path: PathBuf::from("/tmp"),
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
        };
        let res = router.spawn(claude_cfg).await;
        assert!(matches!(
            res,
            Err(EngineError::Spawn { ref binary, .. }) if binary == "/nonexistent-claude-bin"
        ));

        let codex_cfg = LaunchConfig {
            engine: EngineKind::Codex,
            engine_session_id: Uuid::new_v4(),
            resume: false,
            fork_from_session_id: None,
            workspace_path: PathBuf::from("/tmp"),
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
        };
        let (codex_handle, _rx) = router.spawn(codex_cfg).await.unwrap();
        assert!(!codex_handle.capabilities().supports_interactive_permissions);

        let gemini_cfg = LaunchConfig {
            engine: EngineKind::Gemini,
            engine_session_id: Uuid::new_v4(),
            resume: false,
            fork_from_session_id: None,
            workspace_path: PathBuf::from("/tmp"),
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
        };
        let (gemini_handle, _rx) = router.spawn(gemini_cfg).await.unwrap();
        assert!(
            !gemini_handle
                .capabilities()
                .supports_interactive_permissions
        );

        let agy_cfg = LaunchConfig {
            engine: EngineKind::Antigravity,
            engine_session_id: Uuid::new_v4(),
            resume: false,
            fork_from_session_id: None,
            workspace_path: PathBuf::from("/tmp"),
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
        };
        let (agy_handle, _rx) = router.spawn(agy_cfg).await.unwrap();
        assert!(agy_handle.capabilities().supports_streaming);
        assert!(agy_handle.capabilities().supports_resume);
        assert!(agy_handle.capabilities().supports_interrupt);
        assert!(!agy_handle.capabilities().supports_interactive_permissions);
    }
}
