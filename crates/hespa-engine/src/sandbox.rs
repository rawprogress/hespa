//! Fail-closed container sandboxing (`docker` / `podman`) for official engine CLIs.
//!
//! When a bot enables `SandboxMode::Docker` or `SandboxMode::Podman`, Hespa
//! verifies that the requested container runtime binary exists on `PATH` and
//! launches the official engine binary inside an ephemeral hardened container.
//! If the runtime binary is missing, execution **fails closed** with
//! `EngineError::Spawn` — it never silently falls back to host execution.

use std::process::Stdio;

use hespa_proto::SandboxMode;
use tokio::process::Command;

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
    let workspace = config.workspace_path.to_string_lossy().into_owned();
    let image = config
        .sandbox_image
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_SANDBOX_IMAGE);

    let mut args = vec![
        "run".to_owned(),
        "--rm".to_owned(),
        "-i".to_owned(),
        "--cap-drop".to_owned(),
        "ALL".to_owned(),
        "--security-opt".to_owned(),
        "no-new-privileges".to_owned(),
        "--pids-limit".to_owned(),
        SANDBOX_PIDS_LIMIT.to_owned(),
        "--memory".to_owned(),
        SANDBOX_MEMORY_LIMIT.to_owned(),
    ];

    if config.sandbox == SandboxMode::Podman && cfg!(target_os = "linux") {
        // Preserve host UID/GID inside rootless Podman containers so mounted
        // workspace edits remain owned by the invoking developer user.
        args.push("--userns=keep-id".to_owned());
    }

    if config.sandbox_network_none {
        args.push("--network".to_owned());
        args.push("none".to_owned());
    } else {
        args.push("--add-host".to_owned());
        args.push("host.docker.internal:host-gateway".to_owned());
        if config.sandbox == SandboxMode::Podman {
            args.push("--add-host".to_owned());
            args.push("host.containers.internal:host-gateway".to_owned());
        }
    }

    args.push("-v".to_owned());
    args.push(format!("{workspace}:{workspace}"));
    args.push("-w".to_owned());
    args.push(workspace);

    if let Some(mcp_path) = &config.mcp_config_path {
        let mcp_str = mcp_path.to_string_lossy();
        if !mcp_str.trim().is_empty() {
            args.push("-v".to_owned());
            args.push(format!("{mcp_str}:{mcp_str}:ro"));
        }
    }

    for (key, _) in scoped_env {
        if !key.trim().is_empty() {
            args.push("-e".to_owned());
            args.push(key.clone());
        }
    }

    args.push(image.to_owned());
    args.push(engine_binary.to_owned());
    args.extend(engine_args.iter().cloned());
    args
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
    let args = build_container_args(config, engine_binary, engine_args, scoped_env);
    let mut cmd = Command::new(runtime);
    cmd.args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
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

        let out = cmd.output().await.unwrap();
        assert!(out.status.success());
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.contains("--cap-drop ALL"));
        assert!(stdout.contains("--security-opt no-new-privileges"));
        assert!(stdout.contains("--network none"));
        assert!(stdout.contains("-e SCOPED_TOKEN"));
        assert!(stdout.contains("alpine:3.20 claude -p"));
        assert!(stdout.contains("ENV:tok-42"));
    }
}
