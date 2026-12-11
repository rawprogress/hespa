# Bots

A **bot** is a named agent. All bots are equal: there is no special "main" bot, and each
one has its own:

| Property | Set with |
|---|---|
| Engine | `--engine claude\|codex\|gemini\|antigravity\|acp` (`agy` works too), or `--acp-preset` / `--acp-command` |
| Model and reasoning effort | `--model`, `--effort` (`low` … `max`), live via `/model`, `/effort` |
| Permission mode | `--permissions`, live via `/mode` or `Shift+Tab` (see [Permissions](permissions.md)) |
| Persona | `--persona "…"`, written into the engine's instruction file (see [Persona](#persona)) |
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

## Persona

The persona is stored in Hespa's database and written into the bot workspace's
instruction file for its engine: `CLAUDE.md` (Claude Code), `AGENTS.md` (Codex,
Antigravity, ACP agents, endpoint bots) or `GEMINI.md` (Gemini CLI). Hespa keeps it
between markers, next to other blocks it manages in the same file:

```text
# coder

<!-- hespa:persona -->
Systems Rust engineer
<!-- /hespa:persona -->

<!-- hespa:user-core -->
...shared user profile (see Memory)...
<!-- /hespa:user-core -->

<!-- hespa:evo:1a2b3c4d -->
...an evolved context rule, once approved...
<!-- /hespa:evo:1a2b3c4d -->
```

When you edit the persona (Web or TUI Edit Bot, `/persona`, or
`hespa bot update <bot> --persona "…"`), Hespa replaces only the text between the persona
markers, in every one of these files that exists in the workspace, and creates the active
engine's file if it is missing. Evolved context, the user profile block and anything you
wrote elsewhere in the file stay exactly as they are. Switching the engine writes the
persona into the new engine's file.

Files written by earlier Hespa versions have no persona markers. On the next persona
edit, the text between the `# <name>` heading and the first Hespa block is converted to
the marked region if it still matches the previous persona. If you changed that text by
hand, Hespa leaves the file alone and shows a warning with its path. You can then edit the
file yourself or overwrite its persona text (evolved context and the profile block are
kept): **Overwrite** in the Web warning, `/persona overwrite` in the TUI, or
`hespa bot update <bot> --force-persona`. Instruction files without any Hespa block (your
own file or a repository's) are never written to.

Engines read their instruction file when a conversation starts, so a running
conversation keeps the previous persona: the new one applies from the next conversation
(`/clear` or a new thread). Clients say so after a persona edit.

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
