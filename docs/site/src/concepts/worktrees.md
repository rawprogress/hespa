# Worktrees

A thread can run in its own **Git worktree**: a separate checkout on its own branch,
created from the bot's repository. Work in a worktree thread never touches your main
checkout until you merge it.

```bash
hespa session create coder "Refactor auth" --worktree
hespa diff "Refactor auth" --stat            # file-by-file diff against the base branch
hespa merge "Refactor auth" --rebase         # asks first; --yes for scripts
hespa pr "Refactor auth" --title "Refactor auth"   # needs gh on the daemon host
hespa discard "Refactor auth" --yes          # delete worktree and branch
```

TUI: `/worktree`, then `/diff` (file-by-file review with inline comments), `/merge`,
`/pr`, `/discard`. Web PWA: the diff view of the thread with the same actions.

Review comments, the summary and the files you marked as **seen** are a draft stored by
the daemon per thread: they survive a reload and show up in both the TUI and the Web PWA
until you send the review ("Request changes"), which clears the draft. A seen mark
belongs to the file's current patch; when the agent changes the file again, it counts as
unseen. Keys in both clients: `j` / `k` (Web) or `[` / `]` (TUI) next / previous file,
`v` toggle seen (and jump to the next unseen file).

Kanban tasks and autopilot work always run in worktrees.

## Setting up new worktrees: `.hespa.toml`

A `.hespa.toml` file in the repository root tells Hespa how to prepare each worktree and
how to check the work:

```toml
worktree_symlinks = [".env.local", "node_modules"]    # linked from the main checkout
worktree_setup = ["pnpm install --frozen-lockfile"]    # run once in each new worktree
default_gates = ["cargo test --workspace"]             # quality gates
max_concurrency = 3                                    # parallel Kanban tasks
preview_cmd = "pnpm dev --port $HESPA_PORT"            # optional per-worktree preview
```

All keys are listed in the [.hespa.toml reference](../reference/hespa-toml.md).

## Per-worktree resources

Each worktree gets its own block of ports and identifiers, exported to the engine,
`worktree_setup`, quality gates and `preview_cmd`, so parallel worktrees do not fight
over ports, Compose projects or databases:

| Variable | Value |
|---|---|
| `HESPA_PORT`, `PORT_BASE`, `PORT` | First port of the worktree's block (`20000`, `20010`, …) |
| `HESPA_PORT_COUNT` | Ports in the block |
| `HESPA_WORKTREE` | Absolute worktree path |
| `HESPA_WORKTREE_ID` | Sanitized worktree name |
| `COMPOSE_PROJECT_NAME` | `hespa_<worktree id>` |
| `HESPA_DB_SUFFIX` | `_<worktree id>`, for per-worktree database names |

The block size and start are `[autopilot] worktree_port_base` and `worktree_port_block`
in `config.toml`. Ports are released when the worktree is merged or discarded.
`preview_cmd` runs in the background for every new worktree (log:
`<data_dir>/run/previews/<worktree>.log`) and stops with it.

## Checkpoints and rewind

In a Git workspace, Hespa records a checkpoint of the files before every turn. `/rewind` (or
`hespa rewind <session> --to N`) restores an earlier checkpoint. **Rewind files to here**
on a message (`/rewind #seq`, `hespa rewind <session> --message <seq>`) picks the first
checkpoint taken at or after that message, i.e. the files as they were before the next
turn changed them. A checkpoint covers tracked and untracked (not ignored) files, so a
rewind also removes files created after it; ignored files such as build output are left
alone. In a workspace with more than 2,000 or 64 MiB of untracked files, checkpoints cover
tracked files only and a rewind keeps untracked files. The current state,
including uncommitted and untracked files, is first saved as
`refs/hespa/rewind-backups/<timestamp>` (the newest 20 are kept), so a rewind can be
undone with `git restore --source=<ref> --worktree -- .`.

## Safety

`worktree_setup`, gates and job pre-checks run inside the bot's container when it has a
[sandbox](../guides/container-sandbox.md). On the host, commands written by an agent are
refused for sessions that ingested untrusted content (for example a GitHub issue body),
unless the bot runs in `bypassPermissions`.
