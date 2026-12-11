# Channels

Channels connect bots to chat apps and push services, so you can talk to bots and
approve their requests away from the terminal.

| Channel | Transport | Setup |
|---|---|---|
| Telegram | Bot API long polling | `[telegram]` in `config.toml` |
| Discord | Gateway v10 | `[discord]` |
| Slack | Socket Mode | `[slack]` |
| Matrix | Client-Server API (`/sync`), also mautrix bridges | `[matrix]` |
| Signal | `signal-cli` JSON-RPC | `[signal]` |
| Email | IMAP IDLE + SMTP (always untrusted) | `[email]` |
| Web PWA on a phone | HTTPS + Web Push | `hespa pair` |
| ntfy | HTTP push | `[notifications] ntfy_url` |
| Desktop | OS notification center | on by default |

All chat bridges share the same behavior:

- **Fail-closed allowlists.** Only listed chats, channels and users can talk to Hespa.
  Unknown direct messages get an 8-character pairing code that you approve with
  `hespa pairing approve <channel> <CODE>`, in the TUI or in the Web PWA; the approval is
  written to the allowlist in `config.toml`.
- **Interactive prompts.** Permission prompts, questions and plan reviews arrive as
  buttons (Telegram inline keyboards, Discord buttons, Slack Block Kit).
- **Commands.** `/stop` and `/cancel` interrupt the running turn; `/needs` shows
  everything waiting for you with one-tap actions.
- **Reliable delivery.** Outgoing messages go through a disk-backed retry queue with
  backoff (up to 24 hours), resume long messages chunk by chunk, and surface undeliverable
  messages in the Inbox. Rate limits (`429 retry_after`) are respected.
- **Bursts.** `collect_debounce_ms` merges several quick messages into one prompt.
- **Deliverables.** Files a bot creates are uploaded as native attachments.
- **Voice.** Voice notes and audio are transcribed by the shared [voice](../guides/voice.md)
  module.
- **Replies follow the message.** A reply goes to the chat whose message started the
  turn; turns started from the TUI, Web or CLI stay local. `[[routes]] mirror = true`
  makes a chat receive every reply of its session.
- **Group chats.** In groups, channels and shared rooms a bot reacts only when it is
  mentioned or replied to (or addressed with `@bot`, a command or a prompt answer); DMs are
  unchanged. `[[routes]] require_mention = false` opts a chat out.
- **Routes.** `[[routes]]` pick which bot answers a chat, which chats get Inbox pushes,
  which chats mirror every reply and which group chats skip mention gating.
- **Status.** `hespa channels`, TUI `/channels` and the Web "Channels" dialog show every
  bridge's state, account, allowed chats (the allowlist plus chats paired while the daemon
  runs), routes and outbound queue.

Tokens are never written to `config.toml`: the config names an environment variable (or a
`secret:<ref>` resolved by `secret_cmd`), and the daemon also reads `<data_dir>/secrets.env`
(mode `0600`) as a fallback.

Step-by-step setup: [Chat channels](../guides/chat-channels.md),
[Phone access and pairing](../guides/mobile-pairing.md),
[Notifications](../guides/notifications.md).
