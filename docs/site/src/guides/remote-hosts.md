# Remote hosts over Tailscale

Run Hespa on several machines (a laptop, a home server, a build box) and use them from one place. Each machine keeps its own daemon, bots and data; a *host* entry lets one daemon list the bots of another, send them messages, and include the other machine's waiting items in Needs You.

This guide connects two daemons. To use Hespa from a phone browser instead, see [Phone access and pairing](mobile-pairing.md).

## Prerequisites

- Hespa installed on both machines, both in the same Tailnet (or another private network).
- The remote daemon must listen on an address the local one can reach. By default a daemon listens on `127.0.0.1:7420` only.

## Steps

On the **remote** machine (called `mini` below):

1. **Bind the daemon to its Tailscale address.** In `~/.config/hespa/config.toml`:

   ```toml
   daemon_bind = "100.101.102.103:7420"   # the machine's Tailscale IP (tailscale ip -4)
   ```

   Restart the daemon. Requests from other machines must now present the daemon's auth token.

2. **Read the remote daemon's token** from `<data_dir>/auth.token` (`hespa config` prints the data directory). Treat it like a password.

On the **local** machine:

3. **Make the token available** to the local daemon as an environment variable. The variable must be set in the environment the daemon starts with, not only in your shell:

   ```bash
   export MINI_HESPA_TOKEN=<token of the remote daemon>
   hespa daemon stop && hespa daemon start
   ```

   For the OS service, add the variable to the service environment (`launchd` plist or `systemd --user` unit).

4. **Register the host and its token variable:**

   ```bash
   hespa host add mini ws://mini.your-tailnet.ts.net:7420/ws --tailscale-name mini
   hespa host auth mini --token-env MINI_HESPA_TOKEN
   ```

   Only the remote daemon's own token is sent to it; the local token never leaves the machine.

   TUI: `/hosts`. Web PWA: command palette (`⌘K`), "Add Remote Tailscale Host".

5. **Check the connection:**

   ```bash
   hespa host list
   hespa host live          # connection state and bots of every host
   ```

## Working with remote bots

```bash
hespa host send mini coder "Pull main and run the benchmarks"
hespa needs                          # includes the remote host's items, with per-host reachability
hespa needs --local                  # only this machine
hespa needs deny perm:1a2b3c4d --host mini
```

Remote bots appear in the TUI hosts view and in the Web PWA command palette under "Remote Hosts". Agents can delegate to a remote bot with the `remote_bot_message` MCP tool (rate-limited).

To reach a remote bot from a chat or a composer with `@bot@host` and get the reply back there, and to give other daemons scoped credentials instead of your auth token, use the [hub](hub.md).

## How it works

- Hosts talk over the same WebSocket API as every other client (`/ws`), authenticated with the remote daemon's token as a Bearer header and checked against its `Origin` rules.
- Every daemon stays the single owner of its own databases. Nothing is replicated; a host that is offline is shown as offline, with the reason (unreachable, authentication failed, …) in `hespa host live`, the TUI hosts view and the Web PWA, and skipped.
- Host URLs must be WebSocket URLs (`ws://<host>:<port>/ws` or `wss://<host>/ws`).
- Remove a host with `hespa host remove <name>` (or its id); clear its token setting with `hespa host auth mini --clear`.

## Troubleshooting

- **Host shows `offline`**: check that the remote daemon listens on the Tailscale address (`hespa daemon status` on the remote machine) and that the URL ends in `/ws`.
- **Authentication errors**: the variable named in `--token-env` must be set in the local *daemon's* environment, not just in your shell.

## See also

- [Daemon](../concepts/daemon.md)
- [Hub: bots on other hosts](hub.md)
- [`hespa host`](../reference/cli.md#hespa-host)
- [Security model](../project/security.md)
