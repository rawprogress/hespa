# Chat channels

Talk to your bots from Telegram, Discord, Slack, Matrix, Signal or email: send prompts and voice memos, answer permission prompts with buttons, and receive Inbox items. The bridges run inside the daemon and connect outward to each platform, so no public inbound port is needed.

## Prerequisites

- A running daemon (ideally as an OS service: `hespa service install`).
- A bot account on the platform:
  - **Telegram**: a bot token from [@BotFather](https://t.me/BotFather).
  - **Discord**: an application with a bot user and the **Message Content** privileged intent enabled, invited to your server.
  - **Slack**: an app with **Socket Mode** and **Interactivity** enabled (permission buttons), an app-level token (`xapp-…`) with the `connections:write` scope and a bot token (`xoxb-…`) with the bot scopes `chat:write`, `app_mentions:read`, `channels:history`, `groups:history`, `im:history`, `mpim:history`, `files:read` (files and voice messages sent to the bot) and `files:write` (deliverables). Under **Event Subscriptions**, subscribe the bot to `app_mention`, `message.channels`, `message.groups`, `message.im` and `message.mpim`, and enable the **Messages** tab under App Home so people can DM the bot.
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

6. **Check the bridges.** `hespa channels` (TUI `/channels`, Web "Channels" dialog at `/channels`) shows each channel's state (not configured, starting, connected, degraded, failed), the account it runs as, allowlist size, routes, pending outbound messages and the last inbound message. `hespa doctor` lists them too.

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
trusted_authserv_id = "mx.example.org"    # authserv-id your own mail server writes into Authentication-Results
```

- **Matrix** also reaches WhatsApp, Signal or Telegram contacts through mautrix bridges: allow the portal room and the puppet users. Replies are rendered Markdown; media is uploaded and downloaded.
- **Matrix** needs `https://` for the homeserver (plain `http://` only for loopback hosts) and applies `allowed_user_ids` in every room. A room counts as a direct chat only when the homeserver reports exactly two joined members, and a paired DM room only accepts the user who paired it.
- **Signal** drives an auto-detected [`signal-cli`](https://github.com/AsamK/signal-cli) in JSON-RPC mode (spawned over stdio and restarted when it exits, or an existing `signal-cli daemon --http`). Groups are addressed as `group.<id>`. With `http_url`, the event stream resumes after a reconnect, so messages sent meanwhile are not lost. Senders are identified by their ACI UUID; pairing pins it and the phone number is only shown as a name.
- **Email** is always untrusted: every mail conversation gets its own tainted thread (never Main) that runs with `manual` permissions unless `[email] trust_tools = true`, there is no pairing and no remote control. Replies keep `In-Reply-To` / `References`, so the conversation stays one thread; old mail is never answered.
- **Email authentication:** with `require_authentication = true` (the default) the bridge needs `trusted_authserv_id` and refuses to start without it. Only `Authentication-Results` headers with that id count, and a mail needs `dmarc=pass` or an aligned `dkim=pass`; anything else is dropped. Mail with more than one `From` header or address is rejected. `require_authentication = false` filters by address only and is reported as a warning.

Delivery targets for routines are `matrix[:room]`, `signal[:number|group.id]` and `email:<address>`. Pair Matrix and Signal accounts with `hespa pairing approve matrix|signal <CODE>`. All keys are in the [config reference](../reference/config.md).

## Using a bot from chat

Plain messages go to the `default_bot`, or to the bot a [route](#routes) assigns to the chat.
Prefix a message with `@bot` to address another bot, or `@bot@host` to reach a bot on one
of your other hosts through the [hub](hub.md) (the reply comes back to this chat).
Built-in commands:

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
| `/voice on\|off\|status` | [Spoken replies](voice.md#spoken-replies) in this chat (Telegram, Discord, Slack) |

Other slash commands are passed through to the engine. Permission prompts, questions and plan reviews arrive as messages with buttons. Files the agent produces (deliverables) are uploaded to the chat.

Telegram replies are formatted: agent Markdown is sent as Telegram HTML (code blocks with
language, inline code, bold, italic, links, headings, quotes, lists; tables as
preformatted text), with a plain-text fallback if Telegram rejects the markup. When you
reply to a message, the quoted message reaches the bot as context; shared locations and
venues arrive as text with an OpenStreetMap link.

On Telegram, Matrix and Signal the first reply of a turn quotes your message in group
chats, and in direct chats when newer messages arrived while the agent was working, so it
is clear what the answer refers to. Email keeps its `In-Reply-To` threading.

### Where replies go

A reply goes where the message that started it came from:

- You write in a chat: the reply, its permission prompts, questions and plan reviews,
  deliverables and spoken replies come back to that chat.
- You continue the same session from the TUI, the Web PWA or the CLI: those turns stay
  local and are not mirrored to the chat. Their prompts appear in the app that sent them
  (and, as always, in Needs-You and its [notifications](notifications.md)).
- A turn keeps its chat until it ends: a message queued behind it (from the TUI or another
  chat) gets its own turn and its own destination; a message steered into the running turn
  joins it.
- Turns the daemon starts on its own (goal continuations, loop ticks) follow the turn
  before them. Job and routine runs deliver through their `deliver_to` targets
  ([Reminders and routines](reminders-and-routines.md#delivery)), not through the chat.
- The daemon stores which chats wrote to a session (or got it by `/handoff`), so after a
  daemon restart or an update the bridges pick the chats up again: a turn that resumes
  after the restart, a goal continuation or a loop tick still answers in the chat that
  started the conversation. On Slack, such a reply is posted in the channel, not in the
  thread it belonged to. Which thread a chat is switched to (`/thread`, `/switch`) is
  not part of this: after a restart, Telegram, Discord and Slack chats start on the bot's
  main session again.

To get every reply of a session in a chat, whoever started the turn, set `mirror = true`
on a [route](#routes) for the chat. Every mirroring chat that wrote to the session (or got
it by `/handoff`) receives the replies.

To continue a session from the terminal in a chat, hand it off: `hespa handoff <session> telegram`
(or `/handoff telegram|discord|slack [chat]` in the TUI and Web). The chat then continues
that session and receives its replies.

## One person, many chats

If you talk to your bots from several apps, link your identities so Hespa treats them as
one person:

```bash
hespa identity link telegram:123456 slack:U0123ABC discord:987654
hespa identity list
hespa identity unlink slack:U0123ABC
```

The same is available as `/identity` in the TUI and the Web PWA ("Linked identities").
Ids are user ids (a DM matches its user) or chat / channel ids.

- Linked identities share the routed session per bot: `/thread` or `/main` in one chat
  switches the others too.
- A session's replies, prompts and spoken replies go to the chat that wrote to it last, so a
  conversation started in Telegram and continued in Slack answers in Slack only (see
  [Where replies go](#where-replies-go)).

## Group chats

In group chats, channels and shared rooms a bot only reacts to messages that address it:

- a mention of the bot account (Telegram `@your_bot`, Discord and Slack `@app` tags, a
  Matrix mention or pill, a Signal @-mention),
- a reply to one of the bot's messages (Slack: any message in a thread the bot was
  mentioned in or started),
- an `@bot` prefix naming one of your Hespa bots (`@coder run the tests`),
- a command (`/stop`, `/needs`, …); on Telegram a command addressed to another bot
  (`/status@other_bot`) is ignored,
- a plain answer (`allow`, `deny`, an option) to an open question or permission prompt
  from the person who last addressed the bot in that chat; anyone else answers by
  replying to the prompt, mentioning the bot or using its buttons.

Everything else in the chat is ignored, so the bot does not answer every message between
people. Photos or files sent together as one album (Telegram) or one Slack message make one
prompt with all of them attached. Direct messages are never gated, and `allowed_user_ids` still applies on top. A
leading mention of the bot is stripped before the message reaches the session. To let a
bot read every message of a group again, set `require_mention = false` on a
[route](#routes) for that chat (optionally only for one `user`):

```toml
[[routes]]
channel = "telegram"
chat = "-1001234567890"
require_mention = false
```

Telegram bots need group privacy turned off in BotFather (or admin rights) to see messages
that do not mention them; with privacy on, Telegram itself only delivers mentions, replies
and commands. That is enough for mention gating; turn privacy off only for chats with
`require_mention = false`.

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
mirror = true               # also get replies of turns started elsewhere (TUI, Web, CLI, other chats)
require_mention = false     # react to every group message, not only mentions and replies (default true)

[[routes]]
channel = "slack"
chat = "C0123456789"
user = "U0123456789"        # optional: only messages from this sender
bot = "coder"
```

An `@bot` prefix still wins over a route, and a user-specific route beats a chat-wide one.
Inbox pushes go to direct-message chats (Telegram private chats, Slack `D…` channels,
Discord DMs) unless routes mark chats with `inbox = true`; then they go only to those chats.
A route with only `channel`, `chat` and `mirror = true` changes nothing but the mirroring;
the same holds for `require_mention` (see [Group chats](#group-chats)).
Routines can also send to a specific chat with `--to telegram:<chat_id>` (see
[Reminders and routines](reminders-and-routines.md#delivery)).

## Sending to a chat on request

Ask a bot "send me the report on Telegram" and it uses the `channel_send` tool: the text,
and optionally one file from its workspace, go out right away, and the bot is told where
they were delivered. You can do the same yourself:

```bash
hespa channels send telegram "Build is green"            # the bridge's Inbox chats
hespa channels send slack:C0123456789 "Release notes" --file dist/notes.pdf
```

In the TUI and the Web PWA `/send <target> [--file <path>] [text]` sends the text, or the
last reply when you leave out both text and file; `--file` takes an absolute path on the
daemon host (quote it when it contains spaces). In the Web PWA every reply also has a
**send** action, and its dialog has a file field. Targets follow the routine rules: an
explicit chat must be in the bridge allowlist, a channel without a chat goes to its Inbox
chats (direct messages, or the chats of routes with `inbox = true`). Files of a bot must be
inside its workspace and have a document, image, data, archive, audio or video type. A send
with a file is confirmed once the upload finished; a file the platform rejects (for example
because it is too large) is reported as an error, and the chat gets a note with its path
instead.

## How it works

- **Allowlists are fail-closed.** Messages from chats that are not listed are ignored; direct messages get a pairing code and nothing else.
- **Delivery is durable.** Outgoing messages are queued on disk per channel and retried with backoff for up to 24 hours; messages that still fail end up as dead letters in the Inbox.
- **Bursts can be merged.** `collect_debounce_ms = 1200` (top level of `config.toml`) combines quickly sent messages into one prompt.
- Messages from allowlisted chats and users are trusted operator input; email is always untrusted (see the [trust model](../project/security.md#trust-model)). In shared group chats every member of an allowed chat can prompt bots unless you set `allowed_user_ids`; combine shared chats with a restrictive [permission mode](../concepts/permissions.md) or the [container sandbox](container-sandbox.md).

## Troubleshooting

- **Discord bridge stops right after start**: the bot token is wrong or the Message Content intent is not enabled.
- **No pairing code arrives**: pairing codes are only sent for direct messages, and rate-limited. Group chats that are not allowlisted are ignored silently.
- **Approved, but the bot still ignores a group**: add the group's chat or channel id to `allowed_chat_ids` / `allowed_channel_ids`.

## See also

- [Channels](../concepts/channels.md)
- [`hespa pairing`](../reference/cli.md#hespa-pairing), [`hespa handoff`](../reference/cli.md#hespa-handoff), [`hespa identity`](../reference/cli.md#hespa-identity)
- [config.toml reference](../reference/config.md)
- [Security model](../project/security.md)
