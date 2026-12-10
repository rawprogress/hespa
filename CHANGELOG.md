# Changelog

All notable changes to Hespa are documented in this file.
Format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added
- **Overnight autopilot ship pipeline**: approved Kanban tasks become reviewed, green pull requests without a human in the loop.
  - `.hespa.toml` `ship = "pr" | "none"` (plus `ship_draft`, `ship_labels`, `ship_base`, `auto_merge`, `merge_method`, `max_review_rounds`, `max_ci_fix_rounds`), overridable per board/epic (`hespa epic settings`, `hespa epic --ship pr --auto-merge true`, TUI `S`, Web "Ship Settings").
  - After approval the daemon commits leftover changes, pushes the worktree branch and opens (or adopts) the pull request with `gh pr create`; the task moves to the new **Awaiting CI** status (`awaiting_ci`), shown in the TUI, Web PWA and CLI boards with PR, CI, merge and round information.
  - A background worker polls `gh pr view` / `gh pr checks` with backoff. Red CI dispatches one CI-fix turn per head commit into the coder's worktree session with the failing job logs (`gh run view --log-failed`, tail-truncated) and pushes the fix; green CI marks the task Done. Escalates to Blocked + Inbox after `max_ci_fix_rounds`.
  - Opt-in merge queue (`auto_merge = true`, or `hespa kanban merge`): one pull request at a time in DAG order, via `gh pr merge --auto` when the repository allows it, otherwise rebase on the moved base, re-run the gates, push with lease and `gh pr merge` once green.
  - Operator actions in every client: approve / request changes, ship now, recheck CI, merge (`hespa kanban approve|changes|ship|recheck|merge`).
- **Review loop**: MCP `kanban_review_verdict { verdict: approve|changes, findings[] }` for the reviewer bot (also from tainted review sessions, where an approval waits for the operator). `changes` sends the findings into the coder's worktree session, reactivates its goal so the gates run again, and re-dispatches the review; after `max_review_rounds` (default 3) the task is escalated. Re-reviews see the previous findings. `kanban_request_review` now also dispatches the configured reviewer.
- **Morning digest**: `hespa epic report [<board>]`, TUI `R` / `/epic report`, Web "Report", and the schedulable `epic_report` job action (`hespa job create … --action epic-report --board <board>`) list pull requests, CI state, blockers and decisions needed, delivered to the Inbox, push notifications and channels.
- **Web PWA URLs**: every view has its own URL (`/b/<bot>`, `/b/<bot>/s/<session>#seq-<n>`, `/room/<id>`, `/kanban`, `/needs`, `/running`, `/inbox`, `/settings`, …), so back/forward, reload, bookmarks and the installed PWA restore the view. The daemon serves the app for these paths; legacy `/?session=<id>` notification links are rewritten.
- **Web keyboard layer**: `⌘/Ctrl+1`–`9` switch bots, `⌘/Ctrl+N` opens a new thread (`Alt+1`–`9` / `Alt+N` in a browser tab, where the browser keeps the `⌘/Ctrl` versions), `⌘/Ctrl+.` interrupts the running turn, `⌘/Ctrl+/` (or `/help`, or the palette) opens a keyboard shortcuts & slash commands overlay.
- **Prompt history in the Web composer**: `↑` / `↓` in an empty composer walk through the thread's previous prompts (per thread, last 100, stored in the browser's local storage), like the TUI.
- **Search jumps to the hit**: clicking a search result in the Web PWA or pressing `Enter` / clicking one in the TUI opens the thread scrolled to that message and highlights it briefly (nearest following message when the exact one is no longer in the transcript). `hespa search` prints a deep link per hit (`<base>/b/<bot>/s/<session>#seq-<n>`, `url` in `--json`).
- Frontend unit tests (Vitest) for the router and prompt-history helpers run in `make check` and CI.
- **Autopilot resilience** for unattended runs, configured in `[autopilot]` (`config.toml`):
  - Restart resume: running Kanban tasks and active goals interrupted by a daemon restart get a continuation prompt instead of being blocked. Idempotent, limited to `max_restart_resumes` consecutive restarts (default 3); `resume_after_restart = false` restores blocking.
  - Rate-limit sit-out: turns that fail on an engine rate/usage limit park the session until the reported reset (or `rate_limit_fallback_minutes`) plus jitter, without using a Kanban retry or a goal turn, and resume by themselves. Parks survive restarts, and a parked scheduled job run stays open across a restart and finishes (with its delivery) after the resume. The TUI (dock, sidebar, Kanban card and detail; demo mode), the Web PWA (composer dock, sidebar, Kanban card and detail) and the CLI (`hespa session list`, `hespa kanban list|show`) show "Waiting for rate limit reset at HH:MM".
  - Turn watchdog: autonomous turns without engine events for `turn_stall_minutes` (default 20, per-bot overrides in `[autopilot.bots.<name>]`) are interrupted and continued; after `max_stall_retries` stalls the run goes to the Inbox, its task is blocked and its goal paused. Interactive turns are only watched with `watchdog_interactive = true`.
- `.hespa.toml` `[[gates]]` with `cmd`, `timeout_secs` and `stage = "turn" | "final"`. Final gates run only when the agent declares the goal complete. Repository gates combine with a Kanban task's own gate; `default_gates` keep working as turn gates. Goal status (TUI, Web, CLI `hespa goal status`, MCP `goal_status`) lists the combined gates.
- Per-worktree resources: each Hespa worktree gets a port block and identifiers (`HESPA_PORT`, `PORT_BASE`, `PORT`, `HESPA_PORT_COUNT`, `HESPA_WORKTREE`, `HESPA_WORKTREE_ID`, `COMPOSE_PROJECT_NAME`, `HESPA_DB_SUFFIX`) in the engine, `worktree_setup`, quality gates and the preview. Blocks are released on merge or discard.
- Schema version 19: session park columns, `restart_resumes`, `session_goals.staged_gates_json` and the `worktree_ports` and `parked_job_runs` tables.
- Schema version 20: `kanban_tasks.ship_json` and the `kanban_board_settings` table (ship pipeline).

### Changed
- GitHub CI webhooks (`check_run`, `check_suite`, `workflow_run`) are deduplicated per head commit: tasks in the ship pipeline re-poll and aggregate every check of the commit (one CI-fix turn per commit, with the failed job logs), other worktree tasks get one wakeup per failing commit with the failed logs attached, and tasks that already reached Review or Done are re-opened when their pull request fails again.
- A goal achieved on a task that is already shipped returns it to CI instead of review; with `ship = "pr"` a goal achieved without a reviewer ships the task (untrusted tasks wait in review for the operator).
- `.hespa.toml` `preview_cmd` is now started in the background for new worktrees (log in `<data_dir>/run/previews/`) and stopped when the worktree is merged or discarded, instead of only being shown as a hint. Agent-written preview commands follow the same taint rules as other agent-authored host commands.
- A failing quality gate reports the tail of its output (last 4,000 characters) instead of the head, and a timed-out gate suggests `timeout_secs`.

## [0.4.4] - 2026-12-10

### Added
- CLI: every argument that names a session (`session fork/rename/pin/archive/delete/interrupt`, `send --session`, `answer`, `export`, `btw`, `handoff`, `goal`, `loop` and the new commands below) accepts a full UUID, a unique id prefix (hex, at least 4 characters, hyphens optional), an exact title, `bot/title`, or a bot name / bot UUID for that bot's Main session. Ambiguous references fail with a short candidate list.
- CLI commands mirroring the TUI slash commands: `hespa diff <session> [--stat]`, `hespa merge <session> [--rebase] [--yes]`, `hespa discard <session> [--yes]` (both ask on a terminal and refuse without `--yes` otherwise), `hespa pr <session> [--title] [--body]`, `hespa rewind <session> [--to <#|id-prefix>] [--yes]` (lists checkpoints without `--to`), `hespa follow <session> [--history N]` (live tail until Ctrl+C; `--json` prints one event per line) and `hespa copy <session> [--print]` (pbcopy, wl-copy, xclip or xsel from `PATH`, printing the reply when none is found).
- Web PWA slash commands `/diff`, `/merge [rebase]`, `/discard`, `/epic [spec]`, `/room [name]`, `/hosts`, `/help` and `/copy`, matching the TUI.
- TUI full-output pager: truncated tool cards, `Edit` diffs, results and thoughts end in a clickable `… +N more lines` row instead of being cut off silently. The pager shows the complete input, diff and result, soft-wrapped, with `j`/`k`, `Space`/`b`, `g`/`G`, `/` search with `n`/`N`, `c` to copy and `Esc` to close. In the chat pane `[` / `]` select a tool card and `o` / `Enter` open it; `/output` and the command menu ("Full Tool Output") open the selected or latest tool.
- TUI `Ctrl+C` works like Claude Code: it clears a non-empty composer (`↑` restores the text), interrupts a running turn when the composer is empty, and otherwise shows "Press Ctrl+C again to exit"; a second `Ctrl+C` within 1.5 s exits. `Ctrl+D` exits on an empty composer.
- **Persistent Web PWA sign-in**: opening the Web PWA with `?token=` exchanges the daemon token for an opaque, revocable device session (`hespa_session` cookie: `HttpOnly`, `SameSite=Strict`, `Secure` over HTTPS, sliding expiry of `[remote] session_days`, default 30) and redirects to a token-free URL. `/ws`, `/deliverables/{id}`, `/upload` and `/push/*` accept the cookie. Wrong or expired links, failed pairing and revoked devices show a sign-in screen instead of a reconnect loop. New `GET /auth/status`, `POST /auth/logout`.
- **QR pairing**: `hespa pair` prints a terminal QR code and a one-time code (single use, 5-minute default TTL, `--ttl`, waits until the device signs in unless `--no-wait`) for the best reachable URL: `[remote] public_url`, else Tailscale MagicDNS/IP (via `tailscale` on `PATH`), else a LAN address, else loopback with a warning. The phone exchanges the code via `POST /auth/pair`. The same QR is shown by TUI `/pair` and in Web settings to pair another device.
- **Signed-in devices**: `hespa auth sessions`, `hespa auth revoke <id>|--all`, the TUI "Devices & notifications" dialog (`/devices`, `/phone`, command menu; `p` pair, `d` sign out, `A` sign out all (both confirm with a second press), `t` test, `r` refresh; also in demo mode) and the Web "Devices & notifications" dialog list devices and sign them out. Revoking closes the device's WebSockets and drops its push subscriptions. Wire protocol: `create_pairing`, `list_web_sessions`, `revoke_web_session`, `send_test_notification` / `pairing_created`, `web_sessions`, `test_notification_sent` (additive).
- **Web Push**: Web PWA devices can enable notifications (VAPID key in `<data_dir>/remote/`, RFC 8291 encryption and VAPID implemented with `ring`; no relay besides the browser vendor's push service). Pushed: permission prompts, questions and plan reviews, turns that ran at least `[notifications] long_turn_secs` (default 120), failed turns and dead-lettered channel messages, Inbox items. Permission notifications carry Allow / Deny buttons backed by signed, single-use, one-hour action tokens (`POST /push/action/<token>`), never the daemon token; tapping a notification opens the session (`/?session=<id>`).
- **ntfy actions**: ntfy messages get a `Click` deep link, `Priority`, `Tags` and Allow / Deny / Open `Actions` with the same action tokens when a base URL is known (`[notifications] ntfy_actions`, default on).
- **Quiet hours & priorities**: `[notifications] quiet_hours = "22:00-07:00"` (may wrap midnight) with optional IANA `timezone`: phone notifications arrive silently and desktop banners are skipped, except kinds in `quiet_hours_bypass` (default: permission prompts). `[notifications.priority]` overrides the per-kind priority (ntfy priority 1–5, Web Push `Urgency`).
- `hespa notify test`, TUI `t` and the Web "Send test notification" button send a test notification through every configured channel and report which accepted it.
- **Mobile Web PWA**: 16px inputs (no iOS zoom), `enterKeyHint`, on touch devices Enter inserts a newline and the send button sends, long-press on a sidebar session opens its actions, safe-area insets, PNG and maskable icons (`/icons/*`), Apple touch icon and `theme-color`.

### Changed
- Dependencies: quiet-hours time zones now resolve through `jiff` (with a bundled tz database) instead of `chrono-tz`, which RUSTSEC-2026-0555 marks unmaintained. IANA names and DST behave as before.
- The raw daemon auth token is no longer accepted as a `hespa_session` cookie value; browsers use device sessions instead.
- TUI `/pair` now pairs a phone with the Web PWA; channel DM pairing stays available as `/pairing`.
- Notification titles name the kind (`Hespa Question`, `Hespa Plan Review`, `Hespa Turn Finished`).

### Fixed
- ACP engine: when an agent crashes, the error now reliably includes the last stderr lines (the reason) instead of sometimes only "exited"; the exit report waits briefly for stderr to reach EOF.
- TUI: prompt shortcuts (`y` / `a` / `n` / `o` / `Enter`) no longer answer a permission, question or plan prompt while you type in the composer (typing "yes, but…" used to approve). They act only while the prompt bar has keyboard focus (`Tab` from the composer, `↓` from the bottom of the chat, or a click), which is shown with a highlighted border and button; `←` / `→` + `Enter` run the highlighted button and `Esc` returns to the composer. A newly arrived prompt takes focus by itself only when the composer is empty and nothing was typed or pasted into the composer in the last 2 s (answering a prompt does not count, so chained prompts take focus one after another); otherwise it waits with a "Tab to focus" hint. Focus never carries over from one prompt to the next. Mouse clicks on the buttons work as before.
- TUI: `Ctrl` + an unbound letter no longer inserts that letter into the composer.
- **"What needs me?" (Needs-You)**: one queue of everything waiting for a human across all bots, plus, best effort, every registered mesh host (each host's reachability is shown). It lists pending permission prompts, `AskUserQuestion` questions and plan reviews, Kanban cards in review (without a reviewer bot), blocked or failing their quality gate / CI contract, paused goals and goals failed in the last 7 days, job runs failed in the last 7 days, dead letters, pending `USER.md` proposals and unread Inbox digests, sorted by urgency (blocking an agent first) and then by age.
  - Every item is actionable in place: allow / always allow / deny (with reason), answer a question, approve (optionally auto-accepting edits) or reject a plan, approve or reject a proposal, approve a Kanban card in review, reply to a blocked card (it resumes), resume a goal, or acknowledge. Acknowledged items stay hidden until they change (`needs_you_dismissals`, schema version 18, pruned after 30 days).
  - The daemon computes the queue from state it already owns with narrow, index-backed queries (new indexes on job runs, Kanban status, goal status and unread Inbox items), and pushes `needs_you_updated` (debounced) to clients that advertise the `needs_you` feature.
  - Wire protocol: `list_needs_you { include_remote }` → `needs_you`, `needs_you_act { item_id, host?, action }` → `needs_you_acted`, push `needs_you_updated` (feature-gated). `host` routes an action to the mesh peer that owns the item.
- **Mission Control**: a live overview of everything running on the daemon: active turns (bot, session, engine, origin chat/job/kanban/goal/loop/room, runtime, last tool, tool calls, context fill, queued messages), goals, loops, job runs, Kanban cards in progress and engine background tasks, with interrupt, stop and pause/resume. Wire protocol: `list_running` → `mission_control`.
- TUI: **Needs you** (`Ctrl+R`, `/needs`) and **Running** (`Ctrl+X`, `/ps`) views with badge counts in the Workspace Dock and the header, menu entries, inline actions (questions and plans open their cards and return to the queue), a reason / reply input, Mission Control auto-refresh every 2 s while visible, and demo-mode samples (including a remote host and an offline host).
- Web PWA: **Needs you** and **Running** sidebar entries with live badges, inline actions and prompt cards, and Mission Control with interrupt / stop / pause.
- CLI: `hespa needs` (`--local`, `--json`, `show`, `allow`, `always`, `deny [--reason]`, `approve [--auto-accept]`, `reject [--reason]`, `resume`, `reply`, `answer`, `ack`, `--host`; ids accept any unique prefix) and `hespa ps` (`--json`, `ps stop <session>`).
- Telegram, Discord and Slack: `/needs` lists the local queue (top 10) with one-tap buttons for actions that need no text (Discord: first 5 items), and `/needs <action> <id> [reason]` / `/needs reply <id> <message>`.

## [0.4.3] - 2026-12-09

### Added
- **Codex app-server transport**: Codex sessions run one warm `codex app-server` process (stdio JSON-RPC, verified against codex-cli 0.160.0) per session instead of one `codex exec` per turn. Codex's own prompts, tools and skills are untouched.
  - Steer-mode messages sent during a running turn go into that turn (`turn/steer`); if the turn ended in the meantime, they start a new one.
  - Interrupts use `turn/interrupt`.
  - Command, file-change and additional-permission approvals become permission cards with allow once, allow for this session (`acceptForSession`) and deny, with the command or diff as description. `item/tool/requestUserInput` becomes a question card. Prompts Codex resolves by itself (`serverRequest/resolved`) are withdrawn. MCP elicitations are declined with a notice.
  - Threads resume after a daemon restart (`thread/resume`; a missing thread starts a new one with a notice) and forked sessions start from the parent's thread (`thread/fork`).
  - Token usage (per model request, summed per turn) and the model context window feed `TurnUsage` and the context meter; `account/rateLimits/updated` feeds the rate-limit display; `turn/plan/updated` feeds the task list; reasoning summaries stream as thinking; `contextCompaction` items become the compaction marker; MCP server start failures are shown once.
  - `/mode` and `/model` changes apply from the next turn without a restart.
  - Recorded, sanitized codex-cli 0.160.0 app-server fixtures (turn, file-change approval, steer, resume) with replay tests, plus an in-process fake app-server test suite.
- `[engine.codex] transport = "app-server" | "exec"` in `config.toml` (`[engines.codex]` is accepted too). `app-server` (default) falls back to `codex exec --json` with a notice when the process cannot start or its handshake fails. `hespa doctor` shows the transport.
- Codex permission modes are passed explicitly on every turn instead of relying on `~/.codex/config.toml` defaults: `manual` → `untrusted` + `workspace-write`, `acceptEdits` → `on-request` + `workspace-write`, `auto` → `on-request` + `workspace-write` with the `auto_review` approvals reviewer, `plan` → `on-request` + `read-only`, `dontAsk` → `never` + `workspace-write`, `bypassPermissions` → `never` + `danger-full-access`. On the `exec` fallback, which cannot ask, `manual` and `acceptEdits` run with `never` inside `workspace-write` (with a notice) and `plan` stays `read-only`.
- The bot's library MCP servers are passed to Codex next to Hespa's loopback MCP server: per thread over the app-server protocol, as `-c mcp_servers.*` overrides for `exec`. Tokens and headers travel in environment variables, never in argv, and `~/.codex/config.toml` is never written.
- `codex exec fork` is used for forked sessions on the `exec` transport.
- Permission cards show the "Always allow" choice for engine `session` grants too (`hespa_proto::prompts::SESSION_SUGGESTION_TYPE`).
- `hespa send --steer` steers the message into the running turn when the engine supports it and prints whether it was steered or queued.
- Wire protocol: `user_message` events carry `steered: true` when the daemon handed the message to the running turn (omitted otherwise; additive).
- The daemon removes stale `<data_dir>/run/mcp-*.json` files that belong to no live engine process at startup and logs how many it removed.
- **ACP agents as engines** (`engine = "acp"`): any Agent Client Protocol agent can run a bot. Built-in presets `gemini` (`gemini --acp`), `agy` (`agy acp`), `opencode` (`opencode acp`) and `goose` (`goose acp`) are detected on `PATH`; any other agent works with a custom command line, arguments and environment.
  - One warm agent process per session over stdio JSON-RPC (`initialize`, `session/new`, `session/prompt` with text and images, `session/cancel`). The agent's `session/update` stream maps onto Hespa events: text and thought chunks, tool calls and updates (diffs rendered as `Edit` cards, locations, images), plans as the task list, slash commands, mode changes and context usage; `session/prompt` usage fills turn usage.
  - `session/request_permission` goes through the Hespa permission flow in every client (allow once, allow always, reject). `bypassPermissions` answers automatically, `dontAsk` rejects, `manual` asks.
  - The Hespa MCP server and the bot's library MCP servers are passed in `session/new` (stdio and, when the agent supports it, HTTP/SSE). Sessions resume with `session/resume` or `session/load` (replayed history is not shown again); if the agent cannot resume, a new session starts with a notice.
  - `/model`, `/effort` and `/mode` switch live through `session/set_model`, `session/set_mode` or the agent's `model` / `thought_level` / `mode` config options.
  - `fs/read_text_file` and `fs/write_text_file` are served inside the workspace only (not in container-sandboxed sessions); `terminal/*` is not offered.
  - Bot editor in the TUI (preset picker with ←/→ or a typed command; demo mode includes an ACP bot), the Web PWA (preset select or custom command and environment) and the CLI (`hespa bot create|update --acp-preset <name> | --acp-command "<cmd>" [--acp-env K=V]`). `hespa doctor` (text and `--json`) and the engine list show detected presets with their versions.
- Gemini and Antigravity bots run over ACP when the installed CLI supports it, with the headless adapters as fallback (`[engine] native_acp = false` keeps the old adapters).
- `bots.acp_json` column (schema version 17).

### Changed
- Native engine session ids (Codex threads, Gemini and Antigravity sessions) are stored per session in the daemon's `<data_dir>/run/` directory, independent of whether an MCP config file was written for the session, so resume works without one.
- The daemon decides whether a steer message reaches a running turn from the engine process itself (`EngineHandle::supports_mid_turn_steer`) instead of the engine kind. TUI and Web PWA show "Steered active turn" or "Queued for next turn" from the daemon's recorded outcome instead of guessing from the engine kind (so a Codex session on the `exec` fallback says "Queued for next turn"); the "Queued (engine runs per turn)" toast is gone.

### Fixed
- TUI: `Shift+Enter` inserts a newline instead of sending on terminals that support the kitty keyboard protocol (Ghostty, kitty, WezTerm, iTerm2, Alacritty, foot): the TUI now enables modifier reporting for Enter. `Option/Alt+Enter` and a trailing `\` before `Enter` also insert a newline, alongside `Ctrl+J`, so every terminal has a working chord.

### Security
- The headless Gemini adapter no longer writes the session's MCP Bearer token into the workspace `.gemini/settings.json`; the entry references `${HESPA_MCP_BEARER_TOKEN}`, which is set only in the `gemini` process environment. The file is the same for all sessions, so concurrent sessions no longer overwrite each other's token.

## [0.4.2] - 2026-12-09

### Added
- **Tool-result images**: images inside tool results (MCP screenshots, `Read` of a PNG, also inside subagents) are no longer dropped. The daemon checks the format (PNG, JPEG, GIF, WebP; no SVG) and size (10 MiB), stores them under `<data_dir>/tool-images/<session_id>/` (deleted with the session, included in `hespa backup` / `hespa restore`), registers them as deliverables and emits a new `tool_image` event with the deliverable and pixel size; the base64 payload is never persisted or broadcast. Shown as inline thumbnails on the tool or agent card in the Web PWA, as `[image: name WxH] open` rows in the TUI (click or `/image` opens the system viewer; `/image` opens the lightbox in the Web PWA), as `[image]` lines in `hespa send`, as links in Markdown/HTML exports, as ACP `resource_link` content, and sent as photos/files in Telegram, Discord and Slack replies.
- **Unified task list**: Claude Code `TodoWrite`, `TaskCreate` and `TaskUpdate` calls and Codex `todo_list` items (`item.started` / `item.updated` / `item.completed`) become one `task_list_updated` event with the complete list (`content`, `status` = `pending` / `in_progress` / `completed`, optional `active_form`). The raw tool calls are no longer shown. Rendered as one checklist per turn that updates in place (TUI, Web PWA), `[tasks n/m]` lines in `hespa send`, exports, and the ACP `plan` update.
- Permission mode `auto` (Claude Code's classifier-based mode) in the bot editor, `/mode auto` (TUI, Web PWA, chat channels) and `--permissions auto` (CLI). Codex, Gemini and Antigravity treat it like `manual`.
- Claude Code sessions are started with `--name <thread title>`, so they are recognizable in `claude --resume`.
- A system notice is shown once per session when the running Claude Code version differs from the pinned version, or, without a pin, is not one of the tested versions (2.1.336, 2.1.340).
- Recorded and sanitized Claude Code 2.1.340 fixtures for a tool-result image and `TaskCreate`/`TaskUpdate`, plus a conformance test that fails when the Claude stream parser can emit an event kind that no recorded fixture covers (with a small, documented allowlist).
- **Interactive Claude Code prompts across TUI, Web PWA, CLI, ACP and channels.** Answers go back over Claude Code's own control protocol (`can_use_tool` → `control_response`); system prompts and native tools are untouched.
  - **Question cards** for `AskUserQuestion`: pick options per question (single or multi-select) or type your own answer ("Other"). Answers reach Claude in its native format (`answers: {question: label}`, multi-select labels joined with `", "`). TUI modal with keyboard and mouse, Web card with radios/checkboxes, `hespa answer <session> 2 1,3`, an inline prompt in `hespa send`, single-question buttons in ACP editors, and option buttons plus reply-with-text in Telegram, Discord and Slack. The TUI demo mode shows a sample.
  - **Plan review cards** for `ExitPlanMode`: the rendered plan with "Approve & auto-accept edits" (switches the session to `acceptEdits`), "Approve, review edits manually" (back to `default`) and "Keep planning" with feedback. Available everywhere questions are (`hespa answer <session> --decision approve-auto|approve-manual|keep-planning --reason …`).
  - **Autonomous runs never hang on a question**: in turns no client started (scheduled jobs, Kanban and goal autopilot, session loops, War-Rooms, MCP delegation, webhooks, the `/v1` API), `AskUserQuestion` is answered right away with "No user is attached to this run. Continue with your best judgment and state the assumptions you made." and a notice is added to the session history. Plan reviews in such turns still wait for the operator.
  - **Withdrawn prompts**: when Claude withdraws a prompt (`control_cancel_request`, e.g. after an interrupt), or the turn ends, is interrupted or the engine exits, the prompt is dropped and clients retire its card (channels remove the buttons).
- Wire protocol: `answer_question` / `remote_answer_question` client frames, optional `suggestions` on `permission_request` events and pending permissions, and a `permission_cancelled` event that is only sent to clients advertising the new `interactive_prompts` hello feature. `hespa_proto::prompts` holds the shared classification and formatting helpers.
- Wire protocol: new `report_outbound_dead_letter` client frame.
- Wire protocol: `backup_databases` client frame and `databases_backed_up` server frame for consistent online database snapshots taken by the daemon.
- `hespa restore --stop-daemon` stops the running daemon before restoring and starts it again afterwards with the same binary, bind address and Claude pin (read from the running process; otherwise a start hint is printed).
- Automatic retention for Hespa-managed snapshots in `<data_dir>/backups/`: the newest 5 `pre-migrate-v*`, 5 `pre-migrate-memory-v*`, 10 `online-*` and 3 `pre-update-v*` directories are kept. User-chosen backup destinations, `auto-*` job snapshots and `undo-restore-*` points are never pruned.
- Memory predicate cardinality: multi-valued predicates (`likes`, `knows`, `uses`, `member_of`, `likes_*`, …) keep every distinct object current instead of superseding each other; `memory_remember` accepts an optional `cardinality` (`one` / `many`) that is persisted per predicate.
- `memory.db` schema versioning via `PRAGMA user_version` (current version 2, adds `memory_predicates`); existing unversioned databases are adopted in place.
- **`tool_pre` hooks in every permission mode (Claude Code)**: when an enabled `tool_pre` shell hook exists, Claude engine processes register a `PreToolUse` hook callback in the `initialize` control request and answer `hook_callback` requests, so operator hooks can allow, deny or annotate tool calls also in `bypassPermissions`. Hooks can deny with `exit 2` or `{"decision":"deny","reason":"…"}`, and return `{"decision":"allow"|"ask"}` and `{"additional_context":"…"}`. No callback is registered without such a hook. A hook that fails (spawn error, timeout, other exit code) still denies the call.
- **Hook changes apply without a manual restart**: when adding, enabling, disabling or deleting a `tool_pre` hook changes the callback registration a warm Claude process needs, that process restarts at its next idle point (idle processes right away, busy ones after the current turn; running turns are never interrupted) and the session shows a "Tool hooks changed" notice. Changed hook commands apply live.
- `fail_open` option for shell hooks (`hespa hook add-shell --fail-open`, TUI Hooks form "On hook error", Web PWA hook dialog): a failing `tool_pre` hook then lets the tool call continue (audited as `hook_error`) instead of denying it.
- **Live model and permission-mode switch (Claude Code)**: changing a bot's model or permission mode from the TUI, Web PWA, CLI or slash commands sends `set_model` / `set_permission_mode` to warm engine processes instead of restarting them, so the prompt cache stays warm. If the engine rejects the request, the idle process is restarted and resumed on the next turn; a busy one keeps its settings until it is idle.
- **Context meter**: each session tracks its engine context-window fill (from Claude `result` usage and a `get_context_usage` refresh after every turn). Shown in the TUI header, the Web PWA top bar, `hespa session list` (`ctx=…`), the `hespa send` summary line and the session JSON (`context`). Stored in `hespa.db` (schema v15).
- **Compaction marker**: Claude `compact_boundary` events become a durable `context_compacted` event, rendered as "Context compacted (manual|auto, …)" in the TUI, Web PWA, `hespa send` and Markdown/HTML exports. `/compact` and `/context` pass through to Claude Code.
- Wire protocol: new event payloads `context_usage` (ephemeral) and `context_compacted`; `Session.context`, `TurnUsage.context` and `HookAction::Shell.fail_closed` fields.


### Fixed
- The self-updater's staged-binary `--version` check retries briefly on Linux `ETXTBSY` ("Text file busy") instead of aborting the update.
- The Claude model check no longer matches by substring: family aliases (`opus`, `sonnet`, `haiku`, `fable`) match only their family, full ids must match exactly (ignoring the `claude-` prefix, snapshot dates and provider decorations such as `[1m]`, `@date` or `-v1:0`), so `opus-5` no longer passes for `opus-5-5`.
- **"Always allow" grants exactly what Claude Code suggests** for that call (for example `Bash(npm test:*)`), shown on the button, instead of switching the whole session to `acceptEdits`. When Claude offers no rule, only "Allow once" is offered. Rules Claude saves to `localSettings` persist in the workspace's `.claude/settings.local.json` as usual.
- `hespa backup` no longer copies live SQLite files: with a running daemon the daemon writes `VACUUM INTO` snapshots of `hespa.db` and `memory.db`, otherwise the CLI takes the data-directory lock and runs `VACUUM INTO` itself. Backup errors are reported instead of being ignored.
- `hespa restore` refuses to run while the daemon owns the data directory, verifies every database in the backup before replacing anything, and deletes the target's stale `-wal`/`-shm` files so old WAL frames are never replayed onto restored data. The pre-restore undo point is kept.
- Every `hespa.db` and `memory.db` migration step runs in its own transaction and rolls back on error. Before upgrading an existing database, a pre-migration backup is written to `<data_dir>/backups/pre-migrate-v<n>-<timestamp>/` (`pre-migrate-memory-v<n>-…` for `memory.db`); if that backup fails, nothing is migrated: the daemon refuses to start for `hespa.db`, and memory stays disabled (with a logged error) for `memory.db`.
- **DM pairing approvals survive restarts from every client**: the daemon now writes approved Telegram, Discord and Slack ids into the `config.toml` allowlist itself (format-preserving, rotating the 5-file backup ring), so approvals from the TUI, Web PWA or CLI all persist. `pairing_resolved` gains optional `persisted` / `persist_error` fields, shown in the TUI banner, the Web toast and `hespa pairing approve`. Pending codes keep their 1-hour TTL.
- **Durable channel outbound queue**: failed sends are retried with exponential backoff plus jitter for up to 24 hours (honoring `retry_after` on HTTP 429) instead of giving up after about a minute. Queue entries track undelivered chunks, so a retry of a long message only sends the missing parts, also after a restart. Permission prompts are retried too and dropped once the permission is resolved elsewhere (buttons of a late prompt are cleared). Messages that still fail after 24 hours are recorded in `outbound-<channel>.dead.jsonl` and reported as an "Undelivered … message" Inbox entry (TUI, Web, `hespa inbox`). Queue files from older versions still load. Applies to Telegram, Discord and Slack.
- A late cleanup of an old engine process no longer revokes the Harness-MCP token or deletes the MCP config of its replacement: tokens and config files are per engine process.
- Forked Claude Code sessions keep their context after a restart: the fork is created with `--session-id` so a later `--resume` finds it.
- Steered messages reach the engine exactly once and finish (or fail) with the turn they joined.
- A message whose engine spawn fails no longer blocks the rest of its session's queue.
- Queued messages wait until the daemon has applied its config and bound its listener before any engine starts.
- Job runs left `running` by a crashed daemon are marked failed on the next start.
- `/v1/chat/completions` on a busy session returns its own answer instead of the running turn's.
- `/v1/chat/completions` fails right away when the engine process of its turn exits or is stopped, instead of waiting for the 180 s timeout.
- WebSocket clients that fall behind get the missed persisted events from the store, plus fresh bot/session lists and update status, instead of silently losing them.

### Security
- Mesh: outbound peer connections use only the token configured for that peer (`hespa host auth`); the daemon's own `HESPA_AUTH_TOKEN` is never sent to peers. Without a per-peer token no `Authorization` header is sent and a warning is logged once per host.
- Library and Playbook fetches resolve each host once, require every address to be public (now also CGNAT `100.64.0.0/10` and IPv4-in-IPv6 forms), pin the connection to the validated addresses, bypass proxies and re-validate every redirect hop. Git skill installs pin libcurl via `http.curloptResolve` (requires git >= 2.37), refuse redirects and ignore symlinked `SKILL.md` files.
- `hespa library install` pins must be complete: the full 64-hex SHA-256 for raw `SKILL.md` URLs, or the full 40-hex commit id for Git repositories. Abbreviated pins are rejected.
- Deliverables are re-validated at use time (Web/HTTP serving and Telegram/Discord/Slack uploads): a path swapped for a symlink after registration is refused, and FIFOs/non-regular files are rejected without blocking.
- MCP `history_search`, `schedule_list` and `evolution_status` with `all_bots: true` only return other bots' data when the new `allow_cross_bot_history = true` config flag is set (default `false`), and never for tainted sessions.
- New `[network] fetch_via_proxy` opt-in (default `false`) routes library and Playbook fetches through the system HTTP(S) proxy; DNS pinning does not apply then, but hosts and redirect hops are still validated.
- Per-session MCP config files and `auth.token` are created `0o600` before any content is written and atomically renamed into place; `<data_dir>/run/` and `<data_dir>` are restricted to the owner (`0o700`).
- The `ntfy` topic URL is redacted in logs and `hespa config`; outbound webhook errors no longer include the webhook URL.
- CLI: `hespa library install <URL>` and `hespa hook add-webhook --url` shared an argument id with the global `--url` (daemon WebSocket URL), so the skill/webhook URL replaced the daemon address (both commands failed, and the daemon token could be offered to that URL). The install argument now has its own id, and the webhook flag is renamed to `--webhook-url`.
- Quality gates, job `pre_check_cmd`s, `.hespa.toml` `worktree_setup` and Evolution `eval_cmd`s of a sandboxed bot run in a one-shot container with the bot's sandbox image, hardening flags, workspace mount and network policy instead of on the host; a missing container runtime fails closed.
- Gates and `worktree_setup` written by an agent (MCP `kanban_create` `quality_gate_cmd`, `.hespa.toml` `default_gates` / `worktree_setup`) no longer run on the host for untrusted-tainted sessions of non-sandboxed bots outside `bypassPermissions`; the goal is paused and its Kanban task blocked with an explicit reason. Agent-written job `pre_check_cmd`s are refused in every mode once their authoring session is tainted. Operator-set commands keep working. Existing gates of untrusted tasks and tainted sessions are treated as agent-written (schema v14).
- Engine CLIs, the `docker`/`podman` CLI and daemon-run shell commands inherit only an allowlist of environment variables, so `HESPA_AUTH_TOKEN`, the GitHub webhook secret and chat-bridge tokens never reach agents. New `[engine] env_passthrough` config option for extra variables.

## [0.4.1] - 2026-12-09

### Added
- **Automatic self-updates (on by default, opt-out)**: the daemon checks GitHub Releases 2–10 minutes after start and every 12 hours, verifies the minisign signature of `SHA256SUMS.txt` and the archive SHA-256, stages only the `hespa` binary, and applies it once no turn, permission prompt, job, loop, or Kanban dispatch is running, after a `pre-update-v<version>` database backup. The daemon re-execs in place; `hespa.prev` is kept and restored automatically if the new version fails to start three times.
- `hespa update` (`--check`, `--rollback`, `--yes`, `--json`), an update line in `hespa doctor`, the `[update]` config section (`auto`, `check`, `repo`, `api_base_url` for mirrors), and the `HESPA_DISABLE_AUTOUPDATE` / `HESPA_DISABLE_UPDATE_CHECK` / `HESPA_UPDATE_API_URL` environment variables.
- TUI and Web PWA: update badge/pill, Updates dialog (`/update`, command menu / palette) with an automatic-updates toggle and release notes, a one-time "What's new" notice, and version-mismatch / reload notices.
- **Subagents and background tasks**: Claude Code subagent steps render as nested agent cards; background shells, monitors and backgrounded agents get start/finish rows; a live indicator (TUI status bar + sidebar, Web composer chip) and `/tasks` list running and recently finished tasks. Engine-initiated turns (e.g. after a background task finishes) mark the session running/idle correctly, and tasks still running when an engine process ends are closed as `lost`.
- **Queue/steer toggle**: TUI and Web pill plus `/queue` and `/steer` to choose whether a message waits for the next turn or steers the running one, with running-turn feedback.
- **Sidebar**: smart thread sorting, collapsible Kanban/Archive groups and one-click lifecycle actions.
- Wire protocol: `check_for_update`, `apply_update`, `set_auto_update`, `ack_update_notes` client frames and the `update_status` server frame; `hello` gains an optional `features` list and `update_status` is only pushed to clients advertising `"update_status"`. New event payloads `subagent_activity`, `task_started`, `task_progress`, `task_finished`, and `background_tasks_changed.tasks`.
- Release workflow signs `SHA256SUMS.txt` with minisign (`SHA256SUMS.txt.minisig`), uses the matching `CHANGELOG.md` section as release notes, and ships prebuilt `aarch64-unknown-linux-gnu` binaries; `install.sh` supports Linux ARM64, restarts a running daemon or service after upgrading, and verifies the signature when `minisign` is installed.
- `make release-patch` / `make release-minor` / `make release-tag` release helpers (small PATCH releases by default).

### Changed
- `cargo install`, Homebrew, read-only, and source-checkout installs never replace their own binary; they report new releases together with the command to run.
- Playbooks, Evolution and War-Rooms are labeled **Experimental** across TUI, Web and CLI; memory, user-core and skill proposal docs match the `auto_confirm_*` defaults.

### Fixed
- `/rewind` snapshots the working tree to `refs/hespa/rewind-backups/*` before resetting and refuses to continue if the snapshot fails; a failed Web PWA send keeps the composer draft.
- A resumed Claude Code process no longer ends the user's turn with an empty result after reporting tasks from the previous process.
- Engine spawns retry briefly on `ETXTBSY` (text file busy) instead of failing the turn.

### Security
- Untrusted taint (webhooks, GitHub issues/PRs, CI events) is persisted and sticky per session; tainted sessions may only call an explicit allowlist of read-only or self-scoped MCP tools, child threads inherit the taint, and untrusted webhook jobs never run in Main.
- Sandbox escapes closed: daemon-side `git` runs hardened (no hooks, fsmonitor, external diff, pager or editor), MCP refuses backup jobs, `bot_create` from a sandboxed bot inherits its sandbox and may only use a new or nested workspace, and unknown sandbox modes fail closed.
- The GitHub autopilot only reacts to OWNER/MEMBER/COLLABORATOR authors, trigger labels applied by someone other than the issue author, and non-fork CI runs; duplicate `X-GitHub-Delivery` ids are dropped.
- Telegram, Discord and Slack accept an `allowed_user_ids` allowlist so only listed people can drive a bot or answer permission buttons in shared chats.
- Kanban: a coder can no longer mark its own reviewed or quality-gated task Done; goal-mode completion checks the CI contract first.
- RustSec advisories patched and a `cargo-deny` supply-chain gate added to CI.

## [0.4.0] - 2026-12-07

### Added
- **Fail-Closed Container Sandboxing (`docker` / `podman`)**:
  - Per-bot `SandboxMode` (`off`, `docker`, `podman`), optional container image override, and `--network none` toggle across CLI (`hespa bot sandbox`), TUI (`EditBot` + header badge + `/sandbox`), and Web PWA (`EditBot` + monochrome badge).
  - Hardened container flags (`--rm -i --cap-drop ALL --security-opt no-new-privileges --pids-limit 256 --memory 4g`), workspace bind mount, `:ro` MCP config mount, scoped env forwarding, and strict fail-closed error when the container binary is missing.
- **Interoperability Surfaces (OpenAI `/v1/*` API & Editor ACP)**:
  - Daemon Bearer + `Origin`-protected `GET /v1/models`, `POST /v1/chat/completions` (JSON + SSE streaming), and `POST /v1/runs` with `Idempotency-Key` deduplication backed by untouched CLI bots.
  - Native stdio JSON-RPC 2.0 **Agent Client Protocol** server (`hespa acp [--bot <name>]`) streaming `agent_message_chunk`, `agent_thought_chunk`, `tool_call`, `tool_call_update`, and `session/request_permission` handoffs to Zed, JetBrains, and Neovim.
- **Slack Socket Mode, DM Pairing UX, Outbound Queue & Burst Debounce**:
  - First-class Slack Socket Mode bridge (`apps.connections.open`, envelope acks, `message` & `app_mention` routing, thread replies, Block Kit permission buttons with `chat.update` button clearing, HTTP 429 retries, deliverable uploads, and full slash commands).
  - Fail-closed 8-char TTL DM pairing codes across Telegram, Discord, and Slack (`hespa pairing {list, approve, reject}`, TUI/Web Inbox approval, live runtime allowlist update + `config.toml` persistence).
  - Disk-backed JSONL `OutboundQueue` (`<data_dir>/outbound-<channel>.jsonl`) with exponential backoff retries across restarts and `CollectDebouncer` (`collect_debounce_ms`) merging rapid chat bursts.
- **Portable `agentskills.io` Library Curation & Inbox `skill_propose`**:
  - Cross-engine managed skill sync (`.claude/skills/`, `.agents/skills/`, `.gemini/skills/`), YAML frontmatter `requires.{bins,env,os}` eligibility gating, SSRF-validated SHA-pinned skill installation (`hespa library install`), deterministic pin/archive curation (`hespa library curate`), and Inbox-gated MCP `skill_propose`.
- **Kanban Remote CI Contracts, Per-Job Scratchpads & Gemini Loopback MCP Parity**:
  - `hespa kanban contract <task-id> <owner/repo|clear>` gating completion on passing GitHub branch-protection CI checks via `gh`.
  - Per-job persistent 64 KiB private scratchpads (`hespa job scratch`, TUI/Web editor, MCP `job_scratch_read`/`job_scratch_write`, `<job_scratch>` dispatch context).
  - Non-destructive `.gemini/settings.json` loopback MCP injection for Gemini CLI, Claude pre-resume transcript check, and `system/init` MCP connection warnings.
- **Operational Resilience (`onboard`, `backup`/`restore`, `secret_cmd`, Config Ring & Mesh Auth)**:
  - Interactive `hespa onboard` first-run wizard, `hespa backup` / `hespa restore` (directory or `.tar.gz` with automatic pre-restore undo points), atomic SQLite online `VACUUM INTO` backup + macOS `PRAGMA checkpoint_fullfsync = ON`.
  - 5-file rolling config backup ring (`config.toml.bak.1..5`) + `config.toml.last-good`, argv-safe external secret helper (`secret_cmd` for `op`/`bws`/`pass` `secret:<ref>` values), and per-host Tailscale mesh Bearer auth (`hespa host auth`).
- **Native Multi-Media AI Playbooks (`hespa playbook`)**: Domain knowledge bases supporting YouTube/video, podcasts/audio, web articles, RSS, PDFs, DOCX, EPUB, images, codebases, and past sessions (`session:<uuid>`), with chapter-level SQLite FTS5 BM25 search, synthesis (`PLAYBOOK.md` + emergent topic guides), grounded consulting, batch queues, generic OpenAI-compatible LLM support (Ollama, oMLX, LM Studio, vLLM, llama.cpp, or cloud APIs), and Hespa bot fallback.
- **Coding Autopilot & Cross-Engine Review**:
  - `hespa epic --bot <architect> --coder <bot> --reviewer <bot>` DAG planner decomposing feature specs into parallel Kanban tasks.
  - Per-task `--reviewer` cross-engine review on isolated Git worktree diffs (comparing against base branch + uncommitted changes), file-by-file diff inspection, inline review comments, and one-click PR creation (`gh`).
  - Repository-level `.hespa.toml` configuration for workspace setup, quality gates, and review defaults.
  - Fail-closed GitHub webhook endpoint (`POST /hooks/github`) with `HESPA_GITHUB_WEBHOOK_SECRET` verification, repo matching, issue deduplication, and untrusted-turn isolation.
- **Redesigned 60 FPS Custom TUI & Embedded Web PWA**:
  - Linear/Vercel Neutral Dark + Light themes and custom TOML themes.
  - Collapsible Sidebar Workspace Dock, 4-phase startup intro animation (skippable via `--no-intro` / `HESPA_NO_INTRO` / `REDUCED_MOTION`), full-canvas views (Kanban, DiffView, Playbooks, Memory, Rooms, Knowledge, Inbox, Jobs, Hooks, Audit, Library, Hosts), full mouse wheel & click support, and code-block copy buttons.
  - Static React + TypeScript + Vite + Tailwind CSS v4 + shadcn/ui Web PWA embedded directly into the single `hespa` binary.
- **CLI Ergonomics & Full Parity**:
  - `hespa session {list, create, fork, interrupt}` for discovering and managing session UUIDs.
  - `hespa bot update <name>` and `--base-url` on `hespa bot create`.
  - `hespa inbox {list, approve, reject, read}` (standardizing user-facing Inbox terminology).
  - Global `--url` and `--json` flags across CLI commands, plus unified bare `hespa` / `hespa tui` launcher with `--demo`, `--no-intro`, and automatic local daemon startup.
  - `hespa send --session <id> --auto-approve` with interactive permission prompts and canonicalized attachment validation.
- **Telegram & Discord Channel Hardening**:
  - Discord interactive ActionRow permission buttons (`Allow`, `Allow Session`, `Deny`) with `INTERACTION_CREATE` handling and automatic button removal on resolution.
  - Discord Gateway `OP_RESUME` (`op: 6`) session resumption and fatal close-code detection (`4004`, `4010`–`4014`).
  - HTTP 429 `retry_after` retry loops (up to 4 attempts, capped at 60s) on both Telegram and Discord APIs.
  - Missed-reply delivery on WebSocket `Replay`, `/stop` / `/cancel` turn interrupts, typing indicators, code-fence-aware message chunking, `ServerFrame::Error` surfacing, and Telegram SVG / >10 MiB photo fallback to `sendDocument`.
- **Daemon & Memory Security Hardening**:
  - Auto-generated 256-bit `0o600` daemon auth token (`<data_dir>/auth.token` / `HESPA_AUTH_TOKEN`) and CSWSH `Origin` validation on `/ws`, `/deliverables/{id}`, and `/mcp`.
  - Workspace-jailed deliverable scanning and expanded sensitive-path blocklist.
  - Graceful `SIGTERM` + `SIGINT` daemon shutdown and modern macOS `launchctl bootstrap`/`bootout` + Linux `systemd --user` PATH forwarding.
  - Bi-temporal ACT-R memory decay, scope-safe invalidation, word-boundary lexical scoring, and batched access-log queries.
- **CI & Release Automation**: Added frontend typecheck/build/asset-freshness CI job and cross-platform tagged release workflow with SHA256 checksums.

### Fixed
- `hespa job toggle <id> --enabled false` now sets `enabled = false` properly via `ArgAction::Set`.
- `hespa send --attach` validates file existence and canonicalizes relative paths before sending to the daemon.
- Read-only CLI commands (`doctor`, `config`, `tui --demo`) no longer create `~/.config/hespa/config.toml` as a side effect, and config resolution honors `HESPA_CONFIG` and `XDG_CONFIG_HOME`.
- `hespa kanban show` formats workspace modes cleanly instead of raw `Debug` output.
- Wildcard bind addresses (`0.0.0.0`, `[::]`) normalize cleanly to loopback (`127.0.0.1`, `[::1]`) for internal bridge, MCP, and local TUI connections.
