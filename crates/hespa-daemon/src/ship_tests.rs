#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use hespa_engine::replay::ReplayEngineFactory;
use hespa_proto::{
    AuthMode, CreateBotSpec, EngineKind, EventPayload, KanbanBoardSettings, KanbanCiState,
    KanbanMergeState, KanbanReviewVerdict, KanbanShipMode, KanbanStatus, KanbanTask,
    KanbanWorkspaceMode, PermissionMode, ReasoningEffort,
};
use uuid::Uuid;

use super::*;
use crate::ci_events::CiFailureEvent;
use crate::db::{CreateKanbanSpec, Store, UpdateKanbanPatch};

// -----------------------------------------------------------------------------
// Pure helpers
// -----------------------------------------------------------------------------

#[test]
fn github_remote_and_pr_urls_parse() {
    for url in [
        "https://github.com/acme/demo.git",
        "https://github.com/acme/demo",
        "git@github.com:acme/demo.git",
        "ssh://git@github.com/acme/demo.git",
    ] {
        assert_eq!(parse_github_owner_repo(url).as_deref(), Some("acme/demo"));
    }
    assert_eq!(
        parse_github_owner_repo("https://gitlab.com/acme/demo"),
        None
    );
    assert_eq!(
        parse_github_owner_repo("https://github.com/acme/../x"),
        None
    );
    assert_eq!(
        parse_pr_url("https://github.com/acme/demo/pull/42"),
        Some(("acme/demo".to_owned(), 42))
    );
    assert_eq!(
        parse_pr_url("https://github.com/acme/demo/pull/42#issuecomment-1"),
        Some(("acme/demo".to_owned(), 42))
    );
    assert_eq!(parse_pr_url("https://github.com/acme/demo/issues/42"), None);
    assert_eq!(
        run_id_from_link("https://github.com/acme/demo/actions/runs/123/job/456"),
        Some(123)
    );
}

#[test]
fn checks_are_aggregated_per_suite_and_failing_wins() {
    let json = r#"[
        {"name":"test","state":"FAILURE","bucket":"fail","workflow":"ci","link":"https://github.com/a/b/actions/runs/9/job/1"},
        {"name":"lint","state":"FAILURE","bucket":"fail","workflow":"ci","link":"https://github.com/a/b/actions/runs/9/job/2"},
        {"name":"docs","state":"IN_PROGRESS","bucket":"pending","workflow":"docs","link":""},
        {"name":"fmt","state":"SUCCESS","bucket":"pass","workflow":"ci","link":""}
    ]"#;
    let s = aggregate_checks(json, "").unwrap();
    assert_eq!(s.outcome, ChecksOutcome::Failing);
    assert_eq!(s.failing, vec!["ci / test", "ci / lint"]);
    assert_eq!(s.pending, vec!["docs"], "workflow == name is not repeated");
    assert_eq!(s.failed_run_ids, vec![9], "one suite -> one log fetch");

    let pending = r#"[{"name":"build","state":"QUEUED","bucket":""},{"name":"x","state":"SUCCESS","bucket":"pass"}]"#;
    assert_eq!(
        aggregate_checks(pending, "").unwrap().outcome,
        ChecksOutcome::Pending
    );
    let green = r#"[{"name":"build","state":"SUCCESS","bucket":"pass"},{"name":"x","state":"SKIPPED","bucket":"skipping"}]"#;
    assert_eq!(
        aggregate_checks(green, "").unwrap().outcome,
        ChecksOutcome::Passing
    );
    assert_eq!(
        aggregate_checks("", "no checks reported on the 'x' branch")
            .unwrap()
            .outcome,
        ChecksOutcome::None
    );
    assert!(aggregate_checks("", "HTTP 401: Bad credentials").is_err());
    assert!(aggregate_checks("not json", "").is_err());
}

#[test]
fn tail_truncation_keeps_the_end_of_logs() {
    let log = format!("{}FINAL ERROR: assertion failed", "x".repeat(5_000));
    let tail = tail_chars(&log, 100);
    assert!(tail.ends_with("FINAL ERROR: assertion failed"));
    assert!(tail.contains("earlier characters truncated"));
    assert_eq!(tail_chars("short", 100), "short");
}

#[test]
fn settings_resolve_board_over_manifest_over_defaults() {
    let defaults = ShipSettings::resolve(&KanbanBoardSettings::default(), &RepoManifest::default());
    assert_eq!(defaults.mode, KanbanShipMode::None);
    assert!(!defaults.auto_merge);
    assert_eq!(defaults.max_review_rounds, DEFAULT_MAX_REVIEW_ROUNDS);
    assert_eq!(defaults.max_ci_fix_rounds, DEFAULT_MAX_CI_FIX_ROUNDS);
    assert_eq!(defaults.merge_method, MergeMethod::Squash);

    let manifest: RepoManifest = toml::from_str(
        r#"
ship = "pr"
auto_merge = true
ship_draft = true
ship_labels = ["autopilot"]
ship_base = "develop"
merge_method = "rebase"
max_review_rounds = 5
"#,
    )
    .unwrap();
    let repo = ShipSettings::resolve(&KanbanBoardSettings::default(), &manifest);
    assert_eq!(repo.mode, KanbanShipMode::Pr);
    assert!(repo.auto_merge && repo.draft);
    assert_eq!(repo.labels, vec!["autopilot"]);
    assert_eq!(repo.base.as_deref(), Some("develop"));
    assert_eq!(repo.merge_method, MergeMethod::Rebase);
    assert_eq!(repo.max_review_rounds, 5);

    let board = KanbanBoardSettings {
        board: "epic".to_owned(),
        ship: Some(KanbanShipMode::None),
        auto_merge: Some(false),
        draft: None,
        labels: Some(Vec::new()),
        max_review_rounds: Some(0),
        max_ci_fix_rounds: Some(1),
        ..KanbanBoardSettings::default()
    };
    let over = ShipSettings::resolve(&board, &manifest);
    assert_eq!(over.mode, KanbanShipMode::None);
    assert!(!over.auto_merge);
    assert!(over.draft, "unset board keys inherit the manifest");
    assert!(over.labels.is_empty());
    assert_eq!(over.max_review_rounds, 0);
    assert_eq!(over.max_ci_fix_rounds, 1);
    assert!(!exceeds(99, 0), "0 means never escalate");
    assert!(exceeds(2, 1));
}

fn report_task(title: &str, status: KanbanStatus) -> KanbanTask {
    KanbanTask {
        id: Uuid::new_v4(),
        board: "epic".to_owned(),
        title: title.to_owned(),
        body: String::new(),
        status,
        assignee_bot_id: None,
        reviewer_bot_id: None,
        workspace_mode: KanbanWorkspaceMode::Worktree,
        worktree_path: None,
        session_id: None,
        pr_url: None,
        goal_mode: false,
        quality_gate_cmd: None,
        parent_ids: Vec::new(),
        artifacts: Vec::new(),
        retries: 0,
        max_retries: 2,
        last_error: None,
        ship: KanbanShipState::default(),
        created_at: Utc::now(),
        updated_at: Utc::now(),
    }
}

#[test]
fn epic_report_lists_prs_blockers_and_decisions() {
    let mut shipped = report_task("Add cache layer", KanbanStatus::AwaitingCi);
    shipped.pr_url = Some("https://github.com/acme/demo/pull/7".to_owned());
    shipped.ship.pr_number = Some(7);
    shipped.ship.ci = KanbanCiState::Failing;
    shipped.ship.failing_checks = vec!["ci / test".to_owned()];
    shipped.ship.ci_fix_rounds = 1;
    let mut blocked = report_task("Migrate schema", KanbanStatus::Blocked);
    blocked.last_error = Some("review still requests changes after 3 rounds".to_owned());
    let review = report_task("Docs", KanbanStatus::Review);
    let running = report_task("Wire API", KanbanStatus::Running);
    let report = build_epic_report(Some("epic"), &[shipped, blocked, review, running]);

    assert_eq!(report.board.as_deref(), Some("epic"));
    assert_eq!(report.items.len(), 4);
    let md = &report.markdown;
    assert!(md.contains("# Epic report: `epic`"));
    assert!(md.contains("## Needs you (2)"));
    assert!(md.contains("Migrate schema"));
    assert!(md.contains("review still requests changes after 3 rounds"));
    assert!(md.contains("waiting for your review"));
    assert!(md.contains("PR #7 <https://github.com/acme/demo/pull/7>"));
    assert!(md.contains("CI failing"));
    assert!(md.contains("failing: ci / test"));
    assert!(md.contains("## In progress (1)"));
    assert!(md.contains("Wire API"));

    let empty = build_epic_report(None, &[]);
    assert!(empty.markdown.contains("No tasks on this board."));
}

// -----------------------------------------------------------------------------
// Integration fixtures: real git repo + bare remote, scripted fake `gh`, replay engine
// -----------------------------------------------------------------------------

pub(crate) fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=Hespa Test",
            "-c",
            "user.email=test@hespa.dev",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

const FAKE_GH: &str = r#"#!/bin/sh
S="__STATE__"
R="__REMOTE__"
echo "$*" >> "$S/calls.log"
case "$1 $2" in
  "pr create")
    head=""; prev=""
    for a in "$@"; do
      if [ "$prev" = "--head" ]; then head="$a"; fi
      prev="$a"
    done
    printf '%s' "$head" > "$S/branch"
    printf 'OPEN' > "$S/state"
    printf 'https://github.com/acme/demo/pull/7' > "$S/pr_url"
    echo "https://github.com/acme/demo/pull/7"
    exit 0 ;;
  "pr view")
    if [ ! -f "$S/pr_url" ]; then echo "no pull requests found for branch" >&2; exit 1; fi
    b=$(cat "$S/branch")
    sha=$(git --git-dir="$R" rev-parse "refs/heads/$b" 2>/dev/null)
    printf '{"url":"%s","number":7,"state":"%s","headRefOid":"%s"}\n' "$(cat "$S/pr_url")" "$(cat "$S/state")" "$sha"
    exit 0 ;;
  "pr checks")
    if [ ! -f "$S/checks.json" ]; then echo "no checks reported on the 'x' branch" >&2; exit 1; fi
    cat "$S/checks.json"
    exit 0 ;;
  "run view")
    cat "$S/run.log"
    exit 0 ;;
  "run list")
    if [ -f "$S/runs.json" ]; then cat "$S/runs.json"; else echo '[]'; fi
    exit 0 ;;
  "api graphql")
    case "$*" in
      *resolveReviewThread*) echo '{"data":{"resolveReviewThread":{"thread":{"isResolved":true}}}}' ;;
      *) if [ -f "$S/threads.json" ]; then cat "$S/threads.json"; else echo '{"data":{}}'; fi ;;
    esac
    exit 0 ;;
  "api --method")
    echo '{}'
    exit 0 ;;
  "repo view")
    echo '{"autoMergeAllowed":false}'
    exit 0 ;;
  "pr merge")
    printf 'MERGED' > "$S/state"
    echo "merged"
    exit 0 ;;
esac
echo "unexpected gh call: $*" >&2
exit 2
"#;

pub(crate) struct Fixture {
    _tmp: tempfile::TempDir,
    pub(crate) mgr: Arc<SessionManager>,
    pub(crate) state: PathBuf,
    pub(crate) remote: PathBuf,
    pub(crate) repo: PathBuf,
    pub(crate) coder: Uuid,
    pub(crate) reviewer: Uuid,
}

impl Fixture {
    pub(crate) async fn new(manifest: &str) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let remote = root.join("remote.git");
        let repo = root.join("repo");
        let state = root.join("gh-state");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        git(&root, &["init", "-q", "--bare", remote.to_str().unwrap()]);
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("README.md"), "demo\n").unwrap();
        git(&repo, &["add", "README.md"]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        git(
            &repo,
            &["remote", "add", "origin", remote.to_str().unwrap()],
        );
        git(&repo, &["push", "-q", "-u", "origin", "main"]);
        git(&repo, &["remote", "set-head", "origin", "main"]);
        std::fs::write(repo.join(".hespa.toml"), manifest).unwrap();

        let gh = root.join("fake-gh.sh");
        std::fs::write(
            &gh,
            FAKE_GH
                .replace("__STATE__", state.to_str().unwrap())
                .replace("__REMOTE__", remote.to_str().unwrap()),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        let store = Arc::new(Store::open(&root.join("data")).unwrap());
        let mgr = SessionManager::new(
            store,
            Arc::new(ReplayEngineFactory::builtin_fixture()),
            None,
            "test-host".to_owned(),
        );
        mgr.ship_runtime.set_worker_paused(true);
        mgr.ship_runtime.set_gh_program(gh.as_os_str());
        let mk = |name: &str| CreateBotSpec {
            acp: None,
            name: name.to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: repo.to_string_lossy().into_owned(),
            persona: String::new(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        };
        let (coder, _) = mgr.create_bot(&mk("coder")).unwrap();
        let (reviewer, _) = mgr.create_bot(&mk("reviewer")).unwrap();
        Self {
            _tmp: tmp,
            mgr,
            state,
            remote,
            repo,
            coder: coder.id,
            reviewer: reviewer.id,
        }
    }

    pub(crate) fn set_checks(&self, json: &str) {
        std::fs::write(self.state.join("checks.json"), json).unwrap();
    }

    pub(crate) fn calls(&self) -> String {
        std::fs::read_to_string(self.state.join("calls.log")).unwrap_or_default()
    }

    pub(crate) fn task(&self, id: Uuid) -> KanbanTask {
        self.mgr.store.get_kanban_task(id).unwrap()
    }

    /// Creates a worktree task and dispatches it (replay turn on the coder session).
    pub(crate) async fn dispatched_task(&self, reviewer: bool) -> KanbanTask {
        let task = self
            .mgr
            .create_kanban_task(&CreateKanbanSpec {
                board: Some("epic".to_owned()),
                title: "Add cache layer".to_owned(),
                body: "Cache the expensive lookups.".to_owned(),
                assignee_bot_id: Some(self.coder),
                reviewer_bot_id: reviewer.then_some(self.reviewer),
                workspace_mode: KanbanWorkspaceMode::Worktree,
                parent_ids: Vec::new(),
                goal_mode: false,
                quality_gate_cmd: None,
                quality_gate_from_agent: false,
            })
            .unwrap();
        self.mgr.dispatch_kanban(Some("epic")).await.unwrap();
        let task = self.task(task.id);
        assert_eq!(task.status, KanbanStatus::Running);
        let wt = PathBuf::from(task.worktree_path.clone().unwrap());
        std::fs::write(wt.join("cache.rs"), "pub fn cached() -> u32 { 1 }\n").unwrap();
        wait_turn_idle(&self.mgr, task.session_id.unwrap()).await;
        task
    }
}

pub(crate) async fn wait_turn_idle(mgr: &Arc<SessionManager>, session_id: Uuid) {
    for _ in 0..200 {
        if !mgr.is_session_running(session_id).await
            && mgr
                .store
                .replay_events(session_id, 0)
                .unwrap()
                .iter()
                .any(|e| matches!(e.payload, EventPayload::TurnComplete { .. }))
        {
            // Let the post-turn hooks finish.
            tokio::time::sleep(Duration::from_millis(50)).await;
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("turn on {session_id} did not finish");
}

pub(crate) async fn wait_status(fx: &Fixture, id: Uuid, status: KanbanStatus) -> KanbanTask {
    for _ in 0..200 {
        let t = fx.task(id);
        if t.status == status {
            return t;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!(
        "task never reached {status:?}; last status {:?}",
        fx.task(id).status
    );
}

pub(crate) fn user_messages(mgr: &SessionManager, session_id: Uuid) -> Vec<String> {
    mgr.store
        .replay_events(session_id, 0)
        .unwrap()
        .into_iter()
        .filter_map(|e| match e.payload {
            EventPayload::UserMessage { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

pub(crate) const PENDING: &str =
    r#"[{"name":"test","state":"IN_PROGRESS","bucket":"pending","workflow":"ci","link":""}]"#;
const FAILING: &str = r#"[{"name":"test","state":"FAILURE","bucket":"fail","workflow":"ci","link":"https://github.com/acme/demo/actions/runs/42/job/1"},{"name":"lint","state":"SUCCESS","bucket":"pass","workflow":"ci","link":""}]"#;
const GREEN: &str = r#"[{"name":"test","state":"SUCCESS","bucket":"pass","workflow":"ci","link":""},{"name":"lint","state":"SUCCESS","bucket":"pass","workflow":"ci","link":""}]"#;

/// End to end: changes round -> approve -> PR created -> pending -> red -> CI-fix turn with
/// logs -> push -> green -> merge queue merges -> Done.
#[tokio::test]
async fn approved_task_ships_fixes_red_ci_and_merges_through_the_queue() {
    let fx =
        Fixture::new("ship = \"pr\"\nauto_merge = true\nship_labels = [\"autopilot\"]\n").await;
    let task = fx.dispatched_task(true).await;
    let coder_session = task.session_id.unwrap();

    // Coder hands off; the reviewer requests changes (round 1).
    fx.mgr
        .update_kanban_task(
            task.id,
            &UpdateKanbanPatch {
                status: Some(KanbanStatus::Review),
                ..UpdateKanbanPatch::default()
            },
        )
        .unwrap();
    let after_changes = fx
        .mgr
        .kanban_review_verdict(
            task.id,
            KanbanReviewVerdict::Changes,
            &["cache.rs:1 handle the empty key".to_owned()],
            None,
            "reviewer",
            VerdictActor::Reviewer { untrusted: false },
        )
        .await
        .unwrap();
    assert_eq!(after_changes.status, KanbanStatus::Running);
    assert_eq!(after_changes.ship.review_rounds, 1);
    assert!(
        user_messages(&fx.mgr, coder_session)
            .iter()
            .any(|m| m.contains("cache.rs:1 handle the empty key") && m.contains("round 1/3")),
        "findings must reach the coder's session"
    );
    wait_turn_idle(&fx.mgr, coder_session).await;

    // Re-review approves: the task enters the ship pipeline.
    fx.mgr
        .update_kanban_task(
            task.id,
            &UpdateKanbanPatch {
                status: Some(KanbanStatus::Review),
                ..UpdateKanbanPatch::default()
            },
        )
        .unwrap();
    let approved = fx
        .mgr
        .kanban_review_verdict(
            task.id,
            KanbanReviewVerdict::Approve,
            &[],
            Some("looks good"),
            "reviewer",
            VerdictActor::Reviewer { untrusted: false },
        )
        .await
        .unwrap();
    assert_eq!(approved.status, KanbanStatus::AwaitingCi);

    // Ship: branch pushed, PR opened with labels.
    fx.mgr.ship_tick(true).await;
    let shipped = fx.task(task.id);
    assert_eq!(
        shipped.pr_url.as_deref(),
        Some("https://github.com/acme/demo/pull/7")
    );
    assert_eq!(shipped.ship.pr_number, Some(7));
    assert_eq!(shipped.ship.base_branch.as_deref(), Some("main"));
    assert_eq!(shipped.status, KanbanStatus::AwaitingCi);
    let branch = std::fs::read_to_string(fx.state.join("branch")).unwrap();
    assert!(branch.starts_with("hespa/"));
    let remote_head = git(&fx.remote, &["rev-parse", &format!("refs/heads/{branch}")]);
    assert_eq!(shipped.ship.head_sha.as_deref(), Some(remote_head.as_str()));
    let calls = fx.calls();
    assert!(calls.contains("pr create --head hespa/"), "{calls}");
    assert!(calls.contains("--base main"), "{calls}");
    assert!(calls.contains("--label autopilot"), "{calls}");
    let files = git(&fx.remote, &["ls-tree", "--name-only", "-r", &branch]);
    assert!(
        files.contains("cache.rs"),
        "dirty work is committed before pushing"
    );

    // Pending.
    fx.set_checks(PENDING);
    fx.mgr.ship_tick(true).await;
    let pending = fx.task(task.id);
    assert_eq!(pending.ship.ci, KanbanCiState::Pending);
    assert_eq!(pending.ship.pending_checks, vec!["ci / test"]);

    // Red: one CI-fix turn with the failed job log tail.
    fx.set_checks(FAILING);
    std::fs::write(
        fx.state.join("run.log"),
        format!(
            "{}\nerror[E0308]: mismatched types in cache.rs",
            "noise\n".repeat(3_000)
        ),
    )
    .unwrap();
    fx.mgr.ship_tick(true).await;
    let red = fx.task(task.id);
    assert_eq!(red.status, KanbanStatus::Running);
    assert_eq!(red.ship.ci, KanbanCiState::Failing);
    assert_eq!(red.ship.ci_fix_rounds, 1);
    assert_eq!(
        red.ship.fix_dispatched_sha.as_deref(),
        Some(remote_head.as_str())
    );
    assert!(fx.calls().contains("run view 42 --log-failed"));
    let fix_prompt = user_messages(&fx.mgr, coder_session)
        .into_iter()
        .rev()
        .find(|m| m.contains("[CI failed on PR #7"))
        .expect("CI-fix prompt");
    assert!(fix_prompt.contains("error[E0308]: mismatched types in cache.rs"));
    assert!(fix_prompt.contains("ci / test"));
    assert!(fix_prompt.contains("earlier characters truncated"));

    // The fix turn finishes (no goal): back to CI. A second failure event for the same head
    // commit is deduplicated.
    wait_status(&fx, task.id, KanbanStatus::AwaitingCi).await;
    let dup = fx
        .mgr
        .on_kanban_ci_event(&fx.task(task.id), Some(&remote_head), true)
        .await;
    assert!(matches!(dup, CiEventDisposition::Ignored(_)));

    // The coder's fix is pushed on the next poll.
    let wt = PathBuf::from(task.worktree_path.clone().unwrap());
    std::fs::write(wt.join("cache.rs"), "pub fn cached() -> u32 { 2 }\n").unwrap();
    fx.mgr.ship_tick(true).await;
    let pushed = fx.task(task.id);
    let new_head = git(&fx.remote, &["rev-parse", &format!("refs/heads/{branch}")]);
    assert_ne!(new_head, remote_head);
    assert_eq!(pushed.ship.head_sha.as_deref(), Some(new_head.as_str()));
    assert_eq!(pushed.ship.ci, KanbanCiState::Pending);

    // Green -> queued -> merged by the serial merge queue -> Done.
    fx.set_checks(GREEN);
    fx.mgr.ship_tick(true).await;
    let done = fx.task(task.id);
    assert_eq!(done.status, KanbanStatus::Done, "{:?}", done.ship);
    assert_eq!(done.ship.merge, KanbanMergeState::Merged);
    assert_eq!(done.ship.ci, KanbanCiState::Passing);
    let calls = fx.calls();
    assert!(calls.contains("repo view"), "{calls}");
    assert!(calls.contains("pr merge https://github.com/acme/demo/pull/7 --squash"));

    let report = fx.mgr.epic_report(Some("epic")).unwrap();
    assert!(
        report.markdown.contains("merge merged"),
        "{}",
        report.markdown
    );
    let _ = &fx.repo;
}

#[tokio::test]
async fn review_changes_escalate_after_max_rounds() {
    let fx = Fixture::new("ship = \"none\"\n").await;
    fx.mgr
        .set_kanban_board_settings(&KanbanBoardSettings {
            board: "epic".to_owned(),
            max_review_rounds: Some(1),
            ..KanbanBoardSettings::default()
        })
        .unwrap();
    let task = fx.dispatched_task(true).await;
    let to_review = || {
        fx.mgr
            .update_kanban_task(
                task.id,
                &UpdateKanbanPatch {
                    status: Some(KanbanStatus::Review),
                    ..UpdateKanbanPatch::default()
                },
            )
            .unwrap()
    };
    to_review();
    // A `changes` verdict without findings is rejected.
    assert!(
        fx.mgr
            .kanban_review_verdict(
                task.id,
                KanbanReviewVerdict::Changes,
                &["  ".to_owned()],
                None,
                "reviewer",
                VerdictActor::Reviewer { untrusted: false },
            )
            .await
            .is_err()
    );
    let first = fx
        .mgr
        .kanban_review_verdict(
            task.id,
            KanbanReviewVerdict::Changes,
            &["a.rs:1 bug".to_owned()],
            None,
            "reviewer",
            VerdictActor::Reviewer { untrusted: false },
        )
        .await
        .unwrap();
    assert_eq!(first.status, KanbanStatus::Running);
    wait_turn_idle(&fx.mgr, task.session_id.unwrap()).await;
    to_review();
    let second = fx
        .mgr
        .kanban_review_verdict(
            task.id,
            KanbanReviewVerdict::Changes,
            &["a.rs:1 still a bug".to_owned()],
            None,
            "reviewer",
            VerdictActor::Reviewer { untrusted: false },
        )
        .await
        .unwrap();
    assert_eq!(second.status, KanbanStatus::Blocked);
    assert_eq!(second.ship.review_rounds, 2);
    assert!(second.last_error.unwrap().contains("after 1 rounds"));
    let inbox = fx.mgr.list_postfach(false).unwrap();
    assert!(
        inbox
            .iter()
            .any(|i| i.title == "Needs you: Add cache layer")
    );

    // Verdicts are only accepted in review.
    assert!(
        fx.mgr
            .kanban_review_verdict(
                task.id,
                KanbanReviewVerdict::Approve,
                &[],
                None,
                "reviewer",
                VerdictActor::Reviewer { untrusted: false },
            )
            .await
            .is_err()
    );
}

#[tokio::test]
async fn untrusted_tasks_only_ship_after_operator_approval() {
    let fx = Fixture::new("ship = \"pr\"\n").await;
    let task = fx.dispatched_task(true).await;
    fx.mgr.mark_kanban_task_untrusted(task.id).await;
    fx.mgr
        .update_kanban_task(
            task.id,
            &UpdateKanbanPatch {
                status: Some(KanbanStatus::Review),
                ..UpdateKanbanPatch::default()
            },
        )
        .unwrap();
    let by_reviewer = fx
        .mgr
        .kanban_review_verdict(
            task.id,
            KanbanReviewVerdict::Approve,
            &[],
            None,
            "reviewer",
            VerdictActor::Reviewer { untrusted: true },
        )
        .await
        .unwrap();
    assert_eq!(by_reviewer.status, KanbanStatus::Review);
    assert!(
        fx.calls().is_empty(),
        "nothing is pushed for an untrusted approval"
    );

    let by_operator = fx
        .mgr
        .kanban_review_verdict(
            task.id,
            KanbanReviewVerdict::Approve,
            &[],
            None,
            "operator",
            VerdictActor::Operator,
        )
        .await
        .unwrap();
    assert_eq!(by_operator.status, KanbanStatus::AwaitingCi);
}

#[tokio::test]
async fn repos_without_checks_go_green_after_grace_but_contracts_fail_closed() {
    let fx = Fixture::new("ship = \"pr\"\n").await;
    let task = fx.dispatched_task(false).await;
    let approved = fx.mgr.approve_kanban_task(task.id, true).await.unwrap();
    assert_eq!(approved.status, KanbanStatus::AwaitingCi);
    fx.mgr.ship_tick(true).await;
    assert!(fx.task(task.id).pr_url.is_some());

    // No checks file: "no checks reported". With a completion contract it stays pending.
    fx.mgr
        .store
        .set_kanban_contract(task.id, Some("acme/demo"))
        .unwrap();
    fx.mgr.ship_tick(true).await;
    let t = fx.task(task.id);
    assert_eq!(t.status, KanbanStatus::AwaitingCi);
    assert_eq!(t.ship.ci, KanbanCiState::Pending);

    // Without a contract an explicit recheck treats a CI-less repository as green.
    fx.mgr.store.set_kanban_contract(task.id, None).unwrap();
    let rechecked = fx.mgr.recheck_kanban_ci(task.id).await.unwrap();
    assert_eq!(rechecked.status, KanbanStatus::Done);
    assert_eq!(rechecked.ship.ci, KanbanCiState::Passing);
    assert!(
        rechecked
            .ship
            .note
            .unwrap()
            .contains("No CI checks reported")
    );
}

#[tokio::test]
async fn missing_gh_blocks_with_a_clear_message() {
    let fx = Fixture::new("ship = \"pr\"\n").await;
    fx.mgr
        .ship_runtime
        .set_gh_program("hespa-definitely-missing-gh-binary");
    let task = fx.dispatched_task(false).await;
    fx.mgr.approve_kanban_task(task.id, true).await.unwrap();
    fx.mgr.ship_tick(true).await;
    let t = fx.task(task.id);
    assert_eq!(t.status, KanbanStatus::Blocked);
    assert!(t.last_error.unwrap().contains("`gh` was not found on PATH"));
}

#[tokio::test]
async fn goal_achieved_without_reviewer_ships_when_ship_is_pr() {
    let fx = Fixture::new("ship = \"pr\"\n").await;
    let task = fx.dispatched_task(false).await;
    let sid = task.session_id.unwrap();
    // The fixture's first turn ended without a goal, which blocks the card; this test is
    // about a goal that the running task completes, so put it back to running.
    assert_eq!(fx.task(task.id).status, KanbanStatus::Blocked);
    fx.mgr
        .store
        .update_kanban_task(
            task.id,
            &UpdateKanbanPatch {
                status: Some(KanbanStatus::Running),
                ..Default::default()
            },
        )
        .unwrap();
    fx.mgr
        .attach_goal_record(
            sid,
            "Add cache layer".to_owned(),
            hespa_proto::GoalContract::default(),
            Vec::new(),
            Vec::new(),
            5,
            false,
        )
        .unwrap();
    fx.mgr
        .complete_goal_from_mcp_arc(sid, "done")
        .await
        .unwrap();
    let t = fx.task(task.id);
    assert_eq!(t.status, KanbanStatus::AwaitingCi);
    let comments = fx.mgr.list_kanban_comments(task.id).unwrap();
    assert!(
        comments
            .iter()
            .any(|c| c.body.contains("shipping pull request"))
    );
}

#[tokio::test]
async fn ci_failure_webhook_revives_done_non_pipeline_tasks_once_per_commit() {
    let fx = Fixture::new("").await;
    let task = fx.dispatched_task(false).await;
    let done = fx.mgr.approve_kanban_task(task.id, true).await.unwrap();
    assert_eq!(done.status, KanbanStatus::Done);
    std::fs::write(fx.state.join("run.log"), "boom: test failed").unwrap();
    std::fs::write(
        fx.state.join("runs.json"),
        r#"[{"databaseId":5,"name":"test","workflowName":"ci","status":"completed","conclusion":"failure","url":"https://github.com/acme/demo/actions/runs/5"},
            {"databaseId":6,"name":"lint","workflowName":"lint","status":"completed","conclusion":"failure","url":"https://github.com/acme/demo/actions/runs/6"},
            {"databaseId":7,"name":"docs","workflowName":"docs","status":"completed","conclusion":"success","url":""}]"#,
    )
    .unwrap();
    let ev = |run_id: u64, name: &'static str| CiFailureEvent {
        head_sha: Some("abc1234def"),
        run_name: name,
        conclusion: "failure",
        branch: "hespa/x",
        html_url: "https://github.com/acme/demo/actions/runs/5",
        run_id: Some(run_id),
        owner_repo: Some("acme/demo"),
    };
    // A burst of events for one commit is collected, not dispatched one by one.
    assert_eq!(
        fx.mgr
            .queue_ci_failure(&fx.task(task.id), &ev(5, "ci"))
            .await,
        Ok(1)
    );
    assert_eq!(
        fx.mgr
            .queue_ci_failure(&fx.task(task.id), &ev(5, "ci"))
            .await,
        Ok(1)
    );
    let batched = fx.task(task.id);
    assert_eq!(batched.status, KanbanStatus::Done, "nothing dispatched yet");
    assert_eq!(batched.ship.ci, KanbanCiState::Failing);
    fx.mgr.ci_batch_tick(false).await;
    assert_eq!(
        fx.task(task.id).status,
        KanbanStatus::Done,
        "burst not settled yet"
    );

    // Settled: every failed run of the commit is aggregated into one fix turn.
    fx.mgr.ci_batch_tick(true).await;
    let revived = fx.task(task.id);
    let sid = revived.session_id.unwrap();
    assert_eq!(revived.ship.ci_batch, None);
    assert_eq!(revived.ship.ci_fix_rounds, 1);
    assert_eq!(
        revived.ship.fix_dispatched_sha.as_deref(),
        Some("abc1234def")
    );
    assert_eq!(revived.ship.failing_checks, vec!["ci", "lint"]);
    assert!(!fx.mgr.store.get_session(sid).unwrap().archived);
    assert!(fx.mgr.is_session_untrusted(sid).await);
    let calls = fx.calls();
    assert!(
        calls.contains("run list --commit abc1234def --repo acme/demo"),
        "{calls}"
    );
    assert!(calls.contains("run view 5 --log-failed"), "{calls}");
    assert!(calls.contains("run view 6 --log-failed"), "{calls}");
    let prompts: Vec<String> = user_messages(&fx.mgr, sid)
        .into_iter()
        .filter(|m| m.contains("[GitHub CI Failure"))
        .collect();
    assert_eq!(prompts.len(), 1, "one fix turn per commit");
    assert!(prompts[0].contains("boom: test failed"));
    assert!(prompts[0].contains("`ci` (failure)") && prompts[0].contains("`lint` (failure)"));
    assert_eq!(
        fx.mgr
            .queue_ci_failure(&fx.task(task.id), &ev(5, "ci"))
            .await,
        Err("a CI fix for this commit is already underway")
    );

    // The fix turn ends without a goal: the task returns to Done instead of staying Running.
    for _ in 0..200 {
        if fx
            .mgr
            .list_kanban_comments(task.id)
            .unwrap()
            .iter()
            .any(|c| c.body.contains("Follow-up turn finished; back to done."))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let back = wait_status(&fx, task.id, KanbanStatus::Done).await;
    assert_eq!(back.ship.resume_status, None);
    assert!(
        fx.mgr
            .list_kanban_comments(task.id)
            .unwrap()
            .iter()
            .any(|c| c.body.contains("Follow-up turn finished; back to done.")),
        "the fix turn ran and the task came back"
    );
}

#[tokio::test]
async fn ci_event_bursts_for_one_commit_poll_once() {
    let fx = Fixture::new("ship = \"pr\"\n").await;
    let task = fx.dispatched_task(false).await;
    let task = fx
        .mgr
        .save_ship(task.id, |s| s.pr_number = Some(7))
        .unwrap();
    let task = fx
        .mgr
        .set_status(&task, KanbanStatus::AwaitingCi, None)
        .unwrap();
    assert_eq!(
        fx.mgr.on_kanban_ci_event(&task, Some("abc123"), true).await,
        CiEventDisposition::Polling
    );
    assert_eq!(
        fx.mgr
            .on_kanban_ci_event(&fx.task(task.id), Some("abc123"), true)
            .await,
        CiEventDisposition::Ignored("coalesced with an earlier CI event for this commit")
    );
    // Another commit is a new event.
    assert_eq!(
        fx.mgr
            .on_kanban_ci_event(&fx.task(task.id), Some("def456"), true)
            .await,
        CiEventDisposition::Polling
    );
    // A shipped task that already reached Done comes back for a CI fix.
    let done = fx
        .mgr
        .set_status(&fx.task(task.id), KanbanStatus::Done, None)
        .unwrap();
    assert_eq!(
        fx.mgr.on_kanban_ci_event(&done, Some("0a1b2c"), true).await,
        CiEventDisposition::Polling
    );
    let revived = fx.task(task.id);
    assert_eq!(revived.status, KanbanStatus::AwaitingCi);
    assert_eq!(revived.ship.ci, KanbanCiState::Failing);
}

#[tokio::test]
async fn merge_queue_rebases_onto_a_moved_base_before_merging() {
    let fx = Fixture::new("ship = \"pr\"\n").await;
    let task = fx.dispatched_task(false).await;
    fx.mgr.approve_kanban_task(task.id, true).await.unwrap();
    fx.mgr.ship_tick(true).await;
    let branch = std::fs::read_to_string(fx.state.join("branch")).unwrap();
    let first_head = git(&fx.remote, &["rev-parse", &format!("refs/heads/{branch}")]);

    // Operator queues the merge; meanwhile `main` moves on the remote.
    let queued = fx.mgr.enqueue_kanban_merge(task.id).await.unwrap();
    assert_eq!(queued.ship.merge, KanbanMergeState::Queued);
    std::fs::write(fx.repo.join("CHANGELOG.md"), "moved\n").unwrap();
    git(&fx.repo, &["add", "CHANGELOG.md"]);
    git(&fx.repo, &["commit", "-q", "-m", "base moved"]);
    git(&fx.repo, &["push", "-q", "origin", "main"]);

    // Green: the queue rebases, force-pushes and waits for CI on the new head.
    fx.set_checks(GREEN);
    fx.mgr.ship_tick(true).await;
    let rebased = fx.task(task.id);
    let new_head = git(&fx.remote, &["rev-parse", &format!("refs/heads/{branch}")]);
    assert_ne!(new_head, first_head, "branch was rebased and pushed");
    assert_eq!(rebased.status, KanbanStatus::AwaitingCi);
    assert_eq!(rebased.ship.ci, KanbanCiState::Pending);
    assert_eq!(rebased.ship.merge, KanbanMergeState::Queued);
    git(
        &fx.remote,
        &["merge-base", "--is-ancestor", "refs/heads/main", &new_head],
    );
    assert!(!fx.calls().contains("pr merge"));

    // Next green poll on the rebased head merges.
    fx.mgr.ship_tick(true).await;
    let done = fx.task(task.id);
    assert_eq!(done.status, KanbanStatus::Done);
    assert_eq!(done.ship.merge, KanbanMergeState::Merged);
    assert!(fx.calls().contains("pr merge"));
}

#[tokio::test]
async fn epic_report_job_delivers_the_digest_to_the_inbox() {
    let fx = Fixture::new("").await;
    let _task = fx.dispatched_task(false).await;
    let job = fx
        .mgr
        .create_job(&hespa_proto::CreateJobSpec {
            bot_id: fx.coder,
            name: "morning digest".to_owned(),
            kind: hespa_proto::JobKind::Every,
            spec: "86400".to_owned(),
            prompt: String::new(),
            target: hespa_proto::JobTarget::Thread,
            active_hours: None,
            idle_only: false,
            pre_check_cmd: None,
            quota_policy: hespa_proto::QuotaPolicy::default(),
            action: hespa_proto::JobAction::EpicReport {
                board: Some("epic".to_owned()),
            },
            delivery: hespa_proto::JobDelivery::InboxAlways,
            use_local_tz: true,
            timezone: None,
            deliver_to: Vec::new(),
        })
        .unwrap();
    let run = fx.mgr.run_job_now(job.id).await.unwrap();
    assert_eq!(run.outcome, hespa_proto::JobRunOutcome::Succeeded);
    let inbox = fx.mgr.list_postfach(false).unwrap();
    let item = inbox
        .iter()
        .find(|i| i.title == "Routine: morning digest")
        .expect("digest in inbox");
    assert!(item.summary.contains("# Epic report: `epic`"));
    assert!(item.summary.contains("Add cache layer"));
}

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn ws_send(ws: &mut Ws, frame: &hespa_proto::ClientFrame) {
    use futures_util::SinkExt;
    let txt = serde_json::to_string(frame).unwrap();
    ws.send(tokio_tungstenite::tungstenite::Message::Text(txt.into()))
        .await
        .unwrap();
}

async fn ws_recv_until(
    ws: &mut Ws,
    pred: impl Fn(&hespa_proto::ServerFrame) -> bool,
) -> hespa_proto::ServerFrame {
    use futures_util::StreamExt;
    let deadline = tokio::time::sleep(Duration::from_secs(10));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            () = &mut deadline => panic!("timed out waiting for a matching frame"),
            msg = ws.next() => {
                let Some(Ok(tokio_tungstenite::tungstenite::Message::Text(txt))) = msg else {
                    continue;
                };
                let frame: hespa_proto::ServerFrame = serde_json::from_str(txt.as_str()).unwrap();
                if let hespa_proto::ServerFrame::Error { message, .. } = &frame {
                    panic!("daemon error: {message}");
                }
                if pred(&frame) {
                    return frame;
                }
            }
        }
    }
}

/// The client frames (TUI / Web / CLI) drive the same pipeline over the daemon WebSocket.
#[tokio::test]
async fn websocket_frames_drive_settings_verdicts_shipping_and_reports() {
    use hespa_proto::{ClientFrame, PROTOCOL_VERSION, ServerFrame};

    let fx = Fixture::new("").await;
    let task = fx.dispatched_task(false).await;
    fx.mgr
        .update_kanban_task(
            task.id,
            &UpdateKanbanPatch {
                status: Some(KanbanStatus::Review),
                ..UpdateKanbanPatch::default()
            },
        )
        .unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = crate::server::build_router(Arc::clone(&fx.mgr));
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws"))
        .await
        .unwrap();
    ws_send(
        &mut ws,
        &ClientFrame::Hello {
            protocol_version: PROTOCOL_VERSION,
            client_name: "test".to_owned(),
            client_version: "0".to_owned(),
            features: Vec::new(),
        },
    )
    .await;
    ws_recv_until(&mut ws, |f| matches!(f, ServerFrame::HelloAck { .. })).await;

    // Per-epic override: ship this board as pull requests.
    ws_send(
        &mut ws,
        &ClientFrame::SetKanbanBoardSettings {
            settings: KanbanBoardSettings {
                board: " epic ".to_owned(),
                ship: Some(KanbanShipMode::Pr),
                labels: Some(vec![" nightly ".to_owned(), String::new()]),
                ..KanbanBoardSettings::default()
            },
        },
    )
    .await;
    match ws_recv_until(&mut ws, |f| {
        matches!(f, ServerFrame::KanbanBoardSettings { .. })
    })
    .await
    {
        ServerFrame::KanbanBoardSettings { settings } => {
            assert_eq!(settings.board, "epic");
            assert_eq!(settings.labels, Some(vec!["nightly".to_owned()]));
        }
        other => panic!("unexpected {other:?}"),
    }
    ws_send(
        &mut ws,
        &ClientFrame::GetKanbanBoardSettings {
            board: "epic".to_owned(),
        },
    )
    .await;
    match ws_recv_until(&mut ws, |f| {
        matches!(f, ServerFrame::KanbanBoardSettings { .. })
    })
    .await
    {
        ServerFrame::KanbanBoardSettings { settings } => {
            assert_eq!(settings.ship, Some(KanbanShipMode::Pr));
        }
        other => panic!("unexpected {other:?}"),
    }

    // Operator approval -> AwaitingCi; "ship now" opens the PR.
    ws_send(
        &mut ws,
        &ClientFrame::KanbanReviewVerdict {
            task_id: task.id,
            verdict: KanbanReviewVerdict::Approve,
            findings: Vec::new(),
            summary: Some("ship it".to_owned()),
        },
    )
    .await;
    match ws_recv_until(&mut ws, |f| {
        matches!(f, ServerFrame::KanbanTaskDetail { .. })
    })
    .await
    {
        ServerFrame::KanbanTaskDetail { task: t, comments } => {
            assert_eq!(t.status, KanbanStatus::AwaitingCi);
            assert!(comments.iter().any(|c| c.body == "Approved: ship it"));
        }
        other => panic!("unexpected {other:?}"),
    }
    ws_send(&mut ws, &ClientFrame::ShipKanbanTask { task_id: task.id }).await;
    match ws_recv_until(&mut ws, |f| {
        matches!(f, ServerFrame::KanbanTaskDetail { .. })
    })
    .await
    {
        ServerFrame::KanbanTaskDetail { task: t, .. } => {
            assert_eq!(
                t.pr_url.as_deref(),
                Some("https://github.com/acme/demo/pull/7")
            );
        }
        other => panic!("unexpected {other:?}"),
    }
    assert!(fx.calls().contains("--label nightly"));

    // Recheck with green CI completes the task (no auto-merge configured).
    fx.set_checks(GREEN);
    ws_send(&mut ws, &ClientFrame::RecheckKanbanCi { task_id: task.id }).await;
    match ws_recv_until(&mut ws, |f| {
        matches!(f, ServerFrame::KanbanTaskDetail { .. })
    })
    .await
    {
        ServerFrame::KanbanTaskDetail { task: t, .. } => {
            assert_eq!(t.status, KanbanStatus::Done);
            assert_eq!(t.ship.ci, KanbanCiState::Passing);
            assert_eq!(t.ship.merge, KanbanMergeState::None);
        }
        other => panic!("unexpected {other:?}"),
    }

    // Manual merge from the board: queued, merged on the next pass.
    ws_send(&mut ws, &ClientFrame::MergeKanbanTask { task_id: task.id }).await;
    match ws_recv_until(&mut ws, |f| {
        matches!(f, ServerFrame::KanbanTaskDetail { .. })
    })
    .await
    {
        ServerFrame::KanbanTaskDetail { task: t, .. } => {
            assert_eq!(t.status, KanbanStatus::AwaitingCi);
            assert_eq!(t.ship.merge, KanbanMergeState::Queued);
        }
        other => panic!("unexpected {other:?}"),
    }
    fx.mgr.ship_tick(true).await;
    assert_eq!(fx.task(task.id).ship.merge, KanbanMergeState::Merged);

    ws_send(
        &mut ws,
        &ClientFrame::GetEpicReport {
            board: Some("epic".to_owned()),
        },
    )
    .await;
    match ws_recv_until(&mut ws, |f| matches!(f, ServerFrame::EpicReport { .. })).await {
        ServerFrame::EpicReport { report } => {
            assert_eq!(report.board.as_deref(), Some("epic"));
            assert!(report.markdown.contains("PR #7"));
        }
        other => panic!("unexpected {other:?}"),
    }
    server.abort();
}

/// Needs-You "Approve" on a review card is the operator's verdict: with `ship = "pr"` the
/// card enters the ship pipeline instead of jumping to Done.
#[tokio::test]
async fn needs_you_approve_ships_review_cards() {
    let fx = Fixture::new("ship = \"pr\"\n").await;
    let task = fx.dispatched_task(false).await;
    fx.mgr
        .update_kanban_task(
            task.id,
            &UpdateKanbanPatch {
                status: Some(KanbanStatus::Review),
                ..UpdateKanbanPatch::default()
            },
        )
        .unwrap();
    let msg = fx
        .mgr
        .needs_you_act(
            &format!("kanban:{}", task.id),
            None,
            hespa_proto::NeedsYouAction::Approve { auto_accept: false },
        )
        .await
        .unwrap();
    assert_eq!(msg, "Card approved; shipping the pull request.");
    let t = fx.task(task.id);
    assert_eq!(t.status, KanbanStatus::AwaitingCi);
    let comments = fx.mgr.list_kanban_comments(task.id).unwrap();
    assert!(
        comments
            .iter()
            .any(|c| c.body == "Approved: from Needs-You")
    );
}
