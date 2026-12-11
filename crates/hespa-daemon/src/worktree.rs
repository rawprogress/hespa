//! Safe Git Worktree manager for parallel isolated coding threads.
//!
//! Creates per-thread worktrees under `<repo_dir>/.hespa-worktrees/<slug>-<short_id>`
//! on fresh branches `hespa/<slug>-<short_id>`, summarizes uncommitted changes when
//! threads finish, and cleans up worktrees safely.

use std::path::{Path, PathBuf};
use std::time::Duration;

use hespa_proto::WorktreeDiffFile;
use tokio::process::Command;
use tokio::time::timeout;
use uuid::Uuid;

const GIT_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_SUMMARY_CHARS: usize = 4000;
const MAX_DIFF_BYTES: usize = 32 * 1024;

/// Returns `true` if `dir` is inside a Git working tree.
pub async fn is_git_repo(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    let output = run_git(dir, &["rev-parse", "--is-inside-work-tree"]).await;
    matches!(
        output,
        Ok(out) if out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == "true"
    )
}

fn worktree_leaf(thread_id: Uuid, title: &str) -> String {
    let slug = slugify_title(title);
    let simple_id = thread_id.simple().to_string();
    let short_id = simple_id.get(..8).unwrap_or(&simple_id);
    format!("{slug}-{short_id}")
}

/// Path [`create_thread_worktree`] uses for `thread_id` / `title` (known before the
/// worktree exists, so its resources can be allocated first).
pub fn thread_worktree_path(repo_dir: &Path, thread_id: Uuid, title: &str) -> PathBuf {
    repo_dir
        .join(".hespa-worktrees")
        .join(worktree_leaf(thread_id, title))
}

/// Creates an isolated Git worktree at `<repo_dir>/.hespa-worktrees/<slug>-<short_id>`
/// checked out on a fresh branch `hespa/<slug>-<short_id>`.
///
/// `.hespa.toml` `worktree_setup` runs through `exec` (the bot's sandbox when it has one)
/// with `extra_env` (the worktree's port block etc.) and is refused on the host when the
/// worktree is created for an `untrusted` session.
pub async fn create_thread_worktree(
    repo_dir: &Path,
    thread_id: Uuid,
    title: &str,
    exec: &crate::shell_exec::ShellExec,
    untrusted: bool,
    extra_env: &[(String, String)],
) -> Result<PathBuf, String> {
    create_thread_worktree_at(repo_dir, thread_id, title, exec, untrusted, extra_env, None).await
}

/// Like [`create_thread_worktree`], but the new branch starts at `start_point` (a branch,
/// remote-tracking ref or commit) instead of the repository's `HEAD`.
pub async fn create_thread_worktree_at(
    repo_dir: &Path,
    thread_id: Uuid,
    title: &str,
    exec: &crate::shell_exec::ShellExec,
    untrusted: bool,
    extra_env: &[(String, String)],
    start_point: Option<&str>,
) -> Result<PathBuf, String> {
    if !is_git_repo(repo_dir).await {
        return Err(format!(
            "workspace `{}` is not a Git repository",
            repo_dir.display()
        ));
    }

    let leaf = worktree_leaf(thread_id, title);
    let branch = format!("hespa/{leaf}");

    let worktrees_root = repo_dir.join(".hespa-worktrees");
    ensure_worktrees_excluded(repo_dir).await;
    tokio::fs::create_dir_all(&worktrees_root)
        .await
        .map_err(|err| format!("failed creating worktrees directory: {err}"))?;

    let worktree_path = worktrees_root.join(&leaf);
    let wt_str = worktree_path.to_string_lossy().into_owned();

    let mut add_args = vec!["worktree", "add", "-b", branch.as_str(), wt_str.as_str()];
    if let Some(start) = start_point {
        add_args.push(start);
    }
    let output = run_git(repo_dir, &add_args).await?;
    if !output.status.success() {
        let detail = git_error_detail(&output);
        return Err(format!("git worktree add failed: {detail}"));
    }

    let manifest = crate::manifest::RepoManifest::load(repo_dir);
    if (!manifest.worktree_symlinks.is_empty() || !manifest.worktree_setup.is_empty())
        && let Err(err) = manifest
            .bootstrap_worktree(repo_dir, &worktree_path, exec, untrusted, extra_env)
            .await
    {
        let _ = remove_worktree(repo_dir, &worktree_path).await;
        let _ = run_git(repo_dir, &["branch", "-D", &branch]).await;
        return Err(err);
    }

    Ok(worktree_path)
}

async fn ensure_worktrees_excluded(repo_dir: &Path) {
    let Ok(out) = run_git(repo_dir, &["rev-parse", "--git-common-dir"]).await else {
        return;
    };
    if !out.status.success() {
        return;
    }
    let raw = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if raw.is_empty() {
        return;
    }
    let common_dir = {
        let p = PathBuf::from(&raw);
        if p.is_absolute() { p } else { repo_dir.join(p) }
    };
    let info_dir = common_dir.join("info");
    if tokio::fs::create_dir_all(&info_dir).await.is_err() {
        return;
    }
    let exclude_path = info_dir.join("exclude");
    let existing = tokio::fs::read_to_string(&exclude_path)
        .await
        .unwrap_or_default();
    if existing
        .lines()
        .any(|l| matches!(l.trim(), ".hespa-worktrees" | ".hespa-worktrees/"))
    {
        return;
    }
    let mut updated = existing;
    if !updated.is_empty() && !updated.ends_with('\n') {
        updated.push('\n');
    }
    updated.push_str(".hespa-worktrees/\n");
    let _ = tokio::fs::write(&exclude_path, updated).await;
}

/// Produces a concise bounded summary of `git status --short` and `git diff --stat`
/// for a worktree directory.
pub async fn worktree_diff_summary(worktree_dir: &Path) -> String {
    if !worktree_dir.is_dir() {
        return format!(
            "Worktree directory `{}` no longer exists.",
            worktree_dir.display()
        );
    }

    let status_text = match run_git(worktree_dir, &["status", "--short"]).await {
        Ok(out) if out.status.success() => {
            String::from_utf8_lossy(&out.stdout).trim_end().to_owned()
        }
        _ => String::new(),
    };

    let diff_stat = match run_git(worktree_dir, &["diff", "HEAD", "--stat"]).await {
        Ok(out) if out.status.success() => {
            String::from_utf8_lossy(&out.stdout).trim_end().to_owned()
        }
        _ => match run_git(worktree_dir, &["diff", "--stat"]).await {
            Ok(out) if out.status.success() => {
                String::from_utf8_lossy(&out.stdout).trim_end().to_owned()
            }
            _ => String::new(),
        },
    };

    if status_text.is_empty() && diff_stat.is_empty() {
        return "No uncommitted changes in worktree.".to_owned();
    }

    let mut sections = Vec::new();
    if !status_text.is_empty() {
        sections.push(format!("Status:\n{status_text}"));
    }
    if !diff_stat.is_empty() {
        sections.push(format!("Diff stat:\n{diff_stat}"));
    }
    truncate_chars(&sections.join("\n\n"), MAX_SUMMARY_CHARS)
}

/// Removes a worktree from `repo_dir` and prunes stale worktree metadata.
pub async fn remove_worktree(repo_dir: &Path, worktree_dir: &Path) -> Result<(), String> {
    let wt_str = worktree_dir.to_string_lossy().into_owned();
    let output = run_git(repo_dir, &["worktree", "remove", "--force", &wt_str]).await?;
    if !output.status.success() {
        let detail = git_error_detail(&output);
        return Err(format!("git worktree remove failed: {detail}"));
    }
    let _ = run_git(repo_dir, &["worktree", "prune"]).await;
    Ok(())
}

/// Returns the full unified diff (including committed changes relative to `base_branch`
/// plus uncommitted working-tree changes) and untracked files list for `worktree_dir`,
/// capped safely at 32 KB.
pub async fn full_diff(worktree_dir: &Path) -> Result<String, String> {
    full_diff_against_base(None, worktree_dir).await
}

/// Returns the full unified diff of `worktree_dir` relative to `repo_dir`'s base branch
/// (`git diff <merge_base>` or `<base_branch>...HEAD` + uncommitted working tree changes)
/// plus untracked files, capped safely at 32 KB.
pub async fn full_diff_against_base(
    repo_dir: Option<&Path>,
    worktree_dir: &Path,
) -> Result<String, String> {
    if !worktree_dir.is_dir() {
        return Err(format!(
            "worktree directory `{}` does not exist",
            worktree_dir.display()
        ));
    }

    let branch = current_branch(worktree_dir).await.unwrap_or_default();
    let base_branch = resolve_base_branch(repo_dir, worktree_dir, &branch).await;

    let diff_out = if let Some(ref base) = base_branch {
        // Compute merge-base so `git diff <merge_base>` captures BOTH committed worktree
        // changes since branching AND staged/unstaged working-tree edits cleanly in one diff.
        if let Some(mb) = git_merge_base(worktree_dir, base).await
            && let Ok(out) = run_git(worktree_dir, &["diff", &mb]).await
            && out.status.success()
        {
            String::from_utf8_lossy(&out.stdout).into_owned()
        } else {
            let committed = match run_git(worktree_dir, &["diff", &format!("{base}...HEAD")]).await
            {
                Ok(out) if out.status.success() => {
                    String::from_utf8_lossy(&out.stdout).into_owned()
                }
                _ => String::new(),
            };
            let working = match run_git(worktree_dir, &["diff", "HEAD"]).await {
                Ok(out) if out.status.success() => {
                    String::from_utf8_lossy(&out.stdout).into_owned()
                }
                _ => String::new(),
            };
            match (committed.trim().is_empty(), working.trim().is_empty()) {
                (false, false) => format!("{}\n\n{}", committed.trim_end(), working.trim_end()),
                (false, true) => committed,
                (true, false) => working,
                (true, true) => String::new(),
            }
        }
    } else {
        match run_git(worktree_dir, &["diff", "HEAD"]).await {
            Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).into_owned(),
            _ => {
                let out = run_git(worktree_dir, &["diff"]).await?;
                String::from_utf8_lossy(&out.stdout).into_owned()
            }
        }
    };

    let untracked = match run_git(
        worktree_dir,
        &["ls-files", "--others", "--exclude-standard"],
    )
    .await
    {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).trim().to_owned(),
        _ => String::new(),
    };

    if diff_out.trim().is_empty() && untracked.is_empty() {
        return Ok("No uncommitted changes in worktree.".to_owned());
    }

    let mut combined = String::new();
    if !diff_out.trim().is_empty() {
        combined.push_str(diff_out.trim_end());
    }
    if !untracked.is_empty() {
        if !combined.is_empty() {
            combined.push_str("\n\n");
        }
        combined.push_str("Untracked files:\n");
        for line in untracked.lines() {
            combined.push_str("? ");
            combined.push_str(line);
            combined.push('\n');
        }
    }

    Ok(truncate_bytes(&combined, MAX_DIFF_BYTES))
}

async fn resolve_base_branch(
    repo_dir: Option<&Path>,
    worktree_dir: &Path,
    worktree_branch: &str,
) -> Option<String> {
    let candidate = if let Some(r) = repo_dir {
        current_branch(r).await.ok()
    } else if let Ok(out) = run_git(worktree_dir, &["rev-parse", "--git-common-dir"]).await
        && out.status.success()
    {
        let raw = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        let common_dir = {
            let p = PathBuf::from(&raw);
            if p.is_absolute() {
                p
            } else {
                worktree_dir.join(p)
            }
        };
        common_dir.parent().and_then(|parent| {
            // Only query parent if it is distinct from worktree_dir (i.e. a linked worktree).
            if parent != worktree_dir {
                Some(parent.to_string_lossy().into_owned())
            } else {
                None
            }
        })
    } else {
        None
    };

    let resolved = if let Some(c) = candidate {
        if repo_dir.is_some() {
            Some(c)
        } else {
            current_branch(Path::new(&c)).await.ok()
        }
    } else {
        None
    };

    resolved.filter(|b| !b.is_empty() && b != "HEAD" && b != worktree_branch)
}

async fn git_merge_base(worktree_dir: &Path, base_branch: &str) -> Option<String> {
    let out = run_git(worktree_dir, &["merge-base", base_branch, "HEAD"])
        .await
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let sha = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if sha.is_empty() { None } else { Some(sha) }
}

/// Commits any dirty changes on the worktree branch, merges it cleanly into
/// `repo_dir`'s current branch via `git merge --no-edit <branch>`, then removes
/// the worktree and deletes the merged branch.
pub async fn merge_worktree(repo_dir: &Path, worktree_dir: &Path) -> Result<String, String> {
    if !worktree_dir.is_dir() {
        return Err(format!(
            "worktree directory `{}` does not exist",
            worktree_dir.display()
        ));
    }
    if !is_git_repo(repo_dir).await {
        return Err(format!(
            "repository `{}` is not a Git repository",
            repo_dir.display()
        ));
    }

    let branch = current_branch(worktree_dir).await?;
    if branch.is_empty() || branch == "HEAD" {
        return Err("worktree is in detached HEAD state; cannot merge automatically".to_owned());
    }

    // If the worktree has uncommitted or untracked changes, commit them on the thread branch first
    // (skipping symlinked `.env*` and sensitive credential files).
    commit_dirty_worktree(worktree_dir, &branch, "").await?;

    let merge = run_git(
        repo_dir,
        &[
            "-c",
            "user.name=Hespa",
            "-c",
            "user.email=hespa@local",
            "merge",
            "--no-edit",
            &branch,
        ],
    )
    .await?;
    if !merge.status.success() {
        let detail = git_error_detail(&merge);
        let _ = run_git(repo_dir, &["merge", "--abort"]).await;
        return Err(format!(
            "git merge --no-edit `{branch}` failed (aborted cleanly): {detail}"
        ));
    }

    let merge_stdout = String::from_utf8_lossy(&merge.stdout).trim().to_owned();
    remove_worktree(repo_dir, worktree_dir).await?;

    let del = run_git(repo_dir, &["branch", "-d", &branch]).await?;
    if !del.status.success() {
        let _ = run_git(repo_dir, &["branch", "-D", &branch]).await;
    }

    if merge_stdout.is_empty() {
        Ok(format!("Merged `{branch}` and cleaned up worktree."))
    } else {
        Ok(format!(
            "Merged `{branch}` and cleaned up worktree.\n{merge_stdout}"
        ))
    }
}

/// Returns `(worktree_branch, base_branch, files)` for rich file-by-file code review.
/// Includes both tracked diffs against the base branch (or `HEAD`) and untracked text files.
pub async fn structured_diff_files(
    repo_dir: &Path,
    worktree_dir: &Path,
) -> Result<(String, String, Vec<WorktreeDiffFile>), String> {
    if !worktree_dir.is_dir() {
        return Err(format!(
            "worktree directory `{}` does not exist",
            worktree_dir.display()
        ));
    }

    let branch = current_branch(worktree_dir)
        .await
        .unwrap_or_else(|_| "HEAD".to_owned());
    let base_branch = current_branch(repo_dir)
        .await
        .unwrap_or_else(|_| "main".to_owned());

    let diff_target_owned =
        if !base_branch.is_empty() && base_branch != "HEAD" && base_branch != branch {
            git_merge_base(worktree_dir, &base_branch)
                .await
                .unwrap_or_else(|| base_branch.clone())
        } else {
            "HEAD".to_owned()
        };

    let diff_out = match run_git(worktree_dir, &["diff", "--no-color", &diff_target_owned]).await {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).into_owned(),
        _ => match run_git(worktree_dir, &["diff", "--no-color", "HEAD"]).await {
            Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).into_owned(),
            _ => String::new(),
        },
    };

    let mut files = parse_unified_diff_files(&diff_out);

    let untracked = match run_git(
        worktree_dir,
        &["ls-files", "--others", "--exclude-standard"],
    )
    .await
    {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).into_owned(),
        _ => String::new(),
    };

    for rel in untracked.lines().map(str::trim).filter(|s| !s.is_empty()) {
        if files.iter().any(|f| f.path == rel) {
            continue;
        }
        let abs = worktree_dir.join(rel);
        let (additions, patch) = match tokio::fs::read(&abs).await {
            Ok(bytes) if !bytes.contains(&0) && bytes.len() <= 64 * 1024 => {
                let text = String::from_utf8_lossy(&bytes);
                let line_count = text.lines().count();
                let mut buf = format!("--- /dev/null\n+++ b/{rel}\n@@ -0,0 +1,{line_count} @@\n");
                for line in text.lines().take(400) {
                    buf.push('+');
                    buf.push_str(line);
                    buf.push('\n');
                }
                (u32::try_from(line_count).unwrap_or(u32::MAX), buf)
            }
            Ok(bytes) => (
                0,
                format!("Binary or large untracked file ({} bytes)", bytes.len()),
            ),
            Err(_) => (0, "(unreadable file)".to_owned()),
        };
        files.push(WorktreeDiffFile {
            path: rel.to_owned(),
            status: "A".to_owned(),
            additions,
            deletions: 0,
            patch,
        });
    }

    Ok((branch, base_branch, files))
}

/// Commits dirty worktree changes, rebases onto `repo_dir`'s current branch, and merges cleanly.
/// If a rebase conflict occurs, aborts the rebase cleanly and lists the conflicted files.
pub async fn rebase_and_merge_worktree(
    repo_dir: &Path,
    worktree_dir: &Path,
) -> Result<String, String> {
    if !worktree_dir.is_dir() {
        return Err(format!(
            "worktree directory `{}` does not exist",
            worktree_dir.display()
        ));
    }
    let branch = current_branch(worktree_dir).await?;
    let base_branch = current_branch(repo_dir).await?;
    if branch.is_empty() || branch == "HEAD" {
        return Err("worktree is in detached HEAD state".to_owned());
    }

    commit_dirty_worktree(worktree_dir, &branch, "").await?;

    if !base_branch.is_empty() && base_branch != "HEAD" && base_branch != branch {
        let rebase = run_git(
            worktree_dir,
            &[
                "-c",
                "user.name=Hespa",
                "-c",
                "user.email=hespa@local",
                "rebase",
                &base_branch,
            ],
        )
        .await?;
        if !rebase.status.success() {
            let conflicts = run_git(worktree_dir, &["diff", "--name-only", "--diff-filter=U"])
                .await
                .ok()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
                .unwrap_or_default();
            let detail = git_error_detail(&rebase);
            let _ = run_git(worktree_dir, &["rebase", "--abort"]).await;
            return Err(format!(
                "rebase onto `{base_branch}` hit conflicts (aborted cleanly). Conflicted files: {conflicts}. Detail: {detail}"
            ));
        }
    }

    let merged = merge_worktree(repo_dir, worktree_dir).await?;
    Ok(format!("Rebased & merged onto `{base_branch}`: {merged}"))
}

/// Commits dirty changes, pushes `branch` to `origin`, and opens a GitHub PR via `gh pr create`.
/// Returns `(pr_url, full_output)`.
pub async fn create_worktree_pr(
    repo_dir: &Path,
    worktree_dir: &Path,
    title: Option<&str>,
    body: Option<&str>,
) -> Result<(String, String), String> {
    if !worktree_dir.is_dir() {
        return Err(format!(
            "worktree directory `{}` does not exist",
            worktree_dir.display()
        ));
    }
    let branch = current_branch(worktree_dir).await?;
    let base_branch = current_branch(repo_dir)
        .await
        .unwrap_or_else(|_| "main".to_owned());
    if branch.is_empty() || branch == "HEAD" {
        return Err("worktree is in detached HEAD state; cannot push PR".to_owned());
    }

    commit_dirty_worktree(worktree_dir, &branch, title.unwrap_or_default()).await?;

    let push = run_git(worktree_dir, &["push", "-u", "origin", &branch]).await?;
    if !push.status.success() {
        let detail = git_error_detail(&push);
        return Err(format!("git push -u origin `{branch}` failed: {detail}"));
    }

    let pr_title = title
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("hespa: {branch}"));
    let pr_body = body
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            format!("Automated PR created by Hespa from worktree branch `{branch}`.")
        });

    let mut gh = Command::new("gh");
    gh.args([
        "pr",
        "create",
        "--head",
        &branch,
        "--base",
        if base_branch.is_empty() || base_branch == "HEAD" {
            "main"
        } else {
            &base_branch
        },
        "--title",
        &pr_title,
        "--body",
        &pr_body,
    ])
    .current_dir(worktree_dir)
    .kill_on_drop(true);

    let out = timeout(Duration::from_secs(30), gh.output())
        .await
        .map_err(|_| "gh pr create timed out after 30s".to_owned())?
        .map_err(|err| {
            format!("failed invoking `gh` CLI (is GitHub CLI installed & logged in?): {err}")
        })?;

    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    if !out.status.success() {
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        return Err(format!("gh pr create failed: {detail}"));
    }

    let pr_url = stdout
        .lines()
        .rev()
        .find(|l| l.trim().starts_with("http://") || l.trim().starts_with("https://"))
        .map(|l| l.trim().to_owned())
        .unwrap_or_else(|| stdout.clone());

    Ok((pr_url, stdout))
}

/// Commit message for the leftovers of a Kanban task's worktree: the task title as the
/// subject (first line, at most 72 characters).
fn worktree_commit_message(subject: &str, branch: &str) -> String {
    let first = subject.lines().map(str::trim).find(|l| !l.is_empty());
    match first {
        Some(line) => {
            let short: String = line.chars().take(72).collect();
            format!("{short}\n\nCommitted by Hespa from the worktree of `{branch}`.")
        }
        None => format!("hespa: commit worktree changes on {branch}"),
    }
}

/// `git -c user.*` overrides used for Hespa's own commits, only when the repository has no
/// identity configured (commits otherwise carry the user's configured author, like every
/// other commit in their repository).
async fn fallback_identity_args(worktree_dir: &Path) -> Vec<&'static str> {
    let has_email = run_git(worktree_dir, &["config", "user.email"])
        .await
        .is_ok_and(|o| o.status.success() && !String::from_utf8_lossy(&o.stdout).trim().is_empty());
    let has_name = run_git(worktree_dir, &["config", "user.name"])
        .await
        .is_ok_and(|o| o.status.success() && !String::from_utf8_lossy(&o.stdout).trim().is_empty());
    if has_email && has_name {
        Vec::new()
    } else {
        vec!["-c", "user.name=Hespa", "-c", "user.email=hespa@local"]
    }
}

pub(crate) async fn commit_dirty_worktree(
    worktree_dir: &Path,
    branch: &str,
    subject: &str,
) -> Result<(), String> {
    let status_out = run_git(worktree_dir, &["status", "--porcelain"]).await?;
    let is_dirty = status_out.status.success()
        && !String::from_utf8_lossy(&status_out.stdout)
            .trim()
            .is_empty();
    if is_dirty {
        let add = run_git(worktree_dir, &["add", "-A"]).await?;
        if !add.status.success() {
            let detail = git_error_detail(&add);
            return Err(format!("git add -A failed in worktree: {detail}"));
        }

        // Unstage any symlinked `.env*` secrets or sensitive files (e.g. from `.hespa.toml` worktree_symlinks)
        // so secrets are never accidentally committed into git history.
        if let Ok(staged) = run_git(worktree_dir, &["diff", "--cached", "--name-only"]).await
            && staged.status.success()
        {
            let staged_text = String::from_utf8_lossy(&staged.stdout);
            for rel in staged_text.lines().map(str::trim).filter(|s| !s.is_empty()) {
                let full = worktree_dir.join(rel);
                let is_symlink = tokio::fs::symlink_metadata(&full)
                    .await
                    .is_ok_and(|m| m.file_type().is_symlink());
                let rel_path = Path::new(rel);
                let is_env_name = rel_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| {
                        let low = n.to_ascii_lowercase();
                        low == ".env" || low.starts_with(".env.")
                    });
                if is_symlink && (is_env_name || crate::context_refs::is_sensitive_path(rel_path)) {
                    let _ = run_git(worktree_dir, &["reset", "-q", "HEAD", "--", rel]).await;
                }
            }
        }

        // If unstaging symlinked secrets left nothing staged, succeed cleanly without empty commit error.
        if let Ok(quiet) = run_git(worktree_dir, &["diff", "--cached", "--quiet"]).await
            && quiet.status.success()
        {
            return Ok(());
        }

        let message = worktree_commit_message(subject, branch);
        let mut args = fallback_identity_args(worktree_dir).await;
        args.extend(["commit", "-m", message.as_str()]);
        let commit = run_git(worktree_dir, &args).await?;
        if !commit.status.success() {
            let detail = git_error_detail(&commit);
            return Err(format!("git commit failed in worktree: {detail}"));
        }
    }
    Ok(())
}

fn parse_unified_diff_files(raw: &str) -> Vec<WorktreeDiffFile> {
    let mut files: Vec<WorktreeDiffFile> = Vec::new();
    let mut cur_path: Option<String> = None;
    let mut cur_status = "M".to_owned();
    let mut cur_add = 0u32;
    let mut cur_del = 0u32;
    let mut cur_patch = String::new();

    let flush = |files: &mut Vec<WorktreeDiffFile>,
                 path: &mut Option<String>,
                 status: &mut String,
                 add: &mut u32,
                 del: &mut u32,
                 patch: &mut String| {
        if let Some(p) = path.take() {
            files.push(WorktreeDiffFile {
                path: p,
                status: std::mem::replace(status, "M".to_owned()),
                additions: *add,
                deletions: *del,
                patch: truncate_bytes(patch, 24 * 1024),
            });
            *add = 0;
            *del = 0;
            patch.clear();
        }
    };

    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            flush(
                &mut files,
                &mut cur_path,
                &mut cur_status,
                &mut cur_add,
                &mut cur_del,
                &mut cur_patch,
            );
            let parsed_path = rest.split(" b/").nth(1).unwrap_or(rest).trim().to_owned();
            cur_path = Some(parsed_path);
            cur_patch.push_str(line);
            cur_patch.push('\n');
            continue;
        }
        if cur_path.is_none() {
            continue;
        }
        if line.starts_with("new file mode ") {
            cur_status = "A".to_owned();
        } else if line.starts_with("deleted file mode ") {
            cur_status = "D".to_owned();
        } else if line.starts_with("rename from ") {
            cur_status = "R".to_owned();
        } else if line.starts_with('+') && !line.starts_with("+++") {
            cur_add = cur_add.saturating_add(1);
        } else if line.starts_with('-') && !line.starts_with("---") {
            cur_del = cur_del.saturating_add(1);
        }
        cur_patch.push_str(line);
        cur_patch.push('\n');
    }

    flush(
        &mut files,
        &mut cur_path,
        &mut cur_status,
        &mut cur_add,
        &mut cur_del,
        &mut cur_patch,
    );
    files
}

/// Removes a worktree and deletes its branch without merging.
pub async fn discard_worktree(repo_dir: &Path, worktree_dir: &Path) -> Result<String, String> {
    let branch = if worktree_dir.is_dir() {
        current_branch(worktree_dir).await.ok()
    } else {
        None
    };

    if worktree_dir.exists() {
        remove_worktree(repo_dir, worktree_dir).await?;
    } else {
        let _ = run_git(repo_dir, &["worktree", "prune"]).await;
    }

    if let Some(ref b) = branch
        && !b.is_empty()
        && b != "HEAD"
    {
        let _ = run_git(repo_dir, &["branch", "-D", b]).await;
        return Ok(format!("Discarded worktree and deleted branch `{b}`."));
    }

    Ok("Discarded worktree.".to_owned())
}

/// Non-destructively captures `(git_head, optional_stash_ref)` for a Git workspace
/// before running a turn. Returns `None` cleanly if `workspace` is not a Git repo.
pub async fn capture_checkpoint(workspace: &Path) -> Option<(String, Option<String>)> {
    if !is_git_repo(workspace).await {
        return None;
    }

    let head_out = run_git(workspace, &["rev-parse", "HEAD"]).await.ok()?;
    if !head_out.status.success() {
        return None;
    }
    let git_head = String::from_utf8_lossy(&head_out.stdout).trim().to_owned();
    if git_head.is_empty() {
        return None;
    }

    let stash_ref = match run_git(workspace, &["stash", "create"]).await {
        Ok(out) if out.status.success() => {
            let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            if s.is_empty() { None } else { Some(s) }
        }
        _ => None,
    };

    Some((git_head, stash_ref))
}

/// Restores a Git workspace to `git_head` and optionally reapplies `stash_ref`.
///
/// Returns the message and the ref of the pre-rewind safety snapshot (see
/// [`undo_rewind`]).
pub async fn restore_checkpoint(
    workspace: &Path,
    git_head: &str,
    stash_ref: Option<&str>,
) -> Result<(String, String), String> {
    if !is_git_repo(workspace).await {
        return Err(format!(
            "workspace `{}` is not a Git repository",
            workspace.display()
        ));
    }

    // Fail closed: never discard the current state without a recoverable snapshot of it.
    let backup_ref = snapshot_before_rewind(workspace, "Hespa safety snapshot before /rewind")
        .await
        .map_err(|err| {
            format!("refusing to rewind: could not snapshot the current state first: {err}")
        })?;
    let backup_note = format!(
        " The previous state is saved as `{backup_ref}`; use \"Undo restore\" (or `hespa rewind <session> --undo`) to bring it back."
    );

    let reset = run_git(workspace, &["reset", "--hard", git_head]).await?;
    if !reset.status.success() {
        let detail = git_error_detail(&reset);
        return Err(format!("git reset --hard `{git_head}` failed: {detail}"));
    }

    let short_head = git_head.get(..8).unwrap_or(git_head);
    if let Some(stash) = stash_ref.map(str::trim).filter(|s| !s.is_empty()) {
        let apply_index = run_git(workspace, &["stash", "apply", "--index", stash]).await?;
        if !apply_index.status.success() {
            let apply_plain = run_git(workspace, &["stash", "apply", stash]).await?;
            if !apply_plain.status.success() {
                let detail = git_error_detail(&apply_plain);
                return Err(format!(
                    "reset to `{short_head}` succeeded, but restoring dirty state `{stash}` failed: {detail}.{backup_note}"
                ));
            }
        }
        Ok((
            format!(
                "Rewound workspace to commit `{short_head}` and restored uncommitted snapshot.{backup_note}"
            ),
            backup_ref,
        ))
    } else {
        Ok((
            format!("Rewound workspace to commit `{short_head}`.{backup_note}"),
            backup_ref,
        ))
    }
}

/// Ref namespace pinning turn checkpoints so `git gc` never prunes their commits
/// (`refs/hespa/checkpoints/<session>/<checkpoint>`; older builds used `<checkpoint>`).
pub const CHECKPOINT_REF_PREFIX: &str = "refs/hespa/checkpoints/";

/// Deletes the checkpoint refs of `checkpoint_ids` in `workspace` after their checkpoints
/// were pruned by data retention, so `git gc` may collect the objects. Best effort: a
/// missing workspace, a non-Git directory or refs that never existed are fine.
pub async fn release_checkpoint_refs(workspace: &Path, checkpoint_ids: &[Uuid]) {
    if checkpoint_ids.is_empty() || !workspace.is_dir() {
        return;
    }
    let Ok(listed) = run_git(
        workspace,
        &["for-each-ref", "--format=%(refname)", CHECKPOINT_REF_PREFIX],
    )
    .await
    else {
        return;
    };
    if !listed.status.success() {
        return;
    }
    // Matches the last path segment, so both `<prefix><checkpoint>` and
    // `<prefix><session>/<checkpoint>` refs are released.
    let wanted: std::collections::HashSet<String> =
        checkpoint_ids.iter().map(Uuid::to_string).collect();
    for ref_name in String::from_utf8_lossy(&listed.stdout).lines() {
        let ref_name = ref_name.trim();
        let id = ref_name.rsplit('/').next().unwrap_or_default();
        if !ref_name.starts_with(CHECKPOINT_REF_PREFIX) || !wanted.contains(id) {
            continue;
        }
        match run_git(workspace, &["update-ref", "-d", ref_name]).await {
            Ok(out) if out.status.success() => {}
            Ok(out) => tracing::debug!(
                %ref_name,
                detail = %git_error_detail(&out),
                "failed deleting a pruned checkpoint ref"
            ),
            Err(err) => {
                tracing::debug!(%ref_name, error = %err, "failed deleting a pruned checkpoint ref")
            }
        }
    }
}

/// The commit a checkpoint restores: its `git stash create` commit (working tree of
/// tracked files) when it captured uncommitted changes, otherwise its `HEAD`.
fn checkpoint_target<'a>(git_head: &'a str, stash_ref: Option<&'a str>) -> &'a str {
    stash_ref
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| git_head.trim())
}

/// `refs/hespa/checkpoints/<session>/<checkpoint>`.
pub fn checkpoint_ref(session_id: Uuid, checkpoint_id: Uuid) -> String {
    format!("{CHECKPOINT_REF_PREFIX}{session_id}/{checkpoint_id}")
}

/// Pins a checkpoint's commit (the stash commit, whose parent is `HEAD`, or `HEAD`) under
/// [`checkpoint_ref`] so `git gc` keeps it.
pub async fn pin_checkpoint(
    workspace: &Path,
    session_id: Uuid,
    checkpoint_id: Uuid,
    git_head: &str,
    stash_ref: Option<&str>,
) -> Result<(), String> {
    let target = checkpoint_target(git_head, stash_ref);
    let ref_name = checkpoint_ref(session_id, checkpoint_id);
    let out = run_git(workspace, &["update-ref", &ref_name, target]).await?;
    if out.status.success() {
        Ok(())
    } else {
        Err(git_error_detail(&out))
    }
}

/// Deletes every checkpoint ref of `session_id` (session deleted). No-op outside Git.
pub async fn delete_session_checkpoint_refs(workspace: &Path, session_id: Uuid) {
    if !is_git_repo(workspace).await {
        return;
    }
    let prefix = format!("{CHECKPOINT_REF_PREFIX}{session_id}/");
    let Ok(list) = run_git(workspace, &["for-each-ref", "--format=%(refname)", &prefix]).await
    else {
        return;
    };
    if !list.status.success() {
        return;
    }
    for name in String::from_utf8_lossy(&list.stdout)
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with(&prefix))
    {
        let _ = run_git(workspace, &["update-ref", "-d", name]).await;
    }
}

/// Total patch text kept in a rewind preview; files beyond it are listed without a patch.
const REWIND_PREVIEW_PATCH_BUDGET: usize = 256 * 1024;

/// What restoring a checkpoint would change in the working tree: one entry per file, as a
/// diff from the current files to the checkpoint's (untracked files are left alone by a
/// restore and not listed).
pub async fn checkpoint_preview(
    workspace: &Path,
    git_head: &str,
    stash_ref: Option<&str>,
) -> Result<Vec<WorktreeDiffFile>, String> {
    if !is_git_repo(workspace).await {
        return Err(format!(
            "workspace `{}` is not a Git repository",
            workspace.display()
        ));
    }
    let target = checkpoint_target(git_head, stash_ref);
    let exists = run_git(
        workspace,
        &["cat-file", "-e", &format!("{target}^{{commit}}")],
    )
    .await?;
    if !exists.status.success() {
        return Err(format!(
            "checkpoint commit `{}` no longer exists in this repository",
            target.get(..8).unwrap_or(target)
        ));
    }
    // `-R` (working tree -> checkpoint) also swaps the path prefixes; swap them back so
    // the headers read `a/<path> b/<path>` like every other diff.
    let out = run_git(
        workspace,
        &[
            "diff",
            "-R",
            "--src-prefix=b/",
            "--dst-prefix=a/",
            "--no-color",
            "--no-ext-diff",
            "-M",
            target,
        ],
    )
    .await?;
    if !out.status.success() {
        return Err(git_error_detail(&out));
    }
    let mut files = parse_unified_diff_files(&String::from_utf8_lossy(&out.stdout));
    let mut budget = REWIND_PREVIEW_PATCH_BUDGET;
    for file in &mut files {
        if file.patch.len() > budget {
            budget = 0;
            file.patch.clear();
        } else {
            budget -= file.patch.len();
        }
    }
    Ok(files)
}

/// Undoes a rewind: brings back the working tree saved in a pre-rewind snapshot
/// (`backup_ref`, or the newest one when `None`). The current state is snapshotted first,
/// so an undo can itself be undone.
pub async fn undo_rewind(workspace: &Path, backup_ref: Option<&str>) -> Result<String, String> {
    if !is_git_repo(workspace).await {
        return Err(format!(
            "workspace `{}` is not a Git repository",
            workspace.display()
        ));
    }
    let backup = match backup_ref.map(str::trim).filter(|r| !r.is_empty()) {
        Some(r) => {
            if !r.starts_with(REWIND_BACKUP_REF_PREFIX) || r.contains("..") {
                return Err(format!(
                    "`{r}` is not a Hespa rewind snapshot (expected `{REWIND_BACKUP_REF_PREFIX}…`)"
                ));
            }
            r.to_owned()
        }
        None => newest_rewind_backup(workspace)
            .await?
            .ok_or_else(|| "there is no restore to undo in this workspace".to_owned())?,
    };
    let verify = run_git(
        workspace,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{backup}^{{commit}}"),
        ],
    )
    .await?;
    if !verify.status.success() {
        return Err(format!("rewind snapshot `{backup}` no longer exists"));
    }

    let safety = snapshot_before_rewind(workspace, "Hespa safety snapshot before undoing /rewind")
        .await
        .map_err(|err| {
            format!("refusing to undo: could not snapshot the current state first: {err}")
        })?;

    // The snapshot is a commit on top of the HEAD the rewind started from.
    let reset = run_git(workspace, &["reset", "--hard", &format!("{backup}^")]).await?;
    if !reset.status.success() {
        return Err(format!(
            "git reset to the pre-rewind commit failed: {}",
            git_error_detail(&reset)
        ));
    }
    let checkout = run_git(workspace, &["checkout", &backup, "--", "."]).await?;
    if !checkout.status.success() {
        return Err(format!(
            "restoring the files of `{backup}` failed: {}. The state before this undo is saved as `{safety}`.",
            git_error_detail(&checkout)
        ));
    }
    // Leave the restored changes unstaged, as they were before the rewind.
    let _ = run_git(workspace, &["reset", "-q"]).await;
    Ok(format!(
        "Undid the restore: the workspace is back to the state saved in `{backup}`. The state before this undo is saved as `{safety}`."
    ))
}

/// The newest pre-rewind snapshot ref of the repository, if any.
async fn newest_rewind_backup(workspace: &Path) -> Result<Option<String>, String> {
    let list = run_git(
        workspace,
        &[
            "for-each-ref",
            "--sort=-refname",
            "--count=1",
            "--format=%(refname)",
            REWIND_BACKUP_REF_PREFIX,
        ],
    )
    .await?;
    if !list.status.success() {
        return Err(git_error_detail(&list));
    }
    Ok(String::from_utf8_lossy(&list.stdout)
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(str::to_owned))
}

/// Ref namespace pinning pre-rewind snapshots so `git gc` never prunes them.
const REWIND_BACKUP_REF_PREFIX: &str = "refs/hespa/rewind-backups/";
/// Number of pre-rewind snapshots kept per repository.
const REWIND_BACKUPS_KEPT: usize = 20;

/// Records the complete current state (HEAD plus tracked changes and untracked, non-ignored
/// files) as a commit on top of HEAD and pins it under `refs/hespa/rewind-backups/`.
///
/// Uses a temporary index file, so the working tree, the real index and the stash stay
/// untouched. Returns the new ref name. Only the newest snapshots are kept.
async fn snapshot_before_rewind(workspace: &Path, message: &str) -> Result<String, String> {
    let git_dir_out = run_git(workspace, &["rev-parse", "--absolute-git-dir"]).await?;
    if !git_dir_out.status.success() {
        return Err(git_error_detail(&git_dir_out));
    }
    let git_dir = PathBuf::from(String::from_utf8_lossy(&git_dir_out.stdout).trim());
    let index = git_dir.join("hespa-rewind-snapshot.index");
    let _ = std::fs::remove_file(&index);
    let index_str = index.to_string_lossy().into_owned();
    let env = [("GIT_INDEX_FILE", index_str.as_str())];

    let result = async {
        let read = run_git_env(workspace, &["read-tree", "HEAD"], &env).await?;
        if !read.status.success() {
            return Err(git_error_detail(&read));
        }
        let add = run_git_env(workspace, &["add", "-A"], &env).await?;
        if !add.status.success() {
            return Err(git_error_detail(&add));
        }
        let tree_out = run_git_env(workspace, &["write-tree"], &env).await?;
        if !tree_out.status.success() {
            return Err(git_error_detail(&tree_out));
        }
        let tree = String::from_utf8_lossy(&tree_out.stdout).trim().to_owned();
        // A fixed, generic identity: the repository may have none configured.
        let ident = [
            ("GIT_AUTHOR_NAME", "Hespa"),
            ("GIT_AUTHOR_EMAIL", "hespa@localhost"),
            ("GIT_COMMITTER_NAME", "Hespa"),
            ("GIT_COMMITTER_EMAIL", "hespa@localhost"),
        ];
        let commit_out = run_git_env(
            workspace,
            &["commit-tree", &tree, "-p", "HEAD", "-m", message],
            &ident,
        )
        .await?;
        if !commit_out.status.success() {
            return Err(git_error_detail(&commit_out));
        }
        Ok(String::from_utf8_lossy(&commit_out.stdout)
            .trim()
            .to_owned())
    }
    .await;
    let _ = std::fs::remove_file(&index);
    let commit = result?;

    let ref_name = format!(
        "{REWIND_BACKUP_REF_PREFIX}{}",
        chrono::Utc::now().format("%Y%m%dT%H%M%S%.3fZ")
    );
    let pin = run_git(workspace, &["update-ref", &ref_name, &commit]).await?;
    if !pin.status.success() {
        return Err(git_error_detail(&pin));
    }

    // Keep only the newest snapshots (timestamped names sort chronologically).
    if let Ok(list) = run_git(
        workspace,
        &[
            "for-each-ref",
            "--sort=-refname",
            "--format=%(refname)",
            REWIND_BACKUP_REF_PREFIX,
        ],
    )
    .await
        && list.status.success()
    {
        for old in String::from_utf8_lossy(&list.stdout)
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .skip(REWIND_BACKUPS_KEPT)
        {
            let _ = run_git(workspace, &["update-ref", "-d", old]).await;
        }
    }
    Ok(ref_name)
}

async fn current_branch(dir: &Path) -> Result<String, String> {
    let out = run_git(dir, &["rev-parse", "--abbrev-ref", "HEAD"]).await?;
    if !out.status.success() {
        let detail = git_error_detail(&out);
        return Err(format!("failed determining current Git branch: {detail}"));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn git_error_detail(output: &std::process::Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if !stderr.is_empty() { stderr } else { stdout }
}

/// Converts a thread title into a safe lowercase ASCII slug suitable for branch & directory names.
pub fn slugify_title(title: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in title.trim().chars() {
        if slug.len() >= 32 {
            break;
        }
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        "thread".to_owned()
    } else {
        slug
    }
}

async fn run_git(dir: &Path, args: &[&str]) -> Result<std::process::Output, String> {
    run_git_env(dir, args, &[]).await
}

async fn run_git_env(
    dir: &Path,
    args: &[&str],
    env: &[(&str, &str)],
) -> Result<std::process::Output, String> {
    let mut cmd = crate::git_cmd::hardened_git(dir);
    cmd.args(crate::git_cmd::harden_diff_args(args));
    for (k, v) in env {
        cmd.env(k, v);
    }
    timeout(GIT_TIMEOUT, cmd.output())
        .await
        .map_err(|_| format!("git {:?} timed out after {}s", args, GIT_TIMEOUT.as_secs()))?
        .map_err(|err| format!("failed executing git {:?}: {err}", args))
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push_str("\n… [truncated]");
    out
}

fn truncate_bytes(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = text[..end].to_owned();
    out.push_str("\n… [truncated at 32 KB]");
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn worktree_commit_message_uses_the_task_title() {
        let msg = worktree_commit_message("  Fix the login race\nmore text", "hespa/fix");
        assert!(msg.starts_with("Fix the login race\n\n"));
        assert!(msg.contains("`hespa/fix`"));
        let long = "x".repeat(100);
        let msg = worktree_commit_message(&long, "b");
        assert_eq!(msg.lines().next().map(|l| l.chars().count()), Some(72));
        assert_eq!(
            worktree_commit_message("  ", "hespa/b"),
            "hespa: commit worktree changes on hespa/b"
        );
    }

    use super::*;

    async fn init_temp_git_repo(dir: &Path) {
        let run = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(args)
                .env("GIT_AUTHOR_NAME", "Hespa Test")
                .env("GIT_AUTHOR_EMAIL", "test@hespa.dev")
                .env("GIT_COMMITTER_NAME", "Hespa Test")
                .env("GIT_COMMITTER_EMAIL", "test@hespa.dev")
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        };
        run(&["init"]);
        std::fs::write(dir.join("README.md"), "# Hespa Repo\n").unwrap();
        run(&["add", "README.md"]);
        run(&["commit", "-m", "initial commit"]);
    }

    #[tokio::test]
    async fn worktree_lifecycle_create_diff_and_remove() {
        let tmp = tempfile::tempdir().unwrap();
        let non_repo = tmp.path().join("plain");
        std::fs::create_dir_all(&non_repo).unwrap();
        assert!(!is_git_repo(&non_repo).await);
        assert!(
            create_thread_worktree(
                &non_repo,
                Uuid::new_v4(),
                "Feature X",
                &crate::shell_exec::ShellExec::host(),
                false,
                &[],
            )
            .await
            .is_err()
        );

        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_temp_git_repo(&repo).await;
        assert!(is_git_repo(&repo).await);

        let tid = Uuid::new_v4();
        let wt = create_thread_worktree(
            &repo,
            tid,
            "Fix Parser Edge Cases!",
            &crate::shell_exec::ShellExec::host(),
            false,
            &[],
        )
        .await
        .unwrap();
        assert!(wt.is_dir());
        assert!(wt.starts_with(repo.join(".hespa-worktrees")));
        assert!(
            wt.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("fix-parser-edge-cases-")
        );

        // Clean worktree has no uncommitted changes.
        let clean_summary = worktree_diff_summary(&wt).await;
        assert!(clean_summary.contains("No uncommitted changes"));

        // Modify a tracked file and add a new file.
        std::fs::write(wt.join("README.md"), "# Hespa Repo\nUpdated in worktree.\n").unwrap();
        std::fs::write(wt.join("new_file.txt"), "hello\n").unwrap();

        let dirty_summary = worktree_diff_summary(&wt).await;
        assert!(dirty_summary.contains("README.md"));
        assert!(dirty_summary.contains("new_file.txt"));
        assert!(dirty_summary.contains("Diff stat:"));

        // Remove worktree cleanly.
        remove_worktree(&repo, &wt).await.unwrap();
        assert!(!wt.exists());
    }

    #[tokio::test]
    async fn worktree_full_diff_merge_discard_and_checkpoint_rewind() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_temp_git_repo(&repo).await;

        // 1. Worktree full_diff + merge_worktree
        let wt1 = create_thread_worktree(
            &repo,
            Uuid::new_v4(),
            "Feature Merge",
            &crate::shell_exec::ShellExec::host(),
            false,
            &[],
        )
        .await
        .unwrap();
        std::fs::write(wt1.join("README.md"), "# Hespa Repo\nMerged feature!\n").unwrap();
        std::fs::write(wt1.join("feature.txt"), "brand new file\n").unwrap();

        let diff = full_diff(&wt1).await.unwrap();
        assert!(diff.contains("+Merged feature!"));
        assert!(diff.contains("feature.txt"));

        let merge_msg = merge_worktree(&repo, &wt1).await.unwrap();
        assert!(merge_msg.contains("Merged `hespa/feature-merge-"));
        assert!(!wt1.exists());
        assert_eq!(
            std::fs::read_to_string(repo.join("README.md")).unwrap(),
            "# Hespa Repo\nMerged feature!\n"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("feature.txt")).unwrap(),
            "brand new file\n"
        );

        // 2. Worktree discard
        let wt2 = create_thread_worktree(
            &repo,
            Uuid::new_v4(),
            "Throwaway",
            &crate::shell_exec::ShellExec::host(),
            false,
            &[],
        )
        .await
        .unwrap();
        std::fs::write(wt2.join("README.md"), "abandoned\n").unwrap();
        let discard_msg = discard_worktree(&repo, &wt2).await.unwrap();
        assert!(discard_msg.contains("Discarded worktree"));
        assert!(!wt2.exists());

        // 3. Checkpoint capture (dirty tracked file) + subsequent destructive edit + restore_checkpoint
        std::fs::write(
            repo.join("README.md"),
            "# Hespa Repo\nCheckpoint dirty state\n",
        )
        .unwrap();
        let (head, stash_ref) = capture_checkpoint(&repo).await.unwrap();
        assert!(!head.is_empty());
        assert!(
            stash_ref.is_some(),
            "dirty working tree must produce stash_ref"
        );

        // The checkpoint is pinned under a ref, so `git gc --prune=now` keeps the
        // otherwise unreachable `git stash create` commit.
        let (session_id, checkpoint_id) = (Uuid::new_v4(), Uuid::new_v4());
        pin_checkpoint(
            &repo,
            session_id,
            checkpoint_id,
            &head,
            stash_ref.as_deref(),
        )
        .await
        .unwrap();
        let gc = run_git(&repo, &["gc", "--prune=now", "--quiet"])
            .await
            .unwrap();
        assert!(gc.status.success(), "{}", git_error_detail(&gc));
        let stash = stash_ref.clone().unwrap();
        let alive = run_git(&repo, &["cat-file", "-e", &format!("{stash}^{{commit}}")])
            .await
            .unwrap();
        assert!(
            alive.status.success(),
            "pinned checkpoint commit was pruned"
        );

        // Now overwrite README.md as if a bad turn broke it, and add a new untracked file
        // the user wants to keep.
        std::fs::write(repo.join("README.md"), "BROKEN BY BAD TURN\n").unwrap();
        std::fs::write(repo.join("notes.txt"), "work since the checkpoint\n").unwrap();

        // The preview lists what a restore changes (untracked files are left alone).
        let preview = checkpoint_preview(&repo, &head, stash_ref.as_deref())
            .await
            .unwrap();
        assert_eq!(preview.len(), 1, "{preview:?}");
        assert_eq!(preview[0].path, "README.md");
        assert!(preview[0].patch.contains("+Checkpoint dirty state"));
        assert!(preview[0].patch.contains("-BROKEN BY BAD TURN"));

        let (rewind_msg, undo_ref) = restore_checkpoint(&repo, &head, stash_ref.as_deref())
            .await
            .unwrap();
        assert!(rewind_msg.contains("Rewound workspace"));
        assert!(undo_ref.starts_with(REWIND_BACKUP_REF_PREFIX));
        assert_eq!(
            std::fs::read_to_string(repo.join("README.md")).unwrap(),
            "# Hespa Repo\nCheckpoint dirty state\n"
        );

        // The pre-rewind state (tracked edits and untracked files) is pinned and recoverable.
        assert!(rewind_msg.contains(REWIND_BACKUP_REF_PREFIX));
        let refs = run_git(
            &repo,
            &[
                "for-each-ref",
                "--format=%(refname)",
                REWIND_BACKUP_REF_PREFIX,
            ],
        )
        .await
        .unwrap();
        let backup_ref = String::from_utf8_lossy(&refs.stdout).trim().to_owned();
        assert!(backup_ref.starts_with(REWIND_BACKUP_REF_PREFIX));
        let show = |path: &str| {
            let r = backup_ref.clone();
            let repo = repo.clone();
            let spec = format!("{r}:{path}");
            async move {
                let out = run_git(&repo, &["show", &spec]).await.unwrap();
                String::from_utf8_lossy(&out.stdout).into_owned()
            }
        };
        assert_eq!(show("README.md").await, "BROKEN BY BAD TURN\n");
        assert_eq!(show("notes.txt").await, "work since the checkpoint\n");
        // Snapshotting must not touch the real index.
        let staged = run_git(&repo, &["diff", "--cached", "--name-only"])
            .await
            .unwrap();
        assert!(String::from_utf8_lossy(&staged.stdout).trim().is_empty());

        // Undo brings the pre-rewind files back (unstaged) and is itself recoverable.
        assert!(undo_rewind(&repo, Some("refs/heads/main")).await.is_err());
        let undo_msg = undo_rewind(&repo, Some(&undo_ref)).await.unwrap();
        assert!(undo_msg.contains("Undid the restore"), "{undo_msg}");
        assert_eq!(
            std::fs::read_to_string(repo.join("README.md")).unwrap(),
            "BROKEN BY BAD TURN\n"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("notes.txt")).unwrap(),
            "work since the checkpoint\n"
        );
        let staged = run_git(&repo, &["diff", "--cached", "--name-only"])
            .await
            .unwrap();
        assert!(String::from_utf8_lossy(&staged.stdout).trim().is_empty());
        // Undoing the undo (newest snapshot) returns to the restored checkpoint state.
        undo_rewind(&repo, None).await.unwrap();
        assert_eq!(
            std::fs::read_to_string(repo.join("README.md")).unwrap(),
            "# Hespa Repo\nCheckpoint dirty state\n"
        );

        // Deleting the session drops its checkpoint refs.
        delete_session_checkpoint_refs(&repo, session_id).await;
        let left = run_git(&repo, &["for-each-ref", CHECKPOINT_REF_PREFIX])
            .await
            .unwrap();
        assert!(String::from_utf8_lossy(&left.stdout).trim().is_empty());
    }

    #[tokio::test]
    async fn structured_diff_files_and_rebase_merge_and_manifest_bootstrap() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_temp_git_repo(&repo).await;

        // Add `.env.local` + `.hespa.toml` to verify auto-bootstrap in new worktrees.
        std::fs::write(repo.join(".env.local"), "API_KEY=local\n").unwrap();
        std::fs::write(
            repo.join(".hespa.toml"),
            r#"
worktree_symlinks = [".env.local"]
worktree_setup = ["echo bootstrapped > .bootstrap-marker"]
"#,
        )
        .unwrap();

        let wt = create_thread_worktree(
            &repo,
            Uuid::new_v4(),
            "Structured Diff",
            &crate::shell_exec::ShellExec::host(),
            false,
            &[],
        )
        .await
        .unwrap();
        assert!(wt.join(".env.local").exists());
        assert_eq!(
            std::fs::read_to_string(wt.join(".bootstrap-marker"))
                .unwrap()
                .trim(),
            "bootstrapped"
        );

        // Make tracked and untracked edits.
        std::fs::write(wt.join("README.md"), "# Hespa Repo\nRebase line\n").unwrap();
        std::fs::write(wt.join("added.rs"), "pub fn ok() -> bool { true }\n").unwrap();

        let (branch, _base, files) = structured_diff_files(&repo, &wt).await.unwrap();
        assert!(branch.starts_with("hespa/structured-diff-"));
        assert!(
            files
                .iter()
                .any(|f| f.path == "README.md" && f.additions >= 1)
        );
        assert!(
            files
                .iter()
                .any(|f| f.path == "added.rs" && f.status == "A")
        );

        // Clean up untracked marker before rebase-merge so repo stays tidy.
        let _ = std::fs::remove_file(wt.join(".bootstrap-marker"));
        let _ = std::fs::remove_file(wt.join(".env.local"));

        let rebase_msg = rebase_and_merge_worktree(&repo, &wt).await.unwrap();
        assert!(rebase_msg.contains("Rebased & merged"));
        assert!(!wt.exists());
        assert_eq!(
            std::fs::read_to_string(repo.join("added.rs")).unwrap(),
            "pub fn ok() -> bool { true }\n"
        );
    }

    #[test]
    fn parse_unified_diff_extracts_statuses_and_line_counts() {
        let raw = "\
diff --git a/src/lib.rs b/src/lib.rs
index 111..222 100644
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,2 +1,3 @@
 fn a() {}
-fn old() {}
+fn new_one() {}
+fn new_two() {}
diff --git a/src/new.rs b/src/new.rs
new file mode 100644
--- /dev/null
+++ b/src/new.rs
@@ -0,0 +1 @@
+pub const X: u32 = 1;
";
        let files = parse_unified_diff_files(raw);
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].path, "src/lib.rs");
        assert_eq!(files[0].status, "M");
        assert_eq!(files[0].additions, 2);
        assert_eq!(files[0].deletions, 1);
        assert_eq!(files[1].path, "src/new.rs");
        assert_eq!(files[1].status, "A");
        assert_eq!(files[1].additions, 1);
        assert_eq!(files[1].deletions, 0);
    }

    #[tokio::test]
    async fn full_diff_includes_committed_worktree_changes_and_excludes_env_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_temp_git_repo(&repo).await;

        std::fs::write(repo.join(".env"), "SECRET_KEY=supersecret\n").unwrap();
        std::fs::write(repo.join(".hespa.toml"), "worktree_symlinks = [\".env\"]\n").unwrap();

        let wt = create_thread_worktree(
            &repo,
            Uuid::new_v4(),
            "Committed Feature",
            &crate::shell_exec::ShellExec::host(),
            false,
            &[],
        )
        .await
        .unwrap();

        // `.hespa-worktrees/` must be added to `.git/info/exclude`.
        let exclude = std::fs::read_to_string(repo.join(".git/info/exclude")).unwrap();
        assert!(exclude.contains(".hespa-worktrees/"));

        // Make a change and COMMIT it on the worktree branch (plus leave symlinked `.env` in place).
        std::fs::write(wt.join("README.md"), "# Hespa Repo\nCommitted change!\n").unwrap();
        commit_dirty_worktree(&wt, "test", "Add the cache layer")
            .await
            .unwrap();
        // The task title is the commit subject.
        let subject = run_git(&wt, &["log", "-1", "--format=%s"]).await.unwrap();
        assert_eq!(
            String::from_utf8_lossy(&subject.stdout).trim(),
            "Add the cache layer"
        );

        // Verify symlinked `.env` was NOT committed into the branch!
        let tracked = run_git(&wt, &["ls-files", ".env"]).await.unwrap();
        assert!(
            String::from_utf8_lossy(&tracked.stdout).trim().is_empty(),
            "symlinked .env secret must never be staged/committed"
        );

        // Even with clean working tree after commit, full_diff MUST show committed changes vs base_branch!
        let diff_auto = full_diff(&wt).await.unwrap();
        assert!(
            diff_auto.contains("+Committed change!"),
            "full_diff must include committed worktree changes vs base_branch, got:\n{diff_auto}"
        );
        let diff_explicit = full_diff_against_base(Some(&repo), &wt).await.unwrap();
        assert!(diff_explicit.contains("+Committed change!"));

        // Failed bootstrap must clean up worktree & branch cleanly!
        std::fs::write(repo.join(".hespa.toml"), "worktree_setup = [\"exit 42\"]\n").unwrap();
        let fail_id = Uuid::new_v4();
        let fail_res = create_thread_worktree(
            &repo,
            fail_id,
            "Failing Bootstrap",
            &crate::shell_exec::ShellExec::host(),
            false,
            &[],
        )
        .await;
        assert!(fail_res.is_err());
        let short_id = fail_id.simple().to_string();
        let leaked_wt = repo
            .join(".hespa-worktrees")
            .join(format!("failing-bootstrap-{}", &short_id[..8]));
        assert!(
            !leaked_wt.exists(),
            "failed bootstrap must clean up worktree"
        );
        let branches = run_git(&repo, &["branch", "--list", "hespa/failing-bootstrap-*"])
            .await
            .unwrap();
        assert!(
            String::from_utf8_lossy(&branches.stdout).trim().is_empty(),
            "failed bootstrap must clean up created branch"
        );
    }
}
