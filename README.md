<p align="center">
  <picture>
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/hespa-logo-light.png">
    <img src="docs/assets/hespa-logo-dark.gif" alt="Hespa: an Irukandji box jellyfish drawn in terminal block characters next to the HESPA wordmark. Tagline: autonomous agents, while you sleep." width="840">
  </picture>
</p>

# Hespa

**Hespa** is an open-source agent harness written in Rust. It runs the official agent
CLIs (**Claude Code**, **Codex CLI**, **Gemini CLI**, the optional **Antigravity CLI**, and
any [Agent Client Protocol](https://agentclientprotocol.com) agent) **unmodified** and adds
everything that happens *between* their sessions.

> **Core rule:** Hespa works *around* the CLI, never *inside* it. Each engine keeps its
> native system prompt, tools, skills, `CLAUDE.md`, hooks, auto-memory and compaction.

**Documentation: <https://rawprogress.github.io/hespa/>** (source in [`docs/site/`](docs/site/src/SUMMARY.md))

## What you get

- **Equal bots on any engine**, each with its own workspace, model, permission mode and
  persona, optionally in a fail-closed Docker/Podman sandbox.
- **Threads and Git worktrees**: isolated sub-threads with file-by-file diff review,
  merge, pull requests and `/rewind` checkpoints.
- **Autopilot**: `hespa epic` plans a Kanban DAG for your approval, coders work in
  (stacked) worktrees with quality gates, a reviewer on another engine approves or sends findings back, and the daemon
  opens pull requests, fixes red CI and merges green ones, overnight.
- **"What needs me?" and Mission Control**: one queue of everything waiting for you,
  answerable in place, and one view of everything running.
- **Memory**: bi-temporal facts with stemmed, indexed ACT-R recall (optional embeddings),
  export, review and hard delete, a shared user profile, knowledge notes plus a read-only
  vault (e.g. Obsidian), and full-text history of every session.
- **Routines**: cron, interval, one-shot, heartbeat, webhook, file, feed and calendar
  triggers with zero-token pre-checks, scratchpads and ready-made recipes; goals and loops.
- **Everywhere you are**: a terminal UI, an embedded Web PWA with phone pairing and push
  notifications, Telegram, Discord, Slack, Matrix, Signal and email bridges with approval
  buttons, voice-note transcription and spoken replies, `ntfy` with priorities, quiet hours
  and escalation, an OpenAI-compatible API, an editor ACP server, and remote hosts over
  Tailscale with `@bot@host` routing.
- **Safe with outside content**: sessions that read email, webhooks, feeds or GitHub
  events drop to `manual` approvals and a read-only tool set unless you trust that source.
- **One static binary**, one daemon that owns all state, no telemetry, signed
  self-updates you can turn off.

Every feature is available in the TUI, the Web PWA and the CLI.

## Quickstart

```bash
# 1. Install (macOS and Linux; checksum-verified, installs to ~/.local/bin)
curl -fsSL https://raw.githubusercontent.com/rawprogress/hespa/main/install.sh | sh

# 2. Set up: detects engine CLIs, writes the config, starts the daemon, creates a first bot
hespa onboard

# 3. Talk to a bot from the TUI, the Web PWA (http://127.0.0.1:7420/) or the CLI
hespa
hespa send main "Summarize what this workspace contains"

# Look around without any engine installed
hespa --demo               # TUI
hespa daemon run --demo    # Web PWA on http://127.0.0.1:7430/
```

You need at least one engine CLI on `PATH` (for example
`npm install -g @anthropic-ai/claude-code`). Other install options (container image,
building from source) are in [Install](docs/site/src/getting-started/install.md).

## Documentation

| | |
|---|---|
| [Getting started](docs/site/src/getting-started/install.md) | Install, onboarding, your first bot, the offline demo |
| [Concepts](docs/site/src/concepts/overview.md) | Daemon, engines, bots, threads, worktrees, permissions, memory, channels, jobs, Kanban, goals, autopilot |
| [Guides](docs/site/src/guides/switching-from-openclaw-hermes.md) | Switching from OpenClaw or Hermes, phone pairing, notifications, overnight autopilot, routines, chat channels, voice, remote hosts, hub, sandbox, ACP, OpenAI API, hooks, Playbooks, backups and updates |
| [Recipes](docs/site/src/recipes/index.md) | End-to-end setups to copy |
| [Reference](docs/site/src/reference/cli.md) | CLI, `config.toml`, `.hespa.toml`, TUI keys, Web links, MCP tools, wire protocol |
| [Project](docs/site/src/project/architecture.md) | Architecture, decision records, comparison, security |

## Security, contributing, changelog

- Security model and vulnerability reporting: [SECURITY.md](SECURITY.md)
- Architectural invariants and development workflow: [CONTRIBUTING.md](CONTRIBUTING.md)
- Release history: [CHANGELOG.md](CHANGELOG.md)

## License

MIT. Copyright (c) 2026 Eduard Roehrig. See [LICENSE](LICENSE).
