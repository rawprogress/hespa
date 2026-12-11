# Getting help with Hespa

## Where to look first

- **Documentation:** <https://rawprogress.github.io/hespa/>, in particular
  [Install](https://rawprogress.github.io/hespa/getting-started/install.html),
  [Onboarding](https://rawprogress.github.io/hespa/getting-started/onboarding.html) and the
  [CLI reference](https://rawprogress.github.io/hespa/reference/cli.html).
- **`hespa doctor`:** checks the engine CLIs (found, logged in, tested versions), optional
  tools, the daemon and the OS service, and usually names the fix.
- **Upgrade notes:** the [CHANGELOG](CHANGELOG.md) lists what changed in every release and
  what to do when upgrading; [Stability and breaking changes](https://rawprogress.github.io/hespa/project/stability.html)
  explains what stays compatible.
- **Existing issues:** search [open and closed issues](https://github.com/rawprogress/hespa/issues?q=is%3Aissue)
  before opening a new one.

## Where to ask

| You have | Go to |
|---|---|
| A bug (something broken or different from the docs) | [Bug report](https://github.com/rawprogress/hespa/issues/new?template=bug_report.yml) |
| An idea or a missing feature | [Feature request](https://github.com/rawprogress/hespa/issues/new?template=feature_request.yml) |
| A question about using Hespa | A [bug report](https://github.com/rawprogress/hespa/issues/new?template=bug_report.yml) issue describing what you tried and what you expected |
| A security vulnerability | **Not a public issue.** Report it privately as described in [SECURITY.md](SECURITY.md) |
| A conduct concern | See [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md#enforcement) |

Problems with an engine CLI itself (Claude Code, Codex, Gemini CLI, Antigravity, an ACP
agent) belong to that project; Hespa runs those CLIs unmodified. If you are unsure whether
Hespa or the engine is at fault, open an issue here and we will help sort it out.

## What to include

Good reports get answered faster. Please include:

1. **Version, platform and install method:** the output of `hespa --version` and
   `uname -sm`, and how you installed Hespa (installer script, Homebrew, cargo-binstall,
   container image, source build, Nix, AUR).
2. **Environment report:** the output of

   ```bash
   hespa doctor --json
   ```

   It lists the engine CLIs with their versions and login state, optional tools, the
   daemon and the OS service. Review it before pasting and redact anything you consider
   private, such as host names, user names in paths or bot names.
3. **What you did and what happened:** the exact command, TUI view or Web PWA screen, the
   expected result and the actual result. Error messages as text, not screenshots, where
   possible.
4. **Logs, if relevant:** the lines around the error from `<data_dir>/daemon.log` (shown by
   `hespa config`), or `journalctl --user -u hespa` when the daemon runs as a systemd user
   service. Never paste API keys, tokens or the contents of `secrets.env`.
5. **A minimal reproduction:** the smallest config or steps that still show the problem.

Hespa is maintained by volunteers. There is no guaranteed response time, but every issue is
read.
