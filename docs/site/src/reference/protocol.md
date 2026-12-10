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

## Frames

Frames are tagged unions with a snake_case `type` field.

- **Client frames** (`ClientFrame`) are requests and commands: `list_bots`,
  `create_bot`, `list_sessions`, `create_thread`, `subscribe`, `send_message`,
  `interrupt`, `respond_permission`, Kanban, memory, jobs, hooks, goals, loops, library,
  remote-host and settings operations, and `ping`.
- **Server frames** (`ServerFrame`) are replies and pushed updates: `bots`,
  `bot_created`, `sessions`, `session_updated`, `event`, `search_results`, list results
  for every domain, `pong`, and `error` (`code` and `message`).

Replies are not correlated by id; a client applies each server frame to its state as it
arrives, the same way it handles pushed updates from other clients.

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

Messages are sent with a client-chosen `delivery_id`, so a resend after a reconnect is
not delivered twice:

```json
{ "type": "send_message", "session_id": "…", "delivery_id": "…", "text": "Run the tests",
  "mode": "queue", "attachments": [] }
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
| `/health` | Liveness check |
