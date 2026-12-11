<p align="center">
  <picture>
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/hespa-logo-light.png">
    <img src="docs/assets/hespa-logo-dark.gif" alt="Hespa: an Irukandji box jellyfish drawn in terminal block characters next to the HESPA wordmark. Tagline: autonomous agents, while you sleep." width="840">
  </picture>
</p>

<p align="center">
  <a href="https://github.com/rawprogress/hespa/actions/workflows/ci.yml?query=branch%3Amain+event%3Apush"><img src="https://github.com/rawprogress/hespa/actions/workflows/ci.yml/badge.svg?branch=main&amp;event=push" alt="CI"></a>
  <a href="https://github.com/rawprogress/hespa/releases/latest"><img src="https://img.shields.io/github/v/release/rawprogress/hespa?color=27272f" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-27272f" alt="MIT license"></a>
</p>

<p align="center">
  <a href="https://rawprogress.github.io/hespa/"><b>Documentation</b></a> ·
  <a href="#quickstart">Quickstart</a> ·
  <a href="docs/site/src/getting-started/demo.md">Try the demo</a> ·
  <a href="CHANGELOG.md">Changelog</a>
</p>

## What is Hespa?

If you use **Claude Code**, **Codex CLI** or **Gemini CLI**, Hespa turns them into a
team of bots that you can reach from your terminal, your browser and your phone, and that
keep working while you are away.

Hespa runs the official CLIs exactly as they are, with their own prompts, tools and
settings. It adds what happens *between* sessions: several bots side by side, isolated
work in Git branches, long-term memory, scheduled work, and one place for everything that
is waiting for you. It is a single program that runs on your own machine.

## Screenshots

<p align="center">
  <img src="docs/assets/web-desktop.png" alt="Hespa Web app in dark mode: a bot list on the left, a conversation in the middle with a task list and a permission prompt showing a code diff with Allow and Deny buttons." width="900">
  <br><sub>Web app: bots on the left, a conversation waiting for your approval.</sub>
</p>

<table>
  <tr>
    <td width="32%" align="center" valign="top">
      <img src="docs/assets/web-phone.png" alt="Hespa on a phone: the Needs You queue with a plan waiting for review and a permission prompt, each with approve buttons." width="260">
      <br><sub>On your phone: approve plans and edits.</sub>
    </td>
    <td width="68%" align="center" valign="top">
      <img src="docs/assets/tui-chat.svg" alt="Hespa terminal UI: bots and threads in a sidebar, a conversation with tool calls, a table and a code block, and a permission prompt above the message box.">
      <br><sub>Terminal UI: the same bots and threads.</sub>
      <br><br>
      <img src="docs/assets/tui-needs-you.svg" alt="Hespa terminal UI showing the Needs You queue, grouped into blocking an agent, needs a decision, and when you have time.">
      <br><sub>"Needs you": everything waiting for you, most urgent first.</sub>
    </td>
  </tr>
</table>

All screenshots come from the built-in demo, which needs no account or engine.

## Highlights

**Work with agents**

- **A team of bots.** Each bot has its own engine, model, project folder and role.
- **Safe parallel work.** Threads run in their own Git worktrees; review the diff, then merge or open a pull request.
- **Overnight autopilot.** Describe a feature; bots plan it, build it, review each other and open pull requests.

**Stay in control**

- **One inbox for decisions.** Permission prompts, plan reviews and questions from every bot, in one queue.
- **Careful with outside input.** Work triggered by email, webhooks or feeds asks before it acts.

**Keep context**

- **Memory.** Bots remember facts and preferences across sessions; you can review, export and delete them.
- **Routines.** Run work on a schedule or when something happens: a webhook, a changed file, a new feed item.

**Reach it from anywhere**

- **Terminal, browser and phone.** Install the Web app on your phone and get push notifications. Screenshots and other images show inline in the terminal too (iTerm2, kitty, Ghostty, WezTerm, Sixel terminals, or half blocks elsewhere).
- **Chat apps.** Talk to your bots from Telegram, Discord, Slack, Matrix, Signal or email.

**Simple to run**

- **One binary, your machine.** No cloud service, no telemetry, signed updates you can turn off.

Every feature works the same in the terminal UI, the Web app and the CLI.

## How it works

One background process, the **daemon**, runs on your machine. It starts the official
agent CLIs, keeps all state, and serves every way you talk to it.

```mermaid
flowchart LR
  subgraph clients["Where you work"]
    tui["Terminal UI"]
    web["Browser and phone"]
    cli["CLI and scripts"]
    chat["Chat apps"]
  end
  subgraph daemon["Hespa daemon, on your machine"]
    bots["Bots and threads"]
    memory["Memory"]
    jobs["Routines"]
    kanban["Kanban and autopilot"]
  end
  subgraph engines["Official agent CLIs, unchanged"]
    claude["Claude Code"]
    codex["Codex CLI"]
    gemini["Gemini CLI"]
  end
  clients <--> daemon
  daemon <--> engines
  classDef box fill:#18181b,stroke:#52525b,color:#f4f4f5
  class tui,web,cli,chat,bots,memory,jobs,kanban,claude,codex,gemini box
  style clients fill:transparent,stroke:#a1a1aa
  style daemon fill:transparent,stroke:#a1a1aa
  style engines fill:transparent,stroke:#a1a1aa
```

A typical night with the autopilot: you hand over a feature in the evening and find
reviewed pull requests in the morning.

```mermaid
flowchart LR
  idea["You describe<br/>a feature"] --> plan["Architect bot<br/>plans the tasks"]
  plan --> approve(["You approve<br/>the plan"])
  approve --> build["Coder bots build<br/>in worktrees"]
  build --> review["Reviewer bot on<br/>another engine"]
  review -- "changes" --> build
  review -- "approved" --> ship["Pull requests<br/>with green CI"]
  classDef box fill:#18181b,stroke:#52525b,color:#f4f4f5
  class idea,plan,approve,build,review,ship box
```

More in [Concepts](docs/site/src/concepts/overview.md) and
[Overnight autopilot](docs/site/src/guides/overnight-autopilot.md).

## Quickstart

```bash
# 1. Install (macOS and Linux, checksum-verified, installs to ~/.local/bin)
curl -fsSL https://raw.githubusercontent.com/rawprogress/hespa/main/install.sh | sh

# 2. Set up: finds your agent CLIs, writes a config, starts the daemon, creates a first bot
hespa onboard

# 3. Talk to your bot
hespa                                    # terminal UI
hespa send main "Summarize what this project contains"
# Web app: http://127.0.0.1:7420/
```

You need at least one agent CLI on your `PATH`, for example
`npm install -g @anthropic-ai/claude-code`. On Windows, run Hespa inside WSL2. Homebrew,
`cargo binstall`, container images, Nix, building from source and shell completions are
covered in [Install](docs/site/src/getting-started/install.md).

**Just looking?** The demo needs no agent CLI and leaves your own setup untouched:

```bash
hespa --demo               # terminal UI
hespa daemon run --demo    # Web app on http://127.0.0.1:7430/
```

## Coming from OpenClaw or Hermes?

`hespa import openclaw` or `hespa import hermes` brings over your agents, memory, skills
and routines. See [Switching from OpenClaw or Hermes](docs/site/src/guides/switching-from-openclaw-hermes.md).

## Documentation

The full documentation lives at **<https://rawprogress.github.io/hespa/>**.

| Section | What you will find |
|---|---|
| [Getting started](docs/site/src/getting-started/install.md) | Install, onboarding, your first bot, the demo |
| [Concepts](docs/site/src/concepts/overview.md) | How bots, threads, worktrees, memory and the autopilot fit together |
| [Guides](docs/site/src/guides/mobile-pairing.md) | Phone access, chat apps, notifications, routines, remote machines |
| [Recipes](docs/site/src/recipes/index.md) | Complete setups to copy |
| [Reference](docs/site/src/reference/cli.md) | Every command, config key and keyboard shortcut |
| [Comparison](docs/site/src/project/comparison.md) | Where Hespa fits next to other tools |
| [Stability](docs/site/src/project/stability.md) | Release channels, what stays compatible, deprecations and upgrade notes |

## Security, contributing, license

- **Security:** how Hespa handles permissions and secrets, and how to report a vulnerability: [SECURITY.md](SECURITY.md)
- **Contributing:** architecture rules and the development workflow: [CONTRIBUTING.md](CONTRIBUTING.md). Please follow the [Code of Conduct](CODE_OF_CONDUCT.md).
- **Help:** where to ask and what to include in a report: [SUPPORT.md](SUPPORT.md)
- **Stability:** releases are the stable channel and `main` (`:edge` image) is the edge; what stays compatible across upgrades: [Stability and breaking changes](docs/site/src/project/stability.md)
- **License:** MIT, see [LICENSE](LICENSE). Copyright (c) 2026 Eduard Roehrig.
