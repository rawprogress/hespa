# Engines

An **engine** is the agent CLI that runs a bot's sessions. Hespa starts it as a child
process, streams its events, and answers its permission requests, but never changes its
system prompt, its native tools (`Bash`, `Read`, `Edit`, `WebSearch`, `Agent`, …), its
skills, its instruction files or its compaction.

| Engine | Binary | How Hespa talks to it |
|---|---|---|
| Claude Code | `claude` | Headless `stream-json` with the official control protocol (permission prompts, questions, plan reviews, live model/mode switch, context usage) |
| Codex CLI | `codex` | One warm `codex app-server` per session (JSON-RPC: steering, approvals, questions, resume, fork); falls back to `codex exec --json` |
| Gemini CLI | `gemini` | ACP (`gemini --acp`) when supported, otherwise headless `stream-json` |
| Antigravity CLI | `agy` | ACP (`agy acp`) when supported, otherwise headless `stream-json` |
| Any ACP agent | e.g. `opencode`, `goose` | [Agent Client Protocol](https://agentclientprotocol.com) over stdio |
| OpenAI-compatible endpoint | `opencode` | OpenCode over ACP with a generated per-bot provider config ([guide](../guides/openai-compatible-endpoints.md)) |

Binaries are found on `PATH`; override them with `claude_bin`, `codex_bin`, `gemini_bin`,
`agy_bin` in `config.toml`, the matching `--*-bin` flags or `HESPA_*_BIN` variables.
`hespa doctor` shows what was found.

## How Hespa extends an engine

Only through official surfaces:

- **Loopback MCP server.** Each session gets an MCP configuration that points at the
  daemon's `/mcp` endpoint with a per-session token, next to the bot's own MCP servers.
  This is where [Harness-MCP tools](../reference/mcp-tools.md) such as `thread_open`,
  `memory_recall` or `kanban_complete` come from.
- **Workspace files.** The bot [persona](bots.md#persona) and the shared
  [user profile](memory.md#user-profile) are written into the engine's instruction file
  (`CLAUDE.md`, `AGENTS.md` or `GEMINI.md`) as Hespa-managed blocks, and library skills are synced into the
  engine's skill folder (`.claude/skills/`, `.agents/skills/`, `.gemini/skills/`), with
  `agentskills.io` frontmatter added when a skill has none.
- **Hooks and the permission protocol.** Permission requests are answered through the
  engine's own approval mechanism; `tool_pre` guard hooks use Claude Code's `PreToolUse`
  hook callback.

## What Hespa uses from each engine

**Claude Code** (official `control_request` surfaces only):

- **Permission prompts, questions and plan reviews** arrive through the control protocol
  and are answered from any client.
- **Guard hooks:** when a `tool_pre` hook is enabled, the engine registers a `PreToolUse`
  hook callback, so the hook runs for every tool call, also in `bypassPermissions`. Warm
  processes restart at their next idle point when hooks change.
- **Live switches:** model and permission-mode changes use `set_model` /
  `set_permission_mode` without a restart, so the prompt cache stays warm.
- **Context meter:** context fill comes from turn results and `get_context_usage`;
  `compact_boundary` events render as a "Context compacted" marker.
- Sessions are named after the thread title, so they are recognizable in
  `claude --resume`. A notice appears once when the installed version is outside the
  pinned or tested range (`pin_claude_version`).

**Codex** (`codex app-server`, one warm process per session):

- Messages sent during a turn are steered into it (`turn/steer`); interrupts use
  `turn/interrupt`.
- Command, file-change, permission and MCP tool approvals become permission cards
  (allow once, allow for the session, deny); `requestUserInput` becomes a question card.
  An MCP tool allowed "always" is not asked again for the rest of the session.
- The Codex thread id is kept per session, so sessions resume after a daemon restart
  (`thread/resume`) and forks start from the parent thread (`thread/fork`).
- Token usage, rate limits, plan updates and reasoning summaries feed the context meter,
  the rate-limit display, the task list and the thinking stream.
- MCP servers are passed per thread; `~/.codex/config.toml` is never written.

## How sessions are rendered

All clients show the engine's own structure:

- Subagents are nested under their `Agent` cards (Claude Code, Codex).
- The engine's checklist (Claude Code `TodoWrite` / `TaskCreate` / `TaskUpdate`, Codex
  `todo_list`) is one task list that updates in place.
- Images returned by tools (MCP screenshots, `Read` of a PNG) appear as inline
  thumbnails in the Web PWA, as `[image: name WxH] open` rows plus `/image` in the TUI,
  as links in `hespa send` and exports, and as photo uploads in chat channels. They are
  stored under `<data_dir>/tool-images/<session_id>/` (PNG, JPEG, GIF or WebP, at most
  10 MiB each), included in backups, and removed with their session.

## Authentication

Engines log in with their own flows (`claude auth login`, `codex login`, …). Hespa never
reads credential files or keychains. Each bot has an explicit auth mode:

| Mode | Set with | Child environment |
|---|---|---|
| Subscription (default) | — | `ANTHROPIC_API_KEY` and `ANTHROPIC_BASE_URL` are removed |
| API key | `--api-key-env VAR` | only the named key is passed |
| Custom endpoint | `--api-key-env VAR --base-url URL` | only the named key and URL are passed |

`--api-key-env` names a variable in the daemon's environment or in `<data_dir>/secrets.env`.
`--api-key-stdin` stores a key there instead (mode `0600`, under a per-bot name), so it never
appears on the command line.

Hespa never bundles, forks or patches an engine binary, never reads `~/.claude`
credentials or OS keychains, and never proxies or spoofs client identities. Provider
policies on using consumer subscriptions with third-party tools change over time: review
the provider's current terms before using a subscription with any external harness, and
give bots an API key (`--api-key-env`) when you need guaranteed terms for automated use.

## Environment

Engine processes, sandbox runtimes and shell commands run by the daemon inherit only an
allowlist of the daemon's environment variables. Add names with
`[engine] env_passthrough = ["GH_TOKEN", "KUBECONFIG"]`; `HESPA_*` variables are never
passed.

## Usage limits

The Quota view (TUI `/quota`, Web PWA **Quota**, `hespa quota [--refresh] [--json]`)
shows each engine's usage-limit windows with how much is used and when each window
resets (in local time). Hespa only uses what the engine CLIs expose officially; it
never reads their credential files or calls a provider API with your login.

| Engine | Source | When |
|---|---|---|
| Claude Code | `rate_limit_event` in `stream-json` (`unifiedWindows`: 5-hour, weekly, per-model weekly such as Opus) | during turns |
| Codex CLI | app-server `account/rateLimits/updated` (primary/secondary window, plan) | during turns |
| Codex CLI | app-server `account/rateLimits/read` | on demand |
| Antigravity CLI | `agy usage --json` (per model group: 5-hour and weekly) | on demand |
| Gemini CLI | none: its headless output reports token usage, not limits | — |
| ACP agents | none: ACP `usage_update` covers the context window and cost only | — |

Engines without an official source are listed as *not reported by this engine*;
Hespa never estimates their limits.

- **Refresh** (`r` in the TUI modal, the Web button, `hespa quota --refresh`) runs the
  on-demand reads: a short-lived `codex app-server` that answers `account/rateLimits/read`
  (no thread is opened) and `agy usage --json`, both in a neutral working directory with
  the engine's usual environment.
- After a turn of a Codex or Antigravity bot, Hespa refreshes that engine in the
  background when its values are older than 10 minutes.
- The latest values per engine are kept in `hespa.db` (`engine_quotas`) and survive
  restarts. Values older than an hour are marked stale with their age; a window whose
  reset time has passed counts as unknown until the engine reports it again.
- Status per engine: *ok*, *near limit* (a window at 80 % or more), *limited* (a window
  used up or rejected by the engine) or *unknown*.
- The limits are shown, never enforced: Hespa does not skip or delay jobs because of
  engine usage. When a turn does hit a limit, the run is parked until the engine's
  reset time instead of retrying (see [Autopilot](autopilot.md)).

## Codex permission mapping

Hespa passes the permission mode explicitly on every turn, so `~/.codex/config.toml`
defaults never decide it:

| Hespa mode | Codex `approvalPolicy` | Sandbox | Approvals reviewer |
|---|---|---|---|
| `manual` | `untrusted` | `workspace-write` | user |
| `acceptEdits` | `on-request` | `workspace-write` | user |
| `auto` | `on-request` | `workspace-write` | `auto_review` |
| `plan` | `on-request` | `read-only` | user |
| `dontAsk` | `never` | `workspace-write` | user |
| `bypassPermissions` | `never` | `danger-full-access` | user |

`[engine.codex] transport = "exec"` forces the per-turn `codex exec --json` transport,
which cannot ask for approval.

## ACP agents

`hespa bot create <name> --acp-preset <gemini|agy|opencode|goose>` or
`--acp-command "<cmd> <args>"` runs any ACP agent as a bot. Hespa keeps one warm agent
process per session, maps its updates (text, thoughts, tool calls with diffs, plans,
modes, usage) onto Hespa events, and routes its permission requests through the normal
prompts. File access requested by the agent is limited to the workspace. See
[ACP agents and editor integration](../guides/acp-and-editors.md).

`--engine openai-compatible` creates an ACP bot on the OpenCode preset whose model comes
from an OpenAI-compatible endpoint (Venice, OpenRouter, Ollama, LM Studio, vLLM…). See
[OpenAI-compatible endpoints](../guides/openai-compatible-endpoints.md).
