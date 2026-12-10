# Recipes

Short, end-to-end setups for common goals. Each recipe lists the commands or config and links to the guide with the details. Replace the example names (`coder`, `reviewer`, `mini`) with your own.

## Routine recipes

Five routines ship with Hespa. Create one with a single command; edit, pause or delete it like any other routine. TUI: `/recipes`. Web PWA: Routines view, "Recipes". Guide: [Reminders and routines](../guides/reminders-and-routines.md).

### Morning briefing

Every weekday at 08:00: what changed in the workspace, open Inbox items and today's priorities, always delivered to the Inbox.

```bash
hespa job from-recipe morning-briefing --bot coder
```

### CI triage

Every 30 minutes, a pre-check asks `gh` whether the latest CI run failed. Only then does the bot wake up, find the root cause and propose a fix. Needs `gh` logged in on the daemon host.

```bash
hespa job from-recipe ci-triage --bot coder
```

### Dependency audit

Mondays at 09:00: detects the ecosystems in the workspace (Cargo, npm, Python, Go, …), runs the audit tools that are installed and reports vulnerable or badly outdated dependencies.

```bash
hespa job from-recipe dependency-audit --bot coder
```

### Pull request review via webhook

Reviews a pull request whenever your forge or CI posts a pull request event. The command prints the endpoint and its Bearer secret; configure them as a webhook in GitHub, Gitea, GitLab or your CI. Needs `gh` for GitHub repositories.

```bash
hespa job from-recipe pr-review --bot reviewer
# Webhook endpoint: POST <daemon-url>/hooks/<job-id>  (Authorization: Bearer <secret>)
```

### Home server checks

Every 6 hours, a pre-check looks for disks at 90 % or more, failed `systemd` units, unhealthy or exited containers and Let's Encrypt certificates expiring within 14 days, using whichever of `df`, `systemctl`, `docker` and `openssl` are installed. The bot wakes up only when something is wrong.

```bash
hespa job from-recipe home-server-checks --bot ops
```

## Reminders and one evening digest in Telegram

Goal: quick reminders from any client, and the output of all routines as one message per
evening instead of many.

```bash
hespa job remind "+45m" "Take the laundry out" --to telegram
hespa job update <job-id> --delivery digest            # for each chatty routine
hespa job create --bot coder --name evening-digest --kind cron --spec "0 19 * * *" \
  --action digest --to telegram --timezone Europe/Berlin
```

`--to telegram` without an id goes to the bridge's Inbox chats (direct messages by
default, or chats marked with a route). Guide:
[Reminders and routines](../guides/reminders-and-routines.md#digests).

## Claude codes, Codex reviews

Two bots on different engines; every Kanban task is reviewed by the other engine before it counts as done. Guide: [Overnight autopilot](../guides/overnight-autopilot.md).

```bash
hespa bot create coder --engine claude --workspace ~/code/my-app
hespa bot create reviewer --engine codex --permissions accept-edits --workspace ~/code/my-app
hespa kanban create "Add rate limiting to the API" --bot coder --reviewer reviewer \
  --worktree --goal --gate "cargo test"
```

For a whole feature, let an architect bot plan the task graph: `hespa epic --bot coder --coder coder --reviewer reviewer "…"`.

## Hand over an epic in the evening, review pull requests in the morning

```toml
# .hespa.toml
ship = "pr"
default_gates = ["cargo clippy --workspace --all-targets -- -D warnings"]

[[gates]]
cmd = "cargo test --workspace"
stage = "final"
```

```bash
hespa epic --bot architect --coder coder --reviewer reviewer --board nightly --ship pr "…"
hespa job create --bot architect --name digest --kind cron --spec "0 7 * * 1-5" \
  --action epic-report --board nightly --delivery channel-push
```

Guide: [Overnight autopilot](../guides/overnight-autopilot.md).

## Phone approvals over Tailscale

Approve permission prompts from your phone's lock screen.

```bash
tailscale serve --bg 7420
```

```toml
# ~/.config/hespa/config.toml
[remote]
public_url = "https://workstation.your-tailnet.ts.net"

[notifications]
quiet_hours = "22:00-07:00"
quiet_hours_bypass = ["permission"]
```

```bash
hespa daemon stop && hespa daemon start
hespa pair          # scan the QR code, install the Web PWA, turn on notifications
hespa notify test
```

Guides: [Phone access and pairing](../guides/mobile-pairing.md), [Notifications](../guides/notifications.md).

## Local model for Playbooks

Process playbook sources with a model running on your machine (Ollama shown; LM Studio, vLLM, llama.cpp or oMLX work the same way through their OpenAI-compatible endpoint).

```toml
# ~/.config/hespa/config.toml
[playbooks.llm]
base_url = "http://127.0.0.1:11434/v1"
model = "your-model-id"
supports_vision = false
```

```bash
hespa playbook init postgres
hespa playbook queue add postgres https://example.com/wal-internals ./postgres-notes.pdf
hespa playbook queue run postgres --synthesize
hespa playbook consult postgres "When should we run VACUUM FULL?"
```

Guide: [Playbooks](../guides/playbooks.md).

## Guard hook that blocks `rm -rf`

Deny recursive deletes in Claude Code bots, also in `bypassPermissions`.

```bash
cat > ~/.config/hespa/tool-guard.sh <<'SH'
#!/bin/sh
cmd=$(jq -r '.data.input.command // empty')
case "$cmd" in
  *"rm -rf"*|*"rm -fr"*) echo "rm -rf is not allowed" >&2; exit 2 ;;
esac
exit 0
SH
chmod +x ~/.config/hespa/tool-guard.sh
hespa hook add-shell no-rm-rf --events tool_pre --cmd ~/.config/hespa/tool-guard.sh --timeout 5
```

The hook needs `jq`. If the hook itself fails, the call is denied. Guide: [Hooks and webhooks](../guides/hooks-and-webhooks.md).

## Sandboxed bot for untrusted input

A bot that answers in a shared chat runs in a container that sees only its workspace, and asks before acting.

```bash
hespa bot create helper --engine claude --permissions manual --api-key-env ANTHROPIC_API_KEY
hespa bot sandbox helper podman
```

The image (`hespa-sandbox:latest` by default) must contain the engine CLI. `--network-none` would also block the model API, so it only fits setups that need no network. Guides: [Container sandbox](../guides/container-sandbox.md), [Chat channels](../guides/chat-channels.md).

## Script against your bots

```bash
curl -s http://127.0.0.1:7420/v1/chat/completions \
  -H "Authorization: Bearer $(cat "<data_dir>/auth.token")" \
  -H "Content-Type: application/json" \
  -d '{"model": "hespa/coder", "messages": [{"role": "user", "content": "List failing tests"}]}'
```

Guide: [OpenAI-compatible API](../guides/openai-api.md).
