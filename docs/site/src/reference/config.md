# config.toml

`config.toml` holds the settings of one Hespa installation: engine binaries, the daemon
address, notifications, phone access, chat channels, Playbooks, updates and autopilot
resilience. Settings for one repository live in [`.hespa.toml`](hespa-toml.md) instead.

## Location

Hespa reads the first of:

1. `HESPA_CONFIG`
2. `$XDG_CONFIG_HOME/hespa/config.toml`
3. `~/.config/hespa/config.toml`

`hespa config` prints the path in use. The [onboarding wizard](../getting-started/onboarding.md)
writes the first version; read-only commands (`hespa doctor`, `hespa config`,
`hespa --demo`) never create one. Before Hespa rewrites the file (for example when a
pairing is approved), it keeps the previous five versions as backups.

The daemon reads the file when it starts, so restart it after editing:
`hespa daemon stop && hespa daemon start`, or for the OS service
`launchctl kickstart -k gui/$(id -u)/dev.hespa.daemon` (macOS) or
`systemctl --user restart hespa.service` (Linux).

## Validation

A typo in a key would silently keep the default, so Hespa reports unknown keys:

- At daemon start, each unknown key is logged with `file:line:col` and the closest known
  key ("did you mean …"). The TUI (header badge, `/config-issues`), the Web PWA (top-bar
  chip, command palette) and `hespa doctor` show the same list. This also covers
  repository `.hespa.toml` files the daemon reads, and stored bot, job and hook settings
  that no longer parse.
- `hespa config validate [--repo <dir>]` checks `config.toml` and the repository's
  `.hespa.toml` strictly and exits with code 1 on any problem (unknown key, wrong type,
  invalid TOML, a `config_version` newer than the build); `--json` for scripts.
- Renamed keys keep working through aliases (for example `[engines]` for `[engine]`).
  `config_version` (currently `1`) marks the file format.
- For completion in your editor, add
  `#:schema https://raw.githubusercontent.com/rawprogress/hespa/main/docs/config.schema.json`
  as the first line (Taplo / Even Better TOML); `hespa config schema` prints the schema.

## Secrets

Never put tokens into `config.toml`. Keys ending in `_env` name an environment variable
that holds the secret. Instead of a variable name you can write `secret:<ref>`, which is
resolved by `secret_cmd` (for example `op read {ref}`, `bws secret get {ref}`,
`pass show {ref}`; run directly, without a shell). As a last fallback the daemon reads
`KEY=value` lines from `<data_dir>/secrets.env` when that file has mode `0600`.

## Annotated example

```toml
config_version = 1
theme = "neutral"                 # neutral (dark), obsidian, slate, light, or a path to a TOML theme
daemon_bind = "127.0.0.1:7420"    # keep it on loopback; use Tailscale for other devices
claude_bin = "claude"             # engine binaries (looked up on PATH)
codex_bin = "codex"
gemini_bin = "gemini"
agy_bin = "agy"
# bots_dir = "/path/to/bots"      # default: ~/hespa/bots
# secret_cmd = "op read {ref}"
# collect_debounce_ms = 1200      # merge quick chat messages into one prompt
# auto_confirm_memory = true      # trusted memory / USER.md proposals apply directly
# auto_confirm_evolution = true   # trusted skill proposals activate directly

[tui]
intro = true
animations = true
inline_images = true              # image thumbnails in the chat (false = caption line only)
image_protocol = "auto"           # auto | kitty | iterm2 | sixel | halfblocks | off

[notifications]
desktop = true
# ntfy_url = "https://ntfy.sh/your-private-topic"
# ntfy_token_env = "HESPA_NTFY_TOKEN"
# web_push = true
# quiet_hours = "22:00-07:00"
# quiet_hours_bypass = ["permission"]
# long_turn_secs = 120

# [remote]
# public_url = "https://workstation.your-tailnet.ts.net"
# session_days = 30

# [telegram]
# bot_token_env = "HESPA_TELEGRAM_TOKEN"
# allowed_chat_ids = [123456789]
# default_bot = "coder"

# [slack]
# bot_token_env = "HESPA_SLACK_BOT_TOKEN"
# app_token_env = "HESPA_SLACK_APP_TOKEN"
# allowed_channel_ids = ["C0123456789"]

# [[routes]]                     # which bot answers a chat; which chats get Inbox pushes
# channel = "telegram"
# chat = "-1001234567890"
# bot = "research"
# inbox = true
# require_mention = false        # group chats: react to every message, not only mentions/replies

# [jobs]
# archive_nothing_to_do = true    # archive job threads that ended with nothing_to_do

# [voice]                         # voice notes, composer audio, Playbooks (see the Voice guide)
# backend = "auto"
# model = "/path/to/ggml-base.bin"

# [matrix] / [signal] / [email]    # more chat bridges, see the Chat channels guide

[playbooks]
default_lang = "en"
# [playbooks.llm]                 # any OpenAI-compatible endpoint
# base_url = "http://127.0.0.1:11434/v1"
# model = "your-model-id"

[update]
auto = true                       # install signed releases when idle
check = true                      # false = never contact the network for updates

# [engine]
# env_passthrough = ["GH_TOKEN", "KUBECONFIG"]
# [engine.codex]
# transport = "app-server"
# [engine.antigravity]
# isolated_profile = false        # true = Hespa-owned agy profile per bot (opt-in)

# [autopilot]
# turn_stall_minutes = 20
# sit_out_rate_limits = true

# [retention]                     # daily maintenance; days, 0 = keep forever
# archived_history_days = 0       # opt-in, e.g. 180: history of archived, idle threads
# read_inbox_days = 30
# audit_days = 180
# media_days = 90                 # chat-bridge files of deleted threads / pruned history

# [log]
# format = "text"                 # or "json" (HESPA_LOG_FORMAT overrides)
# max_size_mb = 10                # rotate daemon.log; 0 = never
# keep = 5

# [hub]
# offline_timeout_secs = 30       # fail open @bot@host requests of a peer offline this long; 0 = wait
```

Every key, its type, default and meaning is listed below.

{{#include generated/config-keys.md}}
