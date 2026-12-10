# Install

## Requirements

- macOS or Linux (x86_64 or arm64).
- At least one engine CLI on `PATH`, installed and logged in with its own official flow:

  | Engine | Install | Log in |
  |---|---|---|
  | Claude Code | `npm install -g @anthropic-ai/claude-code` | `claude auth login` (or `hespa login`) |
  | Codex CLI | `npm install -g @openai/codex` | `codex login` |
  | Gemini CLI | `npm install -g @google/gemini-cli` | run `gemini` once |
  | Antigravity CLI (optional) | `agy` on `PATH` | run `agy` once |
  | Any ACP agent (optional) | e.g. `opencode`, `goose` | the agent's own login |

  The onboarding wizard detects missing CLIs and offers to install them for you (it asks
  before running anything). Bots can also use an API key instead of a subscription login,
  see [Engines](../concepts/engines.md#authentication).

## Option A: installer script

```bash
curl -fsSL https://raw.githubusercontent.com/rawprogress/hespa/main/install.sh | sh
```

The script detects your OS and architecture, downloads the matching archive from
[GitHub Releases](https://github.com/rawprogress/hespa/releases), verifies it against the
release's `SHA256SUMS.txt`, installs `hespa` into `~/.local/bin` without `sudo`, and offers
to start the [onboarding wizard](onboarding.md).

## Option B: container image

```bash
podman run -d --name hespa -p 127.0.0.1:7420:7420 -v hespa-data:/data ghcr.io/rawprogress/hespa:latest
```

Docker works the same way. The image runs the daemon; open the Web PWA at
`http://127.0.0.1:7420/`, or point a local `hespa` at it with
`hespa --url ws://127.0.0.1:7420/ws`.

## Option C: build from source

Requires Rust 1.89 or newer.

```bash
git clone https://github.com/rawprogress/hespa.git
cd hespa
cargo install --path crates/hespa-cli --locked
```

The Web PWA is prebuilt and committed, so Node.js is not needed to build the binary.

## Check the installation

```bash
hespa --version
hespa doctor
```

`hespa doctor` reports which engine CLIs were found, whether Claude Code is logged in and
in a tested version range, optional tools (Playbook media tools, `gh`, Tailscale), the
daemon and the OS service. `hespa doctor --json` prints the same as JSON.

## Where Hespa keeps its files

| What | Default location | Override |
|---|---|---|
| Config | `~/.config/hespa/config.toml` (or `$XDG_CONFIG_HOME/hespa/`) | `HESPA_CONFIG` |
| Data (databases, run state, backups) | macOS `~/Library/Application Support/dev.hespa.hespa`, Linux `~/.local/share/hespa` | `--data-dir`, `HESPA_DATA_DIR` |
| Bot workspaces | `~/hespa/bots/<name>` | `bots_dir` in `config.toml` |

`hespa config` prints the effective paths and the Web PWA URL. Read-only commands
(`hespa doctor`, `hespa config`, `hespa --demo`) never write a config file.

## Updates

Release binaries update themselves when idle (signed releases only), and you can turn this
off. Package-manager and source installs only report new versions. See
[Backup, restore and updates](../guides/backup-and-updates.md).

## Uninstall

```bash
hespa service uninstall   # if you installed the OS service
hespa daemon stop
rm ~/.local/bin/hespa
```

Your config, data directory and bot workspaces stay on disk until you delete them.
