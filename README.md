<p align="center">
  <picture>
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/hespa-logo-light.png">
    <img src="docs/assets/hespa-logo-dark.gif" alt="Hespa: an Irukandji box jellyfish drawn in terminal block characters next to the HESPA wordmark. Tagline: autonomous agents, while you sleep." width="840">
  </picture>
</p>

# Hespa

**Hespa** is an open-source Rust agent harness that runs official agent CLIs (**Claude Code**, **Codex CLI**, **Gemini CLI**, and optional **Antigravity CLI**) **completely untouched**. Each engine's native system prompt, native tools (`Bash`, `Read`, `Edit`, `WebSearch`, `Agent`, etc.), skills, `CLAUDE.md`, auto-memory, hooks, and compaction remain intact.

Hespa adds everything *between* sessions: multiple equal bots (with optional fail-closed **Docker/Podman container sandboxing**), Main + isolated sub-threads (with Git worktree diff/merge, file-by-file code review, PR opening, and `/rewind`), **Coding Autopilot** (`hespa epic` DAG planner, `--reviewer` cross-engine review, **Kanban CI completion contracts**, `.hespa.toml`, and fail-closed `POST /hooks/github`), **Native Multi-Media AI Playbooks** (`hespa playbook`, experimental), portable **`agentskills.io` skill library curation** (with Inbox-recorded `skill_propose`), bi-temporal ACT-R cognitive memory, Ralph-loop **Goals** (`/goal` + Shell Quality Gates), recurring **Session Loops** (`/loop`), per-job **64 KiB scratchpads**, inline **`@`-Context References**, power session commands (`/btw`, `/bg`, `/handoff`, `/save`), **Deliverable Mode** artifacts, **Event-Hooks & signed Outbound Webhooks**, multi-bot War-Rooms (experimental), a loopback Harness-MCP server (for Claude Code, Codex, Gemini, and Antigravity CLIs), an **OpenAI-compatible HTTP API (`/v1/*`)**, a native **Editor ACP server (`hespa acp`)** for Zed/JetBrains/Neovim, a single-owner SQLite + FTS5 store with `hespa backup`/`restore`, `hespa onboard` wizard, external `secret_cmd` hydration + 5-file config backup ring, native push notifications (`launchd`/`systemd` + desktop + `ntfy`), **Telegram, Discord, and Slack Socket Mode bridges** (with interactive permission buttons, DM pairing codes, burst debounce, and durable outbound retry queues), live Tailscale remote session streaming with Bearer auth, an embedded React/TypeScript Web PWA (`/`), and a 60 FPS custom Ratatui TUI with a collapsible Sidebar Workspace Dock.

> **Core rule:** Hespa works *around* the CLI, never *inside* it. The CLI owns everything inside a session; Hespa owns everything between sessions.

---

## Why Hespa?

| Capability | Hespa | Typical Agent Wrappers |
|---|---|---|
| **Agent CLIs** | **Completely untouched** (`claude`, `codex`, `gemini`, `agy` subprocesses); native prompts, tools, skills, `CLAUDE.md`, hooks, and compaction stay intact | Replace prompts, disable native tools/hooks, or re-implement the agent loop |
| **Credentials & Auth** | **Zero token or keychain extraction.** Uses official `claude auth login` or explicit per-bot API-key / custom-endpoint env vars | Scrape `~/.claude` or OS keychains, or spoof client headers |
| **Distribution** | **Single static Rust binary** (`hespa` = daemon + 60 FPS TUI + embedded Web PWA + OpenAI `/v1/*` API + Editor ACP server + Telegram/Discord/Slack bridges + CLI + OS service installer) | Split multi-runtime JS/Python/Electron stacks |
| **Coding Autopilot** | **Epic DAG Planner** (`hespa epic`), isolated Git worktrees bootstrapped via `.hespa.toml`, shell quality gates, **GitHub CI completion contracts** (`hespa kanban contract`), **cross-engine `--reviewer`**, file-by-file diff review, PR creation, and fail-closed `/hooks/github` | Manual prompt babysitting with no worktree isolation or cross-engine verification |
| **Multi-Media Playbooks** | **Domain AI Playbooks** (`hespa playbook`) ingesting videos, podcasts, web articles, RSS, PDFs, DOCX, EPUB, images, codebases, and sessions with chapter-level SQLite FTS5 search, synthesis, and OpenAI-compatible local/cloud LLM support | Flat unstructured notes or vendor-locked RAG services |
| **Memory & History** | **Single-owner SQLite + FTS5** (`hespa.db`) plus **bi-temporal ACT-R cognitive memory** (`memory.db`) with explicit pull-based recall, provenance, decay, and untrusted-turn write-blocking | Multi-writer corruption risks or blind prompt injection |
| **Security** | **Fail-closed Docker/Podman sandboxing** (`--cap-drop ALL`, `no-new-privileges`, `--network none`), **256-bit `0o600` daemon auth token** + **CSWSH `Origin` validation**, `secret_cmd` external secret hydration, SHA-pinned `agentskills.io` skills + Inbox-recorded `skill_propose`, workspace-jailed deliverables, `tool_pre` guard hooks that also apply in `bypassPermissions` | Unauthenticated localhost WebSockets, regex approval theater, or silent credential leaks |
| **Interoperability & Mobile** | **OpenAI `/v1/*` API**, **Editor ACP (`hespa acp`)** for Zed/JetBrains/Neovim, **Tailscale mesh with Bearer auth**, embedded **Web PWA (`/`)**, **Telegram + Discord + Slack Socket Mode** (Block Kit/inline permissions, 8-char DM pairing codes, durable outbound retry queues), and **`ntfy` / OS push** | Mandatory vendor cloud relays or proprietary single-UI lock-in |

Every bot is a normal workspace directory on disk. You can run `cd ~/hespa/bots/<name> && claude` directly at any time without Hespa running.

---

## Architecture

```text
  ┌───────────────────────────┐   WebSocket v5 (/ws)   ┌──────────────────────────────────────────┐
  │  60 FPS Ratatui TUI / CLI │ ◀── Bearer + Origin ─▶ │  Single-Owner Hespa Daemon               │
  │  Embedded Web PWA (/)     │      local/Tailscale   │  ├─ SQLite + FTS5 (`hespa.db`, WAL)      │
  │  Telegram / Discord       │                        │  ├─ ACT-R Cognitive Memory (`memory.db`) │
  └───────────────────────────┘                        │  ├─ Multi-Media AI Playbooks (FTS5)      │
                                                       │  ├─ Coding Autopilot & `.hespa.toml`     │
  GitHub / Jobs ───── POST /hooks/github & /{id} ────▶ │  ├─ Goals (`/goal`), Loops (`/loop`)     │
  Signed Events ───── Outbound Hooks / Shell ◀──────── │  ├─ Multi-Agent Kanban & Worktrees       │
  Remote Peers ◀───── Tailscale Mesh Streaming ──────▶ │  ├─ `@`-ContextRef Expander & Export     │
  OS / Phone Push ◀── Notification Center / ntfy ────  │  ├─ Deliverable Registry (`/deliverables`)│
                                                       │  ├─ Scheduler, Audit Trail, War-Rooms    │
                                                       │  └─ Loopback Harness-MCP (`/mcp`)        │
                                                       │       ▲                    │             │
                                                       │       │ HTTP JSON-RPC      │ stream-json │
                                                       │       │ per-session Bearer │ + stdio     │
                                                       └───────┼────────────────────┼─────────────┘
                                                               │                    ▼
                                                       ┌──────────────────────────────────────────┐
                                                       │  Untouched CLI (`claude`/`codex`/`gemini`/`agy`)│
                                                       │  Native prompt, tools, skills, hooks,    │
                                                       │  CLAUDE.md, auto-memory, compaction      │
                                                       └──────────────────────────────────────────┘
```

### Core Capabilities

- **Native Multi-Media AI Playbooks (`hespa playbook`, experimental)**: Build curated domain knowledge bases under `<data_dir>/playbooks/<slug>/` from YouTube/videos, podcasts/audio, web articles, RSS feeds, PDFs, DOCX, EPUB, images, local codebases, or past sessions (`session:<uuid>`). Supports chapter-level SQLite FTS5 BM25 search, synthesis into `PLAYBOOK.md` and emergent topic guides, grounded Q&A (`consult`), batch queues (`queue.txt`), optional auto-detected media tools (`yt-dlp`, `ffmpeg`, `pdftotext`, `pdftoppm`, `unzip`; audio and video go through the shared `[voice]` transcriber), and either a generic OpenAI-compatible LLM endpoint (Ollama, oMLX, LM Studio, vLLM, llama.cpp, cloud APIs) or Hespa bot fallback.
- **Event triggers (`feed_watch`, `calendar_watch`)**: Routines that wake a bot when something happens outside Hespa. `feed_watch` polls an RSS/Atom feed with conditional requests (`ETag` / `Last-Modified`), records the existing items on the first poll and then hands only new items to the bot, batched in one run or one run per item (`<url> [every=30m] [mode=batch|per_item] [max=10]`). `calendar_watch` reads an iCalendar URL (`https`, `webcal`) or a local `.ics` file and sends reminders shortly before events (`mode=reminder`, `lead=60m`) or a briefing of the coming `window` whenever it changes (`mode=briefing`); recurring events are expanded with a common RRULE subset (daily/weekly/monthly/yearly with `INTERVAL`, `COUNT`, `UNTIL`, `BYDAY`, `BYMONTHDAY`, plus `EXDATE` and moved instances). Polls cost zero tokens when nothing is new, `pre_check_cmd` still gates the wake-up, fetched content is framed as untrusted data and taints the run like a webhook, and with the `reminder` action the list is delivered as plain text without an LLM. Available in the TUI (incl. demo), Web PWA, `hespa job create --kind feed-watch|calendar-watch` and MCP `schedule_create`.
- **Knowledge vault (`[knowledge] vault_path`)**: Point Hespa at a folder of Markdown notes, for example an Obsidian vault. Bots search and read it through `knowledge_search`, `knowledge_list` and `knowledge_read` next to the curated `shared/KNOWLEDGE/` docs; the TUI and Web knowledge views and `hespa knowledge list|search|show` show the notes as `vault:<path>` (read-only). Hespa never writes to the vault; hidden folders (`.obsidian`, `.git`, `.trash`) and symlinks are skipped, and reads cannot leave the vault. Sessions that ingested untrusted content (webhooks, feeds, calendars) only see the shared docs unless `vault_untrusted_access = true`.
- **Experimental features**: AI Playbooks, Evolution (`hespa evolve`, `/evolve`) and War-Rooms (`hespa room`, `/room`) ship and work today, but they are marked *experimental* in the TUI, Web PWA and CLI help. Their behavior, on-disk layout and MCP tools may still change between releases.
- **Coding Autopilot (`hespa epic`, `--reviewer`, `.hespa.toml`, `/hooks/github`)**:
  - Decompose high-level specs into parallel Kanban DAGs with `hespa epic --bot <architect> --coder <coder> --reviewer <reviewer>`.
  - Run each task in an isolated Git worktree automatically bootstrapped via `.hespa.toml` (`worktree_symlinks`, `worktree_setup`, `default_gates`, `max_concurrency`, `reviewer_bot`, `playbooks`).
  - Verify code with shell quality gates and automatic cross-engine review (`--reviewer`, e.g. Claude coding + Codex reviewing), inspect file-by-file diffs with inline comments in the TUI/Web PWA, open GitHub PRs via `gh`, and trigger Issue-to-PR workflows via `POST /hooks/github` (fail-closed behind `HESPA_GITHUB_WEBHOOK_SECRET`).
  - **Overnight autopilot (ship pipeline)**: hand over an epic in the evening, find reviewed, green, mergeable pull requests in the morning. See [Overnight Autopilot](#overnight-autopilot-ship-pipeline).
- **Hub (`@bot@host`)**: Talk to bots on your other Hespa hosts from anywhere. Write `@coder@mini run the benchmarks` in Telegram, Discord or Slack, the TUI or Web composer, or use `hespa hub send` / `/hub`; the hub hands the message to the peer's bot over the mesh, tracks it by correlation ID and delivers the reply back to the chat, the Inbox or ntfy it came from. The Hub view (`/hub` and the command palette in the TUI and Web PWA, `hespa hub` in the CLI) shows peers with reachability and bots, open and finished requests, the peers' unread Inbox items and which host runs each channel bridge. Peers authenticate with **peer tokens** (`hpt1.…`, only a SHA-256 is stored) limited to `read` (bots, sessions, Needs-You, Inbox, bridge claims) and `message` (`@bot@host` to Main sessions); shell, permission answers, auto-approve and configuration are never grantable, and a revoked token closes its connections within seconds. **Bridge ownership**: when several hosts are configured with the same Telegram, Discord or Slack bot token, exactly one runs it and the others stand by (no Telegram `409 Conflict`), taking over when the owner goes away.
- **"What needs me?" (Needs-You) & Mission Control**: One queue of everything waiting for a human across all bots and, best effort, all registered mesh hosts (with per-host reachability): pending permission prompts, `AskUserQuestion` questions and plan reviews, Kanban cards blocked, in review or failing their quality gate / CI contract, paused or recently failed goals, failed job runs, dead letters, `USER.md` proposals, unread Inbox digests, and unattended runs the autopilot stopped (**Stalled** after repeated turn-watchdog stalls, **Restart loop** after `max_restart_resumes` consecutive restart resumes; one item per run instead of separate card / goal / Inbox entries). Items are sorted by urgency (blocking an agent first) and age, and are answered in place: allow / always / deny, answer a question, approve or reject a plan or proposal, reply to a card, resume a goal, or acknowledge (an acknowledged item comes back only when it changes). The daemon computes the queue from state it already owns (no extra copies, index-backed queries) and pushes changes to clients that advertise the `needs_you` feature. Mission Control lists everything running right now (active turns with bot, engine, origin, runtime, last tool, tool calls, context fill and queued messages; goals; loops; job runs; Kanban cards in progress; engine background tasks; runs waiting for a rate-limit reset as "waiting until HH:MM"; Kanban cards awaiting CI with PR link, CI round and last check state) with interrupt / stop / pause, and resume now / cancel for waiting runs (cancelling blocks the card, pauses the goal or fails the job run). Available as `Ctrl+R` / `/needs` and `Ctrl+X` / `/ps` in the TUI (badges in the Workspace Dock), the **Needs you** and **Running** sidebar entries in the Web PWA, `hespa needs` / `hespa ps` (`--json`) and `/needs` in Telegram, Discord and Slack.
- **Goals (`/goal` Ralph-Loop + Shell Quality Gates) & Session Loops (`/loop`)**: Attach persistent acceptance contracts (`verify:`, `constraints:`, `boundaries:`, `stop when:`) and shell quality gates that re-prompt on failure up to `max_turns`, or schedule recurring fixed/adaptive-backoff session loops that stop cleanly on `LOOP_COMPLETE` or `max_ticks`.
- **60 FPS Custom TUI & Embedded Web PWA**:
  - **TUI**: Linear/Vercel Neutral Dark (default) + Light toggle + custom TOML themes, collapsible Sidebar Workspace Dock, procedural jellyfish logo intro that adapts to terminal size, color depth and light/dark theme (`--no-intro` / `HESPA_NO_INTRO` / `REDUCED_MOTION`), full-canvas views (Kanban, DiffView, Playbooks, Memory, Rooms, Knowledge, Inbox, Jobs, Hooks, Audit, Library, Hosts), mouse wheel/click navigation, and one-click code-block copy.
  - **Web PWA**: Built with React + TypeScript + Vite + Tailwind CSS v4 + shadcn/ui in `crates/hespa-web/frontend/` and embedded statically into the single `hespa` binary (`/`).
- **Inline `@`-Context References & Power Commands**: `@file:path[:start-end]`, `@folder:path`, `@diff`, `@staged`, `@git:N` with live autocomplete, plus `/btw`, `/bg`, `/handoff telegram|discord|slack`, and `/save [md|json|html]` with automatic secret redaction.
- **Spoken replies (`/voice on|off`)**: Per chat, Telegram, Discord and Slack also receive the answer as audio (Telegram as a voice note). Speech comes from an OpenAI-compatible `/v1/audio/speech` endpoint, `piper`, macOS `say` or `espeak-ng`, whichever is available; `ffmpeg` converts it to Opus. Long replies are spoken as an excerpt, a model-written summary or not at all (`[voice.speak] long_reply`). Try it locally with `hespa speak "hello"`.
- **One person, many chats (`hespa identity link telegram:123 slack:U0123`)**: Linked identities share the routed session, replies go to the chat that was used last, and `/handoff telegram|discord|slack` moves a session to a chat that then continues it. Also in the TUI (`/identity`) and the Web PWA (command palette, `/identity`).
- **Telegram formatting**: Agent Markdown renders as Telegram HTML (code blocks, bold, links, lists) with a plain-text fallback; replies carry the quoted message and shared locations arrive as text.
- **Voice transcription (`[voice]`)**: One shared module transcribes Telegram voice notes and audio (Opus/OGG included), Discord voice messages and audio attachments, Slack audio files, audio attached in the TUI (`/attach`), Web PWA and CLI composers, Playbook audio/video ingest, and `hespa transcribe <file>`. Backends are auto-detected: local whisper.cpp (`whisper-cli`, with `ffmpeg` converting to 16 kHz mono WAV and `-l auto` language detection; the ggml model comes from `[voice] model`, `$HESPA_WHISPER_MODEL` or `<data_dir>/models/ggml-*.bin`), any OpenAI-compatible `/v1/audio/transcriptions` endpoint (`base_url`, `model`, optional `api_key_env`; OpenAI, Groq, LocalAI, speaches, whisper.cpp `whisper-server`), a custom command, or the Python `whisper` CLI. If one fails the next is tried; with none installed, chats get a short setup hint and the file is forwarded as is. Chats see `Heard: …` before the bot answers (`echo_transcript`). `hespa doctor` shows which backend is ready. Slack needs the `files:read` scope.
- **Deliverable Mode**: Auto-detects generated local artifacts inside the bot's workspace jail, serves them via authenticated `GET /deliverables/{id}`, renders clickable chips in the TUI/Web PWA, and uploads them natively to Telegram, Discord, and Slack.
- **Faithful engine rendering**: Claude Code and Codex sessions show subagents nested under their `Agent` cards, the engine checklist (Claude Code `TodoWrite` / `TaskCreate` / `TaskUpdate`, Codex `todo_list`) as one task list that updates in place, and images returned by tools (MCP screenshots, `Read` of a PNG) as inline thumbnails (Web PWA), `[image: name WxH] open` rows plus `/image` (TUI), links in `hespa send` and exports, and photo/file uploads in Telegram, Discord and Slack replies. Tool images are stored under `<data_dir>/tool-images/<session_id>/` (PNG, JPEG, GIF or WebP, at most 10 MiB each), included in `hespa backup` / `hespa restore`, and removed with their session. Claude Code sessions are labeled with the thread title (`--name`), so they are recognizable in `claude --resume`; a notice is shown once when the running Claude Code version is outside the pinned or tested set.
- **Telegram, Discord & Slack Socket Mode Bridges**: Strict fail-closed allowlists with **8-char DM pairing codes** (approve via `hespa pairing approve <channel> <CODE>`, the TUI or the Web PWA; the daemon saves approvals to the `config.toml` allowlist), interactive permission buttons on **all three** platforms (Telegram inline keyboards, Discord ActionRow buttons, Slack Block Kit `block_actions` with automatic `chat.update` button clearing), Claude question cards (option buttons or reply with text) and plan reviews (approve / keep planning with feedback), **durable disk-backed outbound retry queues** (`outbound-<channel>.jsonl`; 24 h backoff with jitter, chunk-level resume, dead letters surfaced in the Inbox), burst **`collect_debounce_ms` coalescing**, HTTP 429 `retry_after` retries, missed-reply delivery on reconnect replay, `/stop` / `/cancel` turn interrupts, `/needs` (the local "What needs me?" queue with one-tap Allow / Always / Deny / Approve / Reject / Resume / Ack buttons, plus `/needs <action> <id> [reason]` and `/needs reply <id> <message>`), code-fence-safe chunking, and Inbox push notifications.
- **Matrix, Signal & Email channels**: Three more bridges on a shared chat core with the same allowlists, pairing, `[[routes]]`, Inbox pushes, `deliver_to` targets (`matrix:<room>`, `signal:<number|group.id>`, `email:<address>`), durable retry queue and voice-note transcription. **Matrix** speaks the plain Client-Server API (`/sync` long-poll, access token or password login, no SDK) and also reaches WhatsApp, Signal or Telegram contacts through mautrix bridges; end-to-end encrypted rooms are not supported. **Signal** drives an auto-detected [`signal-cli`](https://github.com/AsamK/signal-cli) in JSON-RPC mode (`jsonRpc` over stdio, or an existing `signal-cli daemon --http`). **Email** watches an IMAP mailbox with IDLE (polling as fallback) and answers over SMTP with proper `In-Reply-To` / `References` headers, one thread per mail conversation; mail is always untrusted (tainted thread, never Main, no pairing, no remote control). Replies on Telegram, Matrix and Signal quote the user's message in group chats (and in direct chats when newer messages arrived meanwhile). `hespa channels`, TUI `/channels` and the Web "Channels" dialog show every channel's state, account, allowlist size, routes, pending outbound messages and last inbound message; `hespa doctor` lists them too.
- **Fail-Closed Per-Bot Container Sandbox (`docker` / `podman`)**: Wrap any bot's engine CLI subprocess (`claude`, `codex`, `gemini`, `agy`) in a hardened ephemeral container (`--cap-drop ALL`, `--security-opt no-new-privileges`, `--pids-limit 256`, `--memory 4g`, workspace bind-mount, optional `--network none`). Fails closed if the container runtime is unavailable—never silently falls back to host execution.
- **ACP agents as engines (`--engine acp`)**: Any [Agent Client Protocol](https://agentclientprotocol.com) agent can run a bot, e.g. Gemini CLI (`gemini --acp`), Antigravity CLI (`agy acp`), opencode (`opencode acp`) or Goose (`goose acp`). Built-in presets are detected on `PATH` and listed in `hespa doctor`, the TUI and the Web PWA bot editors; any other agent works with a custom command line. Hespa keeps one warm agent process per session over stdio JSON-RPC and maps the agent's `session/update` stream (text, thoughts, tool calls with diffs and locations, plans, slash commands, modes, usage) onto Hespa events. Permission requests go through the regular Hespa flow (allow once / always / reject; `bypassPermissions` answers them automatically, `manual` asks). The Hespa MCP server and the bot's library MCP servers are passed in `session/new`, sessions resume with `session/resume` or `session/load` when the agent supports it, and `/model` / `/mode` switch live via `session/set_model` / `session/set_mode` (or the matching config options). File reads and writes requested by the agent are limited to the workspace; the terminal capability is not offered, so the agent's own shell tools (and the container sandbox) apply.
- **OpenAI-Compatible HTTP API (`/v1/*`) & Editor ACP (`hespa acp`)**:
  - `GET /v1/models`, `POST /v1/chat/completions` (JSON + SSE streaming), and `POST /v1/runs` (durable `Idempotency-Key` deduplication), guarded by daemon Bearer auth + `Origin` validation and backed directly by untouched CLI bots.
  - `hespa acp [--bot <name>]`: stdio JSON-RPC 2.0 Agent Client Protocol adapter streaming `agent_message_chunk`, `agent_thought_chunk`, `tool_call`, `tool_call_update`, and `session/request_permission` handoffs to Zed, JetBrains, and Neovim.
- **Curated MCP & Skill Catalog**: `hespa library catalog`, TUI `/catalog` (or `c` in the library) and the Web Library "Catalog" panel list well-known public MCP servers (GitHub, Playwright, Home Assistant, Obsidian, Google Calendar, CalDAV, IMAP/SMTP mail) and a server-health skill. Each recipe shows whether its binaries are on `PATH` and its environment variables are set on the daemon host, plus install and setup hints; adding one is a single step (`hespa library add <recipe>`). Nothing is installed automatically and secrets stay in the environment as `${VAR}` references.
- **Portable `agentskills.io` Library Curation & Inbox `skill_propose`**: Syncs managed `SKILL.md` skills into `.claude/skills/`, `.agents/skills/`, and `.gemini/skills/` per bot engine, gates skills by frontmatter `requires.{bins,env,os}` eligibility, supports SHA-pinned HTTPS/Git installs (`hespa library install`) and pin/archive curation (`hespa library curate`), and lets agents propose new skills via MCP `skill_propose`. Skills are activated right away and recorded in the Inbox (`auto_confirm_evolution = true`, the default), or held for operator review when it is set to `false`.
- **Assistant delivery: reminders, routing & digests**: Plain-language reminders that send a fixed text without an LLM call (`hespa job remind "tomorrow 09:00" "Call the bank" --to telegram:123`, TUI `/remind +2h | Stretch`, Web "Remind Me"); `at` jobs understand `+2h`, `in 45 minutes`, `tomorrow 09:00`, `morgen 9:00`, `fri 18:00` and ISO times, DST-correct, with an optional per-job IANA `timezone` (also for Cron and `active_hours`). Jobs deliver to `deliver_to` targets (`inbox`, `ntfy`, `telegram[:chat]`, `discord[:channel]`, `slack[:channel]`, allowlisted chats only). `[[routes]]` decide which bot and session answer a chat and which chats get Inbox pushes (direct messages by default). `delivery = "digest"` collects job output quietly and a `digest` job sends one summary (LLM-free list, or `summarize = true` for a bot-written one). Heartbeat threads that end with `nothing_to_do` are archived automatically.
- **Kanban CI Completion Contracts & Per-Job Scratchpads**: Gate Kanban card completion on remote GitHub branch-protection CI checks via `gh` (`hespa kanban contract <task-id> <owner/repo|clear>`), and give recurring Cron/Heartbeat jobs persistent 64 KiB private scratchpads (`hespa job scratch` + MCP `job_scratch_read`/`job_scratch_write`).
- **Claude Code control protocol**: Hespa only uses official `control_request` surfaces of the untouched `claude` CLI:
  - **Tool guard hooks in every permission mode**: when an enabled `tool_pre` shell hook exists, the engine process registers a `PreToolUse` hook callback in its `initialize` request, so the hook runs for every tool call, including in `bypassPermissions`. The hook gets the tool call as JSON on stdin. `exit 2` (stderr is the reason) or `{"decision":"deny","reason":"…"}` on stdout denies the call; `{"decision":"allow"}` / `{"decision":"ask"}` and `{"additional_context":"…"}` (passed to the model) are supported too. A hook that fails (spawn error, timeout, other exit code) denies the call too, unless it was created with `--fail-open`. When hooks are added, toggled or removed, warm engine processes restart at their next idle point to pick them up (running turns are never interrupted).
  - **Live model and permission-mode switch**: changing a bot's model or permission mode (TUI, Web PWA, CLI, `/model`, `/mode`) updates warm engine processes via `set_model` / `set_permission_mode` without a restart, so the prompt cache stays warm. If the engine rejects the switch, the idle process is restarted and resumed on the next turn.
  - **Context meter & compaction marker**: the context-window fill of each session (from turn results, refined by `get_context_usage`) is shown in the TUI header, the Web PWA top bar, `hespa session list` and `hespa send`; `compact_boundary` events render as a "Context compacted" marker in the TUI, Web PWA, CLI stream and exports. `/compact` and `/context` pass straight through to Claude Code.
- **Codex app-server**: Codex sessions run one warm `codex app-server` process (stdio JSON-RPC) per session instead of one `codex exec` per turn. Codex's own prompts, tools and skills stay untouched.
  - Messages sent in steer mode while a turn runs go into that turn (`turn/steer`); interrupts use `turn/interrupt`. TUI, Web PWA and `hespa send --steer` report what the daemon did: "Steered active turn", or "Queued for next turn" when the engine cannot join a running turn (for example on the `exec` fallback).
  - Command, file-change and permission approvals become the usual permission cards with allow once, allow for the rest of the session and deny; `requestUserInput` questions become question cards. Prompts that Codex resolves itself are withdrawn.
  - The Codex thread id is kept per session under `<data_dir>/run/`, so sessions resume after a daemon restart (`thread/resume`) and forks start from the parent's thread (`thread/fork`).
  - Token usage and the context window feed the context meter, `account/rateLimits/updated` the rate-limit display, `turn/plan/updated` the task list, and reasoning summaries the thinking stream.
  - Hespa's loopback MCP server (token in an environment variable, never in argv) and the bot's library MCP servers are passed to Codex per thread; `~/.codex/config.toml` is never written.
  - Permission modes are passed explicitly on every turn, so `~/.codex/config.toml` defaults never decide them, and `/mode` / `/model` changes apply from the next turn:

    | Hespa mode | Codex `approvalPolicy` | Sandbox | Approvals reviewer |
    |---|---|---|---|
    | `manual` | `untrusted` | `workspace-write` | user |
    | `acceptEdits` | `on-request` | `workspace-write` | user |
    | `auto` | `on-request` | `workspace-write` | `auto_review` |
    | `plan` | `on-request` | `read-only` | user |
    | `dontAsk` | `never` | `workspace-write` | user |
    | `bypassPermissions` | `never` | `danger-full-access` | user |

  - When `codex app-server` is missing or its handshake fails, the session falls back to `codex exec --json` with a notice. `exec` cannot ask for approval, so `manual` and `acceptEdits` run with `never` inside the `workspace-write` sandbox there, `plan` stays `read-only`, `auto` uses `on-request` with `auto_review`, and `bypassPermissions` uses `--dangerously-bypass-approvals-and-sandbox`. Force it with `[engine.codex] transport = "exec"`; `hespa doctor` shows the configured transport.
- **Bi-Temporal ACT-R Cognitive Memory (`hespa-memory`)**: Stores semantic `(subject, predicate, object)` facts in `memory.db` with `valid_from`/`valid_until`, `observed_at`, provenance, ACT-R power-law activation decay, 1-hop entity spreading, scope-safe invalidation, untrusted-turn write-blocking, instant `/remember` in TUI/Web/CLI, and live saved-fact toasts. Recall is indexed (FTS5 with Unicode folding and English/German stemming plus a trigram index for substrings, so "deployments" finds "deploy" and "Straße" finds "strasse"), the access log is compacted automatically, and optional embeddings from any OpenAI-compatible `/v1/embeddings` endpoint add semantic ranking (`[memory.embeddings]`, off by default). `hespa memory export` (JSON or Markdown), `hespa memory forget --hard` (true deletion including history, with confirmation) and the weekly `memory_review` routine (contradicting, low-confidence and stale facts to the Inbox) keep long-term memory correct.

### Overnight Autopilot (Ship Pipeline)

Hand an epic to an architect bot in the evening (`hespa epic --bot architect --coder coder --reviewer reviewer --ship pr "…"`) and let the daemon carry every task to a reviewed, green pull request:

0. **Plan approval**: the architect creates the whole task DAG in one atomic `kanban_create_batch` call. The tasks wait in the **Planned** column and nothing starts until you approve the plan (Needs-You, TUI `A`/`X` or `/epic approve|reject`, Web plan banner, `hespa epic plans|approve|reject <board> [--feedback "…"]`). Rejecting with feedback removes the planned tasks and sends the feedback to the architect, who re-plans. For overnight runs, `hespa epic --auto-approve …` or the board setting `--auto-approve-plan on` releases the plan as soon as it is written.
1. **Code**: each task runs in its own worktree with goal mode and quality gates. **Stacked branches**: a child task starts on its parent's branch while the parent is not merged yet, so it sees the parent's code; with several unmerged parents the other branches are merged in (conflicts are left to the coder with a note). Its pull request is opened against the parent branch (`--base <parent-branch>`); when the parent merges, the child's PR is retargeted to the base branch (`gh pr edit --base`) and rebased with `git rebase --onto`, dropping the parent's commits.
2. **Review loop**: the reviewer bot records `kanban_review_verdict`. `changes` findings go straight back into the coder's worktree session; its goal is reactivated, the gates run again and the task returns for re-review. After `max_review_rounds` (default 3) the task is blocked and raised in the Inbox / Needs-You. Coders can never complete their own reviewed or gated task.
3. **Ship** (`ship = "pr"`): after approval the daemon fetches and rebases the branch onto `origin/<base>` (or its open parent branch), commits leftover changes, pushes the worktree branch and opens the pull request with `gh pr create` (title and body from the task and its summary, optional labels and draft). The task moves to **Awaiting CI**.
4. **CI**: the daemon polls `gh pr view` / `gh pr checks` with backoff (polling only; agents are never throttled). Red CI starts one CI-fix turn per head commit in the coder's session with the failing job logs (`gh run view --log-failed`, tail-truncated); new commits are pushed automatically. Green CI marks the task **Done**. After `max_ci_fix_rounds` (default 3) the task is escalated. Repositories without any checks count as green after a short grace period, unless the task has a CI completion contract.
5. **Merge queue** (opt-in `auto_merge = true`): green pull requests are merged one at a time in DAG order. When the repository allows auto-merge, `gh pr merge --auto` is armed; otherwise the branch is rebased onto the moved base, the gates run again, the branch is pushed (`--force-with-lease`) and, once CI is green again, merged with `gh pr merge --squash`. Failing gates are escalated. A stacked pull request waits until its parent has merged.
   - **Conflict resolver**: whenever a rebase (before the PR, before merging, or after a parent merges) hits conflicts, the rebase is left in progress and the coder's session gets a resolver turn with the conflicting files and hunks. Once the rebase is finished, the gates run again and the branch is pushed. After `max_conflict_rounds` failed attempts (default 2) the rebase is aborted and the task is escalated to Needs-You.
6. **Morning digest**: `hespa epic report <board>` (TUI `R` on the board or `/epic report`, Web "Report") lists pull requests, CI state, blockers and the decisions waiting for you. Schedule it with `hespa job create … --action epic-report --board <board>` to receive it in the Inbox, by push notification (`ntfy`) and in Telegram / Discord / Slack (`--delivery channel_push`).

Every client offers the same actions on a task: approve / request changes, ship now, recheck CI, merge (`hespa kanban approve|changes|ship|recheck|merge <task>`), plus per-board settings (`hespa epic settings <board> --ship pr --auto-merge on`, TUI `S`, Web "Ship Settings") that override `.hespa.toml` for one epic. `gh` is detected on `PATH`; without it, shipping blocks the task with a clear message and `ship = "none"` keeps everything local. Tasks born from untrusted input (GitHub issue webhooks) are never shipped or merged without an operator approval. GitHub CI webhooks (`check_run`, `check_suite`, `workflow_run`) are deduplicated per head commit and re-open tasks that already reached Review or Done when their pull request fails again.

`.hespa.toml` keys (all optional; per-board settings win):

```toml
ship = "pr"                 # "pr" = push + open PRs after approval; "none" (default) = complete locally
ship_draft = false          # open pull requests as drafts
ship_labels = ["autopilot"] # labels for shipped PRs (skipped with a note if they don't exist)
ship_base = "main"          # base branch (default: the remote's default branch)
auto_merge = false          # merge queue: merge green PRs in DAG order
merge_method = "squash"     # "squash" | "merge" | "rebase"
max_review_rounds = 3       # "changes" verdicts before escalating (0 = never)
max_ci_fix_rounds = 3       # CI-fix turns before escalating (0 = never)
```

Per-board only (`hespa epic settings <board>`, TUI `S`, Web "Ship Settings"): `--auto-approve-plan on|off|inherit` and `--max-conflict-rounds N|inherit` (default 2, 0 = no limit).

### Harness-MCP Tools

Every spawned session receives an ephemeral `0o600` MCP configuration pointing at the daemon's loopback `/mcp` endpoint (preserving each bot's own MCP servers):

| Tool | Purpose |
|---|---|
| `thread_open` / `thread_done` | Open an isolated sub-thread (optionally in a Git worktree) and report a concise summary back to Main |
| `goal_status` / `goal_complete` | Inspect active goal progress or request completion (refused if any shell quality gate fails) |
| `kanban_list` / `kanban_show` / `kanban_create` / `kanban_comment` / `kanban_complete` / `kanban_block` / `kanban_request_review` | Coordinate multi-agent Kanban tasks, comments, cross-engine reviews, and completion |
| `kanban_create_batch` | Create a whole task DAG atomically (`key` + `depends_on`, cycles rejected); the tasks wait as an epic plan for approval unless the board auto-approves |
| `kanban_review_verdict` | Reviewer only: `approve` (ship or complete) or `changes` with `findings[]` (sent back to the coder's worktree session for a fix round and re-review) |
| `playbook_list` / `playbook_search` / `playbook_read` / `playbook_contribute` | Query curated domain Playbooks and contribute craft lessons during coding turns |
| `bot_message` / `remote_bot_message` | Send an async message to another local bot or a bot on a remote Tailscale host (rate-limited) |
| `memory_remember` / `memory_recall` / `memory_invalidate` / `memory_history` | Record, recall, invalidate, and inspect bi-temporal ACT-R semantic facts (blocked during untrusted turns). Single-valued predicates supersede the previous object; multi-valued ones (`likes`, `knows`, `uses`, `member_of`, …, or an explicit `cardinality: "many"`) accumulate |
| `history_search` / `knowledge_search` | Query the bot's own persisted session history (SQLite FTS5; cross-bot only with `allow_cross_bot_history = true`) or shared `shared/KNOWLEDGE/` Markdown notes and the read-only `[knowledge] vault_path` |
| `knowledge_list` / `knowledge_read` | List knowledge documents (optionally one vault folder) and read one in full (`vault:Folder/Note.md` for vault notes) |
| `schedule_create` / `schedule_list` / `schedule_delete` | Manage cron, interval, one-shot, heartbeat, webhook, `file_watch`, `feed_watch` and `calendar_watch` jobs |
| `job_scratch_read` / `job_scratch_write` | Read or update a recurring job's persistent 64 KiB private scratchpad (write blocked on untrusted turns) |
| `skill_propose` | Propose a reusable `SKILL.md` into the Library; auto-activated by default (`auto_confirm_evolution`), otherwise held `archived` for operator approval in the Inbox |
| `user_core_propose` | Propose an addition to `shared/USER.md`; appended right away by default (`auto_confirm_memory`), otherwise held in the Inbox for operator approval |
| `nothing_to_do` | Signal that a heartbeat or periodic check needs no user attention (terminal tool) |
| `bot_list` / `bot_create` | Inspect existing bots or provision a new bot workspace conversationally |

---

## Quickstart

### Prerequisites

- At least one official engine CLI on `PATH`:
  - **Claude Code**: `npm install -g @anthropic-ai/claude-code`
  - **Codex CLI**: `npm install -g @openai/codex`
  - **Gemini CLI**: `npm install -g @google/gemini-cli`
  - **Antigravity CLI** (optional): `agy` on `PATH` (auto-detected; override with `agy_bin` / `HESPA_AGY_BIN` / `--agy-bin`)
  - **Any ACP agent** (optional): e.g. `opencode` or `goose` on `PATH`, or any command that speaks the Agent Client Protocol over stdio
- For building from source: **Rust 1.89+** (Edition 2024)

### Install

**Option A — One-line installer (macOS & Linux, zero-sudo, SHA-256 verified):**

```bash
curl -fsSL https://raw.githubusercontent.com/rawprogress/hespa/main/install.sh | sh
```

Automatically detects your OS/architecture, verifies `SHA256SUMS.txt` against [GitHub Releases](https://github.com/rawprogress/hespa/releases), installs `hespa` into `~/.local/bin`, and offers to launch the guided setup wizard immediately.

**Option B — Container image (Podman or Docker):**

```bash
podman run -d --name hespa -p 127.0.0.1:7420:7420 -v hespa-data:/data ghcr.io/rawprogress/hespa:latest
```

**Option C — Build from source:**

```bash
git clone https://github.com/rawprogress/hespa.git
cd hespa
cargo install --path crates/hespa-cli --locked
```

### Guided First-Run Onboarding & Launch

On your very first `hespa` run (when no `config.toml` exists yet), Hespa launches the interactive **5-step onboarding wizard** automatically — or invoke it anytime manually:

```bash
# Run the interactive setup wizard (also aliased as `hespa setup`)
# Detects installed CLIs, offers confirmed install/login for missing CLIs, configures
# theme, optional Playbook media tools & Tailscale Serve, starts the daemon, and creates starter bots
hespa onboard

# Non-interactive defaults for servers / CI
hespa onboard --yes

# Pick ready-made routines for the first bot without prompts
hespa onboard --yes --recipe morning-briefing --recipe home-server-checks

# Launch the TUI (auto-starts local daemon; pass --no-onboard to skip first-run setup)
hespa
```

### Verify Environment & Offline Demo

```bash
# Check engine CLIs, Claude compatibility/auth, Playbook media tools, Tailscale, daemon, and OS service
hespa doctor

# Try the 60 FPS TUI offline with sample bots, worktrees, diffs, Kanban, Playbooks, and Inbox items
hespa --demo
# (or `hespa tui --demo --no-intro`)

# Try the Web PWA (and every client) against a real daemon with scripted engines:
# sample bots for Claude Code, Codex and Gemini, a thread waiting on an Edit permission,
# a plan review, Kanban cards and a review in Needs-You. No engine CLI, account or API call.
hespa daemon run --demo          # http://127.0.0.1:7430/, throwaway data dir, ignores config.toml
```

Replay mode is a regular daemon whose engines replay a scripted scenario instead of running the CLIs: `hespa daemon run --replay builtin:demo|builtin:e2e|<scenario.json> --data-dir <dir>` (an explicit data dir is required, and the user's `config.toml` is only used when `HESPA_CONFIG` is set). Scenarios script text, thinking, tool calls, permission prompts, plan reviews, questions, subagents, task lists and file writes per turn; see `crates/hespa-engine/fixtures/replay/` and [CONTRIBUTING.md](CONTRIBUTING.md#end-to-end-tests-web-pwa).

The embedded Web PWA is available immediately at `http://127.0.0.1:7420/` (with its own first-run setup dialog when 0 bots exist, or anytime via `⌘K → Setup & Onboarding Wizard` / `/onboard`).

### Routine Recipes

The last onboarding step (CLI, TUI and Web) offers ready-made routines for the new bot. They are ordinary jobs you can edit, pause or delete later; open the gallery anytime with `/recipes` (TUI and Web), the Web Routines view or `hespa job recipes`.

| Recipe | Schedule | What it does |
|---|---|---|
| `morning-briefing` | weekdays 08:00 | What changed in the workspace, open Inbox items and today's priorities |
| `ci-triage` | every 30 min | When the latest CI run on the default branch failed, finds the root cause and proposes a fix (needs `gh`); no wake-up while CI is green |
| `dependency-audit` | Mondays 09:00 | Runs the ecosystem's audit tools and reports vulnerable or badly outdated dependencies |
| `pr-review` | webhook | Reviews a pull request when your forge or CI posts to `POST /hooks/<job-id>` with the job's Bearer secret (needs `gh`) |
| `home-server-checks` | every 6 h | Disk usage, failed `systemd` units, unhealthy containers and expiring certificates; uses whatever of `df`, `systemctl`, `docker` and `openssl` is on `PATH` and only wakes the bot when something is wrong |

```bash
hespa job recipes
hespa job from-recipe ci-triage --bot coder
```

### Switching from OpenClaw or Hermes

`hespa import openclaw [path]` and `hespa import hermes [path]` read an existing OpenClaw (`~/.openclaw`, `OPENCLAW_STATE_DIR`, `--profile`) or Hermes Agent (`~/.hermes`, `HERMES_HOME`, active or `--profile` profile) installation and move it into Hespa. Without flags the command is a dry run: it prints a plan and marks what is new (`+`), already in Hespa (`=`) or skipped (`-`, with the reason). `--apply` executes the plan through the running daemon; re-running is safe and only adds what is missing.

| Source | Becomes in Hespa |
|---|---|
| Agents / profiles, model | Bots (engine from the model provider, override with `--engine`; `--bot` renames a single agent) |
| `SOUL.md`, `IDENTITY.md`, personality, system prompt, `AGENTS.md` rules | The bot persona (seeded into `CLAUDE.md` / `AGENTS.md` / `GEMINI.md`); originals are copied to `<workspace>/imported/<source>/` |
| `USER.md` | Global memory facts about the user |
| `MEMORY.md` / Hermes `memories/` | Memory facts scoped to the bot |
| Skills (`SKILL.md` folders; bundled and hub-cached skills are skipped) | Library skills, assigned to the bot |
| MCP servers | Library MCP items; literal secrets become `${VAR}` references |
| Cron jobs (cron, interval, one-shot) | Routines with the same schedule, delivery and enabled state |
| Telegram / Discord / Slack channels and allowlists | `[telegram]`, `[discord]`, `[slack]` sections in `config.toml` (only when the section does not exist yet) |

Tokens are never copied unless you pass `--include-secrets`. Without it the report names the environment variable to set. With it, tokens are written to `<data_dir>/secrets.env` (mode `0600`; the daemon reads it as a fallback after the process environment and ignores it when it is readable by group or others). Daily logs, heartbeat checklists, shell-command cron payloads, channels Hespa has no bridge for and similar items are listed as skipped. Memory is written through the daemon; the source installation is only read.

```bash
hespa import openclaw                 # dry run against ~/.openclaw
hespa import hermes --profile work    # dry run for a Hermes profile
hespa import openclaw --apply         # create bots, memory, library items, routines, channel config
hespa import hermes ~/backup/hermes --apply --include-secrets --engine codex
```

---

## Configuration

### Global User Config (`~/.config/hespa/config.toml`)

Hespa honors `HESPA_CONFIG`, then `$XDG_CONFIG_HOME/hespa/config.toml`, then `~/.config/hespa/config.toml`. Read-only commands (`hespa doctor`, `hespa config`, `hespa --demo`) never write a default config file.

**Strict validation.** Unknown keys are ignored by the parser, so a typo would silently keep the default. Hespa reports them instead:

- At daemon start each unknown key is logged with `file:line:col` and the closest known key (`did you mean …`). The TUI (header badge, `/config-issues`), the Web PWA (top-bar chip, command palette) and `hespa doctor` show the same list. This also covers repository `.hespa.toml` files the daemon reads, and stored bot, job and hook settings that no longer parse (they fall back to the default, visibly).
- `hespa config validate [--repo <dir>]` checks `config.toml` and the repository's `.hespa.toml` strictly and exits with code 1 on any problem (unknown key, wrong type, invalid TOML, `config_version` newer than the build).
- Renamed keys keep working through aliases (for example `[engines]` for `[engine]`) and are never reported. `config_version` (currently `1`) marks the file format.
- Editor completion: JSON Schemas are committed at [`docs/config.schema.json`](docs/config.schema.json) and [`docs/hespa-toml.schema.json`](docs/hespa-toml.schema.json) (`hespa config schema [--repo]` prints them). With Taplo / Even Better TOML, add `#:schema https://raw.githubusercontent.com/rawprogress/hespa/main/docs/config.schema.json` as the first line.

```toml
theme = "neutral"                 # neutral (dark), obsidian, slate, forest, light, sand, or custom TOML path
daemon_bind = "127.0.0.1:7420"    # or Tailscale IP for private Tailnet access
claude_bin = "claude"
codex_bin = "codex"
gemini_bin = "gemini"
agy_bin = "agy"                   # optional Antigravity CLI (auto-detected on PATH; or HESPA_AGY_BIN)
# pin_claude_version = "2.1.336"
# bots_dir = "/path/to/bots"
quota_throttle_pct = 80.0

[tui]
intro = true                      # skip with --no-intro, HESPA_NO_INTRO=1, or REDUCED_MOTION=1
animations = true

[notifications]
desktop = true
# ntfy_url = "https://ntfy.sh/my-private-topic"
# ntfy_token_env = "HESPA_NTFY_TOKEN"
# ntfy_actions = true             # Click deep link + Allow/Deny/Open buttons (single-use action tokens)
# web_push = true                 # push to Web PWA devices that enabled notifications
# quiet_hours = "22:00-07:00"     # no phone sound / desktop banners (may wrap midnight)
# timezone = "Europe/Berlin"      # IANA zone for quiet_hours (default: local time)
# quiet_hours_mode = "hold"       # hold: one summary when quiet hours end | silent: deliver without sound
# quiet_hours_bypass = ["permission"]
# urgent_bypasses_quiet_hours = true
# long_turn_secs = 120            # push "turn finished" for turns at least this long (0 = off)
# [notifications.priority]        # min | low | normal | high | urgent (ntfy priority/tags, Web Push urgency, channel badges)
# turn_finished = "low"
# [notifications.escalation]      # re-send unanswered permission prompts, questions, plan reviews
# enabled = true
# after_mins = 15
# max_retries = 2                 # the last reminder goes out as urgent; answering anywhere stops it

# Phone access: base URL for pairing QR codes and notification links
# [remote]
# public_url = "https://workstation.your-tailnet.ts.net"   # e.g. behind `tailscale serve`
# session_days = 30               # signed-in devices expire after this many idle days

# Optional Telegram bridge (tokens are read from environment variables, then from a
# `<data_dir>/secrets.env` file: KEY=value lines, mode 0600)
# [telegram]
# bot_token_env = "HESPA_TELEGRAM_TOKEN"
# allowed_chat_ids = [123456789]
# allowed_user_ids = [123456789]  # who may act in allowed group chats (empty = every member)
# default_bot = "coder"
# push_postfach = true            # voice notes: see [voice] below (`whisper_cmd` is deprecated)

# Optional Discord bridge (Gateway v10 + ActionRow permission buttons)
# [discord]
# bot_token_env = "HESPA_DISCORD_TOKEN"
# allowed_channel_ids = ["123456789012345678"]
# allowed_user_ids = ["123456789012345678"]  # who may act in allowed server channels
# default_bot = "coder"
# push_postfach = true

# Optional external secret manager (`secret:<ref>` tokens hydrated via argv, no shell)
# secret_cmd = "op read {ref}"      # or "bws secret get {ref}" / "pass show {ref}"
# collect_debounce_ms = 0           # e.g. 1200 to coalesce rapid chat burst messages
# sandbox_image = "hespa-sandbox:latest"
# auto_confirm_memory = true       # trusted memory_remember / USER.md proposals apply directly (false = Inbox approval)
# auto_confirm_evolution = true    # trusted skill_propose / Layer-A evolution candidates activate directly
# allow_cross_bot_history = false  # true lets MCP history_search / schedule_list / evolution_status use all_bots (never tainted sessions)

# Optional memory tuning (all keys optional)
# [memory]
# stale_after_days = 60            # memory review flags facts not recalled for this long (0 = off)
# [memory.embeddings]              # off by default; any OpenAI-compatible /v1/embeddings endpoint
# enabled = true
# base_url = "http://localhost:11434/v1"   # Ollama, LM Studio, vLLM, llama.cpp, oMLX or a cloud API
# model = "nomic-embed-text"
# api_key_env = "OPENAI_API_KEY"   # optional; also accepts "secret:<ref>" via secret_cmd
# timeout_secs = 10
# batch_size = 32

# Optional Slack Socket Mode bridge (Block Kit permission buttons + thread replies)
# [slack]
# bot_token_env = "HESPA_SLACK_BOT_TOKEN"   # or "secret:op://vault/hespa/slack_bot"
# app_token_env = "HESPA_SLACK_APP_TOKEN"   # xapp-... token for apps.connections.open
# allowed_channel_ids = ["C0123456789"]
# allowed_user_ids = ["U0123456789"]  # who may act in allowed shared channels
# default_bot = "coder"
# push_postfach = true

# Optional Matrix bridge (Client-Server API; end-to-end encrypted rooms are not supported).
# Works with mautrix bridges: allow the portal room and the puppet users (e.g. @whatsapp_49...).
# [matrix]
# homeserver_url = "https://matrix.example.org"   # http:// only for localhost / 127.0.0.1 / ::1
# access_token_env = "HESPA_MATRIX_TOKEN"   # or user_id + password_env for a password login
# # user_id = "@hespa:example.org"
# # password_env = "HESPA_MATRIX_PASSWORD"
# allowed_room_ids = ["!abc123:example.org"]
# allowed_user_ids = ["@you:example.org"]  # who may act in allowed rooms (checked in every room)
# default_bot = "coder"
# auto_join = true                # join invites to allowlisted rooms / from allowed users

# Optional Signal bridge (needs `signal-cli` on PATH with a registered or linked account)
# [signal]
# account = "+15551234567"
# # http_url = "http://127.0.0.1:8080"  # use a running `signal-cli daemon --http` instead
# # cli_path = "/opt/signal-cli/bin/signal-cli"
# allowed_chat_ids = ["<ACI-UUID>", "group.BASE64GROUPID="]  # ACI UUIDs (pairing pins them) or numbers
# allowed_user_ids = ["+15557654321"]   # who may act in allowed groups
# default_bot = "coder"

# Optional Email bridge (IMAP IDLE in, SMTP out). Mail is always untrusted: every mail
# conversation gets its own tainted thread that runs without bypassPermissions/acceptEdits;
# there is no pairing and no remote control.
# [email]
# imap_host = "imap.example.org"    # imap_port = 993, imap_security = "tls" | "starttls" | "none" (loopback only)
# smtp_host = "smtp.example.org"    # smtp_port = 465, smtp_security = "tls" | "starttls" | "none" (loopback only)
# username = "hespa@example.org"
# password_env = "HESPA_EMAIL_PASSWORD"     # an app password; or "secret:<ref>"
# allowed_senders = ["you@example.org", "@your-company.example"]
# trusted_authserv_id = "mx.example.org"   # authserv-id your mail server writes into Authentication-Results
# # require_authentication = true          # needs dmarc=pass or aligned dkim=pass from that server
# # trust_tools = false                    # true keeps the bot's permission mode in mail threads
# default_bot = "research"
# # from_address = "hespa@example.org"  # default: username
# # mailbox = "INBOX"
# # poll_interval_secs = 60          # only when the server has no IDLE

# Sources whose turns may keep the bot's permission mode (default: such turns run with
# `manual` instead of bypassPermissions / acceptEdits). `hespa doctor` warns about each opt-in.
# [webhooks]
# trust_tools = false               # POST /hooks/<job> webhook jobs
# [watch]
# trust_tools = false               # feed_watch / calendar_watch job runs (feed items, calendar events)
# [github]
# trust_tools = false               # GitHub events, untrusted Kanban tasks, CI / review follow-ups

# Channel routes: which bot (and session) answers a chat, and where Inbox items are pushed.
# Inbox pushes go to direct messages only unless a route sets `inbox = true`.
# [[routes]]
# channel = "telegram"            # telegram | discord | slack | matrix | signal | email
# chat = "-1001234567890"         # chat / channel id (must be in the bridge allowlist)
# user = "123456789"              # optional: only messages from this sender
# bot = "research"
# session = "main"                # optional: main, a thread title or a session id
# inbox = true

# Scheduled jobs
# [jobs]
# archive_nothing_to_do = true    # archive job threads whose run ended with nothing_to_do

# Optional voice transcription for chat voice notes, composer audio and Playbooks.
# Without this section Hespa auto-detects `whisper-cli` + `ffmpeg` with a model in
# <data_dir>/models/ (e.g. ggml-base.bin from https://huggingface.co/ggerganov/whisper.cpp).
# [voice]
# backend = "auto"                # auto | local | http | off
# model = "~/models/ggml-base.bin" # whisper.cpp model (or $HESPA_WHISPER_MODEL)
# language = "auto"               # or "en", "de", ...
# echo_transcript = true          # reply "Heard: ..." in chats before answering
# timeout_secs = 300
# command = "my-stt {input}"      # custom transcriber printing text to stdout (tried first)
# [voice.endpoint]                # any OpenAI-compatible /v1/audio/transcriptions server
# base_url = "http://127.0.0.1:8000/v1"
# model = "whisper-1"
# api_key_env = "OPENAI_API_KEY"  # or "secret:op://vault/openai/key"
# Spoken replies for `/voice on` chats (auto-detects the endpoint, piper, macOS say, espeak-ng;
# ffmpeg converts to OGG/Opus for Telegram voice notes).
# [voice.speak]
# backend = "auto"                # auto | endpoint | piper | say | espeak | off
# voice = "Samantha"              # say/espeak voice (endpoint voice: see below)
# piper_model = "~/models/en_US-amy-medium.onnx"  # or $HESPA_PIPER_MODEL / <data_dir>/models/*.onnx
# max_chars = 600                 # longer replies: see long_reply
# long_reply = "excerpt"          # excerpt | summary | text_only
# default_on = false              # speak in every chat unless it sent /voice off
# [voice.speak.endpoint]          # any OpenAI-compatible /v1/audio/speech server
# base_url = "http://127.0.0.1:8880/v1"
# model = "tts-1"
# voice = "alloy"
# api_key_env = "OPENAI_API_KEY"
# [voice.speak.summary]           # long_reply = "summary" (falls back to [playbooks.llm])
# base_url = "http://127.0.0.1:11434/v1"
# model = "llama3.2"

# Optional read-only notes folder (e.g. an Obsidian vault) for knowledge search/read
# [knowledge]
# vault_path = "~/Notes"
# vault_untrusted_access = false  # sessions that handled feeds/webhooks/calendars don't see the vault

# Optional: route library/Playbook URL fetches through the system HTTPS proxy (disables DNS pinning)
# [network]
# fetch_via_proxy = false

# Optional Native Multi-Media AI Playbooks
[playbooks]
default_lang = "en"
# default_bot = "coder"
# [playbooks.llm]
# base_url = "http://127.0.0.1:11434/v1"   # Any OpenAI-compatible server (Ollama, oMLX, LM Studio, vLLM, cloud)
# model = "your-model-id"
# api_key_env = "PLAYBOOK_LLM_API_KEY"
# supports_vision = true
# max_frames_per_chapter = 8
# max_frame_width = 1280

# Self-updates (see "Updates" below)
[update]
auto = true      # download and apply signed releases automatically when idle
check = true     # set to false to never contact GitHub for updates
# repo = "owner/hespa"   # pull releases from a fork instead
# api_base_url = "https://mirror.example.com/api"   # GitHub-compatible mirror (env: HESPA_UPDATE_API_URL)

# Engine CLIs, sandbox runtimes and daemon-run shell commands only inherit an allowlist of
# daemon environment variables (see SECURITY.md). Add more names here; HESPA_* never pass.
# [engine]
# env_passthrough = ["GH_TOKEN", "KUBECONFIG"]
# native_acp = true               # run `gemini` / `agy` bots over ACP when the installed CLI supports it

# Codex transport: "app-server" (default: one warm `codex app-server` per session with
# steering, approval prompts, questions, resume and fork) or "exec" (`codex exec --json`
# per turn). "app-server" falls back to "exec" by itself when it cannot start.
# [engine.codex]
# transport = "app-server"

# Autopilot resilience for unattended runs (Kanban tasks, goals, scheduled jobs).
# All keys are optional; the values shown are the defaults.
# [autopilot]
# resume_after_restart = true      # continue running tasks/goals after a daemon restart
# max_restart_resumes = 3          # consecutive restart resumes before a task is blocked
# sit_out_rate_limits = true       # park on engine rate/usage limits until the reset
# rate_limit_fallback_minutes = 15 # wait this long when the engine names no reset time
# rate_limit_jitter_secs = 90      # random delay added to the reset time
# turn_stall_minutes = 20          # interrupt + continue autonomous turns silent this long (0 = off)
# watchdog_interactive = false     # also watch turns started by a person
# max_stall_retries = 2            # stalls per run before it goes to the Inbox
# worktree_port_base = 20000       # first port of the per-worktree port blocks
# worktree_port_block = 10         # ports per worktree
# [autopilot.bots.coder]           # per-bot watchdog overrides
# turn_stall_minutes = 60
# watchdog_interactive = true
```

#### Autopilot resilience

- **Restart resume**: when the daemon restarts in the middle of an unattended turn, running Kanban tasks and active goals get a continuation prompt ("resumed after restart") instead of being blocked. Resuming is idempotent (nothing is queued twice) and limited to `max_restart_resumes` consecutive restarts; a successful turn resets the counter. With `resume_after_restart = false` the previous behavior (block with "Daemon restarted") stays.
- **Rate limits**: when an unattended turn fails on an engine rate or usage limit (Claude `rate_limit_event` / "usage limit reached", Codex `account/rateLimits/updated`, ACP 429/quota errors), the session is parked until the reported reset time plus jitter. The run uses up no Kanban retry and no goal turn, the park survives restarts, and the run continues by itself. TUI, Web and CLI (`hespa session list`, `hespa kanban list/show`) show `Waiting for rate limit reset at HH:MM`. Plain chat turns are not parked.
- **Turn watchdog**: an autonomous turn without any engine event for `turn_stall_minutes` is interrupted and continued with a watchdog prompt; after `max_stall_retries` stalls the run is escalated to the Inbox ("Autonomous run stalled"), its Kanban task is blocked and its goal paused. Turns started by a person are not watched unless `watchdog_interactive` is set.

### ACP Agents and Gemini / Antigravity Routing

| Preset | Command | Detected via |
| :--- | :--- | :--- |
| `gemini` | `gemini --acp` (`--experimental-acp` on older releases) | `gemini_bin` / `PATH`, flag read from `gemini --help` |
| `agy` | `agy acp` | `agy_bin` / `PATH` |
| `opencode` | `opencode acp` | `PATH` |
| `goose` | `goose acp` | `PATH` |

- `hespa bot create <name> --acp-preset <preset>` or `--acp-command "<cmd> <args>"` (repeatable `--acp-env KEY=VALUE`); `--engine acp` without an agent lists the detected presets. Bots created by other bots (MCP `bot_create`) may only use presets.
- Agent login stays with the agent: log in once by running it interactively (e.g. `gemini`, `agy`, `opencode auth login`). With `--api-key-env`, the key is passed in the agent's own variable (`GEMINI_API_KEY` for `gemini` / `agy`), and agents that offer an API-key auth method are authenticated with it.
- **Gemini and Antigravity bots** keep their engine kind, but run over ACP when the installed CLI supports it (`[engine] native_acp = true`, the default). Over ACP they get the same warm process, live `/model` and `/mode`, permission prompts and session resume as other ACP agents, and MCP servers are passed per session instead of through workspace files. Set `native_acp = false`, or use a CLI without ACP, to keep the headless `--output-format stream-json` adapters.
- The headless Gemini adapter no longer writes the per-session MCP token into `<workspace>/.gemini/settings.json`: the `hespa` entry references `${HESPA_MCP_BEARER_TOKEN}`, which Gemini CLI expands from the environment of each `gemini` process. The file is the same for all sessions and contains no secret.

### Repository Manifest (`.hespa.toml`)

Drop an optional `.hespa.toml` in any Git repository to configure zero-friction isolated worktrees, default quality gates, cross-engine review, GitHub autopilot, and domain Playbooks:

```toml
worktree_symlinks = [".env.local", "node_modules"]
worktree_setup = ["pnpm install --frozen-lockfile"]
default_gates = ["cargo clippy --workspace --all-targets -- -D warnings", "cargo test --workspace"]
max_concurrency = 3
reviewer_bot = "reviewer"
github_label = "hespa"
playbooks = ["rust", "postgres"]
# preview_cmd = "pnpm dev --port $HESPA_PORT"

# Gates with their own timeout and stage. "turn" (default) runs after every goal turn,
# "final" only when the agent declares the goal complete.
[[gates]]
cmd = "cargo test --workspace"
timeout_secs = 900
stage = "final"
```

Repository gates (`default_gates` as turn gates plus `[[gates]]`) and a Kanban task's own gate are combined; each gate has a 60-second timeout unless `timeout_secs` says otherwise, and a failing gate reports the last 4,000 characters of its output.

**Per-worktree resources.** Each Hespa worktree gets its own block of `worktree_port_block` ports and identifiers, exported to the engine, `worktree_setup`, quality gates and `preview_cmd`:

| Variable | Value |
| :--- | :--- |
| `HESPA_PORT`, `PORT_BASE`, `PORT` | First port of the worktree's block (`20000`, `20010`, …) |
| `HESPA_PORT_COUNT` | Ports in the block |
| `HESPA_WORKTREE` | Absolute worktree path |
| `HESPA_WORKTREE_ID` | Sanitized worktree name |
| `COMPOSE_PROJECT_NAME` | `hespa_<worktree id>` (separate Docker Compose stacks) |
| `HESPA_DB_SUFFIX` | `_<worktree id>`, e.g. for per-worktree database names |

Port blocks are released when the worktree is merged or discarded. `preview_cmd` is started in the background for every new worktree (log: `<data_dir>/run/previews/<worktree>.log`) and stopped with it.

`worktree_setup`, `default_gates`, quality gates and job pre-checks run inside the bot's container when it has a `docker`/`podman` sandbox. On the host, commands written by an agent (MCP or `.hespa.toml`) are refused for sessions that ingested untrusted content, unless the bot runs in `bypassPermissions` (job pre-checks written by such a session are always refused).

---

## CLI Commands

Global flags work anywhere on the command line: `--url <ws-url>`, `--json`, `--data-dir <dir>`, `--theme <name>`, `--claude-bin <path>`, `--codex-bin <path>`, `--gemini-bin <path>`, `--agy-bin <path>`.

```bash
# Daemon & 24/7 OS service (`launchd` on macOS, `systemd --user` on Linux)
hespa daemon start
hespa daemon status
hespa daemon stop
hespa daemon --bind 127.0.0.1:7420 --pin-claude 2.1.336 run
hespa service install
hespa service status
hespa service uninstall

# Bots (multi-engine, explicit model, effort, permissions, custom OpenAI/Anthropic endpoints)
hespa bot list --json
hespa bot create coder --engine claude --model sonnet --effort high --persona "Systems Rust engineer"
hespa bot create reviewer --engine codex --permissions accept-edits
hespa bot create scout --engine agy --permissions accept-edits
hespa bot create pair --acp-preset opencode --permissions manual      # ACP agent preset (implies --engine acp)
hespa bot create custom --acp-command "my-agent --acp" --acp-env MY_AGENT_LOG=warn
hespa bot update pair --acp-preset goose
hespa bot create local --api-key-env LOCAL_API_KEY --base-url http://127.0.0.1:11434/v1
hespa bot update coder --model opus --effort xhigh --permissions manual
hespa bot sandbox coder docker --image hespa-sandbox:latest --network-none
hespa bot delete coder

# Sessions (discover UUIDs, open worktree threads, fork, interrupt)
# Every <session> argument accepts a full UUID, a unique id prefix (hex, at least 4
# characters, hyphens optional), an exact title, `bot/title`, or a bot name / bot UUID
# for that bot's Main session. Ambiguous references fail with a short candidate list.
hespa session list coder --json
hespa session create coder "Refactor auth" --worktree
hespa session fork 1a2b3c "Explore alternative"
hespa session interrupt "coder/Refactor auth"

# Worktree review & merge, checkpoints, live tail, copy (TUI /diff /merge /discard /pr /rewind /copy)
hespa diff "Refactor auth" --stat                       # file-by-file diff against the base branch
hespa merge "Refactor auth" --rebase                    # asks first; --yes for scripts (refuses without a terminal)
hespa discard 1a2b3c --yes                              # delete the worktree and branch without merging
hespa pr "Refactor auth" --title "Refactor auth" --body "…"   # opens a GitHub PR (gh on the daemon host), prints the URL
hespa rewind coder                                      # list checkpoints, newest first
hespa rewind coder --to 2 --yes                         # restore files to checkpoint #2 (or an id prefix)
hespa follow coder --history 50                         # tail replies, tools and prompts live until Ctrl+C (--json: one event per line)
hespa copy coder                                        # copy the last reply (pbcopy / wl-copy / xclip / xsel); --print to stdout

# Messaging (text + canonicalized attachments + inline @-refs + interactive/auto permission handling)
hespa send coder "Review @diff and run cargo test"
hespa send coder "Check this layout bug" --image screenshot.png --attach report.pdf --auto-approve
hespa send coder "Continue refactor" --session "Refactor auth"
# Answer a pending question, plan review or permission prompt (or answer inline in `hespa send`)
hespa answer <session> 2 "1,3"                       # questions: option numbers, labels or free text, in order
hespa answer <session> --decision approve-auto       # plans: approve-auto | approve-manual | keep-planning --reason "…"
hespa answer <session> --decision always             # permissions: allow | always | deny --reason "…"
hespa search "FTS5" --json

# "What needs me?" (permission prompts, questions, plans, failed gates, blocked cards, paused goals,
# failed jobs, proposals and Inbox items across all bots and mesh hosts) & Mission Control
hespa needs                                  # urgency, kind, host/bot, age, actions, short id; --local skips mesh hosts
hespa needs --json
hespa needs show perm:1a2b3c4d               # full detail and prompt; ids accept any unique prefix
hespa needs allow perm:1a2b3c4d              # also: always | deny [--reason] | approve [--auto-accept] | reject [--reason] | resume | ack
hespa needs answer perm:5e6f7a8b 2 "1,3"     # questions: answers in order or N=answer (asks on a terminal when omitted)
hespa needs reply kanban:9f8e7d6c "Use the v2 endpoint"
hespa needs deny perm:1a2b3c4d --host mini   # --host picks the mesh peer when an id is ambiguous
hespa ps                                     # running turns (bot, engine, origin, runtime, last tool, context, queued), goals, loops, job runs, Kanban, background tasks
hespa ps --json
hespa ps stop <session>                      # interrupts the turn (same session refs as `hespa session interrupt`)
hespa ps resume <session>                    # continues a run waiting for a rate-limit reset now
hespa ps cancel <session>                    # stops waiting (blocks the card / pauses the goal / fails the job run)

# Coding Autopilot: Epic DAG Planner & Multi-Agent Kanban Board
hespa epic --bot architect --coder coder --reviewer reviewer --board v1 "Add OAuth2 PKCE login flow"
hespa kanban list --board default --json
hespa kanban create "Implement cache layer" --body "Add LRU cache with unit tests" --bot coder --reviewer reviewer --worktree --goal --gate "cargo test"
hespa kanban show <task-id> --json
hespa kanban move <task-id> review --comment "Tests green"
hespa kanban comment <task-id> "Verified edge cases"
hespa kanban contract <task-id> owner/repo   # require passing GitHub CI checks before `done` (`clear` to remove)
hespa kanban dispatch --board default
hespa kanban delete <task-id>

# Native Multi-Media AI Playbooks
hespa playbook list --json
hespa playbook init rust
hespa playbook ingest rust https://example.com/article
hespa playbook ingest rust ./architecture.pdf --bot coder
hespa playbook search rust "async mutex" --context --json
hespa playbook queue add rust https://example.com/1 ./notes.pdf
hespa playbook queue run rust --synthesize
hespa playbook synthesize rust --topic concurrency
hespa playbook consult rust "How should we structure SQLite WAL checkpoints?"
hespa playbook contribute rust "Avoid holding std::sync::Mutex across await" "Use tokio::sync::Mutex or drop guards before awaiting." --tag async --stack rust

# Ralph-Loop Goals & Recurring Session Loops
hespa goal set <session> "All workspace tests pass" --verify "cargo test --workspace" --gate "cargo clippy --workspace -- -D warnings" --max-turns 12
hespa goal status <session>
hespa goal gate-add <session> "cargo test --workspace"
hespa goal pause <session>
hespa goal resume <session>
hespa goal clear <session>

hespa loop set <session> "Check CI build status" --every 300 --times 10
hespa loop set <session> "Watch deploy logs" --forever
hespa loop status <session>
hespa loop pause <session>
hespa loop resume <session>
hespa loop stop <session>

# Event-Hooks & Outbound Webhooks
hespa hook list
hespa hook add-shell guard --events tool_pre --cmd "./scripts/tool-guard.sh" --timeout 10
hespa hook add-shell lint-hint --events tool_pre --cmd "./scripts/lint-hint.sh" --fail-open
hespa hook add-webhook notify --events goal_achieved,kanban_done --webhook-url https://hooks.example.com/hespa --secret-env HESPA_WEBHOOK_SECRET
hespa hook toggle <hook-id> --enabled false
hespa hook test <hook-id>
hespa hook delete <hook-id>

# Power Session Operations (Export, Side-Questions, Channel Handoff)
hespa export <session> --format md --out session.md
hespa export <session> --format html --out session.html
hespa btw <session> "Which file defines Store?"
hespa handoff <session> telegram
hespa handoff <session> discord --chat-id 1234567890

# Bi-Temporal ACT-R Cognitive Memory
hespa memory list --json
hespa memory remember "deploy" "target" "eu-central-1"
hespa memory remember "Always run cargo clippy before committing"
hespa memory recall "deploy" --json
hespa memory history "deploy"
hespa memory confirm <fact-id>
hespa memory invalidate <fact-id> --reason "migrated to us-east-1"
hespa memory forget <fact-id> --hard        # permanent delete incl. history (asks; --yes in scripts)
hespa memory export --format md -o memory.md   # or --format json, --all for invalidated history
hespa memory review                         # contradicting, low-confidence and stale facts
hespa job create --bot coder --name memory-review --kind cron --spec "0 9 * * 1" --action memory-review

# Inbox (proactive digests & USER.md proposals)
hespa inbox --unread
hespa inbox list --json
hespa inbox approve <proposal-id>
hespa inbox reject <proposal-id>
hespa inbox read <item-id>

# Channels: state of every chat bridge (connected, account, allowlist, routes, queue)
hespa channels [--json]

# Voice: transcribe an audio file with the [voice] backends (no daemon needed)
hespa transcribe ./voice-note.ogg
hespa --json transcribe ./meeting.m4a

# War-Rooms, Audit Trail, Quota, Jobs, Knowledge, Library, Tailscale Hosts
hespa room list
hespa room create release --bots coder,reviewer
hespa room send release "Verify changelog and tests"
hespa audit --limit 40 --json
hespa quota --json
hespa job list
hespa job create --bot coder --name ci-watch --kind every --spec 300 --pre-check "./scripts/has-failures.sh" --prompt "Inspect failures"
hespa job toggle <job-id> --enabled false
hespa job remind "+2h" "Stretch"
hespa job remind "fri 18:00" "Weekly review" --to telegram:123456789 --timezone Europe/Berlin
hespa job create --bot coder --name briefing --kind cron --spec "0 8 * * 1-5" --action digest --to slack:D0123456789
hespa job create --bot coder --name releases --kind feed-watch --spec "https://example.com/releases.atom every=1h" --prompt "Flag breaking changes"
hespa job create --bot coder --name meetings --kind calendar-watch --spec "https://example.com/team.ics lead=15m" --action reminder --prompt "Coming up:" --delivery channel-push
hespa job update <job-id> --delivery digest
hespa job scratch <job-id> --set "Last audited commit: abc123"
hespa job recipes
hespa job from-recipe morning-briefing --bot coder
hespa knowledge list
hespa knowledge search "backup"
hespa knowledge show "vault:Projects/Plan.md"   # read-only vault note ([knowledge] vault_path)
hespa library list
hespa library catalog                 # curated MCP servers & skills with availability on this host
hespa library add github              # one-step add of a catalog recipe
hespa library add --kind mcp --name my-server --file server.json
hespa library install https://example.com/SKILL.md --sha <full-sha256-or-40-hex-commit>
hespa library curate <item-id> --pin --unarchive
hespa host list
hespa host live
hespa host add mini ws://mac-mini.tailnet:7420/ws --tailscale-name mac-mini
hespa host auth mini --token-env MINI_HESPA_TOKEN   # token of the *peer* daemon; ours is never sent
hespa host send mini coder "Pull main and run benchmarks"

# Hub: `@bot@host` from any client or chat, replies come back to where you asked
hespa hub token create laptop               # on the peer: read+message token (shown once); --scope read
hespa hub token list                        # / revoke <id> (--all); revoked peers are cut off within seconds
hespa hub send coder@mini "Run the benchmarks" --wait
hespa hub                                   # peers, requests, remote Inbox, channel bridge owners

# Phone & other browsers: QR pairing, signed-in devices, notifications
hespa pair                                  # QR code + one-time code for the Web PWA
hespa auth sessions                         # signed-in devices
hespa auth revoke <id>                      # or --all
hespa notify test [--priority urgent]       # test desktop, ntfy and Web Push (low|normal|high|urgent)
hespa notify status                         # quiet hours, priorities, escalation, held notifications

# Onboarding, Channel DM Pairing, Editor ACP, Backup/Restore, Config & Diagnostics
hespa onboard
hespa pairing list
hespa pairing approve slack ABCD1234
hespa acp --bot coder
hespa backup ./hespa-snapshot.tar.gz        # VACUUM INTO via the running daemon, or offline
hespa restore ./hespa-snapshot.tar.gz       # refuses while the daemon runs; add --stop-daemon
hespa config --json
hespa config validate                      # strict check of config.toml + ./.hespa.toml (exit 1 on problems)
hespa config schema > config.schema.json   # JSON Schema for editor completion (--repo: .hespa.toml)
hespa doctor --json
hespa update              # check, show release notes, confirm, install
hespa update --check      # only check (add --json for machine-readable status)
hespa update --rollback   # restore the previous binary (hespa.prev) and restart the daemon
```

---

## Updates

Hespa keeps itself current the way most desktop developer tools do: **automatic updates are on by default** and can be turned off at any time.

- **How it works:** the daemon checks GitHub Releases 2–10 minutes after start and then every 12 hours. A newer stable release is downloaded, its `SHA256SUMS.txt` must carry a valid **minisign signature** from the Hespa release key embedded in the binary, and the archive must match its SHA-256. Only the `hespa` binary is extracted and must report the expected version before it is staged.
- **Applied only when idle:** the swap waits until no session is running a turn, no permission prompt is pending, and no job, loop, War-Room turn, or Kanban dispatch is in flight. Before swapping, `hespa.db` and `memory.db` are backed up to `<data_dir>/backups/pre-update-v<version>/`. The daemon then restarts itself in place (same pid; works for `hespa daemon start`, `launchd`, and `systemd`), and sessions resume on their next message.
- **What's new:** after an update the TUI, Web PWA, and a desktop notification show the release notes once.
- **Rollback:** the previous binary is kept as `hespa.prev` next to `hespa`. If a new version fails to come up three times in a row, Hespa restores the previous binary automatically and never auto-installs that version again. Roll back by hand with `hespa update --rollback`.
- **Opting out:**
  - `[update] auto = false` (or the toggle in the TUI / Web PWA): keep checking and notify, but only install when you run `hespa update`.
  - `HESPA_DISABLE_AUTOUPDATE=1`: same as `auto = false`, for one environment.
  - `[update] check = false` or `HESPA_DISABLE_UPDATE_CHECK=1`: never contact the network for updates. Environment variables always win over `config.toml`.
- **What is sent:** one unauthenticated `GET https://api.github.com/repos/<owner>/<repo>/releases/latest` (with `If-None-Match`) and, for an update, downloads of the release assets. The only identifying header is `User-Agent: hespa-updater/<version>`. No telemetry, user, machine, or usage data is sent.
- **Mirrors & air-gapped setups:** set `[update] api_base_url` (or `HESPA_UPDATE_API_URL`, which wins) to any server answering `GET <base>/repos/<owner>/<repo>/releases/latest` with a GitHub-style release JSON (`tag_name`, `body`, `html_url`, `draft`, `prerelease`, `assets[].name/.browser_download_url/.size`). Assets are fetched from their `browser_download_url`s and must still carry the official signature. URLs must be `https://`; plain `http://` is accepted only for loopback hosts.
- **Package managers and source builds never self-replace:** `cargo install` and Homebrew installs, and binaries in directories the daemon cannot write, only report new versions together with the command to run (`cargo install --git … --force hespa-cli`, `brew upgrade hespa`, or the installer one-liner). Binaries running from a cargo `target/` directory never check at all.
- **Version mismatch:** after an update, a TUI or Web PWA that is still running the older version shows a notice to restart it.

---

## TUI Keybindings (macOS-Native)

Hespa uses macOS-safe shortcuts (`Ctrl`, `Shift+Tab`, plain single-key prompts, and clickable header/footer/sidebar controls) with zero `Option`/Meta bindings.

| Control | Action |
|---|---|
| `Ctrl+L` | Model picker (`/model`) |
| `Ctrl+G` | Reasoning effort picker (`/effort`) |
| `Shift+Tab` | Cycle permission mode (`/mode`; `/mode auto` selects Claude Code's classifier-based `auto` mode; Codex maps it to its `auto_review` approvals reviewer, Gemini and Antigravity treat it like `manual`) |
| Clickable UI pills & sidebar | Click Sidebar Workspace Dock bots/threads, top-bar nav (`Chat`, `Kanban`, `Playbooks`, `Memory`, `Rooms`, `Jobs`, `Inbox`, `Hooks`, `Audit`, `Hosts`), composer `model · effort · mode` pills, and `[copy]` buttons on fenced code blocks |
| `/` | Open live slash-command popup (Hespa commands + native Claude Code commands) |
| `@` | Open inline `@`-ContextRef autocomplete popup (`@file:`, `@folder:`, `@diff`, `@staged`, `@git:5`) |
| `Ctrl+K` | Open structured Main Menu / Command Palette (`/menu`) |
| `Ctrl+P` | Open Inbox digests & `USER.md` proposals (`/inbox`) |
| `Ctrl+R` | Needs You: everything waiting for you across bots and hosts (`/needs`); `y` allow/approve/resume, `a` always, `n` deny/reject, `r` reply, `x` ack, `Enter` answer / review / open, `R` refresh |
| `Ctrl+X` | Mission Control: everything running (`/ps`); `x` interrupt / stop, `p` pause/resume goals and loops, `y` resume a waiting run now (`x` twice cancels the wait), `Enter` open session |
| `Shift+Enter` / `Option+Enter` / `Ctrl+J` / `\` + `Enter` | Insert newline in composer (`Enter` sends). `Shift+Enter` needs a terminal with the kitty keyboard protocol (Ghostty, kitty, WezTerm, iTerm2, Alacritty, foot); the other chords work everywhere (`Option+Enter` needs Option-as-Meta on macOS) |
| `Tab` / `↓` / click | Focus the prompt bar above the composer (`Tab` from the composer, `↓` from the bottom of the chat). Prompt shortcuts act **only** while the bar has focus, so typing "yes, but…" in the composer never answers a prompt. `←` / `→` + `Enter` run the highlighted button, `Esc` returns to the composer. A newly arrived prompt takes focus by itself only when the composer is empty and nothing was typed or pasted into the composer in the last 2 s (answering a prompt does not count, so chained prompts take focus one after another); otherwise it shows "Tab to focus". Focus never carries over from one prompt to the next |
| `y` / `a` / `n` | Focused permission prompt: **Allow once** / **Always allow** (only when Claude suggests a rule, shown on the bar, e.g. `Bash(npm test:*)`) / **Reject** (supports rejection reason) |
| `o` / `Enter` | Focused prompt bar: open a pending **question** (`AskUserQuestion`: pick options or type your own answer) or **plan review** (`ExitPlanMode`: approve & auto-accept edits / approve & review manually / keep planning with feedback) |
| `[` / `]`, `o` / `Enter` (chat pane), `/output` | Select the previous / next tool card and open the selected (or latest) one in the **full-output pager**. Truncated cards, diffs and thoughts end in a clickable `… +N more lines` row. Pager: `j`/`k` scroll, `Space`/`b` page, `g`/`G` top / end, `/` search, `n`/`N` next / previous match, `c` copy all, `Esc` close |
| `Ctrl+N` | Create a new bot |
| `Ctrl+B` | Open a new sub-thread (use `/worktree` for an isolated Git worktree) |
| `Ctrl+F` | Full-text history search (SQLite FTS5) |
| `Ctrl+O` | Expand / collapse tool calls and diffs |
| `Ctrl+E` | Expand / collapse thinking blocks |
| `Ctrl+M` | Toggle mouse capture (for native terminal drag-select) |
| `Ctrl+\` | Toggle collapsible Sidebar Workspace Dock |
| `Ctrl+Y` | Copy latest assistant reply to clipboard |
| `F1` | Keybindings & slash-command help |
| `Ctrl+C` | Like Claude Code: clears a non-empty composer (`↑` brings the text back), interrupts a running turn when the composer is empty, otherwise shows "Press Ctrl+C again to exit"; a second `Ctrl+C` within 1.5 s exits |
| `Ctrl+D` / `Ctrl+Q` | Quit (`Ctrl+D` only on an empty composer; with text it deletes the character under the cursor) |

Useful slash commands inside the composer include `/goal`, `/loop`, `/kanban`, `/playbooks`, `/hooks`, `/btw`, `/bg`, `/handoff`, `/save`, `/model`, `/effort`, `/mode`, `/theme`, `/worktree`, `/rewind`, `/memory`, `/remember` (`<note>` or `<subject> | <predicate> | <object>`), `/room`, `/audit`, `/quota`, `/tasks`, `/image`, `/output`, `/hosts`, `/inbox`, `/jobs`, `/knowledge`, `/library`, `/catalog`, `/recipes`, and any native CLI slash commands reported on session init. `/rewind` first saves the current state, including uncommitted and untracked files, as `refs/hespa/rewind-backups/<timestamp>` (the newest 20 are kept), so a rewind can always be undone with `git restore --source=<ref> --worktree -- .`.

## Web PWA Links & Shortcuts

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

| Shortcut | Action |
|---|---|
| `⌘/Ctrl+K` | Command palette |
| `⌘/Ctrl+1`–`9` (`Alt+1`–`9` in a browser tab) | Switch to bot 1–9 |
| `⌘/Ctrl+N` (`Alt+N` in a browser tab) | New thread |
| `⌘/Ctrl+.` | Interrupt the running turn |
| `⌘/Ctrl+/` or `/help` | Keyboard shortcuts & slash commands |
| `↑` / `↓` in an empty composer | Previous / next prompt of this thread (kept in the browser's local storage) |

---

## Anthropic Subscription vs. API Key Usage

Anthropic's policies regarding third-party tools invoking Claude Code with consumer `claude.ai` subscriptions have evolved repeatedly during 2026. Hespa is designed to stay transparent regardless of policy shifts:

1. **No bundling or patching:** Hespa never distributes, forks, or modifies the proprietary Claude Code binary. Users install and manage the official CLI themselves.
2. **No token or keychain scraping:** Hespa never reads `~/.claude` credentials, never queries OS keychains, and never proxies or spoofs client identities.
3. **API Keys & Custom Endpoints are first-class:** Every bot declares an explicit `AuthMode` (`Subscription`, `ApiKey { env_var }`, or `CustomEndpoint { base_url, api_key_env }`). In `Subscription` mode, `ANTHROPIC_API_KEY` and `ANTHROPIC_BASE_URL` are scrubbed from the child process environment; in `ApiKey` or `CustomEndpoint` mode, only the explicitly named key and URL are passed through.
4. **Your responsibility:** Before using a consumer subscription with any external harness, review Anthropic's current Consumer Terms of Service and Claude Code documentation. If you require guaranteed commercial or automated usage terms, configure your bots with an API key (`--api-key-env`).

---

## Workspace Structure

```text
crates/
├── hespa-proto     # Versioned WebSocket v5 frames, domain types (goals, loops, kanban, playbooks, hooks, deliverables), and HespaConfig
├── hespa-memory    # Bi-temporal ACT-R cognitive memory engine (memory.db, FTS5, power-law decay, 1-hop spreading)
├── hespa-engine    # Engine traits, untouched Claude Code / Codex / Gemini / Antigravity adapters, persistent session resume, replay fixtures
├── hespa-channels  # Telegram, Discord, Slack bridges plus Matrix, Signal and Email on a shared chat core (allowlists, pairing, routes, retry queue, deliverables)
├── hespa-web       # Embedded React/TypeScript/Tailwind/shadcn Web PWA (frontend/ -> assets/) served straight from the daemon binary
├── hespa-daemon    # Single-owner SQLite + FTS5 store, session manager, Playbooks, Coding Autopilot, Kanban, `@`-refs, deliverables, hooks, GitHub webhook, worktrees, War-Rooms, scheduler, audit, Tailscale mesh, loopback MCP
├── hespa-tui       # 60 FPS custom Ratatui TUI, Sidebar Workspace Dock, startup intro, markdown & diff renderer, full-canvas views, themes, demo mode
└── hespa-cli       # Single `hespa` binary entrypoint (daemon, service, tui, bot, session, send, kanban, playbook, epic, hook, goal, loop, export, btw, handoff, memory, inbox, room, audit, quota, host, doctor)
```

---

## Security & Contributing

- Security architecture, threat model, and vulnerability reporting: [SECURITY.md](SECURITY.md)
- Development workflow, architectural invariants, and Claude CLI replay-fixture policy: [CONTRIBUTING.md](CONTRIBUTING.md)
- Release history: [CHANGELOG.md](CHANGELOG.md)

## License

MIT — Copyright (c) 2026 Eduard Roehrig. See [LICENSE](LICENSE).
