# Chat channels

Talk to your bots from Telegram, Discord, Slack, Matrix, Signal or email: send prompts and voice memos, answer permission prompts with buttons, and receive Inbox items. The bridges run inside the daemon and connect outward to each platform, so no public inbound port is needed.

## Prerequisites

- A running daemon (ideally as an OS service: `hespa service install`).
- A bot account on the platform:
  - **Telegram**: a bot token from [@BotFather](https://t.me/BotFather).
  - **Discord**: an application with a bot user and the **Message Content** privileged intent enabled, invited to your server.
  - **Slack**: an app with **Socket Mode** enabled, a bot token (`xoxb-…`) and an app-level token (`xapp-…`) with the `connections:write` scope (plus `files:read` for voice messages).
  - **Matrix**, **Signal**, **Email**: see [Matrix, Signal and Email](#matrix-signal-and-email) below.

## Steps

1. **Store the tokens outside `config.toml`.** The config only names an environment variable. Set the variable in the daemon's environment, or put it into `<data_dir>/secrets.env` (`KEY=value` lines, mode `0600`):

   ```bash
   HESPA_TELEGRAM_TOKEN=123456:ABC...
   HESPA_DISCORD_TOKEN=...
   HESPA_SLACK_BOT_TOKEN=xoxb-...
   HESPA_SLACK_APP_TOKEN=xapp-...
   ```

   With a secret manager, point the key at a reference instead, for example `bot_token_env = "secret:op://vault/hespa/telegram"`, and set `secret_cmd = "op read {ref}"` at the top level of `config.toml`. The command runs without a shell.

2. **Add the channel section** to `~/.config/hespa/config.toml`. Start with empty allowlists; step 4 fills them.

   ```toml
   [telegram]
   bot_token_env = "HESPA_TELEGRAM_TOKEN"
   allowed_chat_ids = []
   default_bot = "coder"
   push_postfach = true                 # push Inbox items to direct-message chats (see Routes)

   [discord]
   bot_token_env = "HESPA_DISCORD_TOKEN"
   allowed_channel_ids = []
   default_bot = "coder"

   [slack]
   bot_token_env = "HESPA_SLACK_BOT_TOKEN"
   app_token_env = "HESPA_SLACK_APP_TOKEN"
   allowed_channel_ids = []
   default_bot = "coder"
   ```

3. **Restart the daemon** so the bridges start: `hespa daemon stop && hespa daemon start`, or restart the OS service. The daemon log shows a line such as `starting Telegram channel bridge`.

4. **Pair your account.** Send the bot a direct message. Because you are not on the allowlist yet, it replies with an 8-character pairing code (valid for one hour). Approve it:

   | Client | How |
   |---|---|
   | CLI | `hespa pairing list`, then `hespa pairing approve telegram ABCD1234` |
   | TUI | `/pairing`, or the Inbox (`Ctrl+P`) |
   | Web PWA | Inbox (`/inbox`) |

   The daemon writes the approved id into the allowlist in `config.toml`, so the approval survives restarts. Reject a code with `hespa pairing reject`.

5. **Restrict shared chats.** In groups, server channels and shared Slack channels, every member of an allowed chat can prompt bots and press permission buttons. Limit this to specific people:

   ```toml
   [telegram]
   allowed_user_ids = [123456789]
   ```

   The same key exists under `[discord]` and `[slack]`. The bridges log a warning at startup when a shared chat is allowed without `allowed_user_ids`.

5. **Check the bridges.** `hespa channels` (TUI `/channels`, Web "Channels" dialog at `/channels`) shows each channel's state (not configured, starting, connected, degraded, failed), the account it runs as, allowlist size, routes, pending outbound messages and the last inbound message. `hespa doctor` lists them too.

Voice notes and audio files are transcribed with the shared [voice](voice.md) module before the bot sees them; the chat gets a `Heard: …` echo first.

## Matrix, Signal and Email

These bridges share the same core as the others: allowlists, DM pairing (Matrix and Signal), [routes](#routes), Inbox pushes, `deliver_to` targets, the durable retry queue and voice transcription.

```toml
# Matrix: plain Client-Server API (/sync long-poll). End-to-end encrypted rooms are not supported.
[matrix]
homeserver_url = "https://matrix.example.org"
access_token_env = "HESPA_MATRIX_TOKEN"   # or user_id + password_env for a password login
allowed_room_ids = ["!abc123:example.org"]
allowed_user_ids = ["@you:example.org"]
default_bot = "coder"
auto_join = true                          # join invites to allowlisted rooms / from allowed users

# Signal: needs signal-cli on PATH with a registered or linked account
[signal]
account = "+15551234567"
# http_url = "http://127.0.0.1:8080"      # use a running `signal-cli daemon --http` instead
allowed_chat_ids = ["+15557654321", "group.BASE64GROUPID="]
allowed_user_ids = ["+15557654321"]
default_bot = "coder"

# Email: IMAP IDLE in, SMTP out
[email]
imap_host = "imap.example.org"
smtp_host = "smtp.example.org"
username = "hespa@example.org"
password_env = "HESPA_EMAIL_PASSWORD"     # an app password, or "secret:<ref>"
allowed_senders = ["you@example.org", "@your-company.example"]
default_bot = "research"
```

- **Matrix** also reaches WhatsApp, Signal or Telegram contacts through mautrix bridges: allow the portal room and the puppet users. Replies are rendered Markdown; media is uploaded and downloaded.
- **Signal** drives an auto-detected [`signal-cli`](https://github.com/AsamK/signal-cli) in JSON-RPC mode (spawned over stdio and restarted when it exits, or an existing `signal-cli daemon --http`). Groups are addressed as `group.<id>`.
- **Email** is always untrusted: every mail conversation gets its own tainted thread (never Main), there is no pairing and no remote control. Replies keep `In-Reply-To` / `References`, so the conversation stays one thread; old mail is never answered.

Delivery targets for routines are `matrix[:room]`, `signal[:number|group.id]` and `email:<address>`. Pair Matrix and Signal accounts with `hespa pairing approve matrix|signal <CODE>`. All keys are in the [config reference](../reference/config.md).

## Using a bot from chat

Plain messages go to the `default_bot`, or to the bot a [route](#routes) assigns to the chat.
Prefix a message with `@bot` to address another bot. Built-in commands:

| Command | Effect |
|---|---|
| `/bots`, `/threads [bot]`, `/thread <title>`, `/main` | List bots and threads, switch the thread |
| `/stop [bot]`, `/cancel` | Interrupt the running turn |
| `/model <name>`, `/effort <level>`, `/mode <mode>` | Change the bot's model, reasoning effort, permission mode |
| `/goal …`, `/loop …` | Manage [goals and loops](../concepts/goals-and-loops.md) |
| `/btw <question>`, `/bg <prompt>` | Side question without interrupting; background prompt |
| `/kanban [list\|create <title>\|dispatch]` | Kanban board |
| `/needs` | Everything waiting for you, with one-tap Allow / Always / Deny / Approve / Reject / Resume / Ack buttons |
| `/memory <query>`, `/save [md\|json\|html]`, `/status`, `/help` | Memory search, transcript export, status, help |

Other slash commands are passed through to the engine. Permission prompts, questions and plan reviews arrive as messages with buttons. Files the agent produces (deliverables) are uploaded to the chat.

To continue a session from the terminal in a chat, hand it off: `hespa handoff <session> telegram` (or `/handoff telegram` in the TUI).

## Routes

`[[routes]]` in `config.toml` decide which bot (and thread) answers plain messages in a
chat, and which chats receive Inbox pushes:

```toml
[[routes]]
channel = "telegram"        # telegram | discord | slack | matrix | signal | email
chat = "-1001234567890"     # chat / channel id; must be in the bridge allowlist
bot = "research"
session = "main"            # optional: main, a thread title or a session id
inbox = true                # push Inbox items into this chat

[[routes]]
channel = "slack"
chat = "C0123456789"
user = "U0123456789"        # optional: only messages from this sender
bot = "coder"
```

An `@bot` prefix still wins over a route, and a user-specific route beats a chat-wide one.
Inbox pushes go to direct-message chats (Telegram private chats, Slack `D…` channels,
Discord DMs) unless routes mark chats with `inbox = true`; then they go only to those chats.
Routines can also send to a specific chat with `--to telegram:<chat_id>` (see
[Reminders and routines](reminders-and-routines.md#delivery)).

## How it works

- **Allowlists are fail-closed.** Messages from chats that are not listed are ignored; direct messages get a pairing code and nothing else.
- **Delivery is durable.** Outgoing messages are queued on disk per channel and retried with backoff for up to 24 hours; messages that still fail end up as dead letters in the Inbox.
- **Bursts can be merged.** `collect_debounce_ms = 1200` (top level of `config.toml`) combines quickly sent messages into one prompt.
- Chat messages are untrusted input for the agent. Combine shared chats with a restrictive [permission mode](../concepts/permissions.md) or the [container sandbox](container-sandbox.md).

## Troubleshooting

- **Discord bridge stops right after start**: the bot token is wrong or the Message Content intent is not enabled.
- **No pairing code arrives**: pairing codes are only sent for direct messages, and rate-limited. Group chats that are not allowlisted are ignored silently.
- **Approved, but the bot still ignores a group**: add the group's chat or channel id to `allowed_chat_ids` / `allowed_channel_ids`.

## See also

- [Channels](../concepts/channels.md)
- [`hespa pairing`](../reference/cli.md#hespa-pairing), [`hespa handoff`](../reference/cli.md#hespa-handoff)
- [config.toml reference](../reference/config.md)
- [Security model](../project/security.md)
