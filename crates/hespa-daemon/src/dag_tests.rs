#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use hespa_engine::replay::ReplayEngineFactory;
use hespa_proto::{
    AuthMode, CreateBotSpec, EngineKind, KanbanBoardSettings, KanbanCiState, KanbanMergeState,
    KanbanPlanStatus, KanbanShipMode, KanbanStatus, KanbanTask, KanbanWorkspaceMode,
    NeedsYouAction, NeedsYouKind, PermissionMode, ReasoningEffort,
};
use uuid::Uuid;

use super::*;
use crate::db::{CreateKanbanSpec, Store};
use crate::ship::tests::{git, user_messages, wait_turn_idle};

// -----------------------------------------------------------------------------
// Batch ordering
// -----------------------------------------------------------------------------

fn spec(title: &str) -> CreateKanbanSpec {
    CreateKanbanSpec {
        board: Some("epic".to_owned()),
        title: title.to_owned(),
        body: String::new(),
        assignee_bot_id: None,
        reviewer_bot_id: None,
        workspace_mode: KanbanWorkspaceMode::BotCwd,
        parent_ids: Vec::new(),
        goal_mode: false,
        quality_gate_cmd: None,
        quality_gate_from_agent: true,
    }
}

fn input(key: &str, deps: &[&str]) -> BatchTaskInput {
    BatchTaskInput {
        key: key.to_owned(),
        spec: spec(&format!("Task {key}")),
        depends_on: deps.iter().map(|d| (*d).to_owned()).collect(),
    }
}

#[test]
fn batch_is_ordered_topologically_and_validated() {
    let existing = Uuid::new_v4();
    let ordered = order_batch(vec![
        input("ui", &["api", "db"]),
        input("api", &["db", &existing.to_string()]),
        input("db", &[]),
        input("docs", &[]),
    ])
    .unwrap();
    let keys: Vec<&str> = ordered.iter().map(|(k, _, _)| k.as_str()).collect();
    assert_eq!(keys, vec!["db", "api", "ui", "docs"]);
    assert_eq!(ordered[1].2, vec![0], "api depends on db (index 0)");
    assert_eq!(ordered[1].1.parent_ids, vec![existing]);
    let mut ui_parents = ordered[2].2.clone();
    ui_parents.sort_unstable();
    assert_eq!(ui_parents, vec![0, 1]);

    let cycle = order_batch(vec![
        input("a", &["b"]),
        input("b", &["a"]),
        input("c", &[]),
    ])
    .unwrap_err();
    assert!(
        cycle.contains("cycle") && cycle.contains('a') && cycle.contains('b'),
        "{cycle}"
    );
    assert!(
        order_batch(vec![input("a", &[]), input("a", &[])])
            .unwrap_err()
            .contains("duplicate")
    );
    assert!(
        order_batch(vec![input("a", &["nope"])])
            .unwrap_err()
            .contains("neither a key")
    );
    assert!(
        order_batch(vec![input("a", &["a"])])
            .unwrap_err()
            .contains("itself")
    );
    assert!(order_batch(Vec::new()).is_err());
    let too_many: Vec<BatchTaskInput> = (0..=MAX_BATCH_TASKS)
        .map(|i| input(&format!("k{i}"), &[]))
        .collect();
    assert!(order_batch(too_many).unwrap_err().contains("at most"));
}

// -----------------------------------------------------------------------------
// Fixture: git repo + bare remote, multi-PR fake `gh`, replay engine
// -----------------------------------------------------------------------------

/// A fake `gh` that tracks several pull requests (`prs/<n>.*`) and squash-merges into the
/// bare remote like GitHub does.
const FAKE_GH: &str = r#"#!/bin/sh
S="__STATE__"
R="__REMOTE__"
mkdir -p "$S/prs"
echo "$*" >> "$S/calls.log"
num_of() {
  case "$1" in
    https://*) echo "${1##*/}" ;;
    *) for f in "$S"/prs/*.branch; do
         [ -f "$f" ] || continue
         if [ "$(cat "$f")" = "$1" ]; then n="${f##*/}"; echo "${n%.branch}"; return; fi
       done ;;
  esac
}
case "$1 $2" in
  "pr create")
    head=""; base=""; prev=""
    for a in "$@"; do
      [ "$prev" = "--head" ] && head="$a"
      [ "$prev" = "--base" ] && base="$a"
      prev="$a"
    done
    n=$(( $(ls "$S/prs" | grep -c '\.branch$') + 1 ))
    printf '%s' "$head" > "$S/prs/$n.branch"
    printf '%s' "$base" > "$S/prs/$n.base"
    printf 'OPEN' > "$S/prs/$n.state"
    echo "https://github.com/acme/demo/pull/$n"
    exit 0 ;;
  "pr view")
    n=$(num_of "$3")
    if [ -z "$n" ] || [ ! -f "$S/prs/$n.state" ]; then echo "no pull requests found" >&2; exit 1; fi
    b=$(cat "$S/prs/$n.branch")
    sha=$(git --git-dir="$R" rev-parse "refs/heads/$b" 2>/dev/null)
    printf '{"url":"https://github.com/acme/demo/pull/%s","number":%s,"state":"%s","headRefOid":"%s"}\n' "$n" "$n" "$(cat "$S/prs/$n.state")" "$sha"
    exit 0 ;;
  "pr checks")
    n=$(num_of "$3")
    if [ -f "$S/prs/$n.checks" ]; then cat "$S/prs/$n.checks"; exit 0; fi
    if [ -f "$S/checks.json" ]; then cat "$S/checks.json"; exit 0; fi
    echo "no checks reported on the 'x' branch" >&2; exit 1 ;;
  "pr edit")
    n=$(num_of "$3")
    prev=""
    for a in "$@"; do
      [ "$prev" = "--base" ] && printf '%s' "$a" > "$S/prs/$n.base"
      prev="$a"
    done
    exit 0 ;;
  "repo view")
    echo '{"autoMergeAllowed":false}'
    exit 0 ;;
  "pr merge")
    n=$(num_of "$3")
    b=$(cat "$S/prs/$n.branch"); base=$(cat "$S/prs/$n.base")
    tmp="$S/merge-$n"; rm -rf "$tmp"
    git clone -q "$R" "$tmp" || exit 1
    cd "$tmp" || exit 1
    git checkout -q -B "$base" "origin/$base" || exit 1
    git -c user.name=GH -c user.email=gh@example.com merge -q --squash "origin/$b" || exit 1
    git -c user.name=GH -c user.email=gh@example.com commit -q -m "Squash PR #$n" || exit 1
    git push -q origin "HEAD:refs/heads/$base" || exit 1
    printf 'MERGED' > "$S/prs/$n.state"
    echo "merged"
    exit 0 ;;
esac
echo "unexpected gh call: $*" >&2
exit 2
"#;

const GREEN: &str =
    r#"[{"name":"test","state":"SUCCESS","bucket":"pass","workflow":"ci","link":""}]"#;

struct Fx {
    _tmp: tempfile::TempDir,
    mgr: Arc<SessionManager>,
    state: PathBuf,
    remote: PathBuf,
    repo: PathBuf,
    gh: PathBuf,
    coder: Uuid,
    architect: Uuid,
}

impl Fx {
    async fn new(manifest: &str) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let remote = root.join("remote.git");
        let repo = root.join("repo");
        let state = root.join("gh-state");
        std::fs::create_dir_all(state.join("prs")).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        git(
            &root,
            &[
                "init",
                "-q",
                "--bare",
                "-b",
                "main",
                remote.to_str().unwrap(),
            ],
        );
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("README.md"), "line one\nline two\nline three\n").unwrap();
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
        let (architect, _) = mgr.create_bot(&mk("architect")).unwrap();
        Self {
            _tmp: tmp,
            mgr,
            state,
            remote,
            repo,
            gh,
            coder: coder.id,
            architect: architect.id,
        }
    }

    fn task(&self, id: Uuid) -> KanbanTask {
        self.mgr.store.get_kanban_task(id).unwrap()
    }

    fn calls(&self) -> String {
        std::fs::read_to_string(self.state.join("calls.log")).unwrap_or_default()
    }

    fn worktree_spec(&self, title: &str, parents: Vec<Uuid>) -> CreateKanbanSpec {
        CreateKanbanSpec {
            board: Some("epic".to_owned()),
            title: title.to_owned(),
            body: format!("{title}."),
            assignee_bot_id: Some(self.coder),
            reviewer_bot_id: None,
            workspace_mode: KanbanWorkspaceMode::Worktree,
            parent_ids: parents,
            goal_mode: false,
            quality_gate_cmd: None,
            quality_gate_from_agent: false,
        }
    }

    /// Dispatches the board and waits for `id`'s replay turn; returns its worktree.
    async fn run(&self, id: Uuid) -> PathBuf {
        self.mgr.dispatch_kanban(Some("epic")).await.unwrap();
        let task = self.task(id);
        assert_eq!(task.status, KanbanStatus::Running, "{task:?}");
        wait_turn_idle(&self.mgr, task.session_id.unwrap()).await;
        PathBuf::from(task.worktree_path.unwrap())
    }

    /// Simulates GitHub merging PR `n` (squash into its base on the remote).
    fn github_merge(&self, n: u64) {
        let out = std::process::Command::new(&self.gh)
            .args([
                "pr",
                "merge",
                &format!("https://github.com/acme/demo/pull/{n}"),
                "--squash",
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn pr_base(&self, n: u64) -> String {
        std::fs::read_to_string(self.state.join(format!("prs/{n}.base"))).unwrap()
    }
}

fn commit_file(wt: &Path, file: &str, content: &str, msg: &str) {
    std::fs::write(wt.join(file), content).unwrap();
    git(wt, &["add", file]);
    git(wt, &["commit", "-q", "-m", msg]);
}

async fn wait_status(fx: &Fx, id: Uuid, status: KanbanStatus) -> KanbanTask {
    for _ in 0..200 {
        let t = fx.task(id);
        if t.status == status {
            return t;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("task never reached {status:?}: {:?}", fx.task(id));
}

// -----------------------------------------------------------------------------
// Plan approval
// -----------------------------------------------------------------------------

#[tokio::test]
async fn planned_tasks_wait_for_approval_and_never_start_while_drafting() {
    let fx = Fx::new("").await;
    let architect_session = fx.mgr.create_thread(fx.architect, "epic: cache").unwrap();
    fx.mgr
        .begin_kanban_plan("epic", architect_session.id)
        .unwrap();

    // kanban_create from the drafting session -> Planned.
    let a = fx
        .mgr
        .create_kanban_task_from_agent(
            &fx.worktree_spec("Schema", Vec::new()),
            architect_session.id,
        )
        .unwrap();
    assert_eq!(a.status, KanbanStatus::Planned);
    // Another session's kanban_create is unaffected.
    let other = fx.mgr.create_thread(fx.coder, "other").unwrap();
    let unrelated = fx
        .mgr
        .create_kanban_task_from_agent(
            &CreateKanbanSpec {
                board: Some("misc".to_owned()),
                ..fx.worktree_spec("Unrelated", Vec::new())
            },
            other.id,
        )
        .unwrap();
    assert_eq!(unrelated.status, KanbanStatus::Todo);

    // The dispatcher never starts planned work.
    fx.mgr.dispatch_kanban(Some("epic")).await.unwrap();
    assert_eq!(fx.task(a.id).status, KanbanStatus::Planned);
    assert_eq!(
        fx.mgr
            .store
            .get_kanban_plan("epic")
            .unwrap()
            .unwrap()
            .status,
        KanbanPlanStatus::Drafting
    );

    // The architect's turn ends -> pending, raised in Needs-You.
    fx.mgr
        .on_plan_turn_finished(architect_session.id, false)
        .await;
    let plan = fx.mgr.store.get_kanban_plan("epic").unwrap().unwrap();
    assert_eq!(plan.status, KanbanPlanStatus::Pending);
    assert_eq!(plan.task_count, 1);
    let snap = fx.mgr.needs_you(false).await.unwrap();
    let item = snap.items.iter().find(|i| i.id == "plan:epic").unwrap();
    assert_eq!(item.kind, NeedsYouKind::KanbanPlan);
    assert!(item.detail.contains("Schema"));

    // Approve from Needs-You: released and dispatched.
    let msg = fx
        .mgr
        .needs_you_act(
            "plan:epic",
            None,
            NeedsYouAction::Approve { auto_accept: false },
        )
        .await
        .unwrap();
    assert!(msg.contains("approved"), "{msg}");
    assert_eq!(fx.task(a.id).status, KanbanStatus::Running);
    assert_eq!(
        fx.mgr
            .store
            .get_kanban_plan("epic")
            .unwrap()
            .unwrap()
            .status,
        KanbanPlanStatus::Approved
    );
    wait_turn_idle(&fx.mgr, fx.task(a.id).session_id.unwrap()).await;
}

#[tokio::test]
async fn batch_is_atomic_and_rejection_sends_feedback_to_the_architect() {
    let fx = Fx::new("").await;
    let architect_session = fx.mgr.create_thread(fx.architect, "epic: api").unwrap();
    fx.mgr
        .begin_kanban_plan("epic", architect_session.id)
        .unwrap();

    // A cyclic batch creates nothing.
    let bad = fx
        .mgr
        .create_kanban_batch(
            Some(architect_session.id),
            "epic",
            vec![input("a", &["b"]), input("b", &["a"])],
        )
        .await;
    assert!(bad.is_err());
    assert!(
        fx.mgr
            .store
            .list_kanban_tasks(Some("epic"))
            .unwrap()
            .is_empty()
    );

    let (created, released) = fx
        .mgr
        .create_kanban_batch(
            Some(architect_session.id),
            "epic",
            vec![input("api", &["db"]), input("db", &[])],
        )
        .await
        .unwrap();
    assert!(!released);
    assert_eq!(created.len(), 2);
    let api = &created.iter().find(|(k, _)| k == "api").unwrap().1;
    let db = &created.iter().find(|(k, _)| k == "db").unwrap().1;
    assert_eq!(api.parent_ids, vec![db.id]);
    assert!(
        created
            .iter()
            .all(|(_, t)| t.status == KanbanStatus::Planned)
    );
    assert_eq!(
        fx.mgr
            .store
            .get_kanban_plan("epic")
            .unwrap()
            .unwrap()
            .status,
        KanbanPlanStatus::Pending
    );

    // Reply = reject with feedback: tasks removed, architect re-plans.
    fx.mgr
        .needs_you_act(
            "plan:epic",
            None,
            NeedsYouAction::Reply {
                message: "Split the API task by endpoint".to_owned(),
            },
        )
        .await
        .unwrap();
    assert!(
        fx.mgr
            .store
            .list_kanban_tasks(Some("epic"))
            .unwrap()
            .is_empty()
    );
    let plan = fx.mgr.store.get_kanban_plan("epic").unwrap().unwrap();
    assert_eq!(plan.status, KanbanPlanStatus::Drafting);
    assert_eq!(
        plan.feedback.as_deref(),
        Some("Split the API task by endpoint")
    );
    assert!(
        user_messages(&fx.mgr, architect_session.id)
            .iter()
            .any(|m| m.contains("[Epic plan rejected")
                && m.contains("Split the API task by endpoint"))
    );
    wait_turn_idle(&fx.mgr, architect_session.id).await;

    // Plain reject without feedback.
    fx.mgr
        .create_kanban_batch(Some(architect_session.id), "epic", vec![input("x", &[])])
        .await
        .unwrap();
    let rejected = fx.mgr.reject_kanban_plan("epic", None).await.unwrap();
    assert_eq!(rejected.status, KanbanPlanStatus::Rejected);
    assert!(fx.mgr.reject_kanban_plan("epic", None).await.is_err());
    assert!(fx.mgr.approve_kanban_plan("epic").await.is_err());
}

#[tokio::test]
async fn auto_approve_boards_release_batches_immediately() {
    let fx = Fx::new("").await;
    fx.mgr
        .set_kanban_board_settings(&KanbanBoardSettings {
            board: "epic".to_owned(),
            auto_approve_plan: Some(true),
            ..KanbanBoardSettings::default()
        })
        .unwrap();
    let (created, released) = fx
        .mgr
        .create_kanban_batch(None, "epic", vec![input("a", &[]), input("b", &["a"])])
        .await
        .unwrap();
    assert!(released);
    let a = &created.iter().find(|(k, _)| k == "a").unwrap().1;
    let b = &created.iter().find(|(k, _)| k == "b").unwrap().1;
    // BotCwd tasks without an assignee are promoted but not started.
    assert!(matches!(a.status, KanbanStatus::Ready | KanbanStatus::Todo));
    assert_eq!(b.status, KanbanStatus::Todo, "b waits for a");
    assert_eq!(
        fx.mgr
            .store
            .get_kanban_plan("epic")
            .unwrap()
            .unwrap()
            .status,
        KanbanPlanStatus::Approved
    );
}

// -----------------------------------------------------------------------------
// Stacked branches
// -----------------------------------------------------------------------------

#[tokio::test]
async fn children_start_on_unmerged_parent_branches_and_merge_several_parents() {
    let fx = Fx::new("").await;
    let p1 = fx
        .mgr
        .create_kanban_task(&fx.worktree_spec("Parser", Vec::new()))
        .unwrap();
    let p2 = fx
        .mgr
        .create_kanban_task(&fx.worktree_spec("Lexer", Vec::new()))
        .unwrap();
    fx.mgr.dispatch_kanban(Some("epic")).await.unwrap();
    for id in [p1.id, p2.id] {
        wait_turn_idle(&fx.mgr, fx.task(id).session_id.unwrap()).await;
    }
    let wt1 = PathBuf::from(fx.task(p1.id).worktree_path.unwrap());
    let wt2 = PathBuf::from(fx.task(p2.id).worktree_path.unwrap());
    commit_file(&wt1, "parser.rs", "parser\n", "parser");
    commit_file(&wt2, "lexer.rs", "lexer\n", "lexer");
    let b1 = fx.task(p1.id).ship.branch.clone().unwrap();
    assert!(b1.starts_with("hespa/parser-"));

    // Single parent: stacked.
    let child = fx
        .mgr
        .create_kanban_task(&fx.worktree_spec("Evaluator", vec![p1.id]))
        .unwrap();
    // Multi-parent: first parent's branch plus a merge of the second.
    let joint = fx
        .mgr
        .create_kanban_task(&fx.worktree_spec("REPL", vec![p1.id, p2.id]))
        .unwrap();
    for id in [p1.id, p2.id] {
        fx.mgr.approve_kanban_task(id, true).await.unwrap();
        assert_eq!(fx.task(id).status, KanbanStatus::Done);
    }
    fx.mgr.dispatch_kanban(Some("epic")).await.unwrap();

    let c = fx.task(child.id);
    assert_eq!(c.status, KanbanStatus::Running);
    let cwt = PathBuf::from(c.worktree_path.clone().unwrap());
    assert!(
        cwt.join("parser.rs").exists(),
        "child sees the parent's code"
    );
    assert!(!cwt.join("lexer.rs").exists());
    assert_eq!(c.ship.stack_parent, Some(p1.id));
    assert_eq!(
        c.ship.stack_fork_sha.as_deref(),
        Some(git(&fx.repo, &["rev-parse", &b1]).as_str())
    );
    let prompt = user_messages(&fx.mgr, c.session_id.unwrap()).join("\n");
    assert!(
        prompt.contains("Stacked on unmerged parent work"),
        "{prompt}"
    );
    assert!(prompt.contains(&b1));

    let j = fx.task(joint.id);
    let jwt = PathBuf::from(j.worktree_path.clone().unwrap());
    assert!(jwt.join("parser.rs").exists() && jwt.join("lexer.rs").exists());
    assert_eq!(
        j.ship.stack_parent, None,
        "several parents are merged, not stacked"
    );
    for id in [child.id, joint.id] {
        wait_turn_idle(&fx.mgr, fx.task(id).session_id.unwrap()).await;
    }
}

/// Parent ships a PR, the child's PR is stacked on the parent branch; after GitHub merges
/// the parent, the child PR is retargeted to `main` and rebased without the parent commits.
#[tokio::test]
async fn stacked_pull_requests_retarget_after_the_parent_merges() {
    let fx = Fx::new("ship = \"pr\"\n").await;
    let parent = fx
        .mgr
        .create_kanban_task(&fx.worktree_spec("Parser", Vec::new()))
        .unwrap();
    let pwt = fx.run(parent.id).await;
    commit_file(&pwt, "parser.rs", "parser v1\n", "parser");
    fx.mgr.approve_kanban_task(parent.id, true).await.unwrap();
    std::fs::write(fx.state.join("checks.json"), GREEN).unwrap();
    fx.mgr.ship_tick(true).await; // opens PR #1
    fx.mgr.ship_tick(true).await; // green -> Done (no auto-merge)
    let p = fx.task(parent.id);
    assert_eq!(p.status, KanbanStatus::Done);
    assert_eq!(p.ship.pr_number, Some(1));
    let pb = p.ship.branch.clone().unwrap();

    let child = fx
        .mgr
        .create_kanban_task(&fx.worktree_spec("Evaluator", vec![parent.id]))
        .unwrap();
    let cwt = fx.run(child.id).await;
    commit_file(&cwt, "eval.rs", "eval\n", "eval");
    fx.mgr.approve_kanban_task(child.id, true).await.unwrap();
    fx.mgr.ship_tick(true).await; // child PR #2, stacked on the parent branch
    let c = fx.task(child.id);
    assert_eq!(c.ship.pr_number, Some(2));
    assert_eq!(c.ship.base_branch.as_deref(), Some(pb.as_str()));
    assert_eq!(fx.pr_base(2), pb);
    assert!(fx.calls().contains(&format!("--base {pb}")));

    // The merge queue never merges a stacked child before its parent.
    let queued = fx.mgr.enqueue_kanban_merge(child.id).await.unwrap();
    assert_eq!(queued.ship.merge, KanbanMergeState::Queued);
    fx.mgr.ship_tick(true).await;
    assert_ne!(fx.task(child.id).ship.merge, KanbanMergeState::Merged);
    assert!(
        !fx.calls()
            .contains("pr merge https://github.com/acme/demo/pull/2")
    );

    // GitHub merges the parent (squash): the child is retargeted and rebased.
    fx.github_merge(1);
    fx.mgr.ship_tick(true).await;
    let c = fx.task(child.id);
    assert_eq!(fx.task(parent.id).ship.merge, KanbanMergeState::Merged);
    assert_eq!(c.ship.stack_parent, None);
    assert_eq!(c.ship.base_branch.as_deref(), Some("main"));
    assert_eq!(fx.pr_base(2), "main");
    assert!(
        fx.calls()
            .contains("pr edit https://github.com/acme/demo/pull/2 --base main")
    );
    let cb = c.ship.branch.clone().unwrap();
    let log = git(&fx.remote, &["log", "--format=%s", &cb]);
    assert!(log.contains("Squash PR #1"), "{log}");
    assert!(
        !log.lines().any(|l| l == "parser"),
        "parent commits were dropped: {log}"
    );
    git(
        &fx.remote,
        &["merge-base", "--is-ancestor", "refs/heads/main", &cb],
    );

    // Now it merges.
    fx.mgr.ship_tick(true).await;
    let done = fx.task(child.id);
    assert_eq!(done.ship.merge, KanbanMergeState::Merged, "{:?}", done.ship);
    assert_eq!(done.status, KanbanStatus::Done);
}

// -----------------------------------------------------------------------------
// Rebase onto moved base + conflict resolver
// -----------------------------------------------------------------------------

#[tokio::test]
async fn rebase_conflicts_start_a_resolver_turn_then_ship() {
    let fx = Fx::new("ship = \"pr\"\n").await;
    let task = fx
        .mgr
        .create_kanban_task(&fx.worktree_spec("Docs", Vec::new()))
        .unwrap();
    let wt = fx.run(task.id).await;
    commit_file(
        &wt,
        "README.md",
        "line one\nline TWO from task\nline three\n",
        "task edit",
    );
    // Meanwhile main moves with a conflicting edit.
    commit_file(
        &fx.repo,
        "README.md",
        "line one\nline 2 from main\nline three\n",
        "main edit",
    );
    git(&fx.repo, &["push", "-q", "origin", "main"]);

    fx.mgr.approve_kanban_task(task.id, true).await.unwrap();
    fx.mgr.ship_tick(true).await;
    let t = fx.task(task.id);
    assert_eq!(t.status, KanbanStatus::Running, "{:?}", t.ship);
    assert!(t.ship.resolving);
    assert_eq!(t.ship.conflict_rounds, 1);
    assert!(t.pr_url.is_none(), "no PR before the conflict is resolved");
    let prompt = user_messages(&fx.mgr, t.session_id.unwrap())
        .into_iter()
        .rev()
        .find(|m| m.contains("[Rebase conflict"))
        .expect("resolver prompt");
    assert!(prompt.contains("README.md"));
    assert!(prompt.contains("line 2 from main") && prompt.contains("line TWO from task"));
    assert!(prompt.contains("git rebase --continue"));

    // The coder resolves (simulated) while the replay turn runs.
    std::fs::write(
        wt.join("README.md"),
        "line one\nline 2 from main, TWO from task\nline three\n",
    )
    .unwrap();
    git(&wt, &["add", "README.md"]);
    let out = std::process::Command::new("git")
        .current_dir(&wt)
        .env("GIT_EDITOR", "true")
        .args([
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.com",
            "rebase",
            "--continue",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    wait_status(&fx, task.id, KanbanStatus::AwaitingCi).await;

    // The worker sees the finished rebase and opens the PR on top of the new main.
    fx.mgr.ship_tick(true).await;
    let shipped = fx.task(task.id);
    assert!(!shipped.ship.resolving);
    assert_eq!(shipped.ship.pr_number, Some(1), "{:?}", shipped.ship);
    let branch = shipped.ship.branch.clone().unwrap();
    git(
        &fx.remote,
        &["merge-base", "--is-ancestor", "refs/heads/main", &branch],
    );
    assert_eq!(shipped.ship.ci, KanbanCiState::Pending);
}

#[tokio::test]
async fn unresolved_conflicts_escalate_after_max_rounds() {
    let fx = Fx::new("ship = \"pr\"\n").await;
    fx.mgr
        .set_kanban_board_settings(&KanbanBoardSettings {
            board: "epic".to_owned(),
            ship: Some(KanbanShipMode::Pr),
            max_conflict_rounds: Some(1),
            ..KanbanBoardSettings::default()
        })
        .unwrap();
    let task = fx
        .mgr
        .create_kanban_task(&fx.worktree_spec("Docs", Vec::new()))
        .unwrap();
    let wt = fx.run(task.id).await;
    commit_file(&wt, "README.md", "a\n", "task edit");
    commit_file(&fx.repo, "README.md", "b\n", "main edit");
    git(&fx.repo, &["push", "-q", "origin", "main"]);
    fx.mgr.approve_kanban_task(task.id, true).await.unwrap();
    fx.mgr.ship_tick(true).await;
    let t = fx.task(task.id);
    assert!(t.ship.resolving);
    wait_status(&fx, task.id, KanbanStatus::AwaitingCi).await;

    // The resolver turn did not fix anything: second round exceeds the limit.
    fx.mgr.ship_tick(true).await;
    let t = fx.task(task.id);
    assert_eq!(t.status, KanbanStatus::Blocked, "{:?}", t.ship);
    assert!(
        t.last_error
            .unwrap()
            .contains("still conflicts after 1 resolver attempts")
    );
    assert!(!t.ship.resolving);
    let in_rebase = std::process::Command::new("git")
        .current_dir(&wt)
        .args(["rev-parse", "--git-path", "rebase-merge"])
        .output()
        .unwrap();
    let path = String::from_utf8_lossy(&in_rebase.stdout).trim().to_owned();
    let p = if Path::new(&path).is_absolute() {
        PathBuf::from(path)
    } else {
        wt.join(path)
    };
    assert!(!p.exists(), "the rebase was aborted");
    assert!(
        fx.mgr
            .list_postfach(false)
            .unwrap()
            .iter()
            .any(|i| i.title == "Needs you: Docs")
    );
}

#[tokio::test]
async fn lease_push_never_overwrites_foreign_commits() {
    let fx = Fx::new("ship = \"pr\"\n").await;
    let task = fx
        .mgr
        .create_kanban_task(&fx.worktree_spec("Docs", Vec::new()))
        .unwrap();
    let wt = fx.run(task.id).await;
    commit_file(&wt, "notes.md", "ours\n", "ours");
    fx.mgr.approve_kanban_task(task.id, true).await.unwrap();
    fx.mgr.ship_tick(true).await;
    let shipped = fx.task(task.id);
    assert_eq!(shipped.ship.pr_number, Some(1), "{:?}", shipped.ship);
    let branch = shipped.ship.branch.clone().unwrap();

    // Someone else pushes to the PR branch.
    let other = fx.repo.parent().unwrap().join("other");
    git(
        fx.repo.parent().unwrap(),
        &[
            "clone",
            "-q",
            fx.remote.to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    git(&other, &["checkout", "-q", &branch]);
    commit_file(&other, "theirs.md", "theirs\n", "theirs");
    git(&other, &["push", "-q", "origin", &branch]);
    let foreign = git(&other, &["rev-parse", "HEAD"]);

    // A rewritten local branch must not replace it.
    git(&wt, &["commit", "-q", "--amend", "-m", "ours, amended"]);
    let err = fx
        .mgr
        .push_branch_with_lease(&fx.task(task.id), &wt)
        .await
        .unwrap_err();
    assert!(err.contains("git push failed"), "{err}");
    assert_eq!(git(&fx.remote, &["rev-parse", &branch]), foreign);
}

#[tokio::test]
async fn a_failed_architect_turn_never_auto_approves_a_partial_plan() {
    let fx = Fx::new("").await;
    fx.mgr
        .set_kanban_board_settings(&KanbanBoardSettings {
            board: "epic".to_owned(),
            auto_approve_plan: Some(true),
            ..KanbanBoardSettings::default()
        })
        .unwrap();
    let architect_session = fx.mgr.create_thread(fx.architect, "epic: half").unwrap();
    fx.mgr
        .begin_kanban_plan("epic", architect_session.id)
        .unwrap();
    // Nothing planned yet: a failed turn leaves the plan drafting.
    fx.mgr
        .on_plan_turn_finished(architect_session.id, true)
        .await;
    assert_eq!(
        fx.mgr
            .store
            .get_kanban_plan("epic")
            .unwrap()
            .unwrap()
            .status,
        KanbanPlanStatus::Drafting
    );
    let a = fx
        .mgr
        .create_kanban_task_from_agent(&fx.worktree_spec("Half", Vec::new()), architect_session.id)
        .unwrap();
    fx.mgr
        .on_plan_turn_finished(architect_session.id, true)
        .await;
    assert_eq!(
        fx.mgr
            .store
            .get_kanban_plan("epic")
            .unwrap()
            .unwrap()
            .status,
        KanbanPlanStatus::Pending
    );
    assert_eq!(fx.task(a.id).status, KanbanStatus::Planned);
    // Cancelling a plan that is still drafting works too.
    fx.mgr
        .begin_kanban_plan("other", architect_session.id)
        .unwrap();
    let cancelled = fx.mgr.reject_kanban_plan("other", None).await.unwrap();
    assert_eq!(cancelled.status, KanbanPlanStatus::Rejected);
}
