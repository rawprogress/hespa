//! Daemon-side shell commands run on behalf of a bot: Goal/Kanban quality gates, job
//! `pre_check_cmd`s and `.hespa.toml` `worktree_setup` steps.
//!
//! - **Sandboxed bots** (`docker` / `podman`): every command runs in a one-shot container
//!   with the same hardening flags, image, workspace bind mount and network policy as the
//!   bot's engine container. A missing container runtime fails closed.
//! - **Host bots**: commands run through `sh -c` with the allowlisted engine environment
//!   (no daemon secrets). Gates and `worktree_setup` authored by an agent (MCP
//!   `kanban_create`, the agent-writable `.hespa.toml`) are refused for sessions that carry
//!   the untrusted taint unless the bot runs in `bypassPermissions` (its own shell tool is
//!   already unrestricted, so refusing would add no security). Operator-set commands keep
//!   working.
//! - **Agent-written job pre-checks** persist beyond the turn as recurring jobs, so they are
//!   refused in every mode once the authoring session is tainted.

use std::path::Path;
use std::process::Stdio;

use hespa_engine::env::{EnvProfile, apply_filtered_env};
use hespa_engine::sandbox::{
    SandboxSpec, build_shell_container_command, build_shell_container_command_with_runtime,
};
use hespa_proto::SandboxMode;
use tokio::process::Command;

/// Who authored a shell command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandOrigin {
    /// Set by the operator through the CLI, TUI or Web PWA.
    Operator,
    /// Supplied by an agent (MCP tool argument) or read from the agent-writable workspace.
    Agent,
}

/// Where a bot's daemon-side shell commands execute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellExec {
    sandbox: Option<SandboxSpec>,
    /// The bot runs with `bypassPermissions`: its engine shell tool already has unrestricted
    /// host access, so host gates add no privilege.
    host_unrestricted: bool,
    /// Container runtime binary override (tests); `None` uses `docker` / `podman` on `PATH`.
    runtime: Option<String>,
}

impl ShellExec {
    /// Run on the host with the filtered environment.
    pub const fn host() -> Self {
        Self {
            sandbox: None,
            host_unrestricted: false,
            runtime: None,
        }
    }

    /// Run inside the bot's container sandbox (`SandboxMode::Off` means host).
    pub fn from_sandbox(spec: SandboxSpec) -> Self {
        if spec.mode == SandboxMode::Off {
            Self::host()
        } else {
            Self {
                sandbox: Some(spec),
                host_unrestricted: false,
                runtime: None,
            }
        }
    }

    /// Marks a host bot whose engine runs with `bypassPermissions`.
    #[must_use]
    pub const fn with_host_unrestricted(mut self, unrestricted: bool) -> Self {
        self.host_unrestricted = unrestricted;
        self
    }

    /// Uses `runtime` (a binary name or path) instead of the mode's default runtime.
    #[cfg(test)]
    pub(crate) fn with_runtime(mut self, runtime: &str) -> Self {
        self.runtime = Some(runtime.to_owned());
        self
    }

    pub const fn is_sandboxed(&self) -> bool {
        self.sandbox.is_some()
    }

    /// Refuses agent-authored commands on the host when the session is tainted and the
    /// bot's own shell tool is permission-gated (not `bypassPermissions`), because the
    /// daemon running them would skip those permission prompts.
    ///
    /// Sandboxed bots always pass: their commands never touch the host.
    pub fn authorize(
        &self,
        origin: CommandOrigin,
        tainted: bool,
        what: &str,
    ) -> Result<(), String> {
        if self.is_sandboxed()
            || self.host_unrestricted
            || origin == CommandOrigin::Operator
            || !tainted
        {
            return Ok(());
        }
        Err(format!(
            "Refused to run {what} on the host: it was written by an agent and this session \
             has ingested untrusted external content. Enable a docker/podman sandbox for the \
             bot, or set the command yourself from the CLI, TUI or Web."
        ))
    }

    /// Like [`Self::authorize`] for commands that persist beyond the turn (recurring job
    /// pre-checks): agent-authored ones are refused in every mode once their authoring
    /// session is tainted.
    pub fn authorize_persistent(
        &self,
        origin: CommandOrigin,
        tainted: bool,
        what: &str,
    ) -> Result<(), String> {
        if origin == CommandOrigin::Operator || !tainted {
            return Ok(());
        }
        Err(format!(
            "Refused to run {what}: it was written by an agent in a session that has \
             ingested untrusted external content. Set the command yourself from the CLI, \
             TUI or Web."
        ))
    }

    /// Builds the `sh -c <shell_cmd>` command in `workspace` (host or container).
    ///
    /// `extra_env` holds explicit, non-secret variables (forwarded with `-e NAME` when
    /// sandboxed). Errors when the sandbox cannot be used; never falls back to the host.
    pub fn command(
        &self,
        workspace: &Path,
        shell_cmd: &str,
        extra_env: &[(String, String)],
    ) -> Result<Command, String> {
        match &self.sandbox {
            Some(spec) => match &self.runtime {
                Some(runtime) => build_shell_container_command_with_runtime(
                    runtime, spec, workspace, shell_cmd, extra_env,
                ),
                None => build_shell_container_command(spec, workspace, shell_cmd, extra_env)
                    .map(|(_, cmd)| cmd),
            }
            .map_err(|err| format!("sandboxed shell command refused: {err}")),
            None => {
                let mut cmd = Command::new("sh");
                cmd.arg("-c")
                    .arg(shell_cmd)
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .kill_on_drop(true);
                apply_filtered_env(&mut cmd, EnvProfile::Shell);
                for (key, value) in extra_env {
                    cmd.env(key, value);
                }
                if workspace.is_dir() {
                    cmd.current_dir(workspace);
                }
                Ok(cmd)
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn docker_spec() -> SandboxSpec {
        SandboxSpec {
            mode: SandboxMode::Docker,
            image: Some("alpine:3.20".to_owned()),
            network_none: true,
        }
    }

    #[test]
    fn off_sandbox_maps_to_host() {
        let exec = ShellExec::from_sandbox(SandboxSpec {
            mode: SandboxMode::Off,
            image: None,
            network_none: false,
        });
        assert_eq!(exec, ShellExec::host());
        assert!(!exec.is_sandboxed());
    }

    #[test]
    fn taint_policy_only_blocks_agent_commands_on_host() {
        let host = ShellExec::host();
        assert!(host.authorize(CommandOrigin::Agent, false, "gate").is_ok());
        assert!(
            host.authorize(CommandOrigin::Operator, true, "gate")
                .is_ok()
        );
        let err = host
            .authorize(CommandOrigin::Agent, true, "quality gate `make`")
            .unwrap_err();
        assert!(err.contains("Refused"));
        assert!(err.contains("quality gate `make`"));

        let sandboxed = ShellExec::from_sandbox(docker_spec());
        assert!(
            sandboxed
                .authorize(CommandOrigin::Agent, true, "gate")
                .is_ok()
        );

        // `bypassPermissions` host bots already have an unrestricted shell tool.
        let bypass = ShellExec::host().with_host_unrestricted(true);
        assert!(bypass.authorize(CommandOrigin::Agent, true, "gate").is_ok());

        // Persistent commands (job pre-checks) are refused in every mode.
        for exec in [&host, &sandboxed, &bypass] {
            assert!(
                exec.authorize_persistent(CommandOrigin::Agent, true, "pre-check")
                    .is_err()
            );
            assert!(
                exec.authorize_persistent(CommandOrigin::Agent, false, "pre-check")
                    .is_ok()
            );
            assert!(
                exec.authorize_persistent(CommandOrigin::Operator, true, "pre-check")
                    .is_ok()
            );
        }
    }

    #[test]
    fn sandboxed_command_fails_closed_without_runtime() {
        let tmp = tempfile::tempdir().unwrap();
        let exec = ShellExec::from_sandbox(docker_spec())
            .with_runtime("definitely-missing-hespa-container-runtime-xyz");
        let err = exec
            .command(tmp.path(), "true", &[])
            .err()
            .unwrap_or_default();
        assert!(err.contains("fail-closed"), "{err}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn host_command_runs_in_workspace_with_explicit_env() {
        let tmp = tempfile::tempdir().unwrap();
        let cmd = ShellExec::host().command(
            tmp.path(),
            "printf '%s:%s' \"$(basename \"$PWD\")\" \"$GATE_MARK\"",
            &[("GATE_MARK".to_owned(), "ok".to_owned())],
        );
        let out = cmd.unwrap().output().await.unwrap();
        let leaf = tmp
            .path()
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        assert_eq!(String::from_utf8_lossy(&out.stdout), format!("{leaf}:ok"));
    }

    /// Writes a fake `docker` that prints its argv (one per line) and exits with `code`.
    #[cfg(unix)]
    pub(crate) fn fake_runtime(dir: &Path, code: i32) -> String {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(format!("fake-docker-{code}"));
        std::fs::write(
            &path,
            format!("#!/bin/sh\nfor a in \"$@\"; do printf '%s\\n' \"$a\"; done\nexit {code}\n"),
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.to_string_lossy().into_owned()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn sandboxed_command_invokes_runtime_with_hardened_argv() {
        let tmp = tempfile::tempdir().unwrap();
        let exec =
            ShellExec::from_sandbox(docker_spec()).with_runtime(&fake_runtime(tmp.path(), 0));
        let mut cmd = exec.command(tmp.path(), "cargo test", &[]).unwrap();
        // The fake runtime was just written: retry on ETXTBSY like production probes do.
        let out = hespa_engine::output_with_busy_retry(&mut cmd)
            .await
            .unwrap();
        let argv: Vec<String> = String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::to_owned)
            .collect();
        assert_eq!(&argv[..2], &["run", "--rm"]);
        assert!(argv.windows(2).any(|w| w == ["--cap-drop", "ALL"]));
        assert!(argv.windows(2).any(|w| w == ["--network", "none"]));
        assert_eq!(
            &argv[argv.len() - 4..],
            &["alpine:3.20", "sh", "-c", "cargo test"]
        );
    }

    // ---------------------------------------------------------------------
    // Manager-level provenance + taint policy (host bots, no container needed).
    // ---------------------------------------------------------------------

    use std::sync::Arc;

    use hespa_engine::replay::ReplayEngineFactory;
    use hespa_proto::{
        AuthMode, CreateBotSpec, CreateJobSpec, EngineKind, JobAction, JobDelivery, JobKind,
        JobTarget, PermissionMode, QuotaPolicy, ReasoningEffort, Session, UpdateJobSpec,
    };

    use uuid::Uuid;

    use crate::manager::SessionManager;
    use crate::scheduler::PreCheckOutcome;

    async fn setup(
        tmp: &Path,
        permissions: PermissionMode,
    ) -> (Arc<SessionManager>, Uuid, Session) {
        let store = Arc::new(crate::db::Store::open(tmp).unwrap());
        let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
        let mgr = SessionManager::new(store, engine, None, "test".to_owned());
        let ws = tmp.join("ws");
        let (bot, main) = mgr
            .create_bot(&CreateBotSpec {
                acp: None,
                name: "gatekeeper".to_owned(),
                engine: EngineKind::ClaudeCode,
                workspace_path: ws.to_string_lossy().into_owned(),
                persona: "test".to_owned(),
                model: None,
                effort: ReasoningEffort::Default,
                auth_mode: AuthMode::Subscription,
                permissions,
            })
            .unwrap();
        (mgr, bot.id, main)
    }

    fn job_spec(bot_id: Uuid, name: &str, pre_check: &str) -> CreateJobSpec {
        CreateJobSpec {
            bot_id,
            name: name.to_owned(),
            kind: JobKind::Every,
            spec: "3600".to_owned(),
            prompt: "check".to_owned(),
            target: JobTarget::Thread,
            active_hours: None,
            idle_only: false,
            pre_check_cmd: Some(pre_check.to_owned()),
            quota_policy: QuotaPolicy::Run,
            action: JobAction::default(),
            delivery: JobDelivery::default(),
            use_local_tz: true,
            timezone: None,
            deliver_to: Vec::new(),
        }
    }

    #[tokio::test]
    async fn shell_exec_for_bot_follows_bot_sandbox_and_default_image() {
        let tmp = tempfile::tempdir().unwrap();
        let (mgr, bot_id, _main) = setup(tmp.path(), PermissionMode::BypassPermissions).await;
        assert_eq!(
            mgr.shell_exec_for_bot(bot_id).await.unwrap(),
            ShellExec::host().with_host_unrestricted(true)
        );

        mgr.set_default_sandbox_image(Some("ghcr.io/example/default:1".to_owned()))
            .await;
        mgr.set_bot_sandbox(bot_id, SandboxMode::Podman, None, true)
            .await
            .unwrap();
        assert_eq!(
            mgr.shell_exec_for_bot(bot_id).await.unwrap(),
            ShellExec::from_sandbox(SandboxSpec {
                mode: SandboxMode::Podman,
                image: Some("ghcr.io/example/default:1".to_owned()),
                network_none: true,
            })
            .with_host_unrestricted(true)
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn agent_pre_check_is_refused_once_its_session_is_tainted() {
        let tmp = tempfile::tempdir().unwrap();
        // Even a `bypassPermissions` bot refuses: the pre-check outlives the turn.
        let (mgr, bot_id, main) = setup(tmp.path(), PermissionMode::BypassPermissions).await;
        let agent_marker = tmp.path().join("agent-ran");
        let agent_cmd = format!("touch {}", agent_marker.display());

        let agent_job = mgr
            .create_job_from_agent(&job_spec(bot_id, "agent-job", &agent_cmd), main.id)
            .unwrap();
        // Trusted authoring session: runs as before.
        assert_eq!(
            mgr.run_job_pre_check(&agent_job, &agent_cmd).await,
            PreCheckOutcome::Skip
        );
        assert!(agent_marker.exists());
        std::fs::remove_file(&agent_marker).unwrap();

        mgr.mark_session_untrusted(main.id).await;
        let refused = mgr.run_job_pre_check(&agent_job, &agent_cmd).await;
        assert!(
            matches!(&refused, PreCheckOutcome::Refused(r) if r.contains("Refused")),
            "{refused:?}"
        );
        assert!(!agent_marker.exists(), "refused pre-check must not run");
        let run_now = mgr.run_job_now(agent_job.id).await;
        assert!(run_now.is_err_and(|e| e.to_string().contains("Refused")));
        assert!(!agent_marker.exists());

        // Operator-set pre-checks keep running for the same bot.
        let op_marker = tmp.path().join("operator-ran");
        let op_cmd = format!("touch {}", op_marker.display());
        let op_job = mgr
            .create_job(&job_spec(bot_id, "op-job", &op_cmd))
            .unwrap();
        assert_eq!(
            mgr.run_job_pre_check(&op_job, &op_cmd).await,
            PreCheckOutcome::Skip
        );
        assert!(op_marker.exists());

        // An operator edit of the agent's pre-check makes it operator-authored.
        let edited = mgr
            .update_job(
                agent_job.id,
                &UpdateJobSpec {
                    pre_check_cmd: Some(Some(agent_cmd.clone())),
                    ..UpdateJobSpec::default()
                },
            )
            .unwrap();
        assert_eq!(
            mgr.run_job_pre_check(&edited, &agent_cmd).await,
            PreCheckOutcome::Skip
        );
        assert!(agent_marker.exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn agent_goal_gates_are_refused_in_tainted_sessions_operator_gates_run() {
        let tmp = tempfile::tempdir().unwrap();
        let (mgr, _bot_id, main) = setup(tmp.path(), PermissionMode::Manual).await;
        let marker = tmp.path().join("gate-ran");
        let gate = format!("touch {}", marker.display());
        mgr.mark_session_untrusted(main.id).await;

        mgr.attach_goal_record(
            main.id,
            "agent gates".to_owned(),
            hespa_proto::GoalContract::default(),
            Vec::new(),
            vec![gate.clone()],
            5,
            true,
        )
        .unwrap();
        let err = mgr
            .complete_goal_from_mcp(main.id, "done")
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("Refused"), "{err}");
        assert!(!marker.exists(), "refused gate must not run on the host");

        mgr.attach_goal_record(
            main.id,
            "operator gates".to_owned(),
            hespa_proto::GoalContract::default(),
            Vec::new(),
            vec![gate],
            5,
            false,
        )
        .unwrap();
        mgr.complete_goal_from_mcp(main.id, "done").await.unwrap();
        assert!(marker.exists(), "operator gate must still run");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn agent_goal_gates_run_on_host_for_bypass_bots_in_tainted_sessions() {
        let tmp = tempfile::tempdir().unwrap();
        let (mgr, _bot_id, main) = setup(tmp.path(), PermissionMode::BypassPermissions).await;
        let marker = tmp.path().join("bypass-gate-ran");
        mgr.mark_session_untrusted(main.id).await;
        mgr.attach_goal_record(
            main.id,
            "agent gates".to_owned(),
            hespa_proto::GoalContract::default(),
            Vec::new(),
            vec![format!("touch {}", marker.display())],
            5,
            true,
        )
        .unwrap();
        mgr.complete_goal_from_mcp(main.id, "done").await.unwrap();
        assert!(marker.exists(), "bypass bots keep running agent gates");
    }

    #[tokio::test]
    async fn kanban_gate_provenance_is_persisted() {
        let tmp = tempfile::tempdir().unwrap();
        let (mgr, bot_id, _main) = setup(tmp.path(), PermissionMode::Manual).await;
        let spec = |gate: Option<&str>, from_agent: bool| crate::db::CreateKanbanSpec {
            board: None,
            title: "t".to_owned(),
            body: String::new(),
            assignee_bot_id: Some(bot_id),
            reviewer_bot_id: None,
            workspace_mode: hespa_proto::KanbanWorkspaceMode::BotCwd,
            parent_ids: Vec::new(),
            goal_mode: false,
            quality_gate_cmd: gate.map(str::to_owned),
            quality_gate_from_agent: from_agent,
        };
        let agent = mgr.create_kanban_task(&spec(Some("make"), true)).unwrap();
        let operator = mgr.create_kanban_task(&spec(Some("make"), false)).unwrap();
        let no_gate = mgr.create_kanban_task(&spec(None, true)).unwrap();
        assert!(mgr.store.kanban_gate_from_agent(agent.id).unwrap());
        assert!(!mgr.store.kanban_gate_from_agent(operator.id).unwrap());
        assert!(!mgr.store.kanban_gate_from_agent(no_gate.id).unwrap());
    }
}
