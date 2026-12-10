//! Fail-closed container sandboxing (`docker` / `podman`) for official engine CLIs.
//!
//! When a bot enables `SandboxMode::Docker` or `SandboxMode::Podman`, Hespa
//! verifies that the requested container runtime binary exists on `PATH` and
//! launches the official engine binary inside an ephemeral hardened container.
//! If the runtime binary is missing, execution **fails closed** with
//! `EngineError::Spawn` — it never silently falls back to host execution.

use std::path::Path;
use std::process::Stdio;

use hespa_proto::SandboxMode;
use tokio::process::Command;

use crate::env::{EnvProfile, apply_filtered_env};
use crate::util::binary_exists_on_path;
use crate::{EngineError, LaunchConfig};

/// Default container image used when `LaunchConfig::sandbox_image` is unset or blank.
pub const DEFAULT_SANDBOX_IMAGE: &str = "hespa-sandbox:latest";

/// Default container PID limit preventing fork bombs inside sandboxed sessions.
pub const SANDBOX_PIDS_LIMIT: &str = "256";

/// Default container memory limit.
pub const SANDBOX_MEMORY_LIMIT: &str = "4g";

/// Returns the container runtime binary name (`"docker"` or `"podman"`) when
/// sandboxing is enabled, or `None` for `SandboxMode::Off`.
pub const fn runtime_binary(mode: SandboxMode) -> Option<&'static str> {
    match mode {
        SandboxMode::Off => None,
        SandboxMode::Docker => Some("docker"),
        SandboxMode::Podman => Some("podman"),
    }
}

/// Fail-closed pre-flight check verifying the configured container runtime exists on `PATH`.
pub fn ensure_runtime_available(mode: SandboxMode) -> Result<Option<&'static str>, EngineError> {
    let Some(runtime) = runtime_binary(mode) else {
        return Ok(None);
    };
    ensure_runtime_binary_exists(runtime)?;
    Ok(Some(runtime))
}

/// Fail-closed check for a specific container runtime binary name or path.
pub fn ensure_runtime_binary_exists(runtime: &str) -> Result<(), EngineError> {
    if binary_exists_on_path(runtime) {
        Ok(())
    } else {
        Err(EngineError::Spawn {
            binary: runtime.to_owned(),
            source: std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!(
                    "container sandbox runtime `{runtime}` not found on PATH (fail-closed: host execution refused)"
                ),
            ),
        })
    }
}

/// A bot's container sandbox settings, independent of any engine launch.
///
/// Used to run daemon-side shell commands (quality gates, job pre-checks,
/// `.hespa.toml` `worktree_setup`) in the same kind of container as the bot's engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxSpec {
    pub mode: SandboxMode,
    /// Container image; `None` or blank means [`DEFAULT_SANDBOX_IMAGE`].
    pub image: Option<String>,
    pub network_none: bool,
}

impl SandboxSpec {
    /// The sandbox settings of an engine launch.
    pub fn from_launch_config(config: &LaunchConfig) -> Self {
        Self {
            mode: config.sandbox,
            image: config.sandbox_image.clone(),
            network_none: config.sandbox_network_none,
        }
    }

    /// The effective container image.
    pub fn image(&self) -> &str {
        resolve_image(self.image.as_deref())
    }
}

fn resolve_image(image: Option<&str>) -> &str {
    image
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_SANDBOX_IMAGE)
}

/// Hardening flags shared by every Hespa container: dropped capabilities,
/// `no-new-privileges`, PID and memory limits, network policy, and a bind mount
/// of only `workspace` (also the working directory).
fn hardened_run_args(spec: &SandboxSpec, workspace: &Path, interactive: bool) -> Vec<String> {
    let workspace = workspace.to_string_lossy().into_owned();
    let mut args = vec!["run".to_owned(), "--rm".to_owned()];
    if interactive {
        args.push("-i".to_owned());
    }
    args.extend([
        "--cap-drop".to_owned(),
        "ALL".to_owned(),
        "--security-opt".to_owned(),
        "no-new-privileges".to_owned(),
        "--pids-limit".to_owned(),
        SANDBOX_PIDS_LIMIT.to_owned(),
        "--memory".to_owned(),
        SANDBOX_MEMORY_LIMIT.to_owned(),
    ]);

    if spec.mode == SandboxMode::Podman && cfg!(target_os = "linux") {
        // Preserve host UID/GID inside rootless Podman containers so mounted
        // workspace edits remain owned by the invoking developer user.
        args.push("--userns=keep-id".to_owned());
    }

    if spec.network_none {
        args.push("--network".to_owned());
        args.push("none".to_owned());
    } else {
        args.push("--add-host".to_owned());
        args.push("host.docker.internal:host-gateway".to_owned());
        if spec.mode == SandboxMode::Podman {
            args.push("--add-host".to_owned());
            args.push("host.containers.internal:host-gateway".to_owned());
        }
    }

    args.push("-v".to_owned());
    args.push(format!("{workspace}:{workspace}"));
    args.push("-w".to_owned());
    args.push(workspace);
    args
}

fn push_env_names(args: &mut Vec<String>, scoped_env: &[(String, String)]) {
    for (key, _) in scoped_env {
        if !key.trim().is_empty() {
            args.push("-e".to_owned());
            args.push(key.clone());
        }
    }
}

/// Builds the hardened container argument vector for `docker run` / `podman run`.
///
/// Only the explicitly supplied `scoped_env` variable names are forwarded via
/// `-e KEY` (values are passed through the container CLI's process environment,
/// never exposed on CLI argv, and ambient host variables are never forwarded).
pub fn build_container_args(
    config: &LaunchConfig,
    engine_binary: &str,
    engine_args: &[String],
    scoped_env: &[(String, String)],
) -> Vec<String> {
    let spec = SandboxSpec::from_launch_config(config);
    let mut args = hardened_run_args(&spec, &config.workspace_path, true);

    if let Some(mcp_path) = &config.mcp_config_path {
        let mcp_str = mcp_path.to_string_lossy();
        if !mcp_str.trim().is_empty() {
            args.push("-v".to_owned());
            args.push(format!("{mcp_str}:{mcp_str}:ro"));
        }
    }

    push_env_names(&mut args, scoped_env);

    args.push(spec.image().to_owned());
    args.push(engine_binary.to_owned());
    args.extend(engine_args.iter().cloned());
    args
}

/// Builds the argument vector for a one-shot `sh -c <shell_cmd>` container with the
/// same hardening, image, workspace bind mount and network policy as the bot's engine
/// container. No stdin is attached and no MCP config is mounted.
pub fn build_shell_container_args(
    spec: &SandboxSpec,
    workspace: &Path,
    shell_cmd: &str,
    scoped_env: &[(String, String)],
) -> Vec<String> {
    let mut args = hardened_run_args(spec, workspace, false);
    push_env_names(&mut args, scoped_env);
    args.push(spec.image().to_owned());
    args.push("sh".to_owned());
    args.push("-c".to_owned());
    args.push(shell_cmd.to_owned());
    args
}

/// Fail-closed one-shot sandboxed shell command for daemon-side commands (quality
/// gates, job pre-checks, `worktree_setup`). Errors when `spec.mode` is `Off` or the
/// container runtime is missing; it never falls back to host execution.
pub fn build_shell_container_command(
    spec: &SandboxSpec,
    workspace: &Path,
    shell_cmd: &str,
    scoped_env: &[(String, String)],
) -> Result<(String, Command), EngineError> {
    let runtime = ensure_runtime_available(spec.mode)?.ok_or_else(|| {
        EngineError::HealthCheck(
            "build_shell_container_command called with SandboxMode::Off".to_owned(),
        )
    })?;
    let cmd = build_shell_container_command_with_runtime(
        runtime, spec, workspace, shell_cmd, scoped_env,
    )?;
    Ok((runtime.to_owned(), cmd))
}

/// [`build_shell_container_command`] with an explicit runtime binary name or path.
pub fn build_shell_container_command_with_runtime(
    runtime: &str,
    spec: &SandboxSpec,
    workspace: &Path,
    shell_cmd: &str,
    scoped_env: &[(String, String)],
) -> Result<Command, EngineError> {
    ensure_runtime_binary_exists(runtime)?;
    if !workspace.is_dir() {
        return Err(EngineError::Spawn {
            binary: runtime.to_owned(),
            source: std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!(
                    "sandbox workspace `{}` does not exist (fail-closed: host execution refused)",
                    workspace.display()
                ),
            ),
        });
    }
    let args = build_shell_container_args(spec, workspace, shell_cmd, scoped_env);
    let mut cmd = Command::new(runtime);
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    apply_filtered_env(&mut cmd, EnvProfile::ContainerRuntime);
    for (key, value) in scoped_env {
        if !key.trim().is_empty() {
            cmd.env(key, value);
        }
    }
    Ok(cmd)
}

/// Constructs a hardened, fail-closed `tokio::process::Command` wrapping
/// `engine_binary` + `engine_args` in Docker or Podman.
pub fn build_container_command(
    config: &LaunchConfig,
    engine_binary: &str,
    engine_args: &[String],
    scoped_env: &[(String, String)],
) -> Result<(String, Command), EngineError> {
    let runtime = ensure_runtime_available(config.sandbox)?.ok_or_else(|| {
        EngineError::HealthCheck("build_container_command called with SandboxMode::Off".to_owned())
    })?;
    let cmd = build_container_command_with_runtime(
        runtime,
        config,
        engine_binary,
        engine_args,
        scoped_env,
    )?;
    Ok((runtime.to_owned(), cmd))
}

/// Builder allowing a custom runtime binary path while preserving identical
/// fail-closed verification and hardened argv/env assembly.
pub fn build_container_command_with_runtime(
    runtime: &str,
    config: &LaunchConfig,
    engine_binary: &str,
    engine_args: &[String],
    scoped_env: &[(String, String)],
) -> Result<Command, EngineError> {
    ensure_runtime_binary_exists(runtime)?;
    let mut combined_env = scoped_env.to_vec();
    combined_env.extend(config.extra_env.iter().cloned());
    let scoped_env = combined_env.as_slice();
    let args = build_container_args(config, engine_binary, engine_args, scoped_env);
    let mut cmd = Command::new(runtime);
    cmd.args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // The runtime CLI itself never sees daemon secrets; only `scoped_env` is added back.
    apply_filtered_env(&mut cmd, EnvProfile::ContainerRuntime);
    for (key, value) in scoped_env {
        if !key.trim().is_empty() {
            cmd.env(key, value);
        }
    }
    Ok(cmd)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hespa_proto::{AuthMode, EngineKind, PermissionMode, ReasoningEffort};
    use std::path::PathBuf;
    use uuid::Uuid;

    fn sample_sandbox_config(
        mode: SandboxMode,
        image: Option<&str>,
        network_none: bool,
    ) -> LaunchConfig {
        LaunchConfig {
            acp: None,
            extra_env: Vec::new(),
            engine: EngineKind::ClaudeCode,
            engine_session_id: Uuid::new_v4(),
            resume: false,
            fork_from_session_id: None,
            workspace_path: PathBuf::from("/tmp/hespa-sandbox-ws"),
            model: Some("opus".to_owned()),
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::Manual,
            mcp_config_path: Some(PathBuf::from("/tmp/hespa-runtime/mcp-1.json")),
            append_system_prompt: None,
            sandbox: mode,
            sandbox_image: image.map(str::to_owned),
            sandbox_network_none: network_none,
            session_name: None,
            state_dir: None,
            extra_mcp_servers: Default::default(),
            antigravity_profile_dir: None,
        }
    }

    #[test]
    fn runtime_binary_maps_every_sandbox_mode() {
        assert_eq!(runtime_binary(SandboxMode::Off), None);
        assert_eq!(runtime_binary(SandboxMode::Docker), Some("docker"));
        assert_eq!(runtime_binary(SandboxMode::Podman), Some("podman"));
    }

    #[test]
    fn build_container_args_applies_hardening_mcp_ro_and_default_image() {
        let cfg = sample_sandbox_config(SandboxMode::Docker, None, false);
        let engine_args = vec![
            "-p".to_owned(),
            "--output-format".to_owned(),
            "stream-json".to_owned(),
        ];
        let scoped_env = vec![
            ("DISABLE_AUTOUPDATER".to_owned(), "1".to_owned()),
            ("ANTHROPIC_API_KEY".to_owned(), "sk-secret-value".to_owned()),
        ];

        let args = build_container_args(&cfg, "claude", &engine_args, &scoped_env);

        assert_eq!(&args[0..3], &["run", "--rm", "-i"]);
        assert!(args.windows(2).any(|w| w == ["--cap-drop", "ALL"]));
        assert!(
            args.windows(2)
                .any(|w| w == ["--security-opt", "no-new-privileges"])
        );
        assert!(args.windows(2).any(|w| w == ["--pids-limit", "256"]));
        assert!(args.windows(2).any(|w| w == ["--memory", "4g"]));
        assert!(
            args.windows(2)
                .any(|w| w == ["--add-host", "host.docker.internal:host-gateway"])
        );
        assert!(
            !args
                .windows(2)
                .any(|w| w == ["--add-host", "host.containers.internal:host-gateway"])
        );
        assert!(!args.iter().any(|a| a == "--network"));
        assert!(
            args.windows(2)
                .any(|w| w == ["-v", "/tmp/hespa-sandbox-ws:/tmp/hespa-sandbox-ws"])
        );
        assert!(
            args.windows(2)
                .any(|w| w == ["-w", "/tmp/hespa-sandbox-ws"])
        );
        assert!(args.windows(2).any(|w| w
            == [
                "-v",
                "/tmp/hespa-runtime/mcp-1.json:/tmp/hespa-runtime/mcp-1.json:ro"
            ]));
        assert!(args.windows(2).any(|w| w == ["-e", "DISABLE_AUTOUPDATER"]));
        assert!(args.windows(2).any(|w| w == ["-e", "ANTHROPIC_API_KEY"]));
        // Secret values must NEVER appear in container CLI argv.
        assert!(!args.iter().any(|a| a.contains("sk-secret-value")));

        // Final tokens: default image followed by exact engine binary & args.
        let tail = &args[args.len() - 5..];
        assert_eq!(
            tail,
            &[
                DEFAULT_SANDBOX_IMAGE,
                "claude",
                "-p",
                "--output-format",
                "stream-json"
            ]
        );
    }

    #[test]
    fn build_container_args_supports_podman_network_none_and_custom_image() {
        let mut cfg = sample_sandbox_config(
            SandboxMode::Podman,
            Some("ghcr.io/example/dev-sandbox:v2"),
            true,
        );
        cfg.mcp_config_path = None;
        let engine_args = vec!["exec".to_owned(), "--json".to_owned(), "-".to_owned()];

        let args = build_container_args(&cfg, "codex", &engine_args, &[]);

        assert!(args.windows(2).any(|w| w == ["--cap-drop", "ALL"]));
        assert!(
            args.windows(2)
                .any(|w| w == ["--security-opt", "no-new-privileges"])
        );
        assert!(args.windows(2).any(|w| w == ["--network", "none"]));
        assert!(!args.iter().any(|a| a == "--add-host"));
        assert!(!args.iter().any(|a| a.ends_with(":ro")));

        let tail = &args[args.len() - 5..];
        assert_eq!(
            tail,
            &[
                "ghcr.io/example/dev-sandbox:v2",
                "codex",
                "exec",
                "--json",
                "-"
            ]
        );
    }

    #[test]
    fn build_container_args_adds_podman_host_containers_internal_when_network_enabled() {
        let cfg = sample_sandbox_config(SandboxMode::Podman, None, false);
        let args = build_container_args(&cfg, "claude", &["-p".to_owned()], &[]);
        assert!(
            args.windows(2)
                .any(|w| w == ["--add-host", "host.docker.internal:host-gateway"])
        );
        assert!(
            args.windows(2)
                .any(|w| w == ["--add-host", "host.containers.internal:host-gateway"])
        );
        assert_eq!(
            args.iter().any(|a| a == "--userns=keep-id"),
            cfg!(target_os = "linux")
        );
    }

    #[test]
    fn build_container_args_treats_blank_image_as_default() {
        let cfg = sample_sandbox_config(SandboxMode::Docker, Some("   "), false);
        let args = build_container_args(&cfg, "gemini", &["-p".to_owned()], &[]);
        assert_eq!(
            &args[args.len() - 3..],
            &[DEFAULT_SANDBOX_IMAGE, "gemini", "-p"]
        );
    }

    #[test]
    fn missing_container_runtime_fails_closed_with_spawn_error() {
        let cfg = sample_sandbox_config(SandboxMode::Docker, None, true);
        let res = build_container_command_with_runtime(
            "definitely-missing-hespa-container-runtime-xyz",
            &cfg,
            "claude",
            &[],
            &[],
        );
        match res {
            Err(EngineError::Spawn { binary, source }) => {
                assert_eq!(binary, "definitely-missing-hespa-container-runtime-xyz");
                assert_eq!(source.kind(), std::io::ErrorKind::NotFound);
                assert!(source.to_string().contains("fail-closed"));
            }
            other => panic!("expected fail-closed EngineError::Spawn, got {other:?}"),
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn container_command_executes_runtime_with_scoped_env_and_hardened_argv() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let fake_docker = tmp.path().join("fake-docker");
        std::fs::write(
            &fake_docker,
            "#!/bin/sh\nprintf 'ARGS:%s\\n' \"$*\"\nprintf 'ENV:%s\\n' \"$SCOPED_TOKEN\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&fake_docker, std::fs::Permissions::from_mode(0o755)).unwrap();

        let cfg = sample_sandbox_config(SandboxMode::Docker, Some("alpine:3.20"), true);
        let scoped = vec![("SCOPED_TOKEN".to_owned(), "tok-42".to_owned())];
        let mut cmd = build_container_command_with_runtime(
            &fake_docker.to_string_lossy(),
            &cfg,
            "claude",
            &["-p".to_owned()],
            &scoped,
        )
        .unwrap();

        let out = crate::util::output_with_busy_retry(&mut cmd).await.unwrap();
        assert!(out.status.success());
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.contains("--cap-drop ALL"));
        assert!(stdout.contains("--security-opt no-new-privileges"));
        assert!(stdout.contains("--network none"));
        assert!(stdout.contains("-e SCOPED_TOKEN"));
        assert!(stdout.contains("alpine:3.20 claude -p"));
        assert!(stdout.contains("ENV:tok-42"));
    }

    #[test]
    fn shell_container_args_reuse_engine_hardening_and_run_sh_c() {
        let cfg = sample_sandbox_config(SandboxMode::Docker, Some("alpine:3.20"), true);
        let spec = SandboxSpec::from_launch_config(&cfg);
        let env = vec![(
            "HESPA_WORKTREE".to_owned(),
            "/tmp/hespa-sandbox-ws".to_owned(),
        )];
        let args = build_shell_container_args(&spec, &cfg.workspace_path, "cargo test", &env);

        // Same hardening prefix as the engine container, minus the interactive `-i`.
        let engine_args = build_container_args(&cfg, "claude", &[], &[]);
        let strip = |v: &[String]| -> Vec<String> {
            v.iter()
                .filter(|a| a.as_str() != "-i")
                .take_while(|a| !a.ends_with(":ro") && a.as_str() != "alpine:3.20")
                .cloned()
                .collect()
        };
        let mut engine_prefix = strip(&engine_args);
        // Drop the MCP `-v` flag that precedes the `:ro` mount in the engine argv.
        if engine_prefix.last().is_some_and(|a| a == "-v") {
            engine_prefix.pop();
        }
        assert_eq!(&args[..engine_prefix.len()], engine_prefix.as_slice());
        assert!(!args.iter().any(|a| a == "-i"));
        assert!(args.windows(2).any(|w| w == ["--network", "none"]));
        assert!(args.windows(2).any(|w| w == ["-e", "HESPA_WORKTREE"]));
        assert!(!args.iter().any(|a| a.ends_with(":ro")));
        assert_eq!(
            &args[args.len() - 4..],
            &["alpine:3.20", "sh", "-c", "cargo test"]
        );
    }

    #[test]
    fn shell_container_command_fails_closed_without_runtime_or_workspace() {
        let spec = SandboxSpec {
            mode: SandboxMode::Podman,
            image: None,
            network_none: false,
        };
        let tmp = tempfile::tempdir().unwrap();
        let missing_runtime = build_shell_container_command_with_runtime(
            "definitely-missing-hespa-container-runtime-xyz",
            &spec,
            tmp.path(),
            "true",
            &[],
        );
        assert!(matches!(missing_runtime, Err(EngineError::Spawn { .. })));

        let off = SandboxSpec {
            mode: SandboxMode::Off,
            image: None,
            network_none: false,
        };
        assert!(build_shell_container_command(&off, tmp.path(), "true", &[]).is_err());

        let missing_ws = build_shell_container_command_with_runtime(
            "sh",
            &spec,
            &tmp.path().join("missing"),
            "true",
            &[],
        );
        match missing_ws {
            Err(EngineError::Spawn { source, .. }) => {
                assert!(source.to_string().contains("fail-closed"));
            }
            other => panic!("expected fail-closed error, got {other:?}"),
        }
    }
}
