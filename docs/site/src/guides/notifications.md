# Notifications

Hespa tells you when an agent needs you or finished something, even when no client is open. The daemon sends notifications through up to three channels, each optional:

| Channel | Reaches | Needs |
|---|---|---|
| Desktop | The machine running the daemon | macOS Notification Center, or `notify-send` on Linux |
| [ntfy](https://ntfy.sh) | Any device with the ntfy app, self-hosted or ntfy.sh | A topic URL |
| Web Push | Phones and browsers signed in to the Web PWA | HTTPS address, see [Phone access and pairing](mobile-pairing.md) |

Chat channels (Telegram, Discord, Slack) can also receive Inbox items; see [Chat channels](chat-channels.md).

## What is sent

| Kind | When | Default priority |
|---|---|---|
| `permission` | A tool call waits for allow / deny | high |
| `question` | The agent asks a question (`AskUserQuestion`) | high |
| `plan` | A plan waits for review | high |
| `failure` | A turn failed, or a channel message could not be delivered | high |
| `turn_finished` | A turn that ran at least `long_turn_secs` (default 120) finished | default |
| `inbox` | A new Inbox item (job output, digest, proposal) | default |
| `update` | A Hespa update was installed or is available | low |

Permission notifications on ntfy and Web Push carry **Allow** and **Deny** buttons. Tapping the notification opens the session.

## Set up

1. **Desktop** notifications are on by default (`[notifications] desktop = true`).

2. **ntfy**: pick a hard-to-guess topic and add it to `~/.config/hespa/config.toml`. The topic URL works like a password; Hespa redacts it in logs and `hespa config`.

   ```toml
   [notifications]
   ntfy_url = "https://ntfy.sh/your-long-random-topic"
   # ntfy_token_env = "HESPA_NTFY_TOKEN"   # for protected or self-hosted servers
   # ntfy_actions = true                   # deep link + Allow / Deny / Open buttons
   ```

   Subscribe to the same topic in the ntfy app. Restart the daemon after editing the file.

3. **Web Push**: pair the phone ([guide](mobile-pairing.md)), then turn on "Notifications on this device" in the Web PWA's "Devices & Notifications" dialog (`/settings`). Each device subscribes separately. Disable Web Push for all devices with `[notifications] web_push = false`.

4. **Test** every configured channel:

   ```bash
   hespa notify test
   ```

   The TUI has the same test in `/devices` (`t`), the Web PWA a "Send test notification" button. The result lists which channel accepted the message.

## Quiet hours and priorities

```toml
[notifications]
quiet_hours = "22:00-07:00"          # may wrap midnight
timezone = "Europe/Berlin"           # IANA zone; default: the daemon's local time
quiet_hours_bypass = ["permission"]  # kinds that still alert during quiet hours
long_turn_secs = 120                 # 0 = no "turn finished" notifications

[notifications.priority]             # min | low | default | high | urgent
turn_finished = "low"
inbox = "low"
```

During quiet hours, phone notifications arrive silently and desktop banners are skipped, except for the kinds in `quiet_hours_bypass`. Priorities map to ntfy priorities 1 to 5 and to the Web Push `Urgency` header.

## How it works

- **Web Push** messages are encrypted end-to-end to each browser (RFC 8291) and signed with a VAPID key that the daemon creates in `<data_dir>/remote/`. They travel through the browser vendor's push service (Apple, Google, Mozilla); Hespa runs no relay of its own.
- **Allow / Deny buttons** call the daemon with a signed action token. A token is valid for one decision on one prompt, once, for one hour, and is never the daemon auth token. Over ntfy, the action URL passes through the ntfy server; set `ntfy_actions = false` to send plain messages without links or buttons.
- A button only works when the phone can reach the daemon, so set `[remote] public_url` to an address the phone can open.

## Troubleshooting

- **Nothing arrives on the phone**: run `hespa notify test` and check which channel failed. For Web Push, confirm the Web PWA is served over HTTPS and, on iOS, installed to the home screen.
- **Buttons open an unreachable page**: `[remote] public_url` is missing or points to an address the phone cannot reach.
- **Too many "turn finished" notifications**: raise `long_turn_secs`, or lower the kind's priority.

## See also

- [Phone access and pairing](mobile-pairing.md)
- [config.toml reference](../reference/config.md)
- [`hespa notify`](../reference/cli.md#hespa-notify)
- [Security model](../project/security.md)
