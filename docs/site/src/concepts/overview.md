# Concepts overview

```text
  TUI · Web PWA · CLI · Telegram/Discord/Slack · OpenAI API · editor ACP
                        │  WebSocket /ws (Bearer + Origin check)
                        ▼
 ┌──────────────────────────────────────────────────────────────────┐
 │ Daemon (single owner of all state)                               │
 │  bots · sessions/threads · worktrees · memory · jobs · kanban    │
 │  goals/loops · autopilot · hooks · notifications · loopback MCP  │
 └───────────────┬───────────────────────────────▲──────────────────┘
                 │ spawns, stream-json / JSON-RPC │ MCP tools (/mcp)
                 ▼                                │
 ┌──────────────────────────────────────────────────────────────────┐
 │ Engine CLIs, unmodified: claude · codex · gemini · agy · ACP      │
 └──────────────────────────────────────────────────────────────────┘
```

| Concept | In one sentence |
|---|---|
| [Daemon](daemon.md) | One long-running process that owns the databases, runs the engines and serves every client. |
| [Engines](engines.md) | The official agent CLIs that do the actual work; Hespa drives them, it does not replace them. |
| [Bots](bots.md) | A named agent: engine, model, permission mode, persona and a workspace directory. |
| [Sessions and threads](sessions-and-threads.md) | Each bot has a Main thread plus any number of sub-threads, each with its own engine session. |
| [Worktrees](worktrees.md) | A thread can work in its own Git worktree and branch, reviewed and merged like a pull request. |
| [Permissions](permissions.md) | How tool calls are approved: per-bot modes, prompts in every client, guard hooks. |
| [Memory](memory.md) | Long-term facts, the user profile, shared knowledge notes and full-text history. |
| [Channels](channels.md) | Telegram, Discord, Slack, Matrix, Signal and email bridges, plus push notifications. |
| [Jobs and routines](jobs.md) | Scheduled, webhook-triggered or file-triggered prompts and system actions. |
| [Kanban](kanban.md) | Boards of tasks that bots pick up, review and complete. |
| [Goals and loops](goals-and-loops.md) | Keep a thread working until a checked condition holds, or re-run a prompt on a schedule. |
| [Autopilot](autopilot.md) | Epic planning, cross-engine review, pull requests, CI fixing and merging without a person in the loop. |

Two cross-cutting views help when several things run at once:

- **Needs you** lists everything waiting for a person across all bots (and remote hosts):
  permission prompts, questions, plan reviews, blocked tasks, failed gates, paused goals,
  failed jobs, proposals, Inbox items, and unattended runs the autopilot stopped
  (*Stalled*, *Restart loop*). It is answered in place. TUI `Ctrl+R` / `/needs`, Web
  *Needs you*, `hespa needs`, `/needs` in chat channels.
- **Mission Control** lists everything running right now, including runs waiting for a
  rate-limit reset and Kanban cards awaiting CI, with interrupt, stop, pause, and
  resume now / cancel for waiting runs. TUI `Ctrl+X` / `/ps`, Web *Running*, `hespa ps`.
