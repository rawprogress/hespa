# Hooks and webhooks

Hespa can react to its own events and to events from other systems:

| Direction | Mechanism | Use it to |
|---|---|---|
| Out | **Shell hooks** | Run a local command on an event; `tool_pre` hooks can allow or deny tool calls |
| Out | **Outbound webhooks** | POST signed event JSON to another service |
| In | **Webhook routines** (`POST /hooks/<job-id>`) | Wake a bot when CI, a forge or any service calls |
| In | **GitHub webhook** (`POST /hooks/github`) | Turn labeled issues into worktree tasks, fix red CI, route PR review comments |

## Events

| Event | Fires |
|---|---|
| `turn_start`, `turn_end` | A turn starts or ends |
| `tool_pre` | Before a tool call; the hook can decide about it |
| `tool_post` | After a tool call |
| `memory_write` | A memory fact was written |
| `kanban_done` | A Kanban task reached Done |
| `goal_achieved` | A goal was completed |

Hooks receive one JSON envelope (on stdin for shell hooks, as the request body for webhooks):

```json
{
  "event": "tool_pre",
  "timestamp": "2026-12-10T21:04:05Z",
  "bot_id": "…",
  "session_id": "…",
  "data": { "tool_name": "Bash", "input": { "command": "cargo test" } }
}
```

Shell hooks also get the event name in `HESPA_HOOK_EVENT`.

## Add a shell hook

```bash
hespa hook add-shell guard --events tool_pre --cmd "./scripts/tool-guard.sh" --timeout 10
hespa hook add-shell notify-done --events kanban_done,goal_achieved --cmd "./scripts/on-done.sh"
hespa hook list
hespa hook test <hook-id>
hespa hook toggle <hook-id> --enabled false
hespa hook delete <hook-id>
```

TUI: `/hooks`. Web PWA: Hooks view (`/hooks`). The command runs with `sh -c`; the timeout is at most 60 seconds.

### Guard tool calls with `tool_pre`

For Claude Code bots, a `tool_pre` hook runs for every tool call, in every permission mode, including `bypassPermissions`. Its answer decides the call:

| Hook output | Result |
|---|---|
| Exit code 2 (stderr is the reason) | Deny |
| `{"decision": "deny", "reason": "…"}` on stdout | Deny |
| `{"decision": "allow"}` | Allow without a prompt |
| `{"decision": "ask"}` | Ask a person, even in `bypassPermissions` |
| `{"additional_context": "…"}` | Passes the text to the model (combine with a `decision` to also decide) |
| Exit code 0, no output | No decision; the permission mode applies |

A hook that fails (cannot start, times out, exits with another non-zero code) **denies** the call, unless it was added with `--fail-open`.

Example guard that blocks recursive deletes:

```bash
#!/bin/sh
# scripts/tool-guard.sh: deny rm -rf in Bash tool calls
cmd=$(jq -r '.data.input.command // empty')
case "$cmd" in
  *"rm -rf"*|*"rm -fr"*) echo "rm -rf is not allowed here" >&2; exit 2 ;;
esac
exit 0
```

The hook is registered as a `PreToolUse` callback through Claude Code's official control protocol; Claude Code's own settings and hooks are not changed. When hooks change, warm Claude Code processes restart at their next idle point. Other engines offer Hespa no pre-tool callback; for them, use a restrictive [permission mode](../concepts/permissions.md) or the [container sandbox](container-sandbox.md).

## Add an outbound webhook

```bash
export HESPA_WEBHOOK_SECRET="$(openssl rand -hex 32)"   # in the daemon's environment
hespa hook add-webhook notify --events goal_achieved,kanban_done \
  --webhook-url https://hooks.example.com/hespa --secret-env HESPA_WEBHOOK_SECRET
```

Each request carries `X-Hespa-Event` and, with a secret, `X-Hespa-Signature-256: sha256=<hex>`, an HMAC-SHA256 of the body. Verify it on the receiving side before trusting the payload. Webhooks run in the background and never block a turn.

## Receive webhooks

### Any service: webhook routines

Create a routine of kind `webhook`; the command prints its endpoint and Bearer secret. See [Reminders and routines](reminders-and-routines.md#webhook-routines).

### GitHub

1. Set a secret in the daemon's environment: `HESPA_GITHUB_WEBHOOK_SECRET=<random string>`. Without it, `/hooks/github` rejects every request.
2. Make `https://<your-host>/hooks/github` reachable for GitHub through an authenticating TLS reverse proxy or tunnel that exposes only this path.
3. In the repository settings, add a webhook with that URL, content type `application/json`, the same secret, and the events *Issues*, *Check runs*, *Check suites*, *Workflow runs*, *Issue comments*, *Pull request reviews* and *Pull request review comments*.
4. Make sure a bot's workspace is a clone of the repository; the daemon matches deliveries to bots by repository.

What happens:

- An issue opened or labeled with the trigger label (`github_label` in `.hespa.toml`, default `hespa`) becomes a Kanban task with its own worktree and goal.
- Failed CI on a Hespa branch wakes the task's session with the failing logs, also after it reached Review or Done. The events of one commit are collected first, so a red push produces one fix turn with every failed run, not one per check.
- Reviews, review comments and PR comments on a Hespa pull request are collected and handed to the matching worktree session as one follow-up; once the fix is pushed, Hespa answers the comments and resolves their threads. See [PR review comments](overnight-autopilot.md#pr-review-comments).

Only people with write access can trigger work: issues and comments must come from an owner, member or collaborator, or a trusted person must apply the label. Events from fork branches are ignored, redeliveries are processed once, and all GitHub-triggered turns are marked as untrusted input. Tasks born this way are never shipped or merged without your approval.

## See also

- [Overnight autopilot](overnight-autopilot.md)
- [`hespa hook`](../reference/cli.md#hespa-hook)
- [Permissions](../concepts/permissions.md)
- [Security model](../project/security.md)
