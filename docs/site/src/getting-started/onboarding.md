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
   morning briefing.
5. **Ready.** Prints the config path, data directory, Web PWA URL and what was created,
   and offers to open the TUI.

## Non-interactive setup

For servers, containers and CI:

```bash
hespa onboard --yes
hespa onboard --yes --recipe morning-briefing --recipe home-server-checks
```

`--yes` accepts the default answer of every question.

## From the TUI and the Web PWA

- **TUI:** `/onboard`, or the Main Menu (`Ctrl+K`).
- **Web PWA:** the setup dialog opens automatically while no bot exists; later use the
  command palette (`⌘K` / `Ctrl+K`) and choose *Setup & Onboarding Wizard*, or type
  `/onboard`.

## Skipping it

`hespa --no-onboard` (or `HESPA_NO_ONBOARD=1`) starts the TUI without the wizard, for
example when you manage `config.toml` yourself.

## Next

[Create your first bot](first-bot.md).
