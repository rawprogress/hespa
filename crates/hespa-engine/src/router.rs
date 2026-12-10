//! Multi-engine router dispatching sessions to untouched Claude Code, Codex CLI,
//! Gemini CLI, Antigravity CLI, or generic ACP agent adapters based on
//! `LaunchConfig::engine`.
//!
//! Gemini CLI and Antigravity CLI run over the Agent Client Protocol (warm process,
//! interactive approvals, per-session MCP servers) when the installed binary supports it
//! and `[engine] native_acp` is on; otherwise their per-turn headless adapters are used.

use std::time::Duration;

use async_trait::async_trait;
use hespa_proto::{EngineAvailability, EngineKind, EventPayload};
use tokio::sync::mpsc;

use crate::acp::AcpEngineFactory;
use crate::acp::presets::preset_for_engine;
use crate::antigravity::AntigravityEngineFactory;
use crate::claude::ClaudeEngineFactory;
use crate::codex::CodexEngineFactory;
use crate::gemini::GeminiEngineFactory;
use crate::util::binary_exists_on_path;
use crate::{EngineError, EngineFactory, EngineHandle, EngineHealth, LaunchConfig, ToolHooks};

/// Maximum time allowed per engine binary when probing availability in parallel.
const DETECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Routes `EngineFactory::spawn` calls to the configured untouched CLI backend
/// (`ClaudeCode`, `Codex`, `Gemini`, `Antigravity`, or `Acp`) and provides fast parallel
/// binary detection.
#[derive(Debug, Clone)]
pub struct MultiEngineFactory {
    pub claude: ClaudeEngineFactory,
    pub codex: CodexEngineFactory,
    pub gemini: GeminiEngineFactory,
    pub antigravity: AntigravityEngineFactory,
    pub acp: AcpEngineFactory,
    /// Run `gemini` / `antigravity` bots over ACP when their CLI supports it.
    pub native_acp: bool,
}

impl Default for MultiEngineFactory {
    fn default() -> Self {
        Self::new(
            ClaudeEngineFactory::default(),
            CodexEngineFactory::default(),
            GeminiEngineFactory::default(),
        )
    }
}

impl MultiEngineFactory {
    pub fn new(
        claude: ClaudeEngineFactory,
        codex: CodexEngineFactory,
        gemini: GeminiEngineFactory,
    ) -> Self {
        let acp = AcpEngineFactory::default().with_preset_binary("gemini", gemini.binary.clone());
        Self {
            claude,
            codex,
            gemini,
            antigravity: AntigravityEngineFactory::default(),
            acp,
            native_acp: true,
        }
    }

    pub fn from_binaries(
        claude_bin: impl Into<String>,
        pinned_claude_version: Option<String>,
        codex_bin: impl Into<String>,
        gemini_bin: impl Into<String>,
    ) -> Self {
        Self::new(
            ClaudeEngineFactory::new(claude_bin, pinned_claude_version),
            CodexEngineFactory::new(codex_bin),
            GeminiEngineFactory::new(gemini_bin),
        )
    }

    /// Selects the Codex transport (`[engine.codex] transport`).
    pub fn with_codex_transport(mut self, transport: hespa_proto::CodexTransport) -> Self {
        self.codex = self.codex.with_transport(transport);
        self
    }

    pub fn with_agy_bin(mut self, agy_bin: impl Into<String>) -> Self {
        let agy_bin = agy_bin.into();
        self.acp = self.acp.with_preset_binary("agy", agy_bin.clone());
        self.antigravity = AntigravityEngineFactory::new(agy_bin);
        self
    }

    pub fn with_antigravity(mut self, antigravity: AntigravityEngineFactory) -> Self {
        self.acp = self
            .acp
            .with_preset_binary("agy", antigravity.binary.clone());
        self.antigravity = antigravity;
        self
    }

    /// Enables or disables running Gemini CLI / Antigravity CLI over ACP
    /// (`[engine] native_acp`).
    pub fn with_native_acp(mut self, enabled: bool) -> Self {
        self.native_acp = enabled;
        self
    }

    /// ACP arguments when `engine` (Gemini/Antigravity) should run over ACP.
    async fn native_acp_args(&self, engine: EngineKind) -> Option<(String, Vec<String>)> {
        if !self.native_acp {
            return None;
        }
        let preset = preset_for_engine(engine)?;
        let binary = match engine {
            EngineKind::Gemini => self.gemini.binary.clone(),
            EngineKind::Antigravity => self.antigravity.binary.clone(),
            _ => return None,
        };
        if !binary_exists_on_path(&binary) {
            return None;
        }
        let args = self.acp.preset_args(preset, &binary).await?;
        Some((binary, args))
    }

    /// Spawns `config` over ACP when its native engine supports it, `None` otherwise.
    async fn spawn_native_acp(
        &self,
        config: &LaunchConfig,
    ) -> Option<Result<(Box<dyn EngineHandle>, mpsc::Receiver<EventPayload>), EngineError>> {
        let (binary, mut args) = self.native_acp_args(config.engine).await?;
        if let Some(dir) = antigravity_profile_dir(config) {
            if let Err(source) = crate::secure_file::create_private_dir_all(dir) {
                return Some(Err(EngineError::Spawn {
                    binary: format!("{binary} (profile directory {})", dir.display()),
                    source,
                }));
            }
            args.extend(antigravity_profile_args(dir));
        }
        let agent = crate::acp::ResolvedAgent {
            binary,
            args,
            env: Default::default(),
            preset: preset_for_engine(config.engine),
        };
        Some(self.acp.spawn_agent(config.clone(), agent).await)
    }

    /// Probes Claude Code, Codex CLI, Gemini CLI, and Antigravity CLI binaries in parallel for
    /// TUI Onboarding and `hespa doctor`.
    ///
    /// Checks binary presence on `PATH` (or direct filesystem path) before
    /// spawning so missing CLIs resolve in microseconds instead of failing slowly.
    pub async fn detect_all_engines(&self) -> Vec<EngineAvailability> {
        let (claude, codex, gemini, antigravity, acp_presets) = tokio::join!(
            probe_engine(EngineKind::ClaudeCode, &self.claude.binary, &self.claude),
            probe_engine(EngineKind::Codex, &self.codex.binary, &self.codex),
            probe_engine(EngineKind::Gemini, &self.gemini.binary, &self.gemini),
            probe_engine(
                EngineKind::Antigravity,
                &self.antigravity.binary,
                &self.antigravity
            ),
            self.acp.detect_presets(),
        );
        let acp_available = acp_presets.iter().any(|p| p.available);
        let acp = EngineAvailability {
            engine: EngineKind::Acp,
            available: acp_available,
            version: acp_available.then(|| format!("ACP v{}", crate::acp::wire::PROTOCOL_VERSION)),
            logged_in: acp_available,
            models: Vec::new(),
            acp_presets,
        };
        vec![claude, codex, gemini, antigravity, acp]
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
            acp_presets: Vec::new(),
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
                acp_presets: Vec::new(),
            }
        }
        Ok(Err(_)) | Err(_) => EngineAvailability {
            engine,
            available: false,
            version: None,
            logged_in: false,
            models: Vec::new(),
            acp_presets: Vec::new(),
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
            EngineKind::Gemini => match self.spawn_native_acp(&config).await {
                Some(result) => result,
                None => self.gemini.spawn(config).await,
            },
            EngineKind::Antigravity => match self.spawn_native_acp(&config).await {
                Some(result) => result,
                None => {
                    if let Some(dir) = antigravity_profile_dir(&config) {
                        // `agy --print` has no profile flag: the isolated profile needs ACP.
                        tracing::warn!(
                            profile = %dir.display(),
                            "Antigravity isolated profile needs `agy acp` (`[engine] native_acp`); using the shared profile"
                        );
                    }
                    self.antigravity.spawn(config).await
                }
            },
            EngineKind::Acp => self.acp.spawn(config).await,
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

    fn can_read_quota(&self, engine: EngineKind) -> bool {
        match engine {
            EngineKind::Codex => binary_exists_on_path(&self.codex.binary),
            EngineKind::Antigravity => binary_exists_on_path(&self.antigravity.binary),
            _ => false,
        }
    }

    async fn read_quota(
        &self,
        engine: EngineKind,
    ) -> Result<Option<hespa_proto::EngineQuota>, EngineError> {
        if !self.can_read_quota(engine) {
            return Ok(None);
        }
        match engine {
            EngineKind::Codex => crate::quota::read_codex_quota(&self.codex.binary)
                .await
                .map(Some),
            EngineKind::Antigravity => crate::quota::read_agy_quota(&self.antigravity.binary)
                .await
                .map(Some),
            _ => Ok(None),
        }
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

/// The isolated Antigravity profile directory of `config` (Antigravity engine only).
fn antigravity_profile_dir(config: &LaunchConfig) -> Option<&std::path::Path> {
    if config.engine != EngineKind::Antigravity {
        return None;
    }
    config
        .antigravity_profile_dir
        .as_deref()
        .filter(|d| !d.as_os_str().is_empty())
}

/// `agy acp` arguments selecting the profile directory `dir`.
fn antigravity_profile_args(dir: &std::path::Path) -> [String; 2] {
    [
        "--gemini-dir".to_owned(),
        dir.to_string_lossy().into_owned(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use hespa_proto::{AuthMode, PermissionMode, ReasoningEffort, SandboxMode};

    /// Points the PATH-only ACP presets at missing binaries so detection is deterministic.
    fn without_path_presets(mut router: MultiEngineFactory) -> MultiEngineFactory {
        router.acp = router
            .acp
            .with_preset_binary("opencode", "definitely-missing-opencode-xyz")
            .with_preset_binary("goose", "definitely-missing-goose-xyz");
        router
    }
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
        let router = without_path_presets(router);

        let detected = router.detect_all_engines().await;
        assert_eq!(detected.len(), 5);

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

        // The fake `agy` prints no `acp` subcommand in `--help`: no ACP preset is available.
        assert_eq!(detected[4].engine, EngineKind::Acp);
        assert!(!detected[4].available);
        assert_eq!(detected[4].acp_presets.len(), 4);
        assert!(detected[4].acp_presets.iter().all(|p| !p.available));
        let agy = detected[4]
            .acp_presets
            .iter()
            .find(|p| p.name == "agy")
            .unwrap();
        assert_eq!(agy.command, fake_agy.to_string_lossy());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn detects_acp_presets_and_routes_native_engines_over_acp() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let fake_agy = tmp.path().join("agy");
        std::fs::write(
            &fake_agy,
            "#!/bin/sh\ncase \"$1\" in\n  --version) echo 1.5.27 ;;\n  --help) printf 'Available subcommands:\\n  acp   Start the ACP stdio server\\n' ;;\n  acp) exit 9 ;;\nesac\n",
        )
        .unwrap();
        std::fs::set_permissions(&fake_agy, std::fs::Permissions::from_mode(0o755)).unwrap();
        let router = without_path_presets(
            MultiEngineFactory::from_binaries(
                "definitely-missing-claude-xyz",
                None,
                "definitely-missing-codex-xyz",
                "definitely-missing-gemini-xyz",
            )
            .with_agy_bin(fake_agy.to_string_lossy()),
        );
        let detected = router.detect_all_engines().await;
        let acp = &detected[4];
        assert!(acp.available);
        let agy = acp.acp_presets.iter().find(|p| p.name == "agy").unwrap();
        assert!(agy.available);
        assert_eq!(agy.args, vec!["acp".to_owned()]);
        assert_eq!(agy.version.as_deref(), Some("1.5.27"));

        // `agy acp` exits immediately: the Antigravity engine went through the ACP route
        // (the headless adapter would have spawned lazily and succeeded here).
        let mut cfg = sample_config(EngineKind::Antigravity);
        cfg.workspace_path = tmp.path().to_path_buf();
        let err = router.spawn(cfg.clone()).await.err().unwrap();
        assert!(err.to_string().contains("exited"), "{err}");

        // With `[engine] native_acp = false` the headless adapter is used.
        let router = router.with_native_acp(false);
        assert!(router.spawn(cfg).await.is_ok());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn isolated_antigravity_profile_adds_gemini_dir_over_acp_only() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let fake_agy = tmp.path().join("agy");
        let args_log = tmp.path().join("args.log");
        std::fs::write(
            &fake_agy,
            format!(
                "#!/bin/sh\ncase \"$1\" in\n  --version) echo 1.5.28 ;;\n  --help) printf 'Available subcommands:\\n  acp   Start the ACP stdio server\\n' ;;\n  acp) echo \"$@\" >> '{}'; exit 9 ;;\nesac\n",
                args_log.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake_agy, std::fs::Permissions::from_mode(0o755)).unwrap();
        let router = without_path_presets(
            MultiEngineFactory::from_binaries(
                "definitely-missing-claude-xyz",
                None,
                "definitely-missing-codex-xyz",
                "definitely-missing-gemini-xyz",
            )
            .with_agy_bin(fake_agy.to_string_lossy()),
        );
        let mut cfg = sample_config(EngineKind::Antigravity);
        cfg.workspace_path = tmp.path().to_path_buf();
        // Shared profile (default): plain `agy acp`.
        assert!(router.spawn(cfg.clone()).await.is_err());
        // Isolated: `agy acp --gemini-dir <dir>`, the directory is created.
        let profile = tmp.path().join("engines/antigravity/bot-1");
        cfg.antigravity_profile_dir = Some(profile.clone());
        assert!(router.spawn(cfg.clone()).await.is_err());
        assert!(profile.is_dir());
        let log = std::fs::read_to_string(&args_log).unwrap();
        let lines: Vec<&str> = log.lines().collect();
        assert_eq!(lines[0], "acp");
        assert_eq!(lines[1], format!("acp --gemini-dir {}", profile.display()));

        // Other engines never get the flag, whatever the field says.
        let mut gemini = sample_config(EngineKind::Gemini);
        gemini.antigravity_profile_dir = Some(profile.clone());
        assert!(antigravity_profile_dir(&gemini).is_none());
        let mut empty = sample_config(EngineKind::Antigravity);
        empty.antigravity_profile_dir = Some(PathBuf::new());
        assert!(antigravity_profile_dir(&empty).is_none());
    }

    fn sample_config(engine: EngineKind) -> LaunchConfig {
        LaunchConfig {
            engine,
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
            acp: None,
            extra_env: Vec::new(),
            state_dir: None,
            extra_mcp_servers: Default::default(),
            antigravity_profile_dir: None,
        }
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
        let router = without_path_presets(router);

        let started = std::time::Instant::now();
        let detected = router.detect_all_engines().await;
        let elapsed = started.elapsed();

        assert_eq!(detected.len(), 5);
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
            acp: None,
            extra_env: Vec::new(),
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
            antigravity_profile_dir: None,
        };
        let res = router.spawn(claude_cfg).await;
        assert!(matches!(
            res,
            Err(EngineError::Spawn { ref binary, .. }) if binary == "/nonexistent-claude-bin"
        ));

        let codex_cfg = LaunchConfig {
            acp: None,
            extra_env: Vec::new(),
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
            antigravity_profile_dir: None,
        };
        let (codex_handle, _rx) = router.spawn(codex_cfg).await.unwrap();
        assert!(!codex_handle.capabilities().supports_interactive_permissions);

        let gemini_cfg = LaunchConfig {
            acp: None,
            extra_env: Vec::new(),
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
            antigravity_profile_dir: None,
        };
        let (gemini_handle, _rx) = router.spawn(gemini_cfg).await.unwrap();
        assert!(
            !gemini_handle
                .capabilities()
                .supports_interactive_permissions
        );

        let agy_cfg = LaunchConfig {
            acp: None,
            extra_env: Vec::new(),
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
            antigravity_profile_dir: None,
        };
        let (agy_handle, _rx) = router.spawn(agy_cfg).await.unwrap();
        assert!(agy_handle.capabilities().supports_streaming);
        assert!(agy_handle.capabilities().supports_resume);
        assert!(agy_handle.capabilities().supports_interrupt);
        assert!(!agy_handle.capabilities().supports_interactive_permissions);

        let err = router
            .spawn(sample_config(EngineKind::Acp))
            .await
            .err()
            .unwrap();
        assert!(err.to_string().contains("no agent configured"), "{err}");
    }
}
