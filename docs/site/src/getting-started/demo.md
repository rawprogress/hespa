# Offline demo

## TUI demo

The TUI has a demo mode with sample bots, threads, worktree diffs, a Kanban board,
Playbooks, Needs-You items and Inbox entries. The `ws-auth-audit` thread of `architect` shows
inline images (an attached sketch and a tool screenshot; `v` or a click opens the viewer). It needs no engine CLI and does not start
or contact a daemon.

```bash
hespa --demo
hespa tui --demo --no-intro    # same, without the startup animation
```

Every view can be opened (`Ctrl+K` for the menu, `F1` for key bindings), so it is a good
way to learn the layout and the shortcuts before connecting real engines.

The startup animation can be skipped with `--no-intro`, `HESPA_NO_INTRO=1`,
`REDUCED_MOTION=1`, or `[tui] intro = false` in `config.toml`.

## Web PWA demo (replay daemon)

To try the Web PWA (or take screenshots) without any engine CLI or account, start a
daemon in demo mode:

```bash
hespa daemon run --demo
```

It runs a real daemon on `http://127.0.0.1:7430` with a throwaway data directory and
sample content for every view: bots, a conversation waiting at a permission prompt, a plan
review, Kanban cards, Needs-You and Inbox items, memory facts, a routine, a shared
knowledge doc and a small read-only knowledge vault. Every engine is replaced by a scripted scenario, so messages you send
get canned answers. Your real data directory, `config.toml` and the default port 7420 are
not touched. The demo daemon reports the host name `macbook-pro` instead of yours, and the
phone pairing dialog shows an example address instead of probing Tailscale or your LAN, so
screenshots do not show your machine's name or addresses.

For your own scripted runs, `--replay` serves every engine kind (Claude Code, Codex,
Gemini, Antigravity, ACP) from a scenario file: text, thinking, tool calls, permission
prompts with diffs, plan reviews, questions, subagents, task lists and workspace file
writes.

```bash
hespa --data-dir /tmp/hespa-replay daemon run --replay builtin:demo --bind 127.0.0.1:17600
hespa --data-dir /tmp/hespa-replay daemon run --replay ./scenario.json
```

`--replay` needs an explicit data directory and never reads or writes your `config.toml`
unless `HESPA_CONFIG` is set. The scenario format is documented in
`crates/hespa-engine/src/scenario.rs`; the Web PWA's end-to-end tests use the same mode
(see [Contributing](../project/contributing.md#tests)).
