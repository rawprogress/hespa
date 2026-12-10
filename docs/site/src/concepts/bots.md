# Bots

A **bot** is a named agent. All bots are equal: there is no special "main" bot, and each
one has its own:

| Property | Set with |
|---|---|
| Engine | `--engine claude\|codex\|gemini\|antigravity\|acp` (`agy` works too), or `--acp-preset` / `--acp-command` |
| Model and reasoning effort | `--model`, `--effort` (`low` … `max`), live via `/model`, `/effort` |
| Permission mode | `--permissions`, live via `/mode` or `Shift+Tab` (see [Permissions](permissions.md)) |
| Persona | `--persona "…"`, written into the engine's instruction file |
| Auth | subscription, `--api-key-env`, or `--base-url` (see [Engines](engines.md#authentication)) |
| Sandbox | `hespa bot sandbox <bot> docker\|podman\|off` (see [Container sandbox](../guides/container-sandbox.md)) |
| Antigravity profile | `hespa bot update <bot> --isolated-profile on\|off\|default`, or the bot editor (see [Antigravity profile](../guides/acp-and-editors.md#isolated-antigravity-profile)) |
| Library | skills and MCP servers assigned from the central library |

```bash
hespa bot create coder --engine claude --model sonnet --effort high --persona "Systems Rust engineer"
hespa bot update coder --model opus --permissions manual
hespa bot list
hespa bot delete coder
```

Model and permission-mode changes reach a warm Claude Code process without a restart, so
its prompt cache stays warm.

## Workspace

Every bot has a workspace directory (default `~/hespa/bots/<name>`), an ordinary folder
with the engine's instruction file and skills. You can run the engine there yourself
(`cd ~/hespa/bots/coder && claude`) at any time; Hespa does not lock it. Deleting a bot
removes it from Hespa but leaves the directory on disk.

Point a bot at an existing repository by creating it with that workspace (the TUI and
Web bot editors ask for it), or open [worktree threads](worktrees.md) on it.

## Library

The library holds reusable skills (`SKILL.md` folders in the
[agentskills.io](https://agentskills.io) format) and MCP server definitions. Items are
assigned to bots and synced into each engine's own format:

```bash
hespa library catalog                  # curated MCP servers and skills, with availability on this host
hespa library add github               # add a catalog recipe
hespa library install https://example.com/SKILL.md --sha <sha256-or-commit>
hespa library list
```

Agents can propose new skills with the `skill_propose` MCP tool; they are activated right
away and recorded in the Inbox, or held for approval when `auto_confirm_evolution = false`.

## Bots talking to bots

Bots can message each other (`bot_message`, `remote_bot_message` for bots on
[remote hosts](../guides/remote-hosts.md)), create new bots (`bot_create`, presets only
for ACP), and meet in War-Rooms (`hespa room`, experimental).
