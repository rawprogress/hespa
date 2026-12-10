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

Binaries are found on `PATH`; override them with `claude_bin`, `codex_bin`, `gemini_bin`,
`agy_bin` in `config.toml`, the matching `--*-bin` flags or `HESPA_*_BIN` variables.
`hespa doctor` shows what was found.

## How Hespa extends an engine

Only through official surfaces:

- **Loopback MCP server.** Each session gets an MCP configuration that points at the
  daemon's `/mcp` endpoint with a per-session token, next to the bot's own MCP servers.
  This is where [Harness-MCP tools](../reference/mcp-tools.md) such as `thread_open`,
  `memory_recall` or `kanban_complete` come from.
- **Workspace files.** The bot persona is written into the engine's instruction file
  (`CLAUDE.md`, `AGENTS.md` or `GEMINI.md`), and library skills are synced into the
  engine's skill folder (`.claude/skills/`, `.agents/skills/`, `.gemini/skills/`).
- **Hooks and the permission protocol.** Permission requests are answered through the
  engine's own approval mechanism; `tool_pre` guard hooks use Claude Code's `PreToolUse`
  hook callback.

## Authentication

Engines log in with their own flows (`claude auth login`, `codex login`, …). Hespa never
reads credential files or keychains. Each bot has an explicit auth mode:

| Mode | Set with | Child environment |
|---|---|---|
| Subscription (default) | — | `ANTHROPIC_API_KEY` and `ANTHROPIC_BASE_URL` are removed |
| API key | `--api-key-env VAR` | only the named key is passed |
| Custom endpoint | `--api-key-env VAR --base-url URL` | only the named key and URL are passed |

Before using a consumer subscription with any third-party harness, check the provider's
current terms. For guaranteed automated use, give the bot an API key.

## Environment

Engine processes, sandbox runtimes and shell commands run by the daemon inherit only an
allowlist of the daemon's environment variables. Add names with
`[engine] env_passthrough = ["GH_TOKEN", "KUBECONFIG"]`; `HESPA_*` variables are never
passed.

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
