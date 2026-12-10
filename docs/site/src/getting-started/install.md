# Install

## Requirements

- macOS or Linux (x86_64 or arm64). On Windows, use [WSL2](#windows-wsl2).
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

It also installs [shell completions and man pages](#shell-completions-and-man-pages), but
only into directories that already exist (it never creates them):

| What | Directory |
|---|---|
| bash | `~/.local/share/bash-completion/completions` (or `$BASH_COMPLETION_USER_DIR/completions`) |
| zsh | the first of `~/.zfunc`, `~/.zsh/completions`, `~/.local/share/zsh/site-functions` |
| fish | `~/.config/fish/completions` |
| man pages | `~/.local/share/man/man1` (when `~/.local/share/man` exists) |

## Option B: Homebrew

Every release attaches a Homebrew formula, `hespa.rb`, with the checksums of that release's
archives (it is also listed in the signed `SHA256SUMS.txt`). There is no public tap yet, and
Homebrew only installs formulae from a tap, so put it into a local one:

```bash
brew tap-new --no-git local/hespa
curl -fsSL https://github.com/rawprogress/hespa/releases/latest/download/hespa.rb \
  -o "$(brew --repository local/hespa)/Formula/hespa.rb"
brew trust --tap local/hespa      # Homebrew 7+ only loads formulae from trusted taps
brew install local/hespa/hespa
```

To upgrade, download the new release's `hespa.rb` into the same place and run
`brew upgrade hespa`.

The formula installs the release binary, shell completions for bash, zsh and fish, and the
man pages. Homebrew installs do not update themselves; the daemon and `hespa update --check`
report new releases.

## Option C: cargo-binstall

[cargo-binstall](https://github.com/cargo-bins/cargo-binstall) downloads the same release
archive instead of compiling:

```bash
cargo binstall --git https://github.com/rawprogress/hespa hespa-cli
```

The binary lands in `~/.cargo/bin`. Like `cargo install`, it reports new versions instead
of updating itself; upgrade by running the same command with `--force`. Completions and man
pages are not installed this way; generate them as shown
[below](#shell-completions-and-man-pages).

## Option D: container image

```bash
podman run -d --name hespa -p 127.0.0.1:7420:7420 -v hespa-data:/data ghcr.io/rawprogress/hespa:latest
```

Docker works the same way. The image runs the daemon; open the Web PWA at
`http://127.0.0.1:7420/`, or point a local `hespa` at it with
`hespa --url ws://127.0.0.1:7420/ws`.

## Option E: build from source

Requires Rust 1.89 or newer.

```bash
git clone https://github.com/rawprogress/hespa.git
cd hespa
cargo install --path crates/hespa-cli --locked
```

The Web PWA is prebuilt and committed, so Node.js is not needed to build the binary.

## Windows (WSL2)

Hespa runs on Windows through [WSL2](https://learn.microsoft.com/windows/wsl/install);
there is no native Windows build. Install a Linux distribution (Ubuntu works well), then
install Hespa and your engine CLIs **inside** it with any of the Linux options above:

```bash
wsl --install          # in PowerShell, once; then open the Ubuntu shell
curl -fsSL https://raw.githubusercontent.com/rawprogress/hespa/main/install.sh | sh
```

- Keep your projects and bot workspaces on the Linux file system (`~/...`), not under
  `/mnt/c`: file watching and Git are much faster there.
- WSL2 forwards `localhost`, so the Web PWA at `http://127.0.0.1:7420/` opens in your
  Windows browser.
- `hespa service install` needs systemd in the distribution (`[boot] systemd=true` in
  `/etc/wsl.conf`, the default on current Ubuntu images). Without it, start the daemon with
  `hespa daemon start`.

## Shell completions and man pages

Both are generated from the binary itself, so they always match your version:

```bash
hespa completions zsh > ~/.zfunc/_hespa                        # zsh (~/.zfunc on $fpath)
hespa completions bash > ~/.local/share/bash-completion/completions/hespa
hespa completions fish > ~/.config/fish/completions/hespa.fish
hespa completions powershell >> $PROFILE                       # PowerShell
hespa completions elvish > ~/.config/elvish/lib/hespa.elv      # elvish (then `use hespa`)

hespa man | man -l -                                           # read hespa(1) right away
hespa man --out-dir ~/.local/share/man/man1                    # all pages: hespa(1), hespa-send(1), ...
```

Release archives already contain them under `completions/` and `man/`. For zsh, make sure
the directory is on `$fpath` before `compinit` runs (`fpath=(~/.zfunc $fpath)` in
`~/.zshrc`).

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
rm ~/.local/bin/hespa      # or: brew uninstall hespa / rm ~/.cargo/bin/hespa
```

Completions and man pages that the installer copied are named `hespa`, `_hespa`,
`hespa.fish` and `hespa*.1` in the directories listed above.

Your config, data directory and bot workspaces stay on disk until you delete them.
