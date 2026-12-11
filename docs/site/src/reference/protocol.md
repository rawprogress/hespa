# Wire protocol

Every Hespa client (TUI, CLI, Web PWA, chat bridges, other Hespa hosts) talks to the
daemon over one WebSocket protocol. This page is an overview for people writing their
own client or debugging one; the authoritative definitions are the Rust types in
[`crates/hespa-proto`](https://github.com/rawprogress/hespa/tree/main/crates/hespa-proto).

## Connection

- **Endpoint:** `ws://<daemon_bind>/ws` (for example `ws://127.0.0.1:7420/ws`), or `wss://`
  behind Tailscale Serve or another TLS proxy.
- **Authentication:** `Authorization: Bearer <token>` with the daemon token from
  `<data_dir>/auth.token`. Browsers use a device-session cookie obtained by
  [pairing](../guides/mobile-pairing.md); browser requests must also pass the `Origin`
  check.
- **Encoding:** one JSON object per WebSocket text message.

## Handshake

The first client frame is `hello`:

```json
{ "type": "hello", "protocol_version": 5, "client_name": "my-client",
  "client_version": "0.1.0", "features": ["interactive_prompts", "needs_you"] }
```

The daemon answers with `hello_ack`, which carries its own `protocol_version`, the
`min_protocol_version` it still accepts, the daemon version, the host name, the detected
engines and a few counters. The current protocol version is **5**; the daemon accepts
clients down to version 1.

`features` lets a client opt into frames older clients would not understand. The daemon
only sends feature-gated frames to clients that advertise the feature:

| Feature | Unlocks |
|---|---|
| `update_status` | Unsolicited `update_status` frames (self-update progress) |
| `interactive_prompts` | `permission_cancelled` events when a prompt is withdrawn |
| `needs_you` | Pushed changes of the "Needs you" queue |
| `paged_history` | `subscribe.tail`: a tail-windowed `replay` with a `window` (see below) |
| `turn_started` | `turn_started` events marking the start of each turn (see below) |

## Frames

Frames are tagged unions with a snake_case `type` field.

- **Client frames** (`ClientFrame`) are requests and commands: `list_bots`,
  `create_bot`, `list_sessions`, `create_thread`, `subscribe`, `send_message`,
  `interrupt`, `respond_permission`, Kanban, memory, jobs, hooks, goals, loops, library,
  remote-host and settings operations, and `ping`.
- **Server frames** (`ServerFrame`) are replies and pushed updates: `bots`,
  `bot_created`, `sessions`, `session_updated`, `event`, `search_results`, list results
  for every domain, `pong`, and `error` (`code` and `message`).

A client that applies every frame to its state (like the TUI and the Web PWA) can send
frames as they are and treat replies like pushed updates from other clients.

### Request ids

A client that needs the answer to one request (like the CLI) wraps it with an id, when
the daemon's `hello_ack.features` lists `request_ids`:

```json
{ "type": "request", "request_id": "cli-1", "frame": { "type": "list_bots" } }
```

The daemon wraps its direct answer (a list, a created object, an `error`) in
`{ "type": "reply", "request_id": "cli-1", "frame": { … } }` and ends every request with
`{ "type": "request_done", "request_id": "cli-1" }`, also when there was no direct answer.
Changes are confirmed by the broadcast they cause (`bot_updated`, `session_updated`, …),
which arrives untagged *before* `request_done`, so a client can pick it from the frames it
received for the request. Broadcasts from other clients may arrive in between; requests do
not nest. Daemons without `request_ids` answer the plain frame; a `ping` then serves as the
barrier (its `pong` comes after the answers to earlier frames).

## Session events

A client subscribes to a session with its last seen sequence number:

```json
{ "type": "subscribe", "session_id": "…", "after_seq": 120 }
```

The daemon first replays every stored event after `after_seq`, then streams new ones as
`event` frames. Each `SessionEvent` has a per-session `seq`, a timestamp and a
`payload` tagged by `kind`: `user_message`, `text_delta`, `thinking_delta`,
`assistant_text`, `assistant_thinking`, `tool_call`, `tool_result`,
`permission_request`, `permission_decision`, `permission_cancelled`, `session_init`,
`rate_limit`, `background_tasks_changed`, `subagent_activity`, `task_started`,
`task_progress`, `task_finished`, `turn_complete`, `error`, `system_notice`,
`goal_status_changed`, and a few more. Because `seq` is monotonic, a client that
reconnects resumes exactly where it stopped.

### Paged history

Long sessions (heartbeat bots, autopilot threads) can hold tens of thousands of events.
A client advertising `paged_history` subscribes with a tail window instead of loading
everything:

```json
{ "type": "subscribe", "session_id": "…", "after_seq": 0, "tail": 400 }
```

The `replay` then holds about the newest `tail` events after `after_seq`, widened back to
the `user_message` that opened their turn (looking at most `tail` events further), plus a
`window`:

```json
{ "type": "replay", "session_id": "…", "events": [ … ], "pending_permissions": [],
  "window": { "start_seq": 19601, "has_older": true, "reset": true,
              "context": [ { "seq": 19544, "payload": { "kind": "session_init", … } } ] } }
```

- `start_seq` is the lowest seq in `events` (or `after_seq + 1` when there are none);
  `has_older` says whether anything before it exists.
- `reset` means the window skipped events after `after_seq`: drop what was cached for
  the session instead of appending. It is always set for a cut window with `after_seq = 0`.
- `context` carries the latest `session_init` from before the window (model, slash
  commands).

Older pages load on request, ascending by `seq`:

```json
{ "type": "load_older_events", "session_id": "…", "before_seq": 19601, "limit": 400 }
{ "type": "older_events", "session_id": "…", "before_seq": 19601, "events": [ … ], "has_older": true }
```

`down_to_seq` extends a page down to that seq (to reach a search hit outside the loaded
window). `tail` and `limit` are capped at 5000. Clients without the feature, and
subscribes without `tail`, get the full replay as before; the page requests below need no
subscription and are allowed for peer tokens with the `read` scope.

A jump to a message far before the window loads a window around it instead of every page
in between; it replaces what the client loaded of the session:

```json
{ "type": "load_events_around", "session_id": "…", "seq": 812, "radius": 200 }
{ "type": "events_around", "session_id": "…", "seq": 812, "events": [ … ],
  "start_seq": 612, "has_older": true, "has_newer": true, "context": [ … ] }
```

`radius` events before `seq` and `radius` from it on (capped at 2500). While `has_newer`
is set the loaded events do not reach the live tail: the bundled clients hold live
`event`s back and page forward until a page reports no newer events, then apply them
(duplicates by `seq` are dropped):

```json
{ "type": "load_newer_events", "session_id": "…", "after_seq": 1011, "limit": 400 }
{ "type": "newer_events", "session_id": "…", "after_seq": 1011, "events": [ … ], "has_newer": false }
```

A window around `seq` = 2⁵³ − 1 (the largest seq JSON clients represent exactly) is the
newest `radius` events: the "jump to latest" of the bundled clients.

**Remote sessions.** `remote_subscribe` takes the same optional `tail`. The daemon
forwards it to the peer (and advertises `paged_history` there); a peer that pages answers
with a `window`, relayed in `remote_replay.window`, and older pages travel through the
open stream:

```json
{ "type": "remote_load_older_events", "host_name": "box", "session_id": "…", "before_seq": 1601 }
{ "type": "remote_older_events", "host_name": "box", "session_id": "…", "before_seq": 1601,
  "events": [ … ], "has_older": true }
```

An older peer ignores `tail` and replays everything (`window` absent): clients then treat
the history as complete. The `tail` only reaches the peer for clients that advertise
`paged_history` themselves.

Messages are sent with a client-chosen `delivery_id`, so a resend after a reconnect is
not delivered twice:

```json
{ "type": "send_message", "session_id": "…", "delivery_id": "…", "text": "Run the tests",
  "mode": "queue", "attachments": [] }
```

Channel bridges add `"origin": { "kind": "channel", "channel": "telegram", "chat": "42" }`;
other clients leave it out and count as `{ "kind": "local" }`. The daemon copies it into
the `user_message` event (job runs carry `{ "kind": "job" }`, messages the daemon queues
itself none). When the daemon hands a queued message to the engine it records a
`turn_started` event with the message's `delivery_id` and `origin`; every event up to the
next `turn_started` belongs to that turn (steered messages join it). The bridges use it to
send a turn's replies only to the chat that started it, even when newer messages are
queued behind it:

```json
{ "kind": "turn_started", "delivery_id": "…",
  "origin": { "kind": "channel", "channel": "telegram", "chat": "42" } }
```

### Channel sends

`send_to_channel` sends text (and optionally a file, an absolute path on the daemon host)
to a chat channel now and answers with `channel_sent`. The bridge confirms the delivery
with `channel_delivery_result`; the report says where it went or why it did not:

```json
{ "type": "send_to_channel", "target": "telegram:42", "text": "Build is green",
  "file": null, "bot_id": null }
{ "type": "channel_sent", "report": { "target": "telegram:42",
  "delivered_to": ["telegram:42"], "files": 0, "error": null } }
```

### Usage limits

`get_quota_stats` answers with `quota_stats`; its `engines` list holds each engine's
usage-limit windows (see [Engines](../concepts/engines.md#usage-limits)).
`refresh_engine_quotas` first runs the on-demand reads of the engines that offer one and
then answers with `quota_stats` (older daemons do not know the frame and answer with an
error):

```json
{ "type": "refresh_engine_quotas" }
{ "type": "quota_stats", "stats": { "throttle_pct": 80.0, "engines": [
  { "engine": "codex", "account": "plus", "status": "near", "reported": true,
    "can_refresh": true, "observed_at": 1796928000, "stale": false, "error": null,
    "windows": [ { "key": "codex:primary", "label": "5-hour", "used_pct": 84.0,
      "resets_at": 1796931000, "limited": false, "source": "read",
      "observed_at": 1796928000, "stale": false } ] } ], "…": "…" } }
```

`rate_limit` session events carry the reported windows in `info.windows` (and Codex's
plan in `info.plan`) next to the older single-window fields.

### Maintenance

`get_maintenance_status` answers with `maintenance_status` (retention settings, last run,
next scheduled run, database size). `run_maintenance` runs it now and answers with
`maintenance_status` once the run finished; its `report` holds the result (a dry run
included). Other frames on the connection are answered meanwhile.

```json
{ "type": "run_maintenance", "dry_run": true, "vacuum": false }
{ "type": "maintenance_status", "status": { "running": false,
  "report": { "dry_run": true, "events_deleted": 1284, "db_bytes_freed": 3400000, "…": "…" },
  "last_run": { "…": "…" }, "next_run_at": "2026-12-12T03:10:00Z",
  "db_size_bytes": 50331648, "db_free_bytes": 0, "incremental_vacuum": true,
  "config": { "enabled": true, "archived_history_days": 0, "…": "…" } } }
```

## Compatibility rules

- New fields are added with defaults, so older clients and daemons ignore them.
- New frames that older clients cannot handle are gated behind a `features` entry.
- Breaking changes bump `PROTOCOL_VERSION`; the daemon keeps accepting versions down to
  `MIN_PROTOCOL_VERSION`.

## Other HTTP surfaces

| Path | Purpose |
|---|---|
| `/` | Web PWA |
| `/mcp` | Loopback MCP server for engine sessions ([tools](mcp-tools.md)) |
| `/v1/models`, `/v1/chat/completions`, `/v1/runs` | [OpenAI-compatible API](../guides/openai-api.md) |
| `/hooks/github`, `/hooks/<job-id>` | [Webhooks](../guides/hooks-and-webhooks.md) |
| `/deliverables/<id>` | Authenticated download of files bots produced |
| `/attachments/<session>/<seq>/<index>` | Authenticated view of an image the user attached to message `seq` of a session (PNG, JPEG, GIF or WebP only; used by the TUI and Web PWA thumbnails) |
| `/health` | Liveness check: `status`, `daemon_version`, `uptime_secs`. Callers that pass the daemon's HTTP auth (the auth token, a signed-in device, or loopback when no token is required) also get `db` (schema version, size, free and WAL bytes), `running_turns`, `queued_messages`, `channels` (state and outbound queue per configured bridge), `maintenance_running` and `last_maintenance`. No secrets, paths or chat ids |
