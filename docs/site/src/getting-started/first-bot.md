# Your first bot

A **bot** is a named agent with its own workspace directory, engine, model and permission
mode. This page creates one, talks to it from all three clients, and opens an isolated
thread.

## 1. Start the daemon

`hespa` (the TUI) starts a local daemon automatically. To run it without the TUI:

```bash
hespa daemon start
hespa daemon status
```

## 2. Create a bot

```bash
hespa bot create coder --engine claude --model sonnet --effort high \
  --persona "Careful Rust engineer. Run the tests before you say you're done."
```

Other examples:

```bash
hespa bot create reviewer --engine codex --permissions accept-edits
hespa bot create pair --acp-preset opencode --permissions manual
```

In the TUI press `Ctrl+N`; in the Web PWA open the navigation panel (icon at the top left, or `⌘/Ctrl+B`) and use **+** → *New bot* (or the **+** next to *Bots*).

The bot's workspace is created under `~/hespa/bots/coder`. It is an ordinary directory:
you can `cd` into it and run `claude` yourself at any time, with or without Hespa.

## 3. Talk to it

**TUI:** run `hespa`, select the bot in the sidebar and type in the composer. `Enter`
sends, `Shift+Enter` (or `Ctrl+J`) inserts a newline, `/` opens the command list and `@`
inserts context references such as `@diff` or `@file:src/main.rs`.

**Web PWA:** open `http://127.0.0.1:7420/` (`hespa config` prints the URL) and pick the
bot.

**CLI:**

```bash
hespa send coder "Summarize what this workspace contains"
hespa send coder "Review @diff and run the tests"
hespa follow coder            # tail the conversation live
```

## 4. Answer permission prompts

Depending on the bot's permission mode, the engine asks before running tools. The prompt
shows up in every client at once:

- TUI: `Tab` focuses the prompt bar, then `y` allow once, `a` always allow, `n` reject.
- Web PWA: the buttons on the prompt card.
- CLI: `hespa needs` lists everything waiting for you; `hespa needs allow <id>` answers.
- Phone: see [Phone access and pairing](../guides/mobile-pairing.md).

`Shift+Tab` in the TUI (or `/mode`) cycles the [permission mode](../concepts/permissions.md).

## 5. Open a thread in a worktree

Every bot has a **Main** thread. For a separate task, open a sub-thread; with a worktree it
gets its own Git branch and checkout so the work stays isolated until you merge it:

```bash
hespa session create coder "Refactor auth" --worktree
hespa send coder "Extract the token check into its own module" --session "Refactor auth"
hespa diff "Refactor auth" --stat
hespa merge "Refactor auth"        # or: hespa pr "Refactor auth"
```

In the TUI use `Ctrl+B` and `/worktree`, then `/diff`, `/merge` or `/pr`. See
[Worktrees](../concepts/worktrees.md).

## Next steps

- Give it a goal that is checked by a command: [Goals and loops](../concepts/goals-and-loops.md).
- Schedule a routine: [Reminders and routines](../guides/reminders-and-routines.md).
- Hand it an epic overnight: [Overnight autopilot](../guides/overnight-autopilot.md).
