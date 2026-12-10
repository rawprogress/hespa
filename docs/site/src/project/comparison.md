# Comparison

This page describes where Hespa fits next to other ways of working with coding agents.
It sticks to how the approaches differ; other tools change quickly, so check their own
documentation for current features.

## Approaches

| | Engine CLI on its own | Agent frameworks and assistant platforms | Hespa |
|---|---|---|---|
| Who runs the agent loop | The CLI | The framework, against model APIs | The official CLI, unmodified |
| Native prompts, tools, skills, hooks | Yes | Replaced by the framework's own | Yes, untouched |
| Several agents side by side | Separate terminals | Usually | Equal bots, any engine per bot |
| Isolated work in Git worktrees with review and merge | Manual | Varies | Built in, per thread and per task |
| Long-term memory beyond the session | Engine-specific files | Usually | Bi-temporal facts, user profile, notes, full-text history |
| Scheduled and event-driven work | External cron | Usually | Jobs, webhooks, file watchers, loops, goals |
| Epic → reviewed, green pull requests overnight | No | Varies | Autopilot with cross-engine review, CI fixing, merge queue |
| Phone and chat access | Vendor apps, if any | Usually | Web PWA with pairing and push, Telegram, Discord, Slack |
| Clients | Terminal | Web or chat | TUI, Web PWA, CLI, chat, editor (ACP), OpenAI API |
| Deployment | One CLI | Often several runtimes | One static binary |

## Running an engine CLI directly

The official CLIs are excellent on their own, and Hespa keeps every bot workspace usable
with them. Hespa adds value when you run several agents, want work isolated and reviewed
before it reaches your branch, want agents to keep working while you are away, or want to
answer them from your phone.

## Agent frameworks and assistant platforms

Frameworks and personal-assistant platforms (for example OpenClaw or Hermes Agent)
typically run their own agent loop against model APIs, with their own tool set and
prompt. That gives them full control over the agent, at the cost of re-implementing what
the engine vendors build into their CLIs. Hespa takes the opposite trade-off: the engine
stays the vendor's, and Hespa only manages what happens around it. If you are coming from
one of these platforms, `hespa import` moves bots, memory, skills, MCP servers, routines
and channel settings over: see
[Switching from OpenClaw or Hermes](../guides/switching-from-openclaw-hermes.md).

## When Hespa is not the right fit

- You want to customize the agent loop itself (prompting, tool implementations,
  planning strategy). Use a framework that owns the loop.
- You need a hosted, multi-tenant service. Hespa is a single-user harness that runs on
  your own machine or server.
- You only ever run one agent in one terminal. The engine CLI alone is simpler.
