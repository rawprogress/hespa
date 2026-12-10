# Reminders and routines

A routine (internally a *job*) wakes a bot on a schedule or an event and gives it a prompt. Use routines for reminders, recurring checks, daily briefings and webhook-driven work. The output goes to the Inbox, a push notification or your chat channels, depending on the delivery policy.

## Prerequisites

- A running daemon and at least one bot (see [Your first bot](../getting-started/first-bot.md)).
- For delivery to a phone: [notifications](notifications.md) or a [chat channel](chat-channels.md).

## Start from a recipe

Five ready-made routines cover common cases. They are ordinary routines you can edit, pause or delete afterwards.

| Recipe | Schedule | What it does |
|---|---|---|
| `morning-briefing` | weekdays 08:00 | What changed in the workspace, open Inbox items and today's priorities |
| `ci-triage` | every 30 min | When the latest CI run failed, finds the root cause and proposes a fix (needs `gh`); does not wake the bot while CI is green |
| `dependency-audit` | Mondays 09:00 | Runs the ecosystem's audit tools and reports vulnerable or badly outdated dependencies |
| `pr-review` | webhook | Reviews a pull request when your forge or CI posts to the routine's webhook (needs `gh`) |
| `home-server-checks` | every 6 h | Disk usage, failed `systemd` units, unhealthy containers and expiring certificates; wakes the bot only when something is wrong |

```bash
hespa job recipes                              # list recipes and whether their tools are installed
hespa job from-recipe morning-briefing --bot coder
```

TUI: `/recipes`. Web PWA: Routines view (`/jobs`), "Recipes". The last step of [onboarding](../getting-started/onboarding.md) offers the same gallery.

## Create a routine

```bash
# A reminder at a fixed time (one-shot, RFC 3339 timestamp)
hespa job create --bot coder --name renew-cert --kind at \
  --spec 2026-12-14T09:00:00+01:00 --prompt "Remind me to renew the staging certificate."

# A cron schedule (host local time; --utc for UTC)
hespa job create --bot coder --name weekly-notes --kind cron --spec "0 17 * * 5" \
  --prompt "Summarize this week's merged changes as release notes." --delivery inbox-always

# An interval in seconds, only during working hours, with a zero-token pre-check
hespa job create --bot coder --name ci-watch --kind every --spec 300 \
  --active-hours 08:00-20:00 --pre-check "./scripts/has-failures.sh" \
  --prompt "Inspect the failing tests and propose a fix."
```

TUI: `/jobs`. Web PWA: Routines view, "New Routine". Agents can create routines themselves with the `schedule_create` MCP tool.

### Schedule kinds

| `--kind` | `--spec` | Fires |
|---|---|---|
| `cron` | Cron expression, e.g. `0 8 * * 1-5` | On the schedule, in local time unless `--utc` |
| `every` | Seconds, e.g. `300` | At a fixed interval |
| `at` | RFC 3339 timestamp | Once |
| `heartbeat` | Seconds | At an interval; the bot calls `nothing_to_do` when there is nothing to report |
| `webhook` | A label | On `POST /hooks/<job-id>` with the routine's Bearer secret |
| `file-watch` | A directory | When files in the directory change |

### Options that keep routines cheap and quiet

- `--pre-check <cmd>`: a shell command that runs before the bot wakes up. Exit code 0 with empty output skips the run, so no tokens are spent.
- `--active-hours HH:MM-HH:MM`: run only inside this window.
- `--idle-only`: skip the run while the bot is busy.
- `--target main|thread`: run in the bot's main thread, or in a separate routine thread (default).

### Delivery

| `--delivery` | Result |
|---|---|
| `silent` | Run history only |
| `inbox-on-output` (default) | An Inbox item when the run produced something to act on |
| `inbox-always` | An Inbox item for every run |
| `channel-push` | Inbox, plus the output in your Telegram, Discord or Slack chats |

Inbox items also become [notifications](notifications.md) of kind `inbox`.

## Manage routines

```bash
hespa job list
hespa job run <job-id>                # run now and print the outcome
hespa job runs <job-id> --limit 20    # run history
hespa job update <job-id> --spec "0 9 * * 1-5" --delivery channel-push
hespa job toggle <job-id> --enabled false
hespa job scratch <job-id>            # the routine's private 64 KiB notes (--set to replace)
hespa job delete <job-id>
```

The scratchpad survives between runs, so a routine can remember what it already reported (agents use `job_scratch_read` / `job_scratch_write`).

## Webhook routines

Creating a `webhook` routine prints its endpoint and secret:

```text
Webhook endpoint: POST /hooks/<job-id>  (Authorization: Bearer <secret>)
```

Call it from CI or a forge with the secret as Bearer token. The request body is passed to the bot marked as untrusted input. For GitHub issues and CI events there is a dedicated endpoint; see [Hooks and webhooks](hooks-and-webhooks.md).

## See also

- [Jobs and routines](../concepts/jobs.md)
- [Recipes](../recipes/index.md)
- [`hespa job`](../reference/cli.md#hespa-job)
- [Harness-MCP tools](../reference/mcp-tools.md) (`schedule_create`, `job_scratch_*`, `nothing_to_do`)
