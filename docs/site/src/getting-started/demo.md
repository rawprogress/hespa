# Offline demo

The TUI has a demo mode with sample bots, threads, worktree diffs, a Kanban board,
Playbooks, Needs-You items and Inbox entries. It needs no engine CLI and does not start
or contact a daemon.

```bash
hespa --demo
hespa tui --demo --no-intro    # same, without the startup animation
```

Every view can be opened (`Ctrl+K` for the menu, `F1` for key bindings), so it is a good
way to learn the layout and the shortcuts before connecting real engines.

The startup animation can be skipped with `--no-intro`, `HESPA_NO_INTRO=1`,
`REDUCED_MOTION=1`, or `[tui] intro = false` in `config.toml`.
