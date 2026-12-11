# Sessions and threads

Every bot has one **Main** thread, the conversation you see when you select the bot.
Next to it you can open any number of **sub-threads** for separate tasks. Each thread is a
Hespa **session** with its own engine session (for example a Claude Code session id), its
own history and its own context window.

```bash
hespa session list coder
hespa session create coder "Refactor auth"              # plain sub-thread
hespa session create coder "Refactor auth" --worktree   # in its own Git worktree
hespa session fork 1a2b3c "Explore alternative"         # copy of a thread's engine state
hespa session fork 1a2b3c --at 42                       # new thread from message #42
hespa session interrupt "coder/Refactor auth"
```

TUI: `Ctrl+B` opens a sub-thread (`/worktree` for a worktree); threads appear under the
bot in the sidebar. Web PWA: the thread list of a bot in the navigation panel (`⌘/Ctrl+B`), or `⌘/Ctrl+N`.

## Referring to a session

Every `<session>` argument in the CLI accepts a full UUID, a unique id prefix (at least
four hex characters), an exact thread title, `bot/title`, or a bot name for that bot's
Main thread. Ambiguous references fail with a short list of candidates.

## Agents opening threads

Agents can split work themselves with the `thread_open` MCP tool (optionally in a
worktree) and report back to Main with `thread_done`, which posts a concise summary into
the Main thread.

## Messages while a turn runs

A message sent while the engine is working is either **steered** into the running turn
(Claude Code, Codex app-server) or **queued** for the next turn. Clients show which one
happened. `hespa send --steer` asks for steering explicitly.

## Per-message actions

Every message of a thread has its own actions:

- **Fork from here** opens a new thread with the conversation up to that message. The
  messages are copied into the new thread, and its engine starts a fresh conversation
  that receives this earlier conversation (oldest first, long threads shortened) together
  with your first message. Forking at the newest message keeps the engine's own fork
  (Claude Code `--fork-session`) as before.
- **Rewind files to here** restores the workspace files to the checkpoint taken right
  before the next turn after that message (see
  [checkpoints](worktrees.md#checkpoints-and-rewind)). It asks first; the conversation
  itself is kept.
- **Edit & resend** (only the newest message you wrote) puts the text back into the
  composer, so you can change it and send it again. The earlier message and its reply
  stay in the thread.
- **Copy**, and on replies **send** to a chat channel.

Web PWA: hover a message (always visible on touch screens). TUI: `m` in the chat pane, or
`/msg [#seq]`, the command menu ("Message Actions…"), `/fork #seq [title]`,
`/rewind #seq` and `/resend`. CLI: `hespa session fork <session> --at <seq>` and
`hespa rewind <session> --message <seq>`. The message numbers (`#seq`) are the ones in
`hespa history` and in message links.

## Context and compaction

The context-window fill of each session is shown in the TUI header, the Web top bar,
`hespa session list` and `hespa send`. When the engine compacts its context, a "Context
compacted" marker appears in the transcript. `/compact` and `/context` go straight to
Claude Code.

## Session tools

| Command | What it does |
|---|---|
| `/btw` / `hespa btw <session> "…"` | Ask a read-only side question without interrupting the thread |
| `/bg <prompt>` | Run a prompt in the background without blocking the thread |
| `/handoff telegram\|discord` / `hespa handoff` | Continue the conversation in a chat channel |
| `/save md\|json\|html` / `hespa export` | Export the transcript with secrets redacted |
| `/rewind` / `hespa rewind` | Restore files to an earlier turn checkpoint (`/rewind #seq`, `--message <seq>`: to a message) |
| `/output`, `[` / `]` | Open a tool call's full output in a pager (TUI) |
| `hespa follow <session>` | Tail a session live in the terminal |
| `hespa history <session> [--before\|--after\|--around SEQ]` | Print one page of history |
| `hespa copy <session>` | Copy the last reply to the clipboard |

Inline **context references** expand into the prompt before it is sent:
`@file:path[:start-end]`, `@folder:path`, `@diff`, `@staged`, `@git:N`. The TUI and Web
composer autocomplete them after `@`.

## History and search

All messages are stored in `hespa.db` and indexed with SQLite FTS5:

```bash
hespa search "FTS5"
```

Each hit links to the thread at that message (TUI `Ctrl+F`, Web search). Agents can search
their own bot's history with the `history_search` MCP tool.

Long threads open on their newest messages (about 400 events, from the start of that
turn). Scroll to the top for older ones: the Web PWA loads the next page automatically
(or click **Load older messages**), the TUI when you scroll past the top with the wheel,
`↑` or `PageUp`. A search hit shortly before the loaded part loads down to it; one further
back opens a window around it instead, and newer messages load as you scroll down
(**Load newer messages** in the Web PWA, the wheel, `↓` or `PageDown` in the TUI) until
you are back at the live conversation. **Latest** (Web) or `End` (TUI) jumps there
directly; new messages that arrive meanwhile appear once you are back. Remote sessions on
a peer page the same way when the peer runs a Hespa version that pages its history. In the
terminal, `hespa history <session>` prints the newest page; `--before`, `--after` and
`--around SEQ` print the page before, after or around a seq, with the values for the
neighbouring pages.

## Deliverables

Files a bot creates inside its workspace (reports, images, archives) are detected as
**deliverables**, shown as clickable chips in the TUI and Web PWA, served through an
authenticated URL, and uploaded natively to chat channels.
