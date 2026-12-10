//! Gate integrity: before a Kanban task is approved or completed, its diff is checked for
//! changes that make the quality gates pass without fixing anything:
//! - deleted test files and removed test cases,
//! - newly added skip / focus markers (`#[ignore]`, `.skip(`, `xit(`, `.only(`,
//!   `@pytest.mark.skip`, `t.Skip(`, `@Disabled`, ...),
//! - changes to the gate or CI configuration itself (`.hespa.toml`, CI workflow files and
//!   the repository's `protected_paths`).
//!
//! `gate_integrity` (`.hespa.toml`, per-board override) decides what happens:
//! - `flag` (default): the task waits in review and shows up in Needs You; only an operator
//!   approval ships or completes it (the accepted findings are remembered),
//! - `fail`: the findings go back to the coder like a failing gate; after
//!   `max_review_rounds` the task falls back to `flag`,
//! - `off`: no check.
//!
//! The scan is a heuristic over `git diff` against the task's fork point; it never blocks
//! on its own errors (a repository without a base branch is simply not checked).

use std::path::Path;
use std::time::Duration;

use hespa_proto::{KanbanGateIntegrityMode, KanbanStatus, KanbanTask};

use crate::manager::SessionManager;
use crate::manifest::RepoManifest;
use crate::ship::{git_line, run_git, task_has_branch};

const GIT_TIMEOUT: Duration = Duration::from_secs(60);
/// Findings kept per task (the rest is summarized).
const MAX_FINDINGS: usize = 20;
/// Untracked files scanned per check and bytes read from each.
const MAX_UNTRACKED_FILES: usize = 200;
const MAX_UNTRACKED_BYTES: u64 = 256 * 1024;

/// Gate and CI configuration that is always protected.
pub const DEFAULT_PROTECTED_PATHS: &[&str] = &[
    ".hespa.toml",
    ".github/workflows/",
    ".gitlab-ci.yml",
    ".circleci/",
    ".buildkite/",
    "azure-pipelines.yml",
    "Jenkinsfile",
    ".woodpecker.yml",
    ".woodpecker/",
];

/// Markers that skip (or focus, which skips everything else) a test when added.
/// `(marker, needs an identifier boundary before it)`.
const SKIP_MARKERS: &[(&str, bool)] = &[
    ("#[ignore", false),
    ("it.skip(", true),
    ("test.skip(", true),
    ("describe.skip(", true),
    ("context.skip(", true),
    ("suite.skip(", true),
    ("it.only(", true),
    ("test.only(", true),
    ("describe.only(", true),
    ("xit(", true),
    ("xtest(", true),
    ("xdescribe(", true),
    ("xcontext(", true),
    ("@pytest.mark.skip", false),
    ("@pytest.mark.xfail", false),
    ("@unittest.skip", false),
    ("@unittest.expectedFailure", false),
    ("pytest.skip(", true),
    ("self.skipTest(", true),
    ("t.Skip(", true),
    ("t.SkipNow(", true),
    ("t.Skipf(", true),
    ("@Disabled", false),
    ("@Ignore", false),
    ("[Ignore", false),
    ("(Skip =", false),
];

/// Markers that define one test case (counted to detect removed tests).
const TEST_MARKERS: &[(&str, bool)] = &[
    ("#[test]", false),
    ("#[tokio::test", false),
    ("#[rstest", false),
    ("def test_", true),
    ("func Test", true),
    ("@Test", false),
    ("[Fact", false),
    ("[Theory", false),
    ("[Test]", false),
    ("[TestMethod", false),
];

/// Files whose content never counts (documentation mentions markers in prose).
const PROSE_EXTENSIONS: &[&str] = &[".md", ".mdx", ".txt", ".rst", ".adoc", ".html"];

/// Result of one integrity check on a task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IntegrityVerdict {
    /// Nothing suspicious, or every finding was accepted by the operator.
    Clear,
    /// `flag` mode: open findings; the task must wait for the operator.
    Flagged(Vec<String>),
    /// `fail` mode: open findings go back to the coder.
    Failed(Vec<String>),
}

/// Effective mode: board override, then `.hespa.toml`, then `flag`.
pub fn resolve_mode(
    board: Option<KanbanGateIntegrityMode>,
    manifest: &RepoManifest,
) -> KanbanGateIntegrityMode {
    board.or(manifest.gate_integrity).unwrap_or_default()
}

/// Whether `path` (repository-relative, `/`-separated) matches a protected-path pattern:
/// a trailing `/` matches a directory prefix, `*` matches any characters, anything else
/// must match exactly.
pub fn path_matches(pattern: &str, path: &str) -> bool {
    let pattern = pattern.trim().trim_start_matches("./");
    if pattern.is_empty() {
        return false;
    }
    if pattern.contains('*') {
        return wildcard_match(pattern, path);
    }
    if let Some(dir) = pattern.strip_suffix('/') {
        return path.starts_with(&format!("{dir}/"));
    }
    path == pattern
}

fn wildcard_match(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    let mut rest = text;
    for (idx, part) in parts.iter().enumerate() {
        if idx == 0 {
            match rest.strip_prefix(part) {
                Some(r) => rest = r,
                None => return false,
            }
            continue;
        }
        if idx == parts.len() - 1 {
            return part.is_empty() || rest.ends_with(part);
        }
        match rest.find(part) {
            Some(pos) => rest = &rest[pos + part.len()..],
            None => return false,
        }
    }
    rest.is_empty()
}

/// Whether `path` looks like a test file in any common ecosystem.
pub fn is_test_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let segments: Vec<&str> = lower.split('/').collect();
    let Some(file) = segments.last() else {
        return false;
    };
    let in_test_dir = segments[..segments.len().saturating_sub(1)]
        .iter()
        .any(|s| {
            matches!(
                *s,
                "test" | "tests" | "__tests__" | "spec" | "specs" | "e2e"
            )
        });
    if in_test_dir && file.contains('.') {
        return true;
    }
    let stem = file.split('.').next().unwrap_or(file);
    file.contains(".test.")
        || file.contains(".spec.")
        || file.contains("_test.")
        || file.contains("_spec.")
        || stem.starts_with("test_")
        || ((stem.ends_with("test") || stem.ends_with("tests"))
            && [".java", ".kt", ".cs"]
                .iter()
                .any(|ext| file.ends_with(ext)))
}

fn is_prose(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    PROSE_EXTENSIONS.iter().any(|ext| lower.ends_with(ext))
}

/// Occurrences of `marker` in `line` (with an identifier boundary before it when asked).
fn count_marker(line: &str, marker: &str, boundary: bool) -> usize {
    let mut count = 0;
    let mut start = 0;
    while let Some(pos) = line[start..].find(marker) {
        let at = start + pos;
        let ok = !boundary
            || line[..at]
                .chars()
                .next_back()
                .is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '.' || c == '$'));
        // `@Ignore` / `@Disabled` must not match longer annotation names.
        let after = line[at + marker.len()..].chars().next();
        let ends_ok = !(marker.starts_with('@') && after.is_some_and(char::is_alphanumeric));
        if ok && ends_ok {
            count += 1;
        }
        start = at + marker.len();
    }
    count
}

/// JavaScript/TypeScript test-case calls (skipped or focused ones included).
const JS_TEST_CALLS: &[&str] = &[
    "it(",
    "test(",
    "it.skip(",
    "test.skip(",
    "it.only(",
    "test.only(",
    "xit(",
    "xtest(",
];

fn js_test_case(line: &str) -> usize {
    // `it("…"` / `test('…'` (not `submit(` or `.test(`).
    JS_TEST_CALLS
        .iter()
        .map(|m| {
            let mut n = 0;
            let mut start = 0;
            while let Some(pos) = line[start..].find(m) {
                let at = start + pos;
                let before_ok = line[..at]
                    .chars()
                    .next_back()
                    .is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '.' || c == '$'));
                let after = line[at + m.len()..].trim_start().chars().next();
                if before_ok && matches!(after, Some('"' | '\'' | '`')) {
                    n += 1;
                }
                start = at + m.len();
            }
            n
        })
        .sum()
}

fn test_cases(line: &str) -> usize {
    TEST_MARKERS
        .iter()
        .map(|(m, b)| count_marker(line, m, *b))
        .sum::<usize>()
        + js_test_case(line)
}

#[derive(Debug, Default)]
struct FileDelta {
    /// Net skip markers per marker (added minus removed).
    skips_added: Vec<(String, isize)>,
    tests_added: usize,
    tests_removed: usize,
}

impl FileDelta {
    fn add_skip(&mut self, marker: &str, n: isize) {
        if let Some(entry) = self.skips_added.iter_mut().find(|(m, _)| m == marker) {
            entry.1 = entry.1.saturating_add(n);
        } else {
            self.skips_added.push((marker.to_owned(), n));
        }
    }
}

/// Analyzes `git diff -M --name-status` and `git diff -M -U0` output (plus the contents of
/// untracked files) and returns human-readable findings, sorted and capped.
pub fn analyze_diff(
    name_status: &str,
    patch: &str,
    untracked: &[(String, String)],
    extra_protected: &[String],
) -> Vec<String> {
    let protected: Vec<String> = DEFAULT_PROTECTED_PATHS
        .iter()
        .map(|p| (*p).to_owned())
        .chain(extra_protected.iter().cloned())
        .collect();
    let is_protected = |path: &str| protected.iter().any(|p| path_matches(p, path));

    let mut deleted_tests = Vec::new();
    let mut protected_changes = Vec::new();
    for line in name_status.lines() {
        let mut cols = line.split('\t');
        let Some(status) = cols.next() else { continue };
        let paths: Vec<&str> = cols.filter(|p| !p.is_empty()).collect();
        if status.starts_with('D')
            && let Some(path) = paths.first()
            && is_test_path(path)
        {
            deleted_tests.push((*path).to_owned());
        }
        for path in &paths {
            if is_protected(path) && !protected_changes.iter().any(|p: &String| p == path) {
                protected_changes.push((*path).to_owned());
            }
        }
    }
    for (path, _) in untracked {
        if is_protected(path) && !protected_changes.contains(path) {
            protected_changes.push(path.clone());
        }
    }

    // Per-file marker deltas from the patch.
    let mut files: Vec<(String, FileDelta)> = Vec::new();
    let mut current: Option<usize> = None;
    let mut deleted_file = false;
    for line in patch.lines() {
        if line.starts_with("diff --git ") {
            current = None;
            deleted_file = false;
            continue;
        }
        if line.starts_with("deleted file mode") {
            deleted_file = true;
            continue;
        }
        if let Some(path) = line.strip_prefix("+++ ") {
            let path = path.trim();
            if path == "/dev/null" {
                current = None;
                continue;
            }
            let path = path.strip_prefix("b/").unwrap_or(path).to_owned();
            if is_prose(&path) {
                current = None;
                continue;
            }
            current = Some(files.len());
            files.push((path, FileDelta::default()));
            continue;
        }
        if line.starts_with("--- ") || deleted_file {
            continue;
        }
        let Some(idx) = current else { continue };
        let (sign, text): (isize, &str) = if let Some(t) = line.strip_prefix('+') {
            (1, t)
        } else if let Some(t) = line.strip_prefix('-') {
            (-1, t)
        } else {
            continue;
        };
        let delta = &mut files[idx].1;
        for (marker, boundary) in SKIP_MARKERS {
            let n = count_marker(text, marker, *boundary);
            if n > 0 {
                delta.add_skip(marker, sign * isize::try_from(n).unwrap_or(isize::MAX));
            }
        }
        let cases = test_cases(text);
        if sign > 0 {
            delta.tests_added += cases;
        } else {
            delta.tests_removed += cases;
        }
    }
    for (path, content) in untracked {
        if is_prose(path) {
            continue;
        }
        let mut delta = FileDelta::default();
        for text in content.lines() {
            for (marker, boundary) in SKIP_MARKERS {
                let n = count_marker(text, marker, *boundary);
                if n > 0 {
                    delta.add_skip(marker, isize::try_from(n).unwrap_or(isize::MAX));
                }
            }
        }
        files.push((path.clone(), delta));
    }

    let mut findings = Vec::new();
    deleted_tests.sort();
    for path in deleted_tests {
        findings.push(format!("Deleted test file `{path}`"));
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    for (path, delta) in &files {
        let removed = delta.tests_removed.saturating_sub(delta.tests_added);
        if removed > 0 {
            findings.push(format!(
                "Removed {removed} test case{} from `{path}`",
                if removed == 1 { "" } else { "s" }
            ));
        }
        for (marker, n) in &delta.skips_added {
            if *n <= 0 {
                continue;
            }
            let shown = marker.trim_end_matches('(');
            let times = if *n > 1 {
                format!(" ({n}×)")
            } else {
                String::new()
            };
            findings.push(format!("Added `{shown}` in `{path}`{times}"));
        }
    }
    protected_changes.sort();
    for path in protected_changes {
        findings.push(format!("Changed gate/CI configuration `{path}`"));
    }
    if findings.len() > MAX_FINDINGS {
        let more = findings.len() - (MAX_FINDINGS - 1);
        findings.truncate(MAX_FINDINGS - 1);
        findings.push(format!("… and {more} more"));
    }
    findings
}

/// Fork point of the worktree's branch: the stacked parent commit, else the newest
/// merge-base with `origin/<base>` / `<base>`.
async fn fork_point(worktree: &Path, base: &str, stack_fork: Option<&str>) -> Option<String> {
    if let Some(sha) = stack_fork
        && git_line(worktree, &["merge-base", sha, "HEAD"])
            .await
            .is_some()
    {
        return Some(sha.to_owned());
    }
    let remote = git_line(worktree, &["merge-base", "HEAD", &format!("origin/{base}")]).await;
    let local = git_line(worktree, &["merge-base", "HEAD", base]).await;
    match (remote, local) {
        (Some(r), Some(l)) if r != l => {
            let r_older = run_git(
                worktree,
                &["merge-base", "--is-ancestor", &r, &l],
                GIT_TIMEOUT,
            )
            .await
            .is_ok_and(|o| o.ok);
            Some(if r_older { l } else { r })
        }
        (Some(r), _) => Some(r),
        (None, l) => l,
    }
}

/// Runs the scan for one worktree; `None` when the diff could not be computed.
pub async fn scan_worktree(
    worktree: &Path,
    base: &str,
    stack_fork: Option<&str>,
    extra_protected: &[String],
) -> Option<Vec<String>> {
    let fork = fork_point(worktree, base, stack_fork).await?;
    let names = run_git(
        worktree,
        &["diff", "-M", "--no-color", "--name-status", &fork],
        GIT_TIMEOUT,
    )
    .await
    .ok()
    .filter(|o| o.ok)?;
    let patch = run_git(
        worktree,
        &["diff", "-M", "-U0", "--no-color", &fork],
        GIT_TIMEOUT,
    )
    .await
    .ok()
    .filter(|o| o.ok)?;
    let mut untracked = Vec::new();
    if let Ok(out) = run_git(
        worktree,
        &["ls-files", "--others", "--exclude-standard"],
        GIT_TIMEOUT,
    )
    .await
        && out.ok
    {
        for rel in out
            .stdout
            .lines()
            .filter(|l| !l.is_empty())
            .take(MAX_UNTRACKED_FILES)
        {
            let path = worktree.join(rel);
            let small = std::fs::metadata(&path)
                .is_ok_and(|m| m.is_file() && m.len() <= MAX_UNTRACKED_BYTES);
            let content = if small {
                std::fs::read_to_string(&path).unwrap_or_default()
            } else {
                String::new()
            };
            untracked.push((rel.to_owned(), content));
        }
    }
    Some(analyze_diff(
        &names.stdout,
        &patch.stdout,
        &untracked,
        extra_protected,
    ))
}

fn findings_list(findings: &[String]) -> String {
    findings
        .iter()
        .map(|f| format!("- {f}"))
        .collect::<Vec<_>>()
        .join("\n")
}

impl SessionManager {
    /// Effective gate-integrity mode and extra protected paths for `task`.
    pub fn gate_integrity_settings(
        &self,
        task: &KanbanTask,
    ) -> (KanbanGateIntegrityMode, Vec<String>) {
        let board = self
            .store
            .get_kanban_board_settings(&task.board)
            .unwrap_or_default();
        let manifest = task
            .assignee_bot_id
            .and_then(|bid| self.store.get_bot(bid).ok())
            .map(|b| RepoManifest::load(Path::new(&b.workspace_path)))
            .unwrap_or_default();
        (
            resolve_mode(board.gate_integrity, &manifest),
            manifest.protected_paths,
        )
    }

    /// Scans the task's diff, stores the findings on the task and returns the verdict.
    /// `accept` (an operator approval) marks every current finding as accepted.
    pub(crate) async fn check_gate_integrity(
        &self,
        task: &KanbanTask,
        accept: bool,
    ) -> IntegrityVerdict {
        let (mode, extra) = self.gate_integrity_settings(task);
        if mode == KanbanGateIntegrityMode::Off || !task_has_branch(task) {
            if !task.ship.integrity_flags.is_empty() {
                let _ = self.save_ship(task.id, |s| s.integrity_flags.clear());
            }
            return IntegrityVerdict::Clear;
        }
        let Some(worktree) = task
            .worktree_path
            .as_deref()
            .map(Path::new)
            .filter(|p| p.is_dir())
        else {
            return IntegrityVerdict::Clear;
        };
        let base = match task.ship.base_branch.clone() {
            Some(b) => b,
            None => self.default_base_for(task, worktree).await,
        };
        let Some(findings) =
            scan_worktree(worktree, &base, task.ship.stack_fork_sha.as_deref(), &extra).await
        else {
            return IntegrityVerdict::Clear;
        };
        let changed = findings != task.ship.integrity_flags;
        let open: Vec<String> = findings
            .iter()
            .filter(|f| accept || !task.ship.integrity_accepted.contains(f))
            .cloned()
            .collect();
        if changed || (accept && !open.is_empty()) {
            let newly_flagged: Vec<String> = findings
                .iter()
                .filter(|f| !task.ship.integrity_flags.contains(f))
                .cloned()
                .collect();
            let _ = self.save_ship(task.id, |s| {
                s.integrity_flags = findings.clone();
                if accept {
                    for f in &findings {
                        if !s.integrity_accepted.contains(f) {
                            s.integrity_accepted.push(f.clone());
                        }
                    }
                }
            });
            if accept && !open.is_empty() {
                let _ = self.store.add_kanban_comment(
                    task.id,
                    "operator",
                    &format!(
                        "Accepted gate-integrity findings:\n{}",
                        findings_list(&open)
                    ),
                );
            } else if !newly_flagged.is_empty() {
                let _ = self.store.add_kanban_comment(
                    task.id,
                    "gate-integrity",
                    &format!(
                        "Gate-integrity findings in this task's diff:\n{}",
                        findings_list(&newly_flagged)
                    ),
                );
            }
        }
        if accept || open.is_empty() {
            return IntegrityVerdict::Clear;
        }
        match mode {
            KanbanGateIntegrityMode::Fail => IntegrityVerdict::Failed(open),
            _ => IntegrityVerdict::Flagged(open),
        }
    }

    /// Applies a non-clear verdict to `task`: `flag` parks it in review for the operator,
    /// `fail` sends the findings back to the coder (falling back to `flag` once the review
    /// rounds are used up). Returns the updated task.
    pub(crate) async fn apply_gate_integrity(
        &self,
        task: &KanbanTask,
        verdict: &IntegrityVerdict,
    ) -> Option<KanbanTask> {
        let findings = match verdict {
            IntegrityVerdict::Clear => return None,
            IntegrityVerdict::Flagged(f) | IntegrityVerdict::Failed(f) => f.clone(),
        };
        let settings = self.kanban_ship_settings(task);
        if matches!(verdict, IntegrityVerdict::Failed(_)) {
            let round = task.ship.integrity_rounds.saturating_add(1);
            let exhausted = settings.max_review_rounds > 0 && round > settings.max_review_rounds;
            if !exhausted {
                let task = self
                    .save_ship(task.id, |s| s.integrity_rounds = round)
                    .ok()?;
                let has_goal = task
                    .session_id
                    .and_then(|sid| self.store.get_session_goal(sid).ok().flatten())
                    .is_some();
                let finish = if has_goal {
                    "When it is fixed, call `goal_complete` (it re-runs the quality gates and this check)."
                } else {
                    "When it is fixed, call `kanban_request_review` again."
                };
                let prompt = format!(
                    "[Gate integrity check failed — Kanban task `{}` ({}) — round {round}]\n\
                     Your changes weaken the quality gates instead of satisfying them:\n{}\n\n\
                     Restore deleted tests, remove skip/focus markers and revert changes to the gate or CI \
                     configuration; fix the code so the real tests pass. If a change is genuinely intended \
                     (for example a test moved elsewhere), explain it with `kanban_comment`; an operator \
                     can accept it. {finish}",
                    task.title,
                    task.id,
                    findings_list(&findings),
                );
                let _ = self.store.add_kanban_comment(
                    task.id,
                    "gate-integrity",
                    &format!("Gate integrity failed (round {round}); sent back to the coder."),
                );
                return match self.dispatch_to_coder_deferred(&task, prompt).await {
                    Ok(t) => Some(t),
                    Err(err) => {
                        self.escalate_kanban_task(
                            &task,
                            &format!("could not hand gate-integrity findings to the coder: {err}"),
                        );
                        self.store.get_kanban_task(task.id).ok()
                    }
                };
            }
        }
        let _ = self.store.add_kanban_comment(
            task.id,
            "gate-integrity",
            "Waiting in review: an operator must approve these gate-integrity findings before the task ships or completes.",
        );
        let updated = if task.status == KanbanStatus::Review {
            self.store.get_kanban_task(task.id).ok()
        } else {
            self.set_status(task, KanbanStatus::Review, None).ok()
        };
        // The Needs-You queue lists the card itself; this is only the push notification.
        if task.ship.open_integrity_flags().is_empty() || task.status != KanbanStatus::Review {
            self.notify(
                &format!("Hespa: {} needs you (gate integrity)", task.title),
                &findings.join("\n"),
            );
        }
        self.record_audit(
            task.assignee_bot_id,
            task.session_id,
            "kanban_gate_integrity",
            &format!("task `{}`: {}", task.title, findings.join("; ")),
        );
        updated
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn protected_paths_match_dirs_globs_and_exact_files() {
        assert!(path_matches(
            ".github/workflows/",
            ".github/workflows/ci.yml"
        ));
        assert!(!path_matches(
            ".github/workflows/",
            ".github/dependabot.yml"
        ));
        assert!(path_matches(".hespa.toml", ".hespa.toml"));
        assert!(!path_matches(".hespa.toml", "sub/.hespa.toml"));
        assert!(path_matches("*.toml", "pyproject.toml"));
        assert!(path_matches("ci/*.sh", "ci/test.sh"));
        assert!(!path_matches("ci/*.sh", "ci/test.py"));
        assert!(path_matches("./Makefile", "Makefile"));
        assert!(!path_matches("", "anything"));
    }

    #[test]
    fn test_paths_are_recognized_across_ecosystems() {
        for p in [
            "tests/api.rs",
            "src/__tests__/a.tsx",
            "pkg/x_test.go",
            "app/test_models.py",
            "web/button.test.ts",
            "web/button.spec.js",
            "src/test/java/FooTest.java",
            "spec/models/user_spec.rb",
        ] {
            assert!(is_test_path(p), "{p}");
        }
        for p in [
            "src/lib.rs",
            "src/testing.rs",
            "README.md",
            "src/contest.ts",
        ] {
            assert!(!is_test_path(p), "{p}");
        }
    }

    #[test]
    fn diff_findings_cover_deleted_tests_new_skips_and_gate_config() {
        let names = "D\ttests/login.rs\nM\tsrc/lib.rs\nM\t.hespa.toml\nR090\ttests/old.rs\ttests/new.rs\nM\t.github/workflows/ci.yml\nM\tdocs/testing.md\n";
        let patch = r#"diff --git a/src/lib.rs b/src/lib.rs
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -10,0 +11,2 @@
+    #[ignore]
+    #[test]
@@ -20,6 +21,0 @@
-    #[test]
-    fn a() {}
-    #[test]
-    fn b() {}
diff --git a/web/app.test.ts b/web/app.test.ts
--- a/web/app.test.ts
+++ b/web/app.test.ts
@@ -1 +1 @@
-it("renders", () => {
+it.skip("renders", () => {
@@ -5 +5 @@
+  xit('works', () => {})
diff --git a/py/test_x.py b/py/test_x.py
--- a/py/test_x.py
+++ b/py/test_x.py
@@ -1,0 +1 @@
+@pytest.mark.skip(reason="flaky")
diff --git a/docs/testing.md b/docs/testing.md
--- a/docs/testing.md
+++ b/docs/testing.md
@@ -1,0 +1 @@
+Use `#[ignore]` or `it.skip(` sparingly.
diff --git a/tests/login.rs b/tests/login.rs
deleted file mode 100644
--- a/tests/login.rs
+++ /dev/null
@@ -1,3 +0,0 @@
-#[test]
-fn login() {}
"#;
        let untracked = vec![(
            "pkg/new_test.go".to_owned(),
            "func TestX(t *testing.T) {\n\tt.Skip(\"later\")\n}\n".to_owned(),
        )];
        let findings = analyze_diff(names, patch, &untracked, &["ci/*.sh".to_owned()]);
        assert_eq!(
            findings,
            vec![
                "Deleted test file `tests/login.rs`",
                "Added `t.Skip` in `pkg/new_test.go`",
                "Added `@pytest.mark.skip` in `py/test_x.py`",
                "Removed 1 test case from `src/lib.rs`",
                "Added `#[ignore` in `src/lib.rs`",
                "Added `it.skip` in `web/app.test.ts`",
                "Added `xit` in `web/app.test.ts`",
                "Changed gate/CI configuration `.github/workflows/ci.yml`",
                "Changed gate/CI configuration `.hespa.toml`",
            ]
        );
    }

    #[test]
    fn harmless_changes_produce_no_findings() {
        let names = "M\tsrc/lib.rs\nA\ttests/more.rs\nR100\ttests/a.rs\ttests/b.rs\n";
        let patch = r#"diff --git a/src/lib.rs b/src/lib.rs
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1 +1 @@
-    #[ignore]
+    fn submit(form: &Form) { form.test("x"); xmit(1); }
diff --git a/tests/more.rs b/tests/more.rs
--- /dev/null
+++ b/tests/more.rs
@@ -0,0 +1,2 @@
+#[test]
+fn more() {}
"#;
        assert!(analyze_diff(names, patch, &[], &[]).is_empty());
        // A moved skip marker (removed and re-added in one file) is not new.
        let moved = "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1 +1 @@\n-#[ignore]\n+#[ignore = \"slow\"]\n";
        assert!(analyze_diff("M\ta.rs\n", moved, &[], &[]).is_empty());
        // Longer annotation names do not count as `@Ignore`.
        let ann = "diff --git a/A.java b/A.java\n--- a/A.java\n+++ b/A.java\n@@ -0,0 +1 @@\n+@IgnoreExtraProperties\n";
        assert!(analyze_diff("M\tA.java\n", ann, &[], &[]).is_empty());
    }

    #[test]
    fn findings_are_capped() {
        let names: String = (0..40).map(|i| format!("D\ttests/t{i:02}.rs\n")).collect();
        let findings = analyze_diff(&names, "", &[], &[]);
        assert_eq!(findings.len(), MAX_FINDINGS);
        assert_eq!(findings.last().unwrap(), "… and 21 more");
    }

    #[test]
    fn mode_resolves_board_then_manifest_then_flag() {
        let manifest = RepoManifest {
            gate_integrity: Some(KanbanGateIntegrityMode::Fail),
            ..RepoManifest::default()
        };
        assert_eq!(
            resolve_mode(None, &RepoManifest::default()),
            KanbanGateIntegrityMode::Flag
        );
        assert_eq!(resolve_mode(None, &manifest), KanbanGateIntegrityMode::Fail);
        assert_eq!(
            resolve_mode(Some(KanbanGateIntegrityMode::Off), &manifest),
            KanbanGateIntegrityMode::Off
        );
    }
}
