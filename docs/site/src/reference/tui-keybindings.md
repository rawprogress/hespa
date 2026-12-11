# TUI keybindings

The TUI uses macOS-safe shortcuts (`Ctrl`, `Shift+Tab`, plain single-key prompts, and clickable header/footer/sidebar controls) with zero `Option`/Meta bindings.

| Control | Action |
|---|---|
| `Ctrl+L` | Model picker (`/model`); in every view it also redraws the whole screen |
| `Ctrl+G` | Reasoning effort picker (`/effort`) |
| `Shift+Tab` | Cycle permission mode (`/mode`; `/mode auto` selects Claude Code's classifier-based `auto` mode; Codex maps it to its `auto_review` approvals reviewer, Gemini and Antigravity treat it like `manual`) |
| Clickable UI pills & sidebar | Click Sidebar Workspace Dock bots/threads, top-bar nav (`Chat`, `Kanban`, `Playbooks`, `Memory`, `Rooms`, `Jobs`, `Inbox`, `Hooks`, `Audit`, `Hosts`), composer `model · effort · mode` pills, and `[copy]` buttons on fenced code blocks |
| `/` | Open live slash-command popup (Hespa commands + native Claude Code commands) |
| `@` | Open inline `@`-ContextRef autocomplete popup (`@file:`, `@folder:`, `@diff`, `@staged`, `@git:5`) |
| `Ctrl+K` | Open structured Main Menu / Command Palette (`/menu`) and redraw the screen. `Cmd+K` is the terminal's own clear-screen shortcut on macOS; if the terminal forwards it (kitty keyboard protocol, binding removed), it acts like `Ctrl+K` |
| `Ctrl+P` | Open Inbox digests & `USER.md` proposals (`/inbox`) |
| `Ctrl+R` | Needs You: everything waiting for you across bots and hosts (`/needs`); `y` allow/approve/resume, `a` always, `n` deny/reject, `r` reply, `x` ack, `Enter` answer / review / open, `R` refresh |
| `Ctrl+X` | Mission Control: everything running (`/ps`); `x` interrupt / stop, `p` pause/resume goals and loops, `y` resume a waiting run now (`x` twice cancels the wait), `Enter` open session |
| `Shift+Enter` / `Option+Enter` / `Ctrl+J` / `\` + `Enter` | Insert newline in composer (`Enter` sends). `Shift+Enter` needs a terminal with the kitty keyboard protocol (Ghostty, kitty, WezTerm, iTerm2, Alacritty, foot); the other chords work everywhere (`Option+Enter` needs Option-as-Meta on macOS) |
| `Tab` / `↓` / click | Focus the prompt bar above the composer (`Tab` from the composer, `↓` from the bottom of the chat). Prompt shortcuts act **only** while the bar has focus, so typing "yes, but…" in the composer never answers a prompt. `←` / `→` + `Enter` run the highlighted button, `Esc` returns to the composer. A newly arrived prompt takes focus by itself only when the composer is empty and nothing was typed or pasted into the composer in the last 2 s (answering a prompt does not count, so chained prompts take focus one after another); otherwise it shows "Tab to focus". Focus never carries over from one prompt to the next |
| `y` / `a` / `n` | Focused permission prompt: **Allow once** / **Always allow** (only when Claude suggests a rule, shown on the bar, e.g. `Bash(npm test:*)`) / **Reject** (supports rejection reason) |
| `o` / `Enter` | Focused prompt bar: open a pending **question** (`AskUserQuestion`: pick options or type your own answer) or **plan review** (`ExitPlanMode`: approve & auto-accept edits / approve & review manually / keep planning with feedback) |
| `[` / `]`, `o` / `Enter` (chat pane), `/output` | Select the previous / next tool card and open the selected (or latest) one in the **full-output pager**. Truncated cards, diffs and thoughts end in a clickable `… +N more lines` row. Pager: `j`/`k` scroll, `Space`/`b` page, `g`/`G` top / end, `/` search, `n`/`N` next / previous match, `c` copy all, `Esc` close |
| `v` (chat pane), click an image, `/image` | **Image viewer** for the image on screen (or the newest one in the thread): full screen, fitted to the terminal, with name, size and file size. `←` / `→` (also `h` / `l`, wheel) previous / next image in the thread, `g` / `G` first / last, `o` / `Enter` open in the system viewer (`open` / `xdg-open`), `s` copy the file path, `Esc` / `q` close. Clicking a thumbnail or its caption opens it; dragging over the rest of the chat still selects text |
| `m` (chat pane), `/msg [#seq]` | **Message actions** for the newest (or given) message: `c` copy, `f` fork from here, `r` rewind files to here (asks first), `e` edit & resend (newest own message only); `←` / `→` step to the previous / next message, `↑` / `↓` + `Enter` run the highlighted action. Also `/fork #seq [title]`, `/rewind #seq`, `/resend` and "Message Actions…" in the command menu |
| `Ctrl+N` | Create a new bot |
| `Ctrl+B` | Open a new sub-thread (use `/worktree` for an isolated Git worktree) |
| `Ctrl+F` | Full-text history search (SQLite FTS5) |
| `Ctrl+O` | Expand / collapse tool calls and diffs (Edit, MultiEdit, Write, Gemini `replace` / `write_file`, Codex file changes) |
| `Ctrl+E` | Expand / collapse thinking blocks |
| Drag in the chat | Select transcript text (across wrapped lines and messages; dragging past the top or bottom edge scrolls). Releasing copies the plain text (no rails, card borders or markers; code keeps its text and indentation) via `pbcopy` / `wl-copy` / `xclip` / `xsel`, with OSC 52 as fallback and over SSH. Double-click selects a word (paths and URLs whole), triple-click the whole line. `Esc` or a click clears the selection; a press on a code block without dragging still copies the whole block |
| `/mouse [on\|off\|toggle]` | Mouse capture (on by default: wheel scrolling, clickable cards, in-app selection). `off` hands the mouse back to the terminal for its own selection and scrollback. `Ctrl+M` toggles it too, but only in terminals with the kitty keyboard protocol; elsewhere the terminal sends `Ctrl+M` as `Enter`. Also in the Main Menu (*Toggle Mouse*) |
| `Ctrl+\` | Toggle collapsible Sidebar Workspace Dock |
| `Ctrl+Y` | Copy latest assistant reply to clipboard |
| `F1` | Keybindings & slash-command help |
| `Ctrl+C` | Like Claude Code: clears a non-empty composer (`↑` brings the text back), interrupts a running turn when the composer is empty, otherwise shows "Press Ctrl+C again to exit"; a second `Ctrl+C` within 1.5 s exits |
| `Ctrl+D` / `Ctrl+Q` | Quit (`Ctrl+D` only on an empty composer; with text it deletes the character under the cursor) |

Useful slash commands inside the composer include `/goal`, `/loop`, `/kanban`, `/playbooks`, `/hooks`, `/btw`, `/bg`, `/handoff` (`telegram|discord|slack [chat]`), `/send` (`<channel>[:chat] [--file <path>] [text]`, default the last reply), `/save`, `/model`, `/effort`, `/mode`, `/persona` (opens Edit Bot; `overwrite` writes the persona into hand-edited persona files), `/theme`, `/worktree`, `/rewind`, `/memory` (`review`, `export [md|json]`), `/remember` (`<note>` or `<subject> | <predicate> | <object>`), `/room`, `/audit`, `/quota`, `/tasks`, `/image`, `/output`, `/hosts`, `/onboard` (setup wizard again), `/hub` (`[bot@host message]`; `c` cancels the selected open request), `/channels`, `/identity`, `/config-issues`, `/maintenance` (retention, last run, database size; `R` run, `D` dry run, `V` twice for a full vacuum), `/inbox`, `/jobs`, `/knowledge` (`n` new, `e` edit, `d` twice delete), `/library`, `/catalog`, `/recipes`, and any native CLI slash commands reported on session init. `/rewind` first saves the current state, including uncommitted and untracked files, as `refs/hespa/rewind-backups/<timestamp>` (the newest 20 are kept), so a rewind can always be undone with `git restore --source=<ref> --worktree -- .`.

Native selection without turning capture off: hold `Shift` while dragging (Ghostty, kitty,
WezTerm, Alacritty, foot, most Linux terminals) or `Option` (iTerm2; Terminal.app uses `Fn`). The
terminal then selects across the whole screen, including the sidebar and borders.

## Inline images

User attachments, tool and engine images (screenshots, generated images) and image deliverables
show as small thumbnails (7 rows, aspect ratio kept) with a caption line
`🖼 name.png · 1280×720 · 240 KB`. Images are decoded and scaled off the UI thread and cached by
content, so scrolling never waits for them. The protocol is detected at startup:

| Terminal | Protocol |
|---|---|
| iTerm2, WezTerm | iTerm2 inline images |
| kitty, Ghostty | Kitty graphics (unicode placeholders) |
| foot, xterm (`-ti vt340`), mlterm, Windows Terminal | Sixel |
| other truecolor terminals | Unicode half blocks |
| no truecolor | caption line only (the viewer keys still work) |

Inside tmux, pixel protocols need `set -g allow-passthrough on`; without it Hespa falls back to
half blocks. Force a protocol, or turn previews off, with `[tui] image_protocol` and
`[tui] inline_images` in `config.toml` (see [Configuration](config.md)). Images of a remote daemon
are fetched over its authenticated HTTP endpoints; `o` opens only files that exist on this machine.

Press `F1` in the TUI for the same list, and `Ctrl+K` for the Main Menu with every view and action.

If your terminal clears the screen (e.g. `Cmd+K`), press `Ctrl+L` to redraw. The TUI also
repaints fully when its window regains focus (terminals with focus reporting) and on resize.

## Themes

The TUI follows a neutral design: `neutral` (dark, default), `obsidian` (true black),
`slate` and `light`, or a path to a custom TOML theme (`theme` in `config.toml`, `--theme`,
`/theme`). The former `forest` and `sand` themes were removed; a config that still names
one uses `neutral`, and `hespa config validate` / `hespa doctor` print a one-line warning.
