# .hespa.toml

An optional `.hespa.toml` in the root of a Git repository configures how Hespa works in
that repository: how worktrees are prepared, which quality gates must pass, who reviews,
and whether the [autopilot](../concepts/autopilot.md) ships pull requests. It is read
from the repository, so it can be committed and shared with your team.

## Annotated example

```toml
# Worktrees
worktree_symlinks = [".env.local", "node_modules"]   # linked from the main checkout
worktree_setup = ["pnpm install --frozen-lockfile"]   # run once per new worktree
# preview_cmd = "pnpm dev --port $HESPA_PORT"         # background preview per worktree

# Quality gates and review
default_gates = ["cargo clippy --workspace --all-targets -- -D warnings"]
reviewer_bot = "reviewer"
max_concurrency = 3
playbooks = ["rust", "postgres"]
github_label = "hespa"        # issues with this label become Kanban tasks (webhook)

# Shipping (per-board settings from `hespa epic settings` win)
ship = "pr"                   # "none" (default) completes locally
ship_draft = false
ship_labels = ["autopilot"]
# ship_base = "main"
auto_merge = false            # merge queue: merge green PRs in dependency order
merge_method = "squash"       # "squash" | "merge" | "rebase"
max_review_rounds = 3
max_ci_fix_rounds = 3

# Gate integrity: deleted tests, new skips or gate/CI config changes in a task's diff
gate_integrity = "flag"       # "flag" (default) | "fail" | "off"
protected_paths = ["scripts/ci/"]   # in addition to .hespa.toml and CI workflow files

# Pull request review comments (GitHub webhook)
review_debounce_secs = 90     # quiet period before collected comments go to the coder
review_ignore_authors = ["dependabot[bot]"]
review_resolve_threads = true # answer and resolve handled review threads after the push

# Gates with their own timeout and stage: "turn" (default) runs after every goal turn,
# "final" only when the agent declares the goal complete. Tables come last: every key
# after a [[gates]] header belongs to that gate.
[[gates]]
cmd = "cargo test --workspace"
timeout_secs = 900
stage = "final"
```

Repository gates (`default_gates` as turn gates plus `[[gates]]`) are combined with a
Kanban task's own gate. Each gate has a 60-second timeout unless `timeout_secs` says
otherwise; a failing gate reports the last 4,000 characters of its output.

`worktree_setup`, gates and `preview_cmd` receive the
[per-worktree variables](../concepts/worktrees.md#per-worktree-resources) such as
`HESPA_PORT`.

Check the file with `hespa config validate --repo .`; for editor completion add
`#:schema https://raw.githubusercontent.com/rawprogress/hespa/main/docs/hespa-toml.schema.json`
as its first line.

{{#include generated/hespa-toml-keys.md}}
