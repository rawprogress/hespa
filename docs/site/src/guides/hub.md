# Hub: bots on other hosts (`@bot@host`)

The hub lets you talk to a bot on one of your other machines from wherever you are: write
`@coder@mini run the benchmarks` in Telegram, Discord, Slack, the TUI or the Web composer,
and the reply comes back to the same chat (or the Inbox). It builds on
[remote hosts](remote-hosts.md): the machine you write from is the *hub*, the machine that
runs the bot is a *peer*.

## Prerequisites

- Two Hespa daemons that can reach each other, for example over Tailscale (see
  [Remote hosts](remote-hosts.md) for binding a daemon to its Tailscale address).
- The peer's bot exists (`coder` on host `mini` below).

## Steps

1. **On the peer (`mini`), create a peer token** for the hub machine:

   ```bash
   hespa hub token create laptop                 # read + message scopes; shown once
   hespa hub token create dashboard --scope read # read-only, e.g. for a status screen
   ```

   TUI: `/hub` → tokens; Web PWA: Hub dialog → Peer tokens. A peer token replaces the
   daemon's own auth token for this connection, and only its SHA-256 is stored.

2. **On the hub (`laptop`), register the peer with that token** (the variable must be in
   the daemon's environment):

   ```bash
   export MINI_PEER_TOKEN=hpt1.…
   hespa daemon stop && hespa daemon start
   hespa host add mini ws://mini.your-tailnet.ts.net:7420/ws --tailscale-name mini
   hespa host auth mini --token-env MINI_PEER_TOKEN
   ```

3. **Send a message:**

   ```bash
   hespa hub send coder@mini "Run the benchmarks" --wait
   ```

   Or write `@coder@mini Run the benchmarks` in a chat or a composer, or use
   `/hub coder@mini Run the benchmarks` in the TUI and Web PWA. Only addresses of
   registered hosts are routed; everything else stays a normal message.

4. **Watch it:** `hespa hub` (`--local`, `--json`), `/hub` in the TUI, or the Hub dialog in
   the Web PWA (also in the command palette) show the peers with reachability and bots,
   open and finished requests with their replies, the peers' unread Inbox items, peer
   tokens, and which host runs each channel bridge.

## How it works

- **Correlation ids.** The hub stores each request with a correlation id, submits it to
  the peer and polls it every few seconds. The peer queues the message on the bot's Main
  session, prefixed with `[via hub from <host>]`. The final reply goes back to where the
  request came from: the chat, ntfy or the Inbox. Send errors are answered in the chat.
- **Offline peers.** A peer that goes offline after it accepted a request gets
  `[hub] offline_timeout_secs` (default 30) to come back; after that its open requests
  fail with "`<host>` has been offline for … s" and the failure goes back to where they
  came from. `0` keeps them waiting until the peer returns.
- **Cancel.** `hespa hub cancel <id>` (the id prefix from `hespa hub`), `c` on a request in
  `/hub` in the TUI, or the ✕ on an open request in the Web Hub dialog stops waiting for a
  reply. A message from a chat gets "Cancelled." there. If the peer already started the
  turn, it may still finish it on the peer.
- **Peer tokens are scoped.** `read` covers listing bots, sessions, Needs-You and unread
  Inbox items and subscribing to session events; `message` covers hub requests and
  messages to a bot's Main session (no attachments). Shell, permission answers,
  configuration, bots, jobs and token management are always refused, and a peer
  connection only receives events of sessions it subscribed to. `hespa hub token revoke
  <id>` cuts the peer off within seconds.
- **Peer messages are trusted.** A peer token stands for one of your own hosts, so its
  messages run with the bot's own permission mode. Give `message` scope only to machines
  you control. See the [trust model](../project/security.md#hub-peers).
- **One host per bot token.** When several hosts configure the same Telegram, Discord or
  Slack bot token, they agree on one runner by the token's fingerprint; the others stand
  by and take over when it stops. This prevents Telegram's `409 Conflict` from two
  pollers. The Hub view shows owners and conflicts.

## Troubleshooting

- **`not available to peer tokens`**: the frame needs the owner's own token (for example
  creating bots or answering permission prompts). Do that on the peer itself.
- **Requests stay queued**: check `hespa hub` on the hub for the peer's reachability and
  `hespa host live`; the peer must be online to accept the message. A request whose peer
  is reachable but whose bot is busy stays open; cancel it if you no longer need it.
- **`401` after revoking**: create a new token on the peer and update the variable on the
  hub.

## See also

- [Remote hosts over Tailscale](remote-hosts.md)
- [Chat channels](chat-channels.md)
- [`hespa hub`](../reference/cli.md#hespa-hub)
- [Security model](../project/security.md)
