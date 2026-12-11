# Kanban

Kanban boards coordinate work between bots. A task is a card with a title, a body, an
assigned bot and optional reviewer, dependencies, quality gates and a CI contract. The
daemon dispatches ready tasks to their bots, each in its own
[worktree](worktrees.md) thread.

## Columns

(`planned`) → `todo` → `ready` → `running` → `review` → (`awaiting_ci`) → `done`, plus
`blocked` and `archived`. `planned` holds the tasks of an epic plan until it is approved. A task becomes ready when all its parent tasks are done, so a board can be a
dependency graph (DAG).

Moving a running card to another column (or deleting it) stops its turn and its goal.
`todo` and `ready` start it again (a worktree task continues in its existing worktree with
its earlier changes); `blocked` parks it until you move it back. A turn that ends without
completing, handing off or blocking the task (and without a goal that keeps it going)
moves the card to `blocked` with a note, so it never sits in `running` with nothing
working on it. A reviewer that finishes without a verdict leaves the card in `review` and
puts it under *Needs you*.

```bash
hespa kanban create "Implement cache layer" --body "Add an LRU cache with unit tests" \
  --bot coder --reviewer reviewer --worktree --goal --gate "cargo test"
hespa kanban list --board default
hespa kanban show <task-id>
hespa kanban move <task-id> review --comment "Tests green"
hespa kanban dispatch --board default
```

TUI: `/kanban` (full-screen board); Web PWA: `/kanban`.

## Working a task

- `--worktree` runs the task in its own branch and checkout.
- `--goal` keeps the coder working until the task's gates pass (see
  [Goals and loops](goals-and-loops.md)).
- `--gate "<cmd>"` adds a quality gate on top of the repository's `.hespa.toml` gates.
- `max_concurrency` in `.hespa.toml` limits how many tasks of a repository run in
  parallel.

Agents work the board with MCP tools: `kanban_list`, `kanban_show`, `kanban_create`,
`kanban_create_batch` (a whole dependency graph at once),
`kanban_comment`, `kanban_complete`, `kanban_block`, `kanban_request_review`.

## Review

When a task has a reviewer, the coder hands it over with `kanban_request_review`. The
reviewer bot (often a different engine, for example Claude coding and Codex reviewing)
records a verdict with `kanban_review_verdict`:

- `approve`: the task completes, or ships as a pull request (see [Autopilot](autopilot.md)).
- `changes` with findings: the findings go back into the coder's worktree session, the
  gates run again, and the task returns for another review round.

A coder can never complete its own reviewed or gated task. You can also decide yourself:
`hespa kanban approve|changes <task>`, or the buttons in the TUI and Web PWA.

## CI contracts

A CI contract makes `done` depend on passing GitHub checks of the task's branch (via
`gh`):

```bash
hespa kanban contract <task-id> owner/repo     # `clear` removes it
```

## Epics

`hespa epic` lets an architect bot break a feature description into a board of
dependent tasks. See [Autopilot](autopilot.md).
