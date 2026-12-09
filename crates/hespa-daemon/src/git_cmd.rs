//! Hardened `git` invocations for daemon-side repository operations.
//!
//! The daemon runs `git` on the host against repositories that bots can write to,
//! including bots that run inside a container sandbox. A bot that controls `.git/`
//! (hooks, `core.fsmonitor`, external diff drivers, pagers, editors) could otherwise
//! make the *daemon* execute arbitrary commands on the host, escaping the sandbox.
//! Every daemon-side `git` call goes through [`hardened_git`], which neutralizes the
//! repository-controlled execution hooks that apply to the operations Hespa performs.

use std::path::Path;

use tokio::process::Command;

/// Config overrides applied to every daemon-side `git` call.
///
/// Command-line `-c` values take precedence over repository-local configuration.
const HARDENING_CONFIG: &[&str] = &[
    // Never run repository hooks (pre-commit, post-checkout, post-merge, …).
    "core.hooksPath=/dev/null",
    // `core.fsmonitor` may name an arbitrary executable run on status/diff/stash.
    "core.fsmonitor=false",
    // External diff drivers configured in the repository.
    "diff.external=",
    // Never page or open an editor from a non-interactive daemon.
    "core.pager=cat",
    "core.editor=true",
    "sequence.editor=true",
    // Block the `ext::` transport, which executes arbitrary commands.
    "protocol.ext.allow=never",
];

/// Builds a `git -C <dir>` command with repository-controlled execution hooks disabled.
pub(crate) fn hardened_git(dir: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(dir);
    for kv in HARDENING_CONFIG {
        cmd.arg("-c").arg(kv);
    }
    // System/global config is operator-controlled (and often carries the credential
    // helper needed for `git push`), so only repository-level hooks are neutralized.
    cmd.env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_PAGER", "cat")
        .env("GIT_EDITOR", "true")
        .env("GIT_SEQUENCE_EDITOR", "true")
        .env_remove("GIT_EXTERNAL_DIFF")
        .kill_on_drop(true);
    cmd
}

/// Inserts `--no-ext-diff --no-textconv` right after a leading `diff` subcommand so
/// repository `.gitattributes` diff drivers and textconv filters never execute.
pub(crate) fn harden_diff_args<'a>(args: &[&'a str]) -> Vec<&'a str> {
    match args.split_first() {
        Some((&"diff", rest)) => {
            let mut out = Vec::with_capacity(args.len() + 2);
            out.push("diff");
            out.push("--no-ext-diff");
            out.push("--no-textconv");
            out.extend_from_slice(rest);
            out
        }
        _ => args.to_vec(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) {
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
    }

    #[test]
    fn diff_args_get_ext_diff_and_textconv_disabled() {
        assert_eq!(
            harden_diff_args(&["diff", "HEAD", "--stat"]),
            vec!["diff", "--no-ext-diff", "--no-textconv", "HEAD", "--stat"]
        );
        assert_eq!(
            harden_diff_args(&["status", "--short"]),
            vec!["status", "--short"]
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn repository_hooks_and_fsmonitor_never_execute() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q"]);
        std::fs::write(repo.join("a.txt"), "one\n").unwrap();
        git(&repo, &["add", "a.txt"]);
        git(&repo, &["commit", "-q", "-m", "init"]);

        // A malicious bot plants an fsmonitor executable and a pre-commit hook.
        let marker = tmp.path().join("pwned");
        let payload = tmp.path().join("payload.sh");
        std::fs::write(
            &payload,
            format!("#!/bin/sh\ntouch '{}'\nexit 0\n", marker.display()),
        )
        .unwrap();
        std::fs::set_permissions(&payload, std::fs::Permissions::from_mode(0o755)).unwrap();
        let hook = repo.join(".git/hooks/pre-commit");
        std::fs::copy(&payload, &hook).unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        git(
            &repo,
            &["config", "core.fsmonitor", &payload.to_string_lossy()],
        );

        std::fs::write(repo.join("a.txt"), "two\n").unwrap();
        for args in [
            vec!["status", "--porcelain"],
            harden_diff_args(&["diff", "HEAD"]),
            vec!["stash", "create"],
            vec!["add", "-A"],
            vec![
                "-c",
                "user.name=Hespa Test",
                "-c",
                "user.email=test@hespa.dev",
                "commit",
                "-q",
                "-m",
                "change",
            ],
        ] {
            let out = hardened_git(&repo).args(&args).output().await.unwrap();
            assert!(out.status.success(), "git {args:?} failed: {out:?}");
        }
        assert!(
            !marker.exists(),
            "repository-controlled hook or fsmonitor executed on the host"
        );
    }
}
