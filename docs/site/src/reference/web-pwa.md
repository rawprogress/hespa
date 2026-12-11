# Web PWA links and shortcuts

The daemon serves the Web PWA at its own address (`http://127.0.0.1:7420/` by default;
`hespa config` prints it). It can be installed as an app on desktop and phone browsers.
To use it from another device, see [Phone access and pairing](../guides/mobile-pairing.md).

## Links

Every view has its own URL, so browser back/forward, reload, bookmarks and the installed PWA land where you left off:

| Path | View |
|---|---|
| `/b/<bot>` | A bot's main thread (`<bot>` = bot name or id) |
| `/b/<bot>/s/<session>#seq-<n>` | A thread, scrolled to message `n` and briefly highlighted |
| `/room/<id>` | A War-Room |
| `/kanban`, `/playbooks`, `/memory`, `/jobs`, `/hooks`, `/library`, `/knowledge`, `/audit`, `/quota` | Workspace views |
| `/needs`, `/running` | Needs You, Mission Control |
| `/inbox`, `/settings` | Inbox, Devices & notifications |

`hespa search` prints such a link for every hit (based on `[remote] public_url`, else the daemon address); clicking a search result in the Web PWA or pressing `Enter` on one in the TUI opens the thread at that message.

## Keyboard shortcuts

| Shortcut | Action |
|---|---|
| `⌘/Ctrl+K` | Command palette |
| `⌘/Ctrl+1`–`9` (`Alt+1`–`9` in a browser tab) | Switch to bot 1–9 |
| `⌘/Ctrl+N` (`Alt+N` in a browser tab) | New thread |
| `⌘/Ctrl+.` | Interrupt the running turn |
| `⌘/Ctrl+/` or `/help` | Keyboard shortcuts & slash commands |
| `↑` / `↓` in an empty composer | Previous / next prompt of this thread (kept in the browser's local storage) |

## Slash commands and dialogs

Besides the engine's own slash commands, the Web composer understands the Hespa commands
of the TUI, for example `/memory [review | export md|json]`, `/hub [bot@host message]`,
`/channels`, `/identity`, `/config-issues`, `/maintenance` (retention settings, last run, database size; run now, dry run, full vacuum), `/handoff telegram|discord|slack` and
`/send <channel>[:chat] [text]` (without text: the last reply; every reply also has a
**send** action). Typing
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
