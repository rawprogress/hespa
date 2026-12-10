# Architecture

## Process model

```text
  ┌───────────────────────────┐   WebSocket v5 (/ws)   ┌──────────────────────────────────────────┐
  │  Ratatui TUI / CLI        │ ◀── Bearer + Origin ─▶ │  Hespa daemon (single owner)             │
  │  Embedded Web PWA (/)     │      local/Tailscale   │  ├─ SQLite + FTS5 (hespa.db, WAL)        │
  │  Chat bridges (6)         │                        │  ├─ Memory (memory.db)                   │
  └───────────────────────────┘                        │  ├─ Sessions, worktrees, checkpoints     │
                                                       │  ├─ Kanban, autopilot, goals, loops      │
  GitHub / jobs ───── POST /hooks/github, /hooks/{id} ▶│  ├─ Scheduler, hooks, notifications      │
  Remote hosts ◀───── Tailscale mesh ────────────────▶ │  ├─ OpenAI API (/v1), deliverables       │
  Phone push ◀─────── Web Push / ntfy ──────────────── │  └─ Loopback MCP server (/mcp)           │
                                                       │       ▲                    │             │
                                                       │       │ HTTP JSON-RPC      │ stream-json │
                                                       │       │ per-session token  │ / JSON-RPC  │
                                                       └───────┼────────────────────┼─────────────┘
                                                               │                    ▼
                                                       ┌──────────────────────────────────────────┐
                                                       │  Unmodified engine CLIs                  │
                                                       │  claude · codex · gemini · agy · ACP     │
                                                       └──────────────────────────────────────────┘
```

One `hespa` binary contains everything. Run as `hespa daemon`, it becomes the single
process that owns state; run as `hespa`, `hespa <command>` or `hespa acp`, it is a client.

## Crates

| Crate | Responsibility |
|---|---|
| `hespa-proto` | Wire frames (`ClientFrame`, `ServerFrame`), domain types and `HespaConfig`. Pure data, no I/O. |
| `hespa-memory` | Bi-temporal ACT-R memory engine on `memory.db`. |
| `hespa-engine` | Engine traits and the adapters for Claude Code, Codex, Gemini, Antigravity and ACP; stream parsing, session resume, container sandbox, replay engine for tests. |
| `hespa-channels` | Telegram, Discord, Slack, Matrix, Signal and Email bridges on a shared chat core; they talk to the daemon only over `/ws`. |
| `hespa-web` | The Web PWA (React, TypeScript, Vite, Tailwind CSS, shadcn/ui), built into static assets that are embedded in the binary. |
| `hespa-daemon` | The store, session manager, scheduler, Kanban and autopilot, MCP server, HTTP and WebSocket server, notifications, mesh. |
| `hespa-tui` | The Ratatui terminal UI, including demo mode. |
| `hespa-cli` | The `hespa` binary: daemon lifecycle, OS service, TUI launcher, ACP server, onboarding and all CLI commands. |

The dependency graph is acyclic; only `hespa-daemon` opens the databases.

## Life of a turn

1. A client sends `send_message` for a session. The daemon stores the message (with its
   `delivery_id`, so resends are ignored), expands `@` references, records a Git
   checkpoint, and queues the turn.
2. The session manager makes sure a warm engine process exists for the session. It
   writes an ephemeral MCP config (per-session token, `0600`) and starts the engine with
   the bot's model, permission mode and an allowlisted environment, inside the container
   sandbox when configured.
3. Engine output (text deltas, thinking, tool calls, permission requests, usage) is
   parsed into `SessionEvent`s, stored with a monotonic `seq`, and broadcast to every
   subscribed client.
4. Permission requests wait for the first answer from any client, chat button or push
   action; `tool_pre` hooks run before every tool call.
5. When the turn completes, goals run their quality gates, Kanban tasks advance,
   deliverables are registered, and notifications go out.

## Design records

The reasoning behind these choices is written down in short
[decision records](adr/index.md).
