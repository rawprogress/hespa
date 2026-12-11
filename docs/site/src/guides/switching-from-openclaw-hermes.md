# Switching from OpenClaw or Hermes

`hespa import` reads an existing OpenClaw or Hermes Agent installation and recreates its agents, memory, skills, MCP servers, scheduled jobs and chat-channel settings in Hespa. The source installation is only read, never changed.

## Prerequisites

- Hespa is installed and the daemon is running (`hespa daemon status`; see [Install](../getting-started/install.md)).
- At least one engine CLI is installed and logged in, so the imported bots can run (`hespa doctor`).
- The source installation is on the same machine, or you copied its state directory (for example from a backup).

## Steps

1. **Preview the import.** Without flags the command is a dry run. It finds the source by itself: OpenClaw in `$OPENCLAW_STATE_DIR` or `~/.openclaw`, Hermes in `$HERMES_HOME` or `~/.hermes`.

   ```bash
   hespa import openclaw
   hespa import hermes --profile work      # a specific Hermes profile
   hespa import hermes ~/backup/hermes     # a copied state directory
   ```

   Every line of the plan is marked:

   | Mark | Meaning |
   |---|---|
   | `+` | New, will be created |
   | `=` | Already exists in Hespa, left alone |
   | `-` | Skipped, with the reason |

2. **Choose the engine** (optional). The engine of each imported bot is inferred from the model provider in the source; without a match it is Claude Code. Override it for every imported bot with `--engine`, or rename a single agent with `--bot`:

   ```bash
   hespa import openclaw --engine codex
   hespa import hermes --bot assistant
   ```

3. **Apply the plan.**

   ```bash
   hespa import openclaw --apply
   ```

   The command runs through the daemon. Re-running it is safe: only what is still missing is added.

4. **Set the secrets.** Tokens are not copied by default. The report names each environment variable to set (for example the Telegram bot token). Export them in the daemon's environment, or let the import write them:

   ```bash
   hespa import hermes --apply --include-secrets
   ```

   With `--include-secrets`, channel tokens go to `<data_dir>/secrets.env` (mode `0600`). The daemon reads that file after its own process environment and ignores it when group or others can read it. Literal secrets in MCP server definitions are kept as they are instead of being replaced by `${VAR}` references.

5. **Restart the daemon** if channel sections were added, so the bridges start: `hespa daemon stop && hespa daemon start` (or restart the OS service).

6. **Check the result** in any client: `hespa bot list`, `hespa memory list`, `hespa library list`, `hespa job list`, the TUI sidebar, or the Web PWA navigation panel.

## What is imported

| Source | Becomes in Hespa |
|---|---|
| Agents / profiles and their model | [Bots](../concepts/bots.md) (engine from the model provider, `--engine` overrides) |
| `SOUL.md`, `IDENTITY.md`, personality, system prompt, `AGENTS.md` rules | The bot persona, seeded into `CLAUDE.md` / `AGENTS.md` / `GEMINI.md`; the original files are copied to `<workspace>/imported/<source>/` |
| `USER.md` | Global [memory](../concepts/memory.md) facts about the user |
| `MEMORY.md`, Hermes `memories/` | Memory facts scoped to the bot |
| Skills (`SKILL.md` folders) | Library skills assigned to the bot; bundled and hub-cached skills are skipped |
| MCP servers | Library MCP items; literal secrets become `${VAR}` references |
| Cron jobs (cron, interval, one-shot) | [Routines](../concepts/jobs.md) with the same schedule, delivery and enabled state |
| Telegram, Discord and Slack channels and allowlists | `[telegram]`, `[discord]`, `[slack]` sections in `config.toml`, only when the section does not exist yet |

Skipped, with a reason in the plan: daily logs, heartbeat checklists, cron jobs whose payload is a shell command, channels Hespa has no bridge for, and similar items.

## Differences to expect

- **The agent loop is the engine's own.** Hespa runs Claude Code, Codex, Gemini CLI or an ACP agent unchanged, so tools, slash commands and compaction behave as in that CLI. The imported persona is placed in the workspace instructions file the engine reads.
- **Memory is pull-based.** Imported facts are recalled by the agent through the `memory_recall` tool instead of being pasted into every prompt. See [Memory](../concepts/memory.md).
- **Channels use allowlists.** Only chats and users on the imported allowlists can talk to a bot. New direct messages get a pairing code; see [Chat channels](chat-channels.md).

## Troubleshooting

- **"No installation found"**: pass the state directory as the path argument, or `--profile` for a non-default profile.
- **A bot runs on the wrong engine**: `hespa bot update <bot> --engine <engine>` (or edit the bot in the TUI or Web PWA).
- **A channel section was skipped**: an existing `[telegram]`, `[discord]` or `[slack]` section is never overwritten. Merge the allowlist by hand.

## See also

- [`hespa import`](../reference/cli.md#hespa-import) in the CLI reference
- [Bots](../concepts/bots.md), [Jobs and routines](../concepts/jobs.md), [Channels](../concepts/channels.md)
- [Comparison](../project/comparison.md)
