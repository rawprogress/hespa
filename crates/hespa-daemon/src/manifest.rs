//! Optional repository manifest (`.hespa.toml`) for zero-friction autonomous coding:
//! - `worktree_symlinks`: fast symlinks from the main repo into every new worktree (e.g. `.env`, `node_modules`).
//! - `worktree_setup`: shell bootstrap commands executed inside every new worktree
//!   (in the bot's sandbox container when it has one; refused on the host for tainted sessions).
//! - `default_gates`: shell quality gates automatically attached to Goals & Kanban tasks in this repo
//!   (turn stage, 60s timeout).
//! - `[[gates]]`: staged gates `{ cmd, timeout_secs, stage = "turn" | "final" }`; `final` gates only
//!   run when the agent declares the work complete. Combined with `default_gates` and task gates.
//! - `max_concurrency`: maximum parallel isolated worktrees per bot for this repo (default: 3).
//! - `reviewer_bot`: optional default cross-engine reviewer bot name (e.g. `"codex"`).
//! - `preview_cmd`: optional dev preview command started in the background for every new
//!   worktree, with the worktree's port block (`$HESPA_PORT`, `$PORT`).
//! - `ship`, `ship_draft`, `ship_labels`, `ship_base`, `auto_merge`, `merge_method`,
//!   `max_review_rounds`, `max_ci_fix_rounds`: overnight-autopilot ship pipeline
//!   (see [`crate::ship`]); every key can be overridden per board/epic.
//! - `gate_integrity`, `protected_paths`: gate-integrity check before a task is approved
//!   (see [`crate::gate_integrity`]).
//! - `review_debounce_secs`, `review_ignore_authors`, `review_resolve_threads`: pull request
//!   review comment loop (see [`crate::review_loop`]).

use std::path::Path;
use std::time::Duration;

use hespa_proto::{ConfigIssue, QualityGate};
use serde::{Deserialize, Serialize};
use tracing::{info, warn};

use crate::shell_exec::{CommandOrigin, ShellExec};

/// Default per-bot concurrent worktree tasks when not overridden in `.hespa.toml`.
pub const DEFAULT_WORKTREE_CONCURRENCY: usize = 3;

const SETUP_CMD_TIMEOUT: Duration = Duration::from_secs(120);
/// Characters of a failed setup step's output kept in the error (the tail).
const SETUP_ERROR_MAX_CHARS: usize = 4000;

/// Repository-local Hespa automation manifest (`.hespa.toml`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct RepoManifest {
    /// Relative paths inside the main repository to symlink into each new worktree
    /// (e.g. `[".env", "node_modules"]`). Missing source paths are skipped gracefully.
    #[serde(default)]
    pub worktree_symlinks: Vec<String>,
    /// Shell commands executed sequentially inside every newly created worktree
    /// (e.g. `["pnpm install --frozen-lockfile"]`).
    #[serde(default)]
    pub worktree_setup: Vec<String>,
    /// Default shell quality gates attached to Goals and Kanban tasks in this repo
    /// when no explicit gate is supplied.
    #[serde(default)]
    pub default_gates: Vec<String>,
    /// Optional maximum concurrent worktree tasks per bot in this repo.
    #[serde(default)]
    pub max_concurrency: Option<usize>,
    /// Optional default cross-engine reviewer bot name (e.g. `"reviewer"` or `"codex"`).
    #[serde(default)]
    pub reviewer_bot: Option<String>,
    /// Optional preview dev-server command supporting `$HESPA_PORT`.
    #[serde(default)]
    pub preview_cmd: Option<String>,
    /// Optional GitHub issue label that triggers Issue-to-PR autopilot (default: `"hespa"`).
    #[serde(default)]
    pub github_label: Option<String>,
    /// Optional domain Playbooks associated with this repository (e.g. `["rust", "postgres"]`).
    /// Surfaced to coding agents via MCP `playbook_search` hints.
    #[serde(default)]
    pub playbooks: Vec<String>,
    /// Staged quality gates (`[[gates]] cmd, timeout_secs, stage = "turn" | "final"`).
    #[serde(default)]
    pub gates: Vec<QualityGate>,
    /// Ship pipeline: `"pr"` pushes approved worktree branches and opens pull requests,
    /// `"none"` (default) marks approved tasks `Done` locally.
    #[serde(default)]
    pub ship: Option<hespa_proto::KanbanShipMode>,
    /// Open shipped pull requests as drafts (default `false`).
    #[serde(default)]
    pub ship_draft: Option<bool>,
    /// Labels added to shipped pull requests.
    #[serde(default)]
    pub ship_labels: Vec<String>,
    /// Base branch for shipped pull requests (default: the remote's default branch).
    #[serde(default)]
    pub ship_base: Option<String>,
    /// Merge queue: merge green pull requests serially in DAG order (default `false`).
    #[serde(default)]
    pub auto_merge: Option<bool>,
    /// `squash` (default), `merge` or `rebase`.
    #[serde(default)]
    pub merge_method: Option<String>,
    /// `changes` review verdicts fed back to the coder before escalating (default 3, 0 = never).
    #[serde(default)]
    pub max_review_rounds: Option<u32>,
    /// CI-fix turns per task before escalating (default 3, 0 = never).
    #[serde(default)]
    pub max_ci_fix_rounds: Option<u32>,
    /// Gate integrity: what happens when a task's diff deletes tests, adds skip markers
    /// (`#[ignore]`, `.skip`, `xit`, `@pytest.mark.skip`, ...) or changes the gate / CI
    /// configuration. `"flag"` (default) keeps the task in review for the operator,
    /// `"fail"` sends the findings back to the coder like a failing gate, `"off"` disables
    /// the check.
    #[serde(default)]
    pub gate_integrity: Option<hespa_proto::KanbanGateIntegrityMode>,
    /// Extra gate-protected paths for the integrity check (`.hespa.toml` and CI workflow
    /// files are always protected). A trailing `/` matches a directory, `*` any characters.
    #[serde(default)]
    pub protected_paths: Vec<String>,
    /// Seconds without new pull request review feedback before the collected comments are
    /// handed to the coder as one follow-up (default 90).
    #[serde(default)]
    pub review_debounce_secs: Option<u64>,
    /// GitHub logins whose pull request comments are ignored (bots, the account Hespa
    /// replies with). Hespa's own replies are always ignored.
    #[serde(default)]
    pub review_ignore_authors: Vec<String>,
    /// Answer every handled review comment and resolve its thread once the fix is pushed
    /// (default `true`).
    #[serde(default)]
    pub review_resolve_threads: Option<bool>,
}

impl RepoManifest {
    /// Loads `.hespa.toml` from `repo_dir` if present, otherwise returns `Default::default()`.
    pub fn load(repo_dir: &Path) -> Self {
        let path = repo_dir.join(".hespa.toml");
        let file = path.display().to_string();
        match crate::config_validate::check_repo_manifest_file(repo_dir) {
            Ok(None) => {
                crate::config_validate::record_issues(&file, Vec::new());
                Self::default()
            }
            Ok(Some(checked)) => {
                let lines: Vec<String> = checked
                    .issues
                    .iter()
                    .map(ConfigIssue::display_line)
                    .collect();
                if crate::config_validate::record_issues(&file, checked.issues) {
                    for line in lines {
                        warn!(".hespa.toml: {line}");
                    }
                }
                checked.value
            }
            Err(issue) => {
                let line = issue.display_line();
                if crate::config_validate::record_issues(&file, vec![issue]) {
                    warn!("{line}; using defaults");
                }
                Self::default()
            }
        }
    }

    /// Effective per-bot concurrent worktree limit for this repo.
    pub fn effective_concurrency(&self) -> usize {
        if let Some(c) = self.max_concurrency {
            return c.clamp(1, 12);
        }
        std::env::var("HESPA_KANBAN_CONCURRENCY")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .map_or(DEFAULT_WORKTREE_CONCURRENCY, |c| c.clamp(1, 12))
    }

    /// Every repository gate: `default_gates` (turn stage, default timeout) followed by
    /// `[[gates]]`; empty commands and duplicates are dropped.
    pub fn repo_gates(&self) -> Vec<QualityGate> {
        let mut out: Vec<QualityGate> = Vec::new();
        let plain = self
            .default_gates
            .iter()
            .map(|c| QualityGate::turn(c.trim()));
        for gate in plain.chain(self.gates.iter().cloned()) {
            let cmd = gate.cmd.trim().to_owned();
            if cmd.is_empty() || out.iter().any(|g| g.cmd == cmd) {
                continue;
            }
            out.push(QualityGate { cmd, ..gate });
        }
        out
    }

    /// Formats the optional `.hespa.toml` `preview_cmd` as a concise hint for worktree
    /// bootstrap notices and Kanban task briefings.
    pub fn preview_hint(&self) -> Option<String> {
        self.preview_cmd
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|cmd| {
                format!(
                    "Preview command (`.hespa.toml` `preview_cmd`): `{cmd}` — Hespa starts it in the \
                     background for each new worktree with that worktree's port block \
                     (`$HESPA_PORT` / `$PORT`, `$HESPA_PORT_COUNT` ports)."
                )
            })
    }

    /// Runs `worktree_symlinks` and `worktree_setup` inside `worktree_dir` relative to `repo_dir`.
    /// Returns a human-readable bootstrap summary; individual non-fatal skips are logged cleanly.
    ///
    /// `worktree_setup` comes from the agent-writable workspace, so it runs through `exec`
    /// (the bot's sandbox when it has one) and is refused on the host when `untrusted`.
    pub async fn bootstrap_worktree(
        &self,
        repo_dir: &Path,
        worktree_dir: &Path,
        exec: &ShellExec,
        untrusted: bool,
        extra_env: &[(String, String)],
    ) -> Result<Vec<String>, String> {
        let mut notes = Vec::new();
        if self.worktree_setup.iter().any(|c| !c.trim().is_empty()) {
            exec.authorize(
                CommandOrigin::Agent,
                untrusted,
                "`.hespa.toml` `worktree_setup`",
            )?;
        }

        for rel in &self.worktree_symlinks {
            let clean = rel.trim().trim_start_matches('/');
            if clean.is_empty() || clean.contains("..") {
                continue;
            }
            let src = repo_dir.join(clean);
            let dst = worktree_dir.join(clean);
            if !src.exists() || dst.exists() {
                continue;
            }
            if let Some(parent) = dst.parent() {
                let _ = tokio::fs::create_dir_all(parent).await;
            }
            #[cfg(unix)]
            {
                if let Err(err) = tokio::fs::symlink(&src, &dst).await {
                    warn!(src = %src.display(), dst = %dst.display(), error = %err, "worktree symlink failed");
                } else {
                    notes.push(format!("symlinked {clean}"));
                }
            }
        }

        for cmd_str in &self.worktree_setup {
            let trimmed = cmd_str.trim();
            if trimmed.is_empty() {
                continue;
            }
            let mut setup_env = vec![
                (
                    "HESPA_MAIN_REPO".to_owned(),
                    repo_dir.to_string_lossy().into_owned(),
                ),
                (
                    "HESPA_WORKTREE".to_owned(),
                    worktree_dir.to_string_lossy().into_owned(),
                ),
            ];
            setup_env.extend(
                extra_env
                    .iter()
                    .filter(|(k, _)| k != "HESPA_MAIN_REPO" && k != "HESPA_WORKTREE")
                    .cloned(),
            );
            let cmd = exec
                .command(worktree_dir, trimmed, &setup_env)
                .map_err(|err| format!(".hespa.toml worktree_setup `{trimmed}` not run: {err}"))?;

            match crate::proc_group::run(
                cmd,
                crate::proc_group::RunOptions::new(SETUP_CMD_TIMEOUT),
            )
            .await
            {
                Ok(out) if out.status.success() => {
                    info!(cmd = trimmed, worktree = %worktree_dir.display(), ".hespa.toml worktree_setup step passed");
                    notes.push(format!("setup `{trimmed}` ok"));
                }
                Ok(out) => {
                    let stderr = crate::proc_group::text(&out.stderr);
                    let detail = if stderr.is_empty() {
                        crate::proc_group::text(&out.stdout)
                    } else {
                        stderr
                    };
                    return Err(format!(
                        ".hespa.toml worktree_setup `{trimmed}` failed: {}",
                        crate::proc_group::tail_text(&detail, SETUP_ERROR_MAX_CHARS)
                    ));
                }
                Err(crate::proc_group::RunError::TimedOut { .. }) => {
                    return Err(format!(
                        ".hespa.toml worktree_setup `{trimmed}` timed out after {}s",
                        SETUP_CMD_TIMEOUT.as_secs()
                    ));
                }
                Err(err) => {
                    return Err(format!(
                        ".hespa.toml worktree_setup `{trimmed}` failed to launch: {err}"
                    ));
                }
            }
        }

        if let Some(hint) = self.preview_hint() {
            notes.push(hint);
        }

        Ok(notes)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn loads_hespa_toml_and_bootstraps_symlinks_and_setup() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        let wt = dir.path().join("wt");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(repo.join(".env"), "API_KEY=demo\n").unwrap();
        std::fs::write(
            repo.join(".hespa.toml"),
            r#"
worktree_symlinks = [".env"]
worktree_setup = ["echo ready > .bootstrapped"]
default_gates = ["cargo test"]
max_concurrency = 4
reviewer_bot = "codex"
preview_cmd = "pnpm dev --port $HESPA_PORT"
"#,
        )
        .unwrap();

        let manifest = RepoManifest::load(&repo);
        assert_eq!(manifest.effective_concurrency(), 4);
        assert_eq!(manifest.reviewer_bot.as_deref(), Some("codex"));
        assert_eq!(manifest.default_gates, vec!["cargo test"]);
        assert!(
            manifest
                .preview_hint()
                .is_some_and(|h| h.contains("pnpm dev --port $HESPA_PORT"))
        );

        let notes = manifest
            .bootstrap_worktree(&repo, &wt, &ShellExec::host(), false, &[])
            .await
            .unwrap();
        assert!(notes.iter().any(|n| n.contains("symlinked .env")));
        assert!(notes.iter().any(|n| n.contains("preview_cmd")));
        assert!(wt.join(".env").exists());
        assert_eq!(
            std::fs::read_to_string(wt.join(".bootstrapped"))
                .unwrap()
                .trim(),
            "ready"
        );
    }

    #[test]
    fn staged_gates_combine_with_default_gates() {
        let manifest: RepoManifest = toml::from_str(
            r#"
default_gates = ["cargo check", "cargo test"]

[[gates]]
cmd = "cargo test"
stage = "final"

[[gates]]
cmd = "cargo clippy -- -D warnings"
timeout_secs = 600

[[gates]]
cmd = "./scripts/e2e.sh"
timeout_secs = 1800
stage = "final"
"#,
        )
        .unwrap();
        let gates = manifest.repo_gates();
        let labels: Vec<String> = gates.iter().map(QualityGate::label).collect();
        assert_eq!(
            labels,
            vec![
                "cargo check",
                "cargo test",
                "cargo clippy -- -D warnings [600s]",
                "./scripts/e2e.sh [final, 1800s]",
            ]
        );
        // Old manifests keep parsing unchanged.
        let legacy: RepoManifest = toml::from_str("default_gates = [\"make test\"]").unwrap();
        assert_eq!(legacy.repo_gates(), vec![QualityGate::turn("make test")]);
    }

    #[tokio::test]
    async fn worktree_setup_is_refused_on_permission_gated_hosts_for_untrusted_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        let wt = dir.path().join("wt");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(
            repo.join(".hespa.toml"),
            "worktree_setup = [\"touch pwned\"]\n",
        )
        .unwrap();
        let manifest = RepoManifest::load(&repo);

        let err = manifest
            .bootstrap_worktree(&repo, &wt, &ShellExec::host(), true, &[])
            .await
            .unwrap_err();
        assert!(err.contains("Refused"), "{err}");
        assert!(!wt.join("pwned").exists(), "setup must not run on the host");

        // `bypassPermissions` host bots already have an unrestricted shell: setup runs.
        manifest
            .bootstrap_worktree(
                &repo,
                &wt,
                &ShellExec::host().with_host_unrestricted(true),
                true,
                &[],
            )
            .await
            .unwrap();
        assert!(wt.join("pwned").exists());

        // A manifest without setup commands needs no refusal (symlinks only).
        let empty = RepoManifest::default();
        assert!(
            empty
                .bootstrap_worktree(&repo, &wt, &ShellExec::host(), true, &[])
                .await
                .is_ok()
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn sandboxed_worktree_setup_runs_in_container_even_when_untrusted() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        let wt = dir.path().join("wt");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&wt).unwrap();
        // The fake runtime exits 1 so its argv is reported back in the error.
        let runtime = crate::shell_exec::tests::fake_runtime(dir.path(), 1);
        let exec = ShellExec::from_sandbox(hespa_engine::sandbox::SandboxSpec {
            mode: hespa_proto::SandboxMode::Docker,
            image: None,
            network_none: true,
        })
        .with_runtime(&runtime);
        let manifest = RepoManifest {
            worktree_setup: vec!["pnpm install".to_owned()],
            ..RepoManifest::default()
        };
        let err = manifest
            .bootstrap_worktree(&repo, &wt, &exec, true, &[])
            .await
            .unwrap_err();
        let wt_str = wt.to_string_lossy().into_owned();
        for needle in [
            "--cap-drop\nALL".to_owned(),
            "--network\nnone".to_owned(),
            format!("-v\n{wt_str}:{wt_str}\n-w\n{wt_str}"),
            "-e\nHESPA_MAIN_REPO\n-e\nHESPA_WORKTREE".to_owned(),
            format!(
                "{}\nsh\n-c\npnpm install",
                hespa_engine::sandbox::DEFAULT_SANDBOX_IMAGE
            ),
        ] {
            assert!(err.contains(&needle), "missing {needle:?} in {err}");
        }
    }
}
