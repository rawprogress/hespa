# Goals and loops

## Goals

A **goal** keeps a thread working until a condition is met. It is an acceptance contract
attached to a session: what "done" means, how it is verified, and when to stop.

```bash
hespa goal set <session> "All workspace tests pass" \
  --verify "cargo test --workspace" \
  --gate "cargo clippy --workspace -- -D warnings" \
  --max-turns 12
hespa goal status <session>
hespa goal pause <session>
hespa goal resume <session>
hespa goal clear <session>
```

TUI and Web: `/goal <objective>`; the contract may contain `verify:`, `constraints:`,
`boundaries:` and `stop when:` sections.

After each turn the **quality gates** (shell commands) run. When one fails, its output
(the last 4,000 characters) is sent back to the agent and the thread continues, up to
`max_turns`. The agent asks to finish with `goal_complete`, which is refused while any
gate fails. Gates have a 60-second timeout unless `timeout_secs` says otherwise, and can
run after every turn (`stage = "turn"`) or only at the end (`stage = "final"`), see
[.hespa.toml](../reference/hespa-toml.md).

Paused and failed goals appear in **Needs you**.

## Loops

A **loop** re-sends a prompt to a session on a schedule, for example to watch a deploy:

```bash
hespa loop set <session> "Check the CI build status" --every 300 --times 10
hespa loop set <session> "Watch the deploy logs" --forever
hespa loop status <session>
hespa loop pause <session>
hespa loop stop <session>
```

TUI and Web: `/loop`. A loop stops cleanly when the agent answers `LOOP_COMPLETE` or
after `max_ticks`; the interval can be fixed or back off adaptively while nothing
changes.

## Goals, loops or jobs?

| Use | When |
|---|---|
| Goal | Work until a verifiable condition holds |
| Loop | Check something in the same conversation repeatedly |
| [Job](jobs.md) | Run on a calendar, webhook or file change, each run independent |
