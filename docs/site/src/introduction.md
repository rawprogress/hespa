# Hespa

Hespa is an open-source agent harness written in Rust. It runs the official agent CLIs
(**Claude Code**, **Codex CLI**, **Gemini CLI**, the optional **Antigravity CLI**, and any
[Agent Client Protocol](https://agentclientprotocol.com) agent) **unmodified**, and adds
everything that happens *between* their sessions: several bots side by side, isolated
threads in Git worktrees, an autopilot that turns an epic into reviewed pull requests,
long-term memory, scheduled routines, chat bridges, phone access, and one queue of
everything that is waiting for you.

> **Core rule:** Hespa works *around* the CLI, never *inside* it. The CLI owns everything
> inside a session (system prompt, native tools, skills, `CLAUDE.md`, hooks, compaction);
> Hespa owns everything between sessions.

Hespa ships as one static binary, `hespa`, that contains:

- the **daemon**, which owns all state (SQLite) and the engine processes,
- a **terminal UI** (Ratatui),
- an embedded **Web PWA** for desktop and phone browsers,
- the **CLI** used throughout this book,
- bridges for **Telegram, Discord, Slack, Matrix, Signal and email**, an **OpenAI-compatible HTTP API**, an
  **editor ACP server**, and an OS service installer.

Every user-facing feature is available in the TUI, the Web PWA and the CLI.

## Where to start

| If you want to … | Read |
|---|---|
| Install Hespa and talk to your first bot | [Install](getting-started/install.md), [Onboarding](getting-started/onboarding.md), [Your first bot](getting-started/first-bot.md) |
| Look around without installing an engine | [Offline demo](getting-started/demo.md) |
| Understand how the pieces fit together | [Concepts](concepts/overview.md) |
| Move over from OpenClaw or Hermes | [Switching from OpenClaw or Hermes](guides/switching-from-openclaw-hermes.md) |
| Approve agents from your phone | [Phone access and pairing](guides/mobile-pairing.md) |
| Let agents work through the night | [Overnight autopilot](guides/overnight-autopilot.md) |
| Look up a command or a config key | [CLI](reference/cli.md), [config.toml](reference/config.md), [.hespa.toml](reference/hespa-toml.md) |
| Compare Hespa with other tools | [Comparison](project/comparison.md) |

## Principles

- **Untouched engines.** Hespa never replaces an engine's system prompt or native tools.
  It extends them only through official surfaces: a loopback MCP server, generated
  workspace files, hooks and the permission protocol. See
  [ADR 0001](project/adr/0001-untouched-engine-clis.md).
- **No credential scraping.** Engines log in with their own official flows; Hespa never
  reads `~/.claude`, OS keychains or tokens. Bots can use explicit API keys instead.
- **Your machine, your data.** All state lives in Hespa's data directory. There is no
  telemetry; the only outbound call Hespa makes on its own is the update check, which
  can be turned off.
- **Optional tools stay optional.** `gh`, `tailscale`, `docker`/`podman`, `ffmpeg`,
  `yt-dlp`, `whisper-cli` and similar tools are detected on `PATH` at runtime. Without
  them, the related feature explains what is missing instead of failing.
- **Free autonomous execution.** Hespa does not throttle agents or cap their spend; it
  recovers from rate limits and restarts instead.
