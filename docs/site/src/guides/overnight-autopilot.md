# Overnight autopilot

Hand a feature to Hespa in the evening and find reviewed pull requests with green CI in the morning. An architect bot splits the feature into a dependency graph of [Kanban](../concepts/kanban.md) tasks, coder bots work on each task in its own [worktree](../concepts/worktrees.md), a reviewer bot on another engine reviews every change, and the daemon pushes branches, opens pull requests and fixes red CI.

## Prerequisites

- A Git repository with a GitHub remote, and [`gh`](https://cli.github.com) installed and logged in on the daemon host (`gh auth status`). Without `gh`, shipping blocks the task with a clear message; `ship = "none"` keeps everything local.
- Three bots, ideally on different engines so the review is independent. For example:

  ```bash
  hespa bot create architect --engine claude --model opus --workspace ~/code/my-app
  hespa bot create coder --engine claude --permissions bypass --workspace ~/code/my-app
  hespa bot create reviewer --engine codex --permissions accept-edits --workspace ~/code/my-app
  ```

  Unattended runs need a permission mode that does not stop for every tool call; see [Permissions](../concepts/permissions.md).
- Optional but recommended: the OS service (`hespa service install`), so the daemon survives a logout or reboot.

## 1. Describe the repository in `.hespa.toml`

Commit a `.hespa.toml` at the repository root. It tells the daemon how to prepare a worktree, which quality gates must pass, and how to ship:

```toml
worktree_setup = ["pnpm install --frozen-lockfile"]
worktree_symlinks = [".env.local"]
default_gates = ["pnpm lint"]
max_concurrency = 3
reviewer_bot = "reviewer"
ship = "pr"            # push and open a pull request after approval
ship_labels = ["autopilot"]
auto_merge = false     # set true to merge green pull requests in DAG order
max_review_rounds = 3
max_ci_fix_rounds = 3

# Tables come last: every key after a [[gates]] header belongs to that gate.
[[gates]]
cmd = "pnpm test"
timeout_secs = 900
stage = "final"        # only when the agent declares the task complete
```

All keys are optional. See the [.hespa.toml reference](../reference/hespa-toml.md).

## 2. Start the epic

```bash
hespa epic --bot architect --coder coder --reviewer reviewer --board login \
  --ship pr "Add OAuth2 PKCE login with refresh tokens and tests"
```

In the TUI use `/epic`; in the Web PWA open the Kanban view (`/kanban`) and choose "Plan Epic". The architect creates the whole task graph in one atomic step (`kanban_create_batch`, cycles are rejected).

### Approve the plan

The new tasks wait in the **Planned** column; nothing starts until you approve the plan:

```bash
hespa epic plans                         # boards with a plan and its state
hespa epic approve login
hespa epic reject login --feedback "Split the token refresh into its own task"
```

The plan also appears in Needs You, as a banner on the Web Kanban board, and in the TUI board (`A` approve, `X` reject, or `/epic approve|reject`). Rejecting with feedback removes the planned tasks and sends the feedback to the architect, who plans again. After approval, tasks without open dependencies start right away, up to `max_concurrency` at a time.

For an unattended night, skip the approval step: `hespa epic --auto-approve …`, or set it per board with `hespa epic settings login --auto-approve-plan on`.

## 3. What happens overnight

1. **Code**: each task runs in its own worktree with a [goal](../concepts/goals-and-loops.md) and the quality gates. A failing gate sends the output back to the agent. **Stacked branches:** a task whose parent is not merged yet starts on the parent's branch, so it sees the parent's code (with several unmerged parents, the other branches are merged in).
2. **Review**: the reviewer records a verdict. `changes` sends the findings back into the coder's session, the gates run again, and the task returns for review. After `max_review_rounds` the task is blocked and appears in Needs You. A coder can never approve its own task.
3. **Ship**: after approval the daemon rebases the branch onto `origin/<base>` (or the open parent branch), commits leftover changes, pushes the branch and opens the pull request with `gh pr create`. A stacked task's pull request targets its parent's branch; when the parent merges, it is retargeted to the base branch and rebased without the parent's commits. The task moves to **Awaiting CI**.
4. **CI**: the daemon polls the checks. Red CI starts one fix turn per head commit with the failing job logs; the fix is pushed automatically. Green CI marks the task **Done**. After `max_ci_fix_rounds` fix rounds (default 3) the task is escalated to **Blocked** and appears in Needs You for a decision; `0` keeps fixing without ever escalating.
5. **Merge queue** (only with `auto_merge = true`): green pull requests are merged one at a time in dependency order, rebasing and re-running the gates when the base branch moved. A stacked pull request waits until its parent has merged.

**Gate integrity:** before a task is approved or completed, the daemon checks its diff for changes that make the gates pass without fixing anything: deleted test files or test cases, new skip or focus markers (`#[ignore]`, `.skip(`, `xit(`, `.only(`, `@pytest.mark.skip`, `t.Skip(`, `@Disabled`, …) and changes to `.hespa.toml`, CI workflow files or the repository's `protected_paths`. With `gate_integrity = "flag"` (the default) such a task stays in **Review** and appears in Needs You, even when the reviewer bot approves; your approval accepts the findings and ships or completes it. With `"fail"` the findings go back to the coder like a failing gate (after `max_review_rounds` attempts the task falls back to `flag`); `"off"` disables the check. Override it per epic with `hespa epic settings login --gate-integrity fail`.

**Conflicts:** whenever one of these rebases hits a conflict, the coder's session gets a resolver turn with the conflicting files and hunks. When the rebase is finished, the gates run again and the branch is pushed. After `max_conflict_rounds` failed attempts (default 2; per board with `hespa epic settings <board> --max-conflict-rounds N`, `0` = no limit) the rebase is aborted and the task goes to Needs You.

The daemon also survives the night: after a restart, running tasks continue; when an engine hits a rate limit, the task waits for the reset instead of failing; a turn that stops producing output is interrupted and continued. See [Autopilot](../concepts/autopilot.md) for the `[autopilot]` settings.

### PR review comments

With the [GitHub webhook](hooks-and-webhooks.md#github) set up (including the *Pull request reviews* and *Pull request review comments* events), review feedback on a task's pull request goes back to its coder without you relaying it:

1. Reviews, inline review comments and PR comments from people with write access are collected on the task. Comments from authors in `review_ignore_authors` and Hespa's own replies are dropped.
2. When no new comment arrived for `review_debounce_secs` (default 90) and the coder is not mid-turn, everything collected goes to the coder's worktree session as one follow-up. The comments are untrusted input: the session runs with the untrusted tool rules (`[github] trust_tools` decides about elevated permissions), and the task's goal runs its gates again.
3. Once the fix is pushed (Hespa pushes shipped tasks itself), each handled inline comment gets a reply ("Addressed in `abc1234`") and its review thread is resolved; reviews and PR comments get one summary comment. Set `review_resolve_threads = false` to leave the threads for a person. If the coder decides no change is needed and makes no commit, the threads stay open and the task notes say so.

Task details in every client show how many comments are collected, with the coder and answered.

**CI events:** GitHub sends one webhook per check run, check suite and workflow run. The daemon collects the failures of one head commit and starts one CI-fix turn per commit with every failed run of that commit and their failed job logs, also when the task already reached Review or Done. When the fix turn ends, the task's goal routes it again; without a goal the task returns to the column it came from. The same `max_ci_fix_rounds` escalation to Needs You applies (`0` never escalates).

## 4. Read the morning digest

```bash
hespa epic report login
```

TUI: `R` on the board or `/epic report`. Web PWA: "Report" on the Kanban board, or "Epic Report" in the command palette. The digest lists pull requests, CI state, blocked tasks and the decisions waiting for you. To get it delivered every morning, schedule it:

```bash
hespa job create --bot architect --name morning-digest --kind cron --spec "0 7 * * 1-5" \
  --action epic-report --board login --delivery channel-push
```

It then arrives in the Inbox, as a push notification and in your chat channels.

## 5. Act on what is left

Everything that needs a person is in Needs You (`hespa needs`, TUI `Ctrl+R`, Web `/needs`). Per task, every client offers the same actions:

| Action | CLI | TUI / Web |
|---|---|---|
| Approve | `hespa kanban approve <task>` | Task detail |
| Request changes | `hespa kanban changes <task> --finding "…"` | Task detail |
| Ship now | `hespa kanban ship <task>` | Task detail |
| Re-check CI | `hespa kanban recheck <task>` | Task detail |
| Add to merge queue | `hespa kanban merge <task>` | Task detail |

Change the ship settings of one epic without editing `.hespa.toml`:

```bash
hespa epic settings login --ship pr --auto-merge on --labels autopilot,needs-qa
```

TUI: `S` on the board. Web PWA: "Ship Settings" on the Kanban board.

## Safety notes

- Tasks created from untrusted input (GitHub issue webhooks) are never shipped or merged without your approval.
- Agents never get a spending cap or throttle; the CI polling interval is the only rate limit, and it applies to the daemon, not the agents.
- Review the [Security model](../project/security.md) before running unattended bots in `bypassPermissions`, and consider the [container sandbox](container-sandbox.md).

## See also

- [Autopilot](../concepts/autopilot.md), [Kanban](../concepts/kanban.md), [Worktrees](../concepts/worktrees.md)
- [`hespa epic`](../reference/cli.md#hespa-epic), [`hespa kanban`](../reference/cli.md#hespa-kanban)
- [Hooks and webhooks](hooks-and-webhooks.md) (GitHub issue-to-PR)
