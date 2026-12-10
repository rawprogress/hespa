# OpenAI-compatible API

The daemon offers a small OpenAI-compatible HTTP API, so scripts and tools that speak the Chat Completions format can use your Hespa bots. Each bot appears as a model named `hespa/<bot>`. Requests run as normal turns of the bot's engine CLI; Hespa does not call a model API itself.

| Endpoint | Purpose |
|---|---|
| `GET /v1/models` | Lists the bots as `hespa/<bot>` models |
| `POST /v1/chat/completions` | Sends a turn and returns the reply, as JSON or as a server-sent event stream |
| `POST /v1/runs` | Queues a turn and returns immediately (`202 Accepted`) |

## Prerequisites

- A running daemon and at least one bot.
- The daemon auth token from `<data_dir>/auth.token` (`hespa config` prints the data directory). Every request needs it, also from localhost.

## Steps

1. **Export the token and base URL:**

   ```bash
   export HESPA_TOKEN="$(cat "<data_dir>/auth.token")"
   export HESPA_API="http://127.0.0.1:7420/v1"
   ```

2. **List the models:**

   ```bash
   curl -s "$HESPA_API/models" -H "Authorization: Bearer $HESPA_TOKEN"
   ```

3. **Send a chat completion:**

   ```bash
   curl -s "$HESPA_API/chat/completions" \
     -H "Authorization: Bearer $HESPA_TOKEN" \
     -H "Content-Type: application/json" \
     -d '{"model": "hespa/coder", "messages": [{"role": "user", "content": "Summarize the open TODOs in this repo."}]}'
   ```

   Add `"stream": true` for server-sent events (`chat.completion.chunk` objects, ending with `data: [DONE]`).

4. **Or queue a run** without waiting for the reply:

   ```bash
   curl -s "$HESPA_API/runs" \
     -H "Authorization: Bearer $HESPA_TOKEN" \
     -H "Content-Type: application/json" \
     -H "Idempotency-Key: nightly-2026-12-10" \
     -d '{"model": "hespa/coder", "prompt": "Run the test suite and report failures."}'
   ```

   The response names the `run_id` and `session_id`. Follow the result in any client, or with `hespa follow <session>`.

## Request details

- **`model`**: `hespa/<bot>` or just `<bot>`. `default`, `hespa/default` or no model use the first bot.
- **Session**: requests go to the bot's main thread. Pass `"session_id": "<uuid>"` to use another thread of the same bot.
- **Messages**: a single message is sent as is. Several messages are combined into one prompt with `[role]` headers. The engine keeps its own conversation history in the session, so you normally send only the new message.
- **`/v1/runs`** accepts `prompt`, `input` or `messages`, and `"mode": "steer"` to add the message to a turn that is already running (default `queue`).
- **`Idempotency-Key`** on `/v1/runs` and `/v1/chat/completions`: a repeated request with the same key returns the first response instead of starting another turn.

## Using an OpenAI client library

Point any OpenAI-compatible client at the daemon:

```text
base_url = http://127.0.0.1:7420/v1
api_key  = <contents of auth.token>
model    = hespa/coder
```

Parameters the bot cannot honor (temperature, tools, response formats) are ignored; the engine's own settings and tools apply.

## Security notes

- The API is protected by the daemon token and the same `Origin` checks as the WebSocket API, so web pages in a browser cannot call it.
- Permission prompts raised during an API turn wait for an answer in the TUI, Web PWA, chat channels or `hespa needs`, unless the bot's permission mode answers them.
- Keep the daemon on `127.0.0.1` or a private network. Do not expose `/v1` to the internet without an authenticating TLS proxy.

## See also

- [ACP agents and editor integration](acp-and-editors.md)
- [Permissions](../concepts/permissions.md)
- [Wire protocol](../reference/protocol.md) (the full WebSocket API)
