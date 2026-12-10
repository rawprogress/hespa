# Daemon

The daemon is the single owner of Hespa's state. It:

- owns the SQLite databases (`hespa.db` for bots, sessions, history, jobs, Kanban and
  more, with FTS5 full-text search; `memory.db` for long-term memory),
- spawns and supervises the engine CLI processes,
- serves the WebSocket API (`/ws`), the embedded Web PWA (`/`), the loopback MCP server
  (`/mcp`), webhooks (`/hooks/...`), deliverables, and the OpenAI-compatible API (`/v1/*`),
- runs the scheduler, the Kanban dispatcher, the autopilot, chat bridges and
  notifications.

The TUI, the CLI, the Web PWA and the chat bridges are all clients. None of them opens
the databases directly, so there is exactly one writer.

## Running it

```bash
hespa daemon start        # background
hespa daemon status
hespa daemon stop
hespa daemon run          # foreground, logs to the terminal
```

Running `hespa` (the TUI) or most CLI commands starts a local daemon when none is
running. To keep it running across logins and reboots, install the OS service:

```bash
hespa service install     # launchd (macOS) or systemd --user (Linux)
hespa service status
hespa service uninstall
```

## Address and authentication

The daemon listens on `127.0.0.1:7420` by default (`daemon_bind` in `config.toml`,
`--bind`, `HESPA_BIND`). Every client authenticates:

- **Local clients** (CLI, TUI, chat bridges, editor ACP, `/v1/*` callers) present a
  256-bit token from `<data_dir>/auth.token` (mode `0600`, overridable with
  `HESPA_AUTH_TOKEN`).
- **Browsers** additionally pass an `Origin` check (protection against cross-site
  WebSocket hijacking). Phones and other browsers sign in by
  [pairing](../guides/mobile-pairing.md) and get a revocable device session.
- **Remote Hespa hosts** use a separate Bearer token, see
  [Remote hosts](../guides/remote-hosts.md).

To reach the daemon from other devices, prefer a private network such as Tailscale over
binding to a public interface. See the
[security model](https://github.com/rawprogress/hespa/blob/main/SECURITY.md).

## Data directory

| Path | Contents |
|---|---|
| `hespa.db`, `memory.db` | The two SQLite databases (WAL mode) |
| `shared/` | `USER.md` (user profile) and `KNOWLEDGE/` (shared Markdown notes) |
| `playbooks/` | Playbook sources, chapters and synthesized guides |
| `tool-images/` | Images returned by tools, per session |
| `auth.token` | The daemon auth token (`0600`) |
| `run/` | Runtime state: per-session MCP configs, engine session ids, worktree previews |
| `remote/` | Device sessions, Web Push keys and subscriptions |
| `backups/` | Automatic backups (for example before an update) |
| `secrets.env` | Optional `KEY=value` secrets, read only when mode is `0600` |

`hespa config` prints the location; `hespa backup` snapshots it (see
[Backup, restore and updates](../guides/backup-and-updates.md)).

## Restarts

Running turns survive a daemon restart: engines keep their own session state, and
unattended work (Kanban tasks, goals) is resumed with a continuation prompt. See
[Autopilot](autopilot.md#resilience).
