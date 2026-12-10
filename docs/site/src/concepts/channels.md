# Channels

Channels connect bots to chat apps and push services, so you can talk to bots and
approve their requests away from the terminal.

| Channel | Transport | Setup |
|---|---|---|
| Telegram | Bot API long polling | `[telegram]` in `config.toml` |
| Discord | Gateway v10 | `[discord]` |
| Slack | Socket Mode | `[slack]` |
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

Tokens are never written to `config.toml`: the config names an environment variable (or a
`secret:<ref>` resolved by `secret_cmd`), and the daemon also reads `<data_dir>/secrets.env`
(mode `0600`) as a fallback.

Step-by-step setup: [Chat channels](../guides/chat-channels.md),
[Phone access and pairing](../guides/mobile-pairing.md),
[Notifications](../guides/notifications.md).
