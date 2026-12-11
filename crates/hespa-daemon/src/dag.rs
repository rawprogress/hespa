//! Epic plans, stacked DAG branches and branch sync with a conflict resolver.
//!
//! - **Plan approval (atomic DAG)**: `kanban_create_batch` creates a whole DAG in one
//!   transaction. Tasks written by an epic planning session start as `Planned` and never
//!   dispatch until the operator approves the plan (Needs-You, TUI, Web, CLI), unless the
//!   board has `auto_approve_plan`. Rejecting removes the planned tasks and sends the
//!   operator's feedback back to the architect to re-plan.
//! - **Stacked branches**: a worktree task whose parents are not merged yet starts from its
//!   parent's branch (several parents: the other parent branches are merged in), so it builds
//!   on code that is still in review. Its pull request targets the parent branch; once the
//!   parent merges, the child is rebased onto the base (`git rebase --onto`, dropping the
//!   parent's commits) and its pull request is retargeted.
//! - **Sync before ship / merge**: branches are rebased onto the moved base (or the stacked
//!   parent) before a pull request opens and before the merge queue merges. A conflict starts
//!   a resolver turn in the coder's session with the conflict hunks; the gates run again
//!   afterwards, and the task escalates after `max_conflict_rounds` attempts.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use hespa_proto::{KanbanPlan, KanbanPlanStatus, KanbanStatus, KanbanTask};
use tracing::{info, warn};
use uuid::Uuid;

use crate::db::CreateKanbanSpec;
use crate::manager::{DaemonBroadcast, ManagerError, SessionManager};
use crate::ship::{GIT_PUSH_TIMEOUT, git_line, head_chars, run_gh, run_git, tail_chars};

/// Resolver turns before a rebase conflict escalates (`0` = never).
pub const DEFAULT_MAX_CONFLICT_ROUNDS: u32 = 2;
/// Upper bound for one `kanban_create_batch` call.
pub const MAX_BATCH_TASKS: usize = 50;
const MAX_CONFLICT_DIFF_CHARS: usize = 6_000;
const FETCH_TIMEOUT: Duration = Duration::from_secs(60);

// =============================================================================
// Batch validation (pure)
// =============================================================================

/// One task of a `kanban_create_batch` call. `depends_on` lists batch keys or UUIDs of
/// existing tasks.
#[derive(Debug, Clone)]
pub struct BatchTaskInput {
    pub key: String,
    pub spec: CreateKanbanSpec,
    pub depends_on: Vec<String>,
}

/// A batch item in creation order: key, spec (existing parents in `parent_ids`) and the
/// indices of earlier batch items it depends on.
pub type OrderedBatchItem = (String, CreateKanbanSpec, Vec<usize>);

/// Validates a batch (unique keys, known dependencies, no cycles) and orders it so every
/// task comes after the batch tasks it depends on. Input order is kept where possible.
pub fn order_batch(items: Vec<BatchTaskInput>) -> Result<Vec<OrderedBatchItem>, String> {
    if items.is_empty() {
        return Err("`tasks` must contain at least one task".to_owned());
    }
    if items.len() > MAX_BATCH_TASKS {
        return Err(format!(
            "a batch holds at most {MAX_BATCH_TASKS} tasks ({} given)",
            items.len()
        ));
    }
    let mut index_of: HashMap<String, usize> = HashMap::new();
    for (i, item) in items.iter().enumerate() {
        let key = item.key.trim();
        if key.is_empty() {
            return Err(format!("task #{} has an empty `key`", i + 1));
        }
        if index_of.insert(key.to_owned(), i).is_some() {
            return Err(format!("duplicate task key `{key}`"));
        }
    }
    // Resolve dependencies: batch keys become edges, UUIDs become existing parents.
    let mut deps: Vec<Vec<usize>> = Vec::with_capacity(items.len());
    let mut specs: Vec<(String, CreateKanbanSpec)> = Vec::with_capacity(items.len());
    for item in items {
        let key = item.key.trim().to_owned();
        let mut spec = item.spec;
        let mut edges = Vec::new();
        for dep in &item.depends_on {
            let dep = dep.trim();
            if dep.is_empty() {
                continue;
            }
            if let Some(&j) = index_of.get(dep) {
                if dep == key {
                    return Err(format!("task `{key}` depends on itself"));
                }
                if !edges.contains(&j) {
                    edges.push(j);
                }
            } else if let Ok(id) = Uuid::parse_str(dep) {
                if !spec.parent_ids.contains(&id) {
                    spec.parent_ids.push(id);
                }
            } else {
                return Err(format!(
                    "task `{key}` depends on `{dep}`, which is neither a key in this batch nor a task UUID"
                ));
            }
        }
        deps.push(edges);
        specs.push((key, spec));
    }
    // Kahn's algorithm, always picking the earliest ready item.
    let n = specs.len();
    let mut remaining: Vec<usize> = deps.iter().map(Vec::len).collect();
    let mut placed: Vec<Option<usize>> = vec![None; n];
    let mut order: Vec<usize> = Vec::with_capacity(n);
    while order.len() < n {
        let Some(next) = (0..n).find(|&i| placed[i].is_none() && remaining[i] == 0) else {
            let stuck: Vec<&str> = (0..n)
                .filter(|&i| placed[i].is_none())
                .map(|i| specs[i].0.as_str())
                .collect();
            return Err(format!(
                "the dependencies form a cycle between: {}",
                stuck.join(", ")
            ));
        };
        placed[next] = Some(order.len());
        order.push(next);
        for (i, edges) in deps.iter().enumerate() {
            if placed[i].is_none() && edges.contains(&next) {
                remaining[i] -= 1;
            }
        }
    }
    let mut out = Vec::with_capacity(n);
    let mut slots: Vec<Option<(String, CreateKanbanSpec)>> = specs.into_iter().map(Some).collect();
    for &i in &order {
        let parents: Vec<usize> = deps[i].iter().filter_map(|&j| placed[j]).collect();
        if let Some((key, spec)) = slots[i].take() {
            out.push((key, spec, parents));
        }
    }
    Ok(out)
}

/// Normalized board name (empty → `default`).
fn board_key(board: &str) -> String {
    let b = board.trim();
    if b.is_empty() {
        hespa_proto::DEFAULT_KANBAN_BOARD.to_owned()
    } else {
        b.to_owned()
    }
}

// =============================================================================
// Plans
// =============================================================================

impl SessionManager {
    pub fn list_kanban_plans(&self) -> Result<Vec<KanbanPlan>, ManagerError> {
        Ok(self.store.list_kanban_plans()?)
    }

    pub(crate) fn broadcast_kanban_plans(&self) {
        if let Ok(plans) = self.store.list_kanban_plans() {
            let _ = self.tx.send(DaemonBroadcast::KanbanPlans(plans));
        }
    }

    fn plan_auto_approve(&self, board: &str) -> bool {
        self.store
            .get_kanban_board_settings(board)
            .ok()
            .and_then(|s| s.auto_approve_plan)
            .unwrap_or(false)
    }

    /// Registers `session_id` as the architect writing the plan for `board`.
    pub(crate) fn begin_kanban_plan(
        &self,
        board: &str,
        session_id: Uuid,
    ) -> Result<KanbanPlan, ManagerError> {
        let plan = self.store.upsert_kanban_plan(
            board,
            KanbanPlanStatus::Drafting,
            Some(session_id),
            None,
        )?;
        self.broadcast_kanban_plans();
        Ok(plan)
    }

    /// `kanban_create` from an agent: tasks written by a session that is drafting the plan
    /// of the same board start as `Planned`.
    pub fn create_kanban_task_from_agent(
        &self,
        spec: &CreateKanbanSpec,
        caller_session: Uuid,
    ) -> Result<KanbanTask, ManagerError> {
        let board = board_key(spec.board.as_deref().unwrap_or_default());
        let drafting = self
            .store
            .open_kanban_plan_for_session(caller_session)?
            .filter(|p| p.board == board && p.status == KanbanPlanStatus::Drafting);
        let status = if drafting.is_some() {
            KanbanStatus::Planned
        } else {
            KanbanStatus::Todo
        };
        let task = self.store.create_kanban_task_with_status(spec, status)?;
        let _ = self
            .tx
            .send(DaemonBroadcast::KanbanTaskUpdated(Box::new(task.clone())));
        if drafting.is_some() {
            self.broadcast_kanban_plans();
        }
        Ok(task)
    }

    /// Creates a whole DAG atomically. The tasks wait as `Planned` for approval unless the
    /// board auto-approves plans. Returns `(key, task)` pairs and whether they were released.
    pub async fn create_kanban_batch(
        self: &Arc<Self>,
        caller_session: Option<Uuid>,
        board: &str,
        items: Vec<BatchTaskInput>,
    ) -> Result<(Vec<(String, KanbanTask)>, bool), ManagerError> {
        let board = board_key(board);
        let ordered = order_batch(items).map_err(invalid)?;
        let auto = self.plan_auto_approve(&board);
        let mut batch: Vec<(CreateKanbanSpec, Vec<usize>)> = Vec::with_capacity(ordered.len());
        let mut keys = Vec::with_capacity(ordered.len());
        for (key, mut spec, parents) in ordered {
            spec.board = Some(board.clone());
            keys.push(key);
            batch.push((spec, parents));
        }
        let tasks = self
            .store
            .create_kanban_tasks_batch(&batch, KanbanStatus::Planned)?;
        for task in &tasks {
            let _ = self
                .tx
                .send(DaemonBroadcast::KanbanTaskUpdated(Box::new(task.clone())));
        }
        self.store
            .upsert_kanban_plan(&board, KanbanPlanStatus::Pending, caller_session, None)?;
        self.record_audit(
            None,
            caller_session,
            "kanban_plan_created",
            &format!("{} planned tasks on board `{board}`", tasks.len()),
        );
        let released = if auto {
            self.approve_kanban_plan(&board).await?;
            true
        } else {
            self.broadcast_kanban_plans();
            self.notify(
                &format!("Hespa: epic plan for `{board}` is ready"),
                &format!("{} tasks wait for your approval.", tasks.len()),
            );
            false
        };
        let tasks = tasks
            .into_iter()
            .map(|t| self.store.get_kanban_task(t.id).unwrap_or(t))
            .collect::<Vec<_>>();
        Ok((keys.into_iter().zip(tasks).collect(), released))
    }

    /// Releases the planned tasks of `board` into the DAG and starts what is ready.
    pub async fn approve_kanban_plan(
        self: &Arc<Self>,
        board: &str,
    ) -> Result<KanbanPlan, ManagerError> {
        let plan = self.release_kanban_plan(board)?;
        if let Err(err) = self.dispatch_kanban(Some(&plan.board)).await {
            warn!(board = %plan.board, error = %err, "dispatch after plan approval failed");
        }
        Ok(plan)
    }

    /// Releases the planned tasks of `board` (`Planned` → `Todo`); the Kanban dispatcher
    /// starts them. Does not dispatch itself (safe from post-turn hooks).
    pub fn release_kanban_plan(&self, board: &str) -> Result<KanbanPlan, ManagerError> {
        let board = board_key(board);
        let planned: Vec<Uuid> = self
            .store
            .list_kanban_tasks(Some(&board))?
            .into_iter()
            .filter(|t| t.status == KanbanStatus::Planned)
            .map(|t| t.id)
            .collect();
        if planned.is_empty() {
            return Err(invalid(format!(
                "board `{board}` has no planned tasks to approve"
            )));
        }
        self.store.release_planned_kanban_tasks(&board)?;
        for id in &planned {
            if let Ok(task) = self.store.get_kanban_task(*id) {
                let _ = self
                    .tx
                    .send(DaemonBroadcast::KanbanTaskUpdated(Box::new(task)));
            }
        }
        let plan = self
            .store
            .upsert_kanban_plan(&board, KanbanPlanStatus::Approved, None, None)?;
        self.record_audit(
            None,
            plan.session_id,
            "kanban_plan_approved",
            &format!(
                "released {} planned tasks on board `{board}`",
                planned.len()
            ),
        );
        self.broadcast_kanban_plans();
        info!(%board, tasks = planned.len(), "epic plan approved");
        Ok(plan)
    }

    /// Removes the planned tasks of `board`. Non-empty feedback goes back to the architect's
    /// session, which re-plans (the plan returns to drafting).
    pub async fn reject_kanban_plan(
        self: &Arc<Self>,
        board: &str,
        feedback: Option<&str>,
    ) -> Result<KanbanPlan, ManagerError> {
        let board = board_key(board);
        let feedback = feedback.map(str::trim).filter(|f| !f.is_empty());
        let planned: Vec<Uuid> = self
            .store
            .list_kanban_tasks(Some(&board))?
            .into_iter()
            .filter(|t| t.status == KanbanStatus::Planned)
            .map(|t| t.id)
            .collect();
        let existing = self.store.get_kanban_plan(&board)?;
        if planned.is_empty() && existing.as_ref().is_none_or(|p| !p.status.is_open()) {
            return Err(invalid(format!(
                "board `{board}` has no open plan to reject"
            )));
        }
        self.store.delete_planned_kanban_tasks(&board)?;
        for id in &planned {
            let _ = self.tx.send(DaemonBroadcast::KanbanTaskDeleted(*id));
        }
        let session = existing.as_ref().and_then(|p| p.session_id);
        let replan = feedback.is_some() && session.is_some();
        let status = if replan {
            KanbanPlanStatus::Drafting
        } else {
            KanbanPlanStatus::Rejected
        };
        let plan = self
            .store
            .upsert_kanban_plan(&board, status, None, feedback)?;
        self.record_audit(
            None,
            session,
            "kanban_plan_rejected",
            &format!(
                "removed {} planned tasks on board `{board}`{}",
                planned.len(),
                feedback.map(|f| format!(": {f}")).unwrap_or_default()
            ),
        );
        if let (true, Some(sid), Some(text)) = (replan, session, feedback) {
            let prompt = format!(
                "[Epic plan rejected — board `{board}`]\n\
                 The operator removed the planned tasks with this feedback:\n{text}\n\n\
                 Re-plan the epic with the `kanban_create_batch` MCP tool (one call with the whole DAG, \
                 `board: \"{board}\"`). The new plan waits for approval again."
            );
            if self.store.get_session(sid).is_ok_and(|s| s.archived) {
                let _ = self.archive_session(sid, false);
            }
            if let Err(err) = self.dispatch_internal_turn(sid, prompt).await {
                warn!(%board, error = %err, "could not hand plan feedback to the architect");
            }
        }
        self.broadcast_kanban_plans();
        Ok(plan)
    }

    /// Post-turn hook: an architect turn that finished drafting moves the plan to `Pending`
    /// (or approves it right away with `auto_approve_plan`).
    pub(crate) async fn on_plan_turn_finished(
        self: &Arc<Self>,
        session_id: Uuid,
        turn_failed: bool,
    ) {
        let Ok(Some(plan)) = self.store.open_kanban_plan_for_session(session_id) else {
            return;
        };
        if plan.status != KanbanPlanStatus::Drafting || plan.task_count == 0 {
            return;
        }
        // A failed architect turn leaves a possibly partial plan: never auto-approve it,
        // let the operator decide.
        if !turn_failed && self.plan_auto_approve(&plan.board) {
            // The background dispatcher starts the released tasks.
            if let Err(err) = self.release_kanban_plan(&plan.board) {
                warn!(board = %plan.board, error = %err, "auto-approving the epic plan failed");
            }
            return;
        }
        if self
            .store
            .upsert_kanban_plan(&plan.board, KanbanPlanStatus::Pending, None, None)
            .is_ok()
        {
            self.broadcast_kanban_plans();
            self.notify(
                &format!("Hespa: epic plan for `{}` is ready", plan.board),
                &format!("{} tasks wait for your approval.", plan.task_count),
            );
        }
    }
}

fn invalid(message: String) -> ManagerError {
    ManagerError::Db(crate::db::DbError::InvalidInput(message))
}

// =============================================================================
// Stacked branches
// =============================================================================

/// Where a new worktree task starts.
#[derive(Debug, Clone, Default)]
pub(crate) struct StackStart {
    /// Start point for `git worktree add` (`None` = the repository's `HEAD`).
    pub start_ref: Option<String>,
    /// Further unmerged parent branches merged into the new branch: `(title, branch)`.
    pub merge_refs: Vec<(String, String)>,
    /// The single unmerged parent this task is stacked on.
    pub stack_parent: Option<Uuid>,
    /// Commit of the parent branch the new branch starts from.
    pub fork_sha: Option<String>,
    /// Unmerged parents the task builds on: `(title, branch)`.
    pub parents: Vec<(String, String)>,
}

/// Result of preparing a stacked worktree: notes for the task prompt.
#[derive(Debug, Clone, Default)]
pub(crate) struct StackPrepared {
    pub prompt_note: Option<String>,
}

async fn ref_exists(dir: &Path, reference: &str) -> bool {
    run_git(
        dir,
        &["rev-parse", "--verify", "--quiet", reference],
        Duration::from_secs(30),
    )
    .await
    .is_ok_and(|o| o.ok)
}

async fn is_ancestor(dir: &Path, ancestor: &str, descendant: &str) -> bool {
    run_git(
        dir,
        &["merge-base", "--is-ancestor", ancestor, descendant],
        Duration::from_secs(30),
    )
    .await
    .is_ok_and(|o| o.ok)
}

async fn has_origin(dir: &Path) -> bool {
    git_line(dir, &["remote", "get-url", "origin"])
        .await
        .is_some()
}

/// Fetches `origin/<branch>` (best effort) and returns the ref to use for it.
async fn fetched_base_ref(dir: &Path, base: &str) -> String {
    if has_origin(dir).await {
        let _ = run_git(dir, &["fetch", "-q", "origin", base], FETCH_TIMEOUT).await;
        let remote = format!("origin/{base}");
        if ref_exists(dir, &format!("refs/remotes/{remote}")).await {
            return remote;
        }
    }
    base.to_owned()
}

impl SessionManager {
    /// Worktree branch of `task` (recorded at launch, else read from its worktree).
    pub(crate) async fn task_branch(&self, task: &KanbanTask) -> Option<String> {
        if let Some(b) = task.ship.branch.clone() {
            return Some(b);
        }
        let wt = task.worktree_path.as_deref().map(PathBuf::from)?;
        if !wt.is_dir() {
            return None;
        }
        git_line(&wt, &["rev-parse", "--abbrev-ref", "HEAD"])
            .await
            .filter(|b| b != "HEAD")
    }

    /// Whether `parent`'s work has reached the base (merged PR, or its branch is contained in
    /// `base_ref` or in the repository's checked-out branch).
    async fn parent_landed(&self, parent: &KanbanTask, repo_dir: &Path, base_ref: &str) -> bool {
        if parent.ship.merge == hespa_proto::KanbanMergeState::Merged {
            return true;
        }
        // A finished parent's pull request may have been merged by hand on GitHub.
        if let Some(url) = parent.pr_url.as_deref() {
            let view = run_gh(
                &self.ship_runtime,
                Some(repo_dir),
                &["pr", "view", url, "--json", "state"],
            )
            .await;
            let merged = view.ok().filter(|o| o.ok).is_some_and(|o| {
                serde_json::from_str::<serde_json::Value>(o.stdout.trim())
                    .ok()
                    .and_then(|v| v.get("state").and_then(|s| s.as_str()).map(str::to_owned))
                    .is_some_and(|s| s == "MERGED")
            });
            if merged {
                let _ = self.save_ship(parent.id, |s| {
                    s.merge = hespa_proto::KanbanMergeState::Merged;
                    s.note = Some("Pull request merged".to_owned());
                });
                return true;
            }
        }
        let Some(branch) = self.task_branch(parent).await else {
            return true;
        };
        let local = format!("refs/heads/{branch}");
        if !ref_exists(repo_dir, &local).await {
            return true;
        }
        is_ancestor(repo_dir, &local, base_ref).await || is_ancestor(repo_dir, &local, "HEAD").await
    }

    /// Decides where a new worktree for `task` starts: its unmerged parent's branch (stacked),
    /// the fetched base when a parent was merged through a pull request, or `HEAD`.
    pub(crate) async fn task_stack_start(&self, task: &KanbanTask, repo_dir: &Path) -> StackStart {
        if task.parent_ids.is_empty() {
            return StackStart::default();
        }
        let parents: Vec<KanbanTask> = task
            .parent_ids
            .iter()
            .filter_map(|id| self.store.get_kanban_task(*id).ok())
            .collect();
        let settings = self.kanban_ship_settings(task);
        let base = match settings.base {
            Some(b) => b,
            None => crate::ship::detect_base_branch(repo_dir).await,
        };
        let base_ref = fetched_base_ref(repo_dir, &base).await;
        let mut open: Vec<(Uuid, String, String)> = Vec::new();
        for parent in &parents {
            if self.parent_landed(parent, repo_dir, &base_ref).await {
                continue;
            }
            if let Some(branch) = self.task_branch(parent).await {
                open.push((parent.id, parent.title.clone(), branch));
            }
        }
        if open.is_empty() {
            let merged_via_pr = parents
                .iter()
                .any(|p| p.ship.merge == hespa_proto::KanbanMergeState::Merged);
            return StackStart {
                start_ref: (merged_via_pr && base_ref.starts_with("origin/")).then_some(base_ref),
                ..StackStart::default()
            };
        }
        let first = &open[0];
        let fork_sha = git_line(repo_dir, &["rev-parse", &format!("refs/heads/{}", first.2)]).await;
        StackStart {
            start_ref: Some(first.2.clone()),
            merge_refs: open
                .iter()
                .skip(1)
                .map(|(_, title, branch)| (title.clone(), branch.clone()))
                .collect(),
            stack_parent: (open.len() == 1).then_some(first.0),
            fork_sha,
            parents: open
                .iter()
                .map(|(_, title, branch)| (title.clone(), branch.clone()))
                .collect(),
        }
    }

    /// Records the branch / stack of a freshly created worktree and merges further unmerged
    /// parent branches into it. Conflicts are left for the coder (see the prompt note).
    pub(crate) async fn prepare_stacked_worktree(
        &self,
        task: &KanbanTask,
        worktree: &Path,
        stack: &StackStart,
    ) -> StackPrepared {
        let branch = git_line(worktree, &["rev-parse", "--abbrev-ref", "HEAD"])
            .await
            .filter(|b| b != "HEAD");
        let mut conflicts: Vec<String> = Vec::new();
        for (title, parent_branch) in &stack.merge_refs {
            let merge = run_git(
                worktree,
                &[
                    "-c",
                    "user.name=Hespa",
                    "-c",
                    "user.email=hespa@local",
                    "merge",
                    "--no-edit",
                    "--no-ff",
                    parent_branch,
                ],
                GIT_PUSH_TIMEOUT,
            )
            .await;
            if !merge.is_ok_and(|o| o.ok) {
                let files = git_line(worktree, &["diff", "--name-only", "--diff-filter=U"])
                    .await
                    .unwrap_or_default();
                conflicts.push(format!(
                    "`{parent_branch}` (task `{title}`): {}",
                    if files.is_empty() {
                        "merge failed".to_owned()
                    } else {
                        files.replace('\n', ", ")
                    }
                ));
                break;
            }
        }
        let _ = self.save_ship(task.id, |s| {
            s.branch = branch.clone();
            s.stack_parent = stack.stack_parent;
            s.stack_fork_sha = stack.fork_sha.clone();
        });
        if stack.parents.is_empty() {
            return StackPrepared::default();
        }
        let mut note = String::from(
            "\nStacked on unmerged parent work (already in this worktree; build on it, don't redo it):\n",
        );
        for (title, parent_branch) in &stack.parents {
            note.push_str(&format!("  - `{title}` (branch `{parent_branch}`)\n"));
        }
        if let Some(conflict) = conflicts.first() {
            note.push_str(&format!(
                "\nFIRST resolve the merge conflicts from combining the parent branches ({conflict}): edit the files, `git add` them and run `git commit --no-edit` to conclude the merge, then start the task.\n"
            ));
        }
        StackPrepared {
            prompt_note: Some(note),
        }
    }
}

// =============================================================================
// Sync before ship / merge, conflict resolver
// =============================================================================

/// Outcome of [`SessionManager::sync_task_branch`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SyncOutcome {
    /// Nothing to do; the pull request targets `pr_base`.
    UpToDate { pr_base: String },
    /// Rebased (and gates passed); the pull request targets `pr_base`.
    Rebased { pr_base: String },
    /// A conflict-resolver turn is running (or the task escalated).
    Waiting,
}

/// Conflict state of a worktree.
async fn conflict_state(worktree: &Path) -> Option<(String, String)> {
    let in_rebase = {
        let mut found = false;
        for marker in ["rebase-merge", "rebase-apply", "MERGE_HEAD"] {
            if let Some(path) = git_line(worktree, &["rev-parse", "--git-path", marker]).await {
                let p = if Path::new(&path).is_absolute() {
                    PathBuf::from(&path)
                } else {
                    worktree.join(&path)
                };
                if p.exists() {
                    found = true;
                    break;
                }
            }
        }
        found
    };
    let unmerged = git_line(worktree, &["diff", "--name-only", "--diff-filter=U"])
        .await
        .unwrap_or_default();
    let markers = run_git(
        worktree,
        &["grep", "-n", "-I", "-E", "^(<<<<<<< |>>>>>>> )", "--", "."],
        Duration::from_secs(30),
    )
    .await
    .ok()
    .filter(|o| o.ok)
    .map(|o| o.stdout)
    .unwrap_or_default();
    if !in_rebase && unmerged.is_empty() && markers.trim().is_empty() {
        return None;
    }
    let files = if unmerged.is_empty() {
        markers
            .lines()
            .filter_map(|l| l.split(':').next())
            .collect::<HashSet<_>>()
            .into_iter()
            .collect::<Vec<_>>()
            .join(", ")
    } else {
        unmerged.replace('\n', ", ")
    };
    let diff = run_git(worktree, &["diff", "--no-color"], Duration::from_secs(30))
        .await
        .map(|o| o.stdout)
        .unwrap_or_default();
    Some((files, head_chars(&diff, MAX_CONFLICT_DIFF_CHARS)))
}

impl SessionManager {
    fn max_conflict_rounds(&self, board: &str) -> u32 {
        self.store
            .get_kanban_board_settings(board)
            .ok()
            .and_then(|s| s.max_conflict_rounds)
            .unwrap_or(DEFAULT_MAX_CONFLICT_ROUNDS)
    }

    /// Rebases the task's branch onto its target before shipping / merging: the stacked
    /// parent's branch while that parent is open, otherwise the fetched base (dropping a
    /// landed parent's commits with `--onto`). Clean rebases re-run the goal gates.
    pub(crate) async fn sync_task_branch(
        self: &Arc<Self>,
        task: &KanbanTask,
        worktree: &Path,
        base: &str,
        purpose: &str,
    ) -> Result<SyncOutcome, String> {
        if let Some(branch) = git_line(worktree, &["rev-parse", "--abbrev-ref", "HEAD"])
            .await
            .filter(|b| b != "HEAD")
        {
            crate::worktree::commit_dirty_worktree(worktree, &branch, &task.title).await?;
        }
        let base_ref = fetched_base_ref(worktree, base).await;

        // Stacked on a parent that is still open: follow the parent branch.
        let stacked_parent = match task.ship.stack_parent {
            Some(pid) => self.store.get_kanban_task(pid).ok(),
            None => None,
        };
        // "Landed" is judged from the main checkout (the worktree contains the parent).
        let repo_dir = self
            .ship_target(task)
            .repo_dir
            .unwrap_or_else(|| worktree.to_path_buf());
        let parent_open = match &stacked_parent {
            Some(parent) => !self.parent_landed(parent, &repo_dir, &base_ref).await,
            None => false,
        };
        let (onto, cut, pr_base, keep_stack) =
            if let (true, Some(parent)) = (parent_open, &stacked_parent) {
                let Some(pb) = self.task_branch(parent).await else {
                    return Err("the stacked parent has no branch".to_owned());
                };
                let onto = format!("refs/heads/{pb}");
                let remote_pb = format!("refs/remotes/origin/{pb}");
                let pr_base = if has_origin(worktree).await {
                    let _ = run_git(worktree, &["fetch", "-q", "origin", &pb], FETCH_TIMEOUT).await;
                    if ref_exists(worktree, &remote_pb).await {
                        pb.clone()
                    } else {
                        base.to_owned()
                    }
                } else {
                    base.to_owned()
                };
                (onto, task.ship.stack_fork_sha.clone(), pr_base, true)
            } else {
                let cut = task.ship.stack_parent.and(task.ship.stack_fork_sha.clone());
                (base_ref.clone(), cut, base.to_owned(), false)
            };

        let onto_sha = git_line(worktree, &["rev-parse", &onto]).await;
        let up_to_date = match &cut {
            // Stacked and the parent did not move.
            Some(fork) if keep_stack => onto_sha.as_deref() == Some(fork.as_str()),
            // Landed parent: its commits must be dropped.
            Some(_) => false,
            None => is_ancestor(worktree, &onto, "HEAD").await,
        };
        if up_to_date {
            if !keep_stack && task.ship.stack_parent.is_some() {
                let _ = self.save_ship(task.id, |s| {
                    s.stack_parent = None;
                    s.stack_fork_sha = None;
                });
            }
            return Ok(SyncOutcome::UpToDate { pr_base });
        }

        let mut args: Vec<&str> = vec![
            "-c",
            "user.name=Hespa",
            "-c",
            "user.email=hespa@local",
            "rebase",
        ];
        if let Some(fork) = cut.as_deref() {
            args.extend(["--onto", onto.as_str(), fork]);
        } else {
            args.push(onto.as_str());
        }
        let rebase = run_git(worktree, &args, GIT_PUSH_TIMEOUT).await?;
        let target_label = onto
            .trim_start_matches("refs/heads/")
            .trim_start_matches("refs/remotes/")
            .to_owned();
        let _ = self.save_ship(task.id, |s| {
            if keep_stack {
                s.stack_fork_sha = onto_sha.clone();
            } else {
                s.stack_parent = None;
                s.stack_fork_sha = None;
            }
        });
        if !rebase.ok {
            let fresh = self
                .store
                .get_kanban_task(task.id)
                .map_err(|e| e.to_string())?;
            self.start_conflict_resolver(&fresh, worktree, &target_label, purpose)
                .await;
            return Ok(SyncOutcome::Waiting);
        }
        if !self.run_sync_gates(task, worktree, &target_label).await {
            return Ok(SyncOutcome::Waiting);
        }
        let _ = self.store.add_kanban_comment(
            task.id,
            "daemon",
            &format!("Rebased onto `{target_label}` before {purpose}; gates passed."),
        );
        Ok(SyncOutcome::Rebased { pr_base })
    }

    /// Runs the goal's turn and final gates after a rebase; escalates on failure.
    async fn run_sync_gates(
        self: &Arc<Self>,
        task: &KanbanTask,
        worktree: &Path,
        target: &str,
    ) -> bool {
        let Some(sid) = task.session_id else {
            return true;
        };
        let Ok(Some(goal)) = self.store.get_session_goal(sid) else {
            return true;
        };
        if goal.all_gates().is_empty() {
            return true;
        }
        let Ok(session) = self.store.get_session(sid) else {
            return true;
        };
        let outcome = self
            .run_goal_gates(sid, session.bot_id, worktree, &goal, true)
            .await;
        if outcome.all_passed {
            return true;
        }
        let detail = outcome.failure_detail.unwrap_or(outcome.summary);
        let _ = self.save_ship(task.id, |s| {
            if s.merge == hespa_proto::KanbanMergeState::Queued {
                s.merge = hespa_proto::KanbanMergeState::Failed;
            }
        });
        if let Ok(fresh) = self.store.get_kanban_task(task.id) {
            self.escalate_kanban_task(
                &fresh,
                &format!(
                    "quality gates failed after rebasing onto `{target}`:\n{}",
                    tail_chars(&detail, 1_500)
                ),
            );
        }
        false
    }

    /// Hands a stopped rebase to the coder (conflict hunks in the prompt), or escalates
    /// after `max_conflict_rounds`.
    async fn start_conflict_resolver(
        self: &Arc<Self>,
        task: &KanbanTask,
        worktree: &Path,
        target: &str,
        purpose: &str,
    ) {
        let round = task.ship.conflict_rounds.saturating_add(1);
        let max = self.max_conflict_rounds(&task.board);
        let state = conflict_state(worktree).await;
        let (files, diff) = state.unwrap_or_else(|| ("unknown files".to_owned(), String::new()));
        if max > 0 && round > max {
            let _ = run_git(worktree, &["rebase", "--abort"], GIT_PUSH_TIMEOUT).await;
            let _ = self.save_ship(task.id, |s| {
                s.resolving = false;
                if s.merge == hespa_proto::KanbanMergeState::Queued {
                    s.merge = hespa_proto::KanbanMergeState::Failed;
                }
            });
            if let Ok(fresh) = self.store.get_kanban_task(task.id) {
                self.escalate_kanban_task(
                    &fresh,
                    &format!(
                        "rebase onto `{target}` still conflicts after {max} resolver attempts ({files}); resolve it by hand or reply with guidance"
                    ),
                );
            }
            return;
        }
        let task = match self.save_ship(task.id, |s| {
            s.resolving = true;
            s.conflict_rounds = round;
            s.note = Some(format!("Resolving rebase conflicts with `{target}`"));
        }) {
            Ok(t) => t,
            Err(_) => return,
        };
        let max_label = if max == 0 {
            "∞".to_owned()
        } else {
            max.to_string()
        };
        let has_goal = task
            .session_id
            .and_then(|sid| self.store.get_session_goal(sid).ok().flatten())
            .is_some();
        let finish = if has_goal {
            "Then make sure the quality gates pass and call `goal_complete` (or end with `GOAL_COMPLETE`)."
        } else {
            "Then end your turn with a one-line summary."
        };
        let prompt = format!(
            "[Rebase conflict — Kanban task `{}` ({}) — attempt {round}/{max_label}]\n\
             Before {purpose}, Hespa rebased this branch onto `{target}` and the rebase stopped with conflicts in: {files}.\n\n\
             Conflict hunks:\n```diff\n{diff}\n```\n\n\
             Resolve every conflict so both sides' intent survives, `git add` the files and run `git rebase --continue` \
             (repeat until the rebase finishes). Do not run `git rebase --abort` and do not push; Hespa pushes when you are done. {finish}",
            task.title, task.id
        );
        let _ = self.store.add_kanban_comment(
            task.id,
            "daemon",
            &format!("Rebase onto `{target}` conflicts in {files}; resolver turn {round}/{max_label} started."),
        );
        if let Err(err) = self.dispatch_to_coder(&task, prompt).await {
            let _ = self.save_ship(task.id, |s| s.resolving = false);
            if let Ok(fresh) = self.store.get_kanban_task(task.id) {
                self.escalate_kanban_task(
                    &fresh,
                    &format!("could not start the conflict resolver: {err}"),
                );
            }
        }
    }

    /// Called by the ship worker for a task whose resolver turn ended: `true` when the
    /// rebase is finished and the branch is clean (the caller continues and pushes).
    pub(crate) async fn finish_conflict_resolution(
        self: &Arc<Self>,
        task: &KanbanTask,
        worktree: &Path,
    ) -> bool {
        if conflict_state(worktree).await.is_none() {
            let _ = self.save_ship(task.id, |s| {
                s.resolving = false;
                s.note = Some("Rebase conflicts resolved".to_owned());
            });
            let _ = self
                .store
                .add_kanban_comment(task.id, "daemon", "Rebase conflicts resolved.");
            return true;
        }
        let target = task
            .ship
            .base_branch
            .clone()
            .unwrap_or_else(|| "the base branch".to_owned());
        self.start_conflict_resolver(task, worktree, &target, "shipping")
            .await;
        false
    }

    /// Pushes the worktree branch, replacing the remote branch only if it still points at
    /// the last commit Hespa pushed (`--force-with-lease`).
    pub(crate) async fn push_branch_with_lease(
        &self,
        task: &KanbanTask,
        worktree: &Path,
    ) -> Result<Option<String>, String> {
        let branch = git_line(worktree, &["rev-parse", "--abbrev-ref", "HEAD"])
            .await
            .filter(|b| b != "HEAD")
            .ok_or_else(|| "the worktree is not on a branch".to_owned())?;
        let remote_ref = format!("refs/heads/{branch}");
        let remote_now = git_line(worktree, &["ls-remote", "origin", &remote_ref])
            .await
            .and_then(|l| l.split_whitespace().next().map(str::to_owned));
        // Lease on the commit Hespa last pushed/observed; a branch that moved since
        // (someone else pushed) rejects the push instead of being overwritten.
        let expected = self
            .store
            .get_kanban_task(task.id)
            .ok()
            .and_then(|t| t.ship.head_sha)
            .or(remote_now)
            .unwrap_or_default();
        let lease = format!("--force-with-lease={remote_ref}:{expected}");
        let push = run_git(
            worktree,
            &["push", &lease, "origin", &format!("HEAD:{remote_ref}")],
            GIT_PUSH_TIMEOUT,
        )
        .await?;
        if !push.ok {
            return Err(format!("git push failed: {}", push.detail()));
        }
        Ok(git_line(worktree, &["rev-parse", "HEAD"]).await)
    }

    /// For a shipped task stacked on a parent that has merged: retargets its pull request to
    /// the base and rebases it (dropping the parent's commits). Returns `true` when it acted.
    pub(crate) async fn restack_after_parent_merge(
        self: &Arc<Self>,
        task: &KanbanTask,
        worktree: &Path,
        gh_dir: Option<&Path>,
    ) -> Result<bool, String> {
        let Some(pid) = task.ship.stack_parent else {
            return Ok(false);
        };
        let Ok(parent) = self.store.get_kanban_task(pid) else {
            return Ok(false);
        };
        let base = self.default_base_for(task, worktree).await;
        let base_ref = fetched_base_ref(worktree, &base).await;
        let repo_dir = self
            .ship_target(task)
            .repo_dir
            .unwrap_or_else(|| worktree.to_path_buf());
        if !self.parent_landed(&parent, &repo_dir, &base_ref).await {
            return Ok(false);
        }
        let Some(pr_url) = task.pr_url.clone() else {
            return Ok(false);
        };
        let edit = run_gh(
            &self.ship_runtime,
            gh_dir,
            &["pr", "edit", &pr_url, "--base", &base],
        )
        .await?;
        if !edit.ok {
            return Err(format!(
                "gh pr edit --base {base} failed: {}",
                edit.detail()
            ));
        }
        let _ = self.save_ship(task.id, |s| s.base_branch = Some(base.clone()));
        let _ = self.store.add_kanban_comment(
            task.id,
            "daemon",
            &format!(
                "Parent `{}` merged: pull request retargeted to `{base}`.",
                parent.title
            ),
        );
        let fresh = self
            .store
            .get_kanban_task(task.id)
            .map_err(|e| e.to_string())?;
        match self
            .sync_task_branch(&fresh, worktree, &base, "updating the pull request")
            .await?
        {
            SyncOutcome::Rebased { .. } => {
                let head = self.push_branch_with_lease(&fresh, worktree).await?;
                let _ = self.save_ship(task.id, |s| {
                    s.head_sha = head.clone();
                    s.ci = hespa_proto::KanbanCiState::Pending;
                    s.failing_checks.clear();
                    s.pending_checks.clear();
                    s.note = Some(format!("Rebased onto `{base}` after the parent merged"));
                });
            }
            SyncOutcome::UpToDate { .. } | SyncOutcome::Waiting => {}
        }
        Ok(true)
    }

    /// The task's configured or detected base branch (ignoring stacking).
    pub(crate) async fn default_base_for(&self, task: &KanbanTask, worktree: &Path) -> String {
        if let Some(b) = self.kanban_ship_settings(task).base {
            return b;
        }
        let target = self.ship_target(task);
        crate::ship::detect_base_branch(target.repo_dir.as_deref().unwrap_or(worktree)).await
    }

    /// Whether `task` may be merged now: a stacked task waits for its parent to merge first.
    pub(crate) fn stack_allows_merge(&self, task: &KanbanTask) -> bool {
        task.ship.stack_parent.is_none_or(|pid| {
            self.store
                .get_kanban_task(pid)
                .map(|p| p.ship.merge == hespa_proto::KanbanMergeState::Merged)
                .unwrap_or(true)
        })
    }
}

#[cfg(test)]
#[path = "dag_tests.rs"]
mod tests;
