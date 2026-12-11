# Web PWA links and shortcuts

The daemon serves the Web PWA at its own address (`http://127.0.0.1:7420/` by default;
`hespa config` prints it). It can be installed as an app on desktop and phone browsers.
To use it from another device, see [Phone access and pairing](../guides/mobile-pairing.md).

## Layout

The conversation stays in the middle of the window. Everything else lives in two panels
that fly in over it:

- **Navigation** (left): inbox, Needs You, Mission Control, Kanban, your bots and their
  threads, rooms, remote hosts and the workspace areas. Hover the icon at the top left,
  click it, or press `⌘/Ctrl+B`.
- **Session** (right): what the active thread runs with (model, effort, permissions,
  workspace), its context window, engine usage, the worktree, the engine's task list and
  the session actions (checkpoints, fork, `/goal`, `/loop`, search). Hover the icon at the
  top right, click it, or press `⌘/Ctrl+I`. Workspace areas (Memory, Kanban, Routines,
  Hooks, …) open in this panel too, whether you pick them in the navigation, the command
  palette or by URL; the arrow goes back to the session, and wide areas such as Kanban can
  be expanded.

A floating panel dims the chat behind it. `Esc`, a click on the chat or, for a panel opened
by hovering, moving the pointer away closes it. The pin button docks a panel beside the
chat instead: docked panels can be resized by dragging their inner edge (or with the arrow
keys on the edge), and pin state and widths are remembered per device. On phones the
panels are full-height sheets, opened from the top bar or by swiping in from the screen
edge, and dismissed by swiping them back.

On the Kanban board you can drag a card onto another column with the mouse to change its
status (on touch screens, and from the keyboard, use the status field in the card's
details).

## Motion

The interface animates state changes so you can follow what moved: panels slide in, list
highlights glide to the item under the pointer or the current thread, new messages and
rows rise in, streamed text fades in as it arrives, finished tool calls draw their check,
answered permission prompts fold away, counters roll and running bots get a slowly
turning ring. All of it uses transforms and opacity and stays short. If your system asks
for reduced motion (`prefers-reduced-motion`), movement is replaced by brief fades and
the ambient effects stop.

Hover a control (or reach it with the keyboard) to see what it does and its shortcut. On
a phone, drag a bottom sheet down or swipe a side sheet back toward its edge to close it.

## Links

Every view has its own URL, so browser back/forward, reload, bookmarks and the installed PWA land where you left off:

| Path | View |
|---|---|
| `/b/<bot>` | A bot's main thread (`<bot>` = bot name or id) |
| `/b/<bot>/s/<session>#seq-<n>` | A thread, scrolled to message `n` and briefly highlighted |
| `/room/<id>` | A War-Room |
| `/kanban`, `/playbooks`, `/memory`, `/jobs`, `/hooks`, `/library`, `/knowledge`, `/audit`, `/quota` | Workspace areas (open in the right panel) |
| `/needs`, `/running` | Needs You, Mission Control (right panel) |
| `/inbox`, `/settings` | Inbox, Devices & notifications |

`hespa search` prints such a link for every hit (based on `[remote] public_url`, else the daemon address); clicking a search result in the Web PWA or pressing `Enter` on one in the TUI opens the thread at that message.

## Keyboard shortcuts

| Shortcut | Action |
|---|---|
| `⌘/Ctrl+K` | Command palette |
| `⌘/Ctrl+1`–`9` (`Alt+1`–`9` in a browser tab) | Switch to bot 1–9 |
| `⌘/Ctrl+N` (`Alt+N` in a browser tab) | New thread |
| `⌘/Ctrl+.` | Interrupt the running turn |
| `⌘/Ctrl+B` or `⌘/Ctrl+[` | Navigation panel |
| `⌘/Ctrl+I` or `⌘/Ctrl+]` | Session panel |
| `Esc` | Close a floating panel |
| `⌘/Ctrl+/` or `/help` | Keyboard shortcuts & slash commands |
| `↑` / `↓` in an empty composer | Previous / next prompt of this thread (kept in the browser's local storage) |

## Slash commands and dialogs

Besides the engine's own slash commands, the Web composer understands the Hespa commands
of the TUI, for example `/memory [review | export md|json]`, `/hub [bot@host message]`,
`/channels`, `/identity`, `/config-issues`, `/maintenance` (retention settings, last run, database size; run now, dry run, full vacuum), `/handoff telegram|discord|slack` and
`/send <channel>[:chat] [--file <path>] [text]` (without text and file: the last reply;
every reply also has a **send** action). Typing
`@bot@host` at the start of a message sends it to a bot on another host through the
[hub](../guides/hub.md). Every dialog is also in the command palette (`⌘/Ctrl+K`).

## Messages and diffs

Hovering a message shows its actions: **copy**, **send** (replies), **fork** (fork from
here), **rewind** (rewind files to here, asks first) and **edit** on your newest message
(edit & resend). See [per-message actions](../concepts/sessions-and-threads.md#per-message-actions).

Tool calls that change files show a diff with syntax highlighting and `+added -removed`
counts: Claude `Edit` / `MultiEdit` / `Write` (new file or overwrite), Gemini `replace` /
`write_file`, Codex file changes and ACP edits; permission prompts for such tools show
the same diff. The worktree diff review (`/diff`) keeps its comments, summary and seen
marks as a daemon-side draft; `j` / `k` move between files and `v` marks a file as seen.
