//! Optional repository manifest (`.hespa.toml`) for zero-friction autonomous coding:
//! - `worktree_symlinks`: fast symlinks from the main repo into every new worktree (e.g. `.env`, `node_modules`).
//! - `worktree_setup`: shell bootstrap commands executed inside every new worktree.
//! - `default_gates`: shell quality gates automatically attached to Goals & Kanban tasks in this repo.
//! - `max_concurrency`: maximum parallel isolated worktrees per bot for this repo (default: 3).
//! - `reviewer_bot`: optional default cross-engine reviewer bot name (e.g. `"codex"`).
//! - `preview_cmd`: optional dev preview command (with `$HESPA_PORT`).

use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::process::Command;
use tokio::time::timeout;
use tracing::{info, warn};

/// Default per-bot concurrent worktree tasks when not overridden in `.hespa.toml`.
pub const DEFAULT_WORKTREE_CONCURRENCY: usize = 3;

const SETUP_CMD_TIMEOUT: Duration = Duration::from_secs(120);

/// Repository-local Hespa automation manifest (`.hespa.toml`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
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
}

impl RepoManifest {
    /// Loads `.hespa.toml` from `repo_dir` if present, otherwise returns `Default::default()`.
    pub fn load(repo_dir: &Path) -> Self {
        let path = repo_dir.join(".hespa.toml");
        let Ok(raw) = std::fs::read_to_string(&path) else {
            return Self::default();
        };
        match toml::from_str::<Self>(&raw) {
            Ok(parsed) => parsed,
            Err(err) => {
                warn!(path = %path.display(), error = %err, "failed parsing .hespa.toml; using defaults");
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

    /// Formats the optional `.hespa.toml` `preview_cmd` as a concise hint for worktree
    /// bootstrap notices and Kanban task briefings.
    pub fn preview_hint(&self) -> Option<String> {
        self.preview_cmd
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|cmd| format!("Preview command (`.hespa.toml` `preview_cmd`): `{cmd}` (supports `$HESPA_PORT`)"))
    }

    /// Runs `worktree_symlinks` and `worktree_setup` inside `worktree_dir` relative to `repo_dir`.
    /// Returns a human-readable bootstrap summary; individual non-fatal skips are logged cleanly.
    pub async fn bootstrap_worktree(
        &self,
        repo_dir: &Path,
        worktree_dir: &Path,
    ) -> Result<Vec<String>, String> {
        let mut notes = Vec::new();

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
            let mut cmd = Command::new("sh");
            cmd.arg("-c")
                .arg(trimmed)
                .current_dir(worktree_dir)
                .env("HESPA_MAIN_REPO", repo_dir)
                .env("HESPA_WORKTREE", worktree_dir)
                .kill_on_drop(true);

            match timeout(SETUP_CMD_TIMEOUT, cmd.output()).await {
                Ok(Ok(out)) if out.status.success() => {
                    info!(cmd = trimmed, worktree = %worktree_dir.display(), ".hespa.toml worktree_setup step passed");
                    notes.push(format!("setup `{trimmed}` ok"));
                }
                Ok(Ok(out)) => {
                    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
                    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                    let detail = if !stderr.is_empty() { stderr } else { stdout };
                    return Err(format!(
                        ".hespa.toml worktree_setup `{trimmed}` failed: {detail}"
                    ));
                }
                Ok(Err(err)) => {
                    return Err(format!(
                        ".hespa.toml worktree_setup `{trimmed}` failed to launch: {err}"
                    ));
                }
                Err(_) => {
                    return Err(format!(
                        ".hespa.toml worktree_setup `{trimmed}` timed out after {}s",
                        SETUP_CMD_TIMEOUT.as_secs()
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

        let notes = manifest.bootstrap_worktree(&repo, &wt).await.unwrap();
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
}
