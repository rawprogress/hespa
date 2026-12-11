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
| `media/` | Files received from chat bridges (pruned by retention, see below) |
| `daemon.log` | Log of a background daemon (rotated by size, see below) |
| `secrets.env` | Optional `KEY=value` secrets, read only when mode is `0600` |

`hespa config` prints the location; `hespa backup` snapshots it (see
[Backup, restore and updates](../guides/backup-and-updates.md)).

## Maintenance and data retention

Once a day (the first run 10 minutes after start) the daemon prunes old bookkeeping data
and tidies the database. Your conversation history is never deleted unless you opt in.
Every limit is in days and `0` keeps that kind of data forever:

| `[retention]` key | Default | Deletes |
|---|---|---|
| `archived_history_days` | `0` (off) | Opt-in, for example `180`: the history (events, search index, checkpoints, deliverable links) of **archived** threads idle this long. The thread stays, with a note that its history was removed |
| `read_inbox_days` | 30 | **Read** Inbox items (unread ones are kept) |
| `finished_queue_days` | 14 | Delivered or failed entries of the message dispatch queue |
| `audit_days` | 180 | Audit trail entries |
| `media_days` | 90 | Files in `<data_dir>/media` (received from chat bridges) that no remaining thread history refers to, because their thread was deleted or its history pruned. Media of archived threads stays as long as their history does |
| `enabled` | `true` | `false` turns the daily run off (`hespa maintenance run` still works) |
| `vacuum` | `true` | `PRAGMA optimize`, a WAL checkpoint and returning freed pages to the file system |

What history pruning (when turned on) never deletes: pinned threads, threads that are not archived, threads still in
use (a running turn, a parked run, an active or paused goal or loop, an open Kanban task
or plan, a queued message), unread Inbox items, and files in bot workspaces (deliverables
are links to your files; only the links of pruned threads go). Search-index rows of
deleted threads and bots are always removed. Cost and token totals in the Quota view are
kept in a separate daily summary, so they survive pruned history and deleted threads.

Deletes run in small batches, so the daemon keeps answering while maintenance runs.
New databases use SQLite's incremental auto-vacuum, so freed space goes back to the file
system. Databases created by older versions reuse freed pages; to shrink the file once,
run a full vacuum (it rewrites the file and blocks other database access for a few
seconds on large databases):

```bash
hespa maintenance                    # settings, last run, next run, database size
hespa maintenance run --dry-run      # count what would be deleted
hespa maintenance run                # run now
hespa maintenance run --vacuum       # run and rewrite the whole file once
```

The TUI (`/maintenance`, also in the command menu and demo mode) and the Web PWA
(`/maintenance`, command palette) show the same status with **Run now**, **Dry run** and
**Full vacuum**. Every run that deletes something is recorded in the audit trail
(`maintenance`).

## Logs

A daemon started in the background (`hespa daemon start`, `hespa`, the macOS service)
writes to `<data_dir>/daemon.log`; under `systemd --user` the log goes to the journal.
`daemon.log` is rotated by size: once it is larger than `[log] max_size_mb` (default 10),
its content moves to `daemon.log.1` (older files shift up to `daemon.log.<keep>`, default
5) and the file starts empty again. `max_size_mb = 0` turns rotation off.

`[log] format = "json"` (or `HESPA_LOG_FORMAT=json`, which wins) writes one JSON object
per line for log shippers; the default is `text`. `RUST_LOG` sets the level as before.

## Health check

`GET /health` answers `status`, `daemon_version` and `uptime_secs` to everyone. With the
daemon token (`Authorization: Bearer <token>`) or from loopback when no token is required,
it also reports the database schema version and size, running turns, queued messages, the
state of each configured chat bridge and the last maintenance run. It never includes
secrets, paths, chat ids or message content.

```bash
curl -s -H "Authorization: Bearer $(cat "<data_dir>/auth.token")" http://127.0.0.1:7420/health
```

## Restarts

Running turns survive a daemon restart: engines keep their own session state, and
unattended work (Kanban tasks, goals) is resumed with a continuation prompt. See
[Autopilot](autopilot.md#resilience).
