# Onboarding

The first time you run `hespa` without a config file, Hespa starts a five-step setup
wizard. You can run it again at any time:

```bash
hespa onboard          # also available as `hespa setup`
```

## What the wizard does

1. **Engine CLIs.** Detects `claude`, `codex`, `gemini`, `agy` and ACP agents on `PATH`,
   offers to install missing ones and checks their sign-in. Every command is shown and
   confirmed before it runs.
2. **Optional tools.** Checks the Playbook media tools (`yt-dlp`, `ffmpeg`,
   `whisper-cli`, `pdftotext`, …), container runtimes for the sandbox, and Tailscale.
3. **Appearance, network and background service.** Asks for the daemon bind address and
   the theme, saves `config.toml`, optionally configures private Tailscale Serve, and
   offers to install the daemon as an OS service (`launchd` on macOS, `systemd --user` on
   Linux) so it keeps running after you log out.
4. **Daemon and starter bots.** Starts the daemon, creates your first bot and offers
   ready-made [routine recipes](../guides/reminders-and-routines.md) such as a weekday
   morning briefing. You pick the bot's engine and its permission mode (see below).
5. **Ready.** Prints the config path, data directory, Web PWA URL and what was created,
   and offers to open the TUI.

## Engine and permission mode of the first bot

Every client (`hespa onboard`, the TUI and the Web PWA wizard, and New Bot) lists the
engines with their state and only creates a bot that can run:

- **ready**: installed and signed in.
- **sign in needed**: installed, but no sign-in was detected. The bot can still be
  created (API-key setups are not always detected); the sign-in command is shown
  (`claude auth login`, `codex login`).
- **not installed**: the bot is not created; the install command is shown instead.
- **OpenAI-compatible endpoint** (Venice, OpenRouter, Ollama, LM Studio, vLLM, …): needs
  [OpenCode](../guides/openai-compatible-endpoints.md) on `PATH`; the wizard then asks
  for the base URL, an optional API key and a model from the endpoint's list.

The permission mode decides what the bot may do without asking you, and each choice is
explained in one sentence where you pick it:

| Mode | What the bot may do without asking |
|---|---|
| `bypass` (**default**) | Runs shell commands, edits files and uses the network without asking you. |
| `accept-edits` | Edits files in its workspace without asking; asks before shell commands and other risky actions. |
| `manual` | Asks you before every shell command, file edit or other risky action. |
| `plan` | Only reads and plans; shows you a plan to approve before it changes anything. |

Autonomous (`bypass`) stays the default because Hespa is built for bots that work on
their own; pick another mode if you want to approve actions. You can change it any time
with `/mode`, the mode pill in the Web composer or
`hespa bot update <bot> --permissions <mode>` ([Permissions](../concepts/permissions.md)).

## Non-interactive setup

For servers, containers and CI:

```bash
hespa onboard --yes
hespa onboard --yes --recipe morning-briefing --recipe home-server-checks
```

`--yes` accepts the default answer of every question: the first engine that is ready (or
only needs a sign-in) and the `bypass` permission mode. Pass
`--permissions accept-edits|manual|plan|…` to choose another mode. Without an installed
engine no bot is created.

## From the TUI and the Web PWA

- **TUI:** the wizard opens while no bot exists; run it again any time with `/onboard`
  (or `/setup`), or *Run Onboarding Again* in the Main Menu (`Ctrl+K`).
- **Web PWA:** the setup dialog opens automatically while no bot exists; later choose
  *Run Onboarding Again* in the top bar's menu or the command palette (`⌘K` / `Ctrl+K`),
  or type `/onboard`.

When bots already exist, the wizard suggests a free name (`main-2`, …) for the new bot,
so running it again never touches the bots you have.

## Skipping it

`hespa --no-onboard` (or `HESPA_NO_ONBOARD=1`) starts the TUI without the wizard, for
example when you manage `config.toml` yourself.

## Next

[Create your first bot](first-bot.md).
