# Autopilot

The autopilot carries work from a feature description to merged pull requests without a
person in the loop, while keeping you informed and in control of every decision that
needs one.

## The pipeline

1. **Plan.** `hespa epic --bot architect --coder coder --reviewer reviewer "…"` asks an
   architect bot to break the description into a [Kanban](kanban.md) board of dependent
   tasks, created atomically in the **Planned** column.
2. **Approve.** You approve or reject the plan (`hespa epic approve|reject <board>`,
   Needs you, TUI `A` / `X`, Web plan banner); feedback on a rejection makes the
   architect re-plan. `--auto-approve` skips this step for unattended runs.
3. **Code.** Each task runs in its own worktree with a [goal](goals-and-loops.md) and the
   repository's quality gates. Tasks whose parents are not merged yet stack on the
   parent's branch.
4. **Review.** A reviewer bot, ideally on another engine, approves or sends findings back.
   After `max_review_rounds` (default 3) the task is escalated to you.
5. **Ship** (`ship = "pr"`). After approval the daemon commits leftovers, pushes the branch
   and opens a pull request with `gh`. The task moves to *Awaiting CI*.
6. **CI.** The daemon polls the checks. A red run starts a fix turn with the failing job
   logs; green marks the task done. After `max_ci_fix_rounds` (default 3) it escalates to Needs You; `0` never escalates.
7. **Merge** (opt-in `auto_merge = true`). Green pull requests are merged one at a time
   in dependency order, rebasing and re-running gates when the base moved. Rebase
   conflicts get a resolver turn in the coder's session before anything is escalated.
8. **Report.** `hespa epic report <board>` summarizes pull requests, CI state, blockers
   and the decisions waiting for you; schedule it as a morning digest.

The full walkthrough is in [Overnight autopilot](../guides/overnight-autopilot.md).

Without `gh` on `PATH`, shipping blocks the task with a clear message; `ship = "none"`
(the default) keeps everything local. Tasks created from untrusted input, such as a
GitHub issue webhook, are never shipped or merged without your approval.

## GitHub webhooks

`POST /hooks/github` (enabled only when `HESPA_GITHUB_WEBHOOK_SECRET` is set) turns
labeled issues into tasks and feeds CI events (`check_run`, `check_suite`,
`workflow_run`) into the pipeline. A pull request that fails again re-opens its task.

## Resilience

Unattended runs are built to survive the night. All settings live under `[autopilot]` in
`config.toml`:

- **Restart resume.** After a daemon restart, running tasks and goals continue with a
  "resumed after restart" prompt (at most `max_restart_resumes` times in a row).
- **Rate limits.** When an engine reports a rate or usage limit, the session is parked
  until the reset time plus jitter, then continues by itself. No retry or goal turn is
  used up, and the park survives restarts.
- **Turn watchdog.** A turn without any engine event for `turn_stall_minutes` is
  interrupted and continued; after `max_stall_retries` the run is escalated to the Inbox.

None of these settings limit how much work runs; they only decide how interruptions are
recovered.

## Watching it

- **Mission Control** (`hespa ps`, TUI `Ctrl+X`, Web *Running*) shows every running turn,
  goal, loop, job and task, runs waiting for a rate-limit reset ("waiting until HH:MM")
  and cards awaiting CI. `hespa ps resume <session>` continues a waiting run now;
  `hespa ps cancel <session>` stops waiting (the card is blocked, the goal paused or the
  job run failed).
- **Needs you** (`hespa needs`, TUI `Ctrl+R`, Web *Needs you*) collects what is blocked on
  you, including runs the autopilot stopped after repeated stalls (*Stalled*) or
  restarts (*Restart loop*), as one item per run.
- Notifications reach your phone; see [Notifications](../guides/notifications.md).
