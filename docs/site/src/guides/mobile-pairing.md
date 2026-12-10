# Phone access and pairing

The daemon serves the Web PWA, so a phone, tablet or second computer can use Hespa in the browser and install it as an app. This guide connects a phone over [Tailscale](https://tailscale.com) and signs it in with a QR code. Any other private network or TLS reverse proxy works the same way.

## Prerequisites

- The daemon runs on the machine that has your bots (`hespa daemon status`, or the OS service from `hespa service install`).
- The phone can reach that machine: both are in the same Tailnet, or on a trusted LAN.
- For notifications and installing the app, the address must be HTTPS. `tailscale serve` provides HTTPS inside your Tailnet.

## Steps

1. **Make the daemon reachable over HTTPS.** The daemon listens on `127.0.0.1:7420` by default. Put it behind `tailscale serve`:

   ```bash
   tailscale serve --bg 7420
   ```

   `tailscale serve` prints the HTTPS address of the machine, for example `https://workstation.your-tailnet.ts.net`. `hespa onboard` offers to run this step for you when `tailscale` is on `PATH`.

2. **Tell Hespa its public address**, so QR codes, notification links and `hespa search` links use it. In `~/.config/hespa/config.toml`:

   ```toml
   [remote]
   public_url = "https://workstation.your-tailnet.ts.net"
   # session_days = 30   # a signed-in device expires after this many days without use
   ```

   Restart the daemon afterwards (`hespa daemon stop && hespa daemon start`, or restart the OS service).

3. **Show a pairing code.** Pick any client:

   | Client | How |
   |---|---|
   | CLI | `hespa pair` |
   | TUI | `/pair`, or `/devices` and `p` |
   | Web PWA | "Devices & Notifications" in the top-bar menu or `⌘K` "Pair a Phone" (the dialog also opens at `/settings`), then "Pair a phone or another browser" |

   You get a QR code and an 8-character one-time code. `hespa pair` waits until the device has signed in; `--no-wait` returns right away, `--ttl <seconds>` changes the lifetime (30 to 900, default 300).

4. **Scan the QR code with the phone camera.** It opens `<public_url>/?pair=<code>`, the phone exchanges the code for a device session, and the Web PWA opens signed in. If the camera cannot open links, open the address on the phone and type the code.

5. **Install the app** (optional). In the browser menu, choose "Add to Home Screen" (iOS Safari) or "Install app" (Chrome, Edge). The installed app keeps the sign-in.

6. **Turn on notifications** (optional). In the Web PWA, open "Devices & Notifications" (`/settings`) and turn on "Notifications on this device". On iOS this works only in the installed app. Send a test with `hespa notify test`, TUI `/devices` and `t`, or the "Send test notification" button. See [Notifications](notifications.md).

## Manage signed-in devices

| Task | CLI | TUI (`/devices`) | Web PWA |
|---|---|---|---|
| List devices | `hespa auth sessions` | Opens the list | "Devices & Notifications" (`/settings`), "Signed-in devices" |
| Sign out one device | `hespa auth revoke <id>` | `d`, press again to confirm | Sign-out button on the device row |
| Sign out all devices | `hespa auth revoke --all` | `A`, press again to confirm | "Sign out all" |

Signing out a device closes its open connections and removes its push subscriptions. A device that is not used for `session_days` days is signed out by itself.

## How it works

- **Pairing codes** are single use, 8 characters long, live only in the daemon's memory and expire after 5 minutes by default (15 at most). At most 5 codes are open at a time; after 10 wrong attempts all open codes are cancelled. Creating a code requires a signed-in client.
- **Device sessions** use an `HttpOnly`, `SameSite=Strict` cookie named `hespa_session` (`Secure` over HTTPS). The daemon stores only a hash of it, in `<data_dir>/remote/`.
- **Choosing the address**: the QR code uses `[remote] public_url`; without it, the Tailscale name or IP (when `tailscale` is on `PATH`), then a LAN address, then loopback with a warning.
- **The daemon token** in `<data_dir>/auth.token` also signs a browser in when you open `/?token=<token>` once. The token is exchanged for a device session and removed from the address bar. Pairing avoids copying the token to a phone.

## Troubleshooting

- **"The daemon only listens on 127.0.0.1"**: other devices cannot reach a loopback-only daemon. Use `tailscale serve` as above, or bind the daemon to your Tailscale IP: `hespa daemon --bind <tailscale-ip>:7420 run`.
- **No notification permission prompt**: the page is served over plain `http://`. Browsers allow notifications and app install only on HTTPS.
- **The phone shows a sign-in screen**: the code expired, was already used, or the device was signed out. Create a new code.

## See also

- [Notifications](notifications.md)
- [Remote hosts over Tailscale](remote-hosts.md) (connecting two Hespa daemons)
- [Web PWA links and shortcuts](../reference/web-pwa.md)
- [`hespa pair`](../reference/cli.md#hespa-pair), [`hespa auth`](../reference/cli.md#hespa-auth)
- [Security model](../project/security.md)
