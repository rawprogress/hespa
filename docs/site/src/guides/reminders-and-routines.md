# Reminders and routines

A routine (internally a *job*) wakes a bot on a schedule or an event and gives it a prompt. Use routines for reminders, recurring checks, daily briefings and webhook-driven work. The output goes to the Inbox, a push notification or your chat channels, depending on the delivery policy.

## Prerequisites

- A running daemon and at least one bot (see [Your first bot](../getting-started/first-bot.md)).
- For delivery to a phone: [notifications](notifications.md) or a [chat channel](chat-channels.md).

## Set a reminder

A reminder sends a fixed text at a time you describe in plain language. It does not wake a
bot and makes no LLM call.

```bash
hespa job remind "+2h" "Stretch"
hespa job remind "tomorrow 09:00" "Call the bank" --to telegram:123456789
hespa job remind "fri 18:00" "Weekly review" --timezone Europe/Berlin
```

TUI: `/remind +2h | Stretch`, or `/remind` alone (also "Remind Me…" in the menu) for a form.
Web PWA: "Remind Me" in the command palette or `/remind`; the time zone defaults to the
browser's.

Accepted times: `+2h`, `+30m`, `in 45 minutes`, `tomorrow 09:00`, `fri 18:00`, `18:00`,
`9pm`, ISO 8601, and German forms such as `morgen 9:00`, `übermorgen 18 Uhr` or
`freitag 18:00`. Hours and minutes add elapsed time; days keep the wall-clock time across
daylight-saving changes, and a time that falls into a DST gap moves forward. Without
`--to` the reminder goes to the Inbox (and from there to your
[notifications](notifications.md)).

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
# A one-shot prompt at a given time (plain-language time or ISO 8601)
hespa job create --bot coder --name renew-cert --kind at \
  --spec "mon 09:00" --prompt "Check the staging certificate and renew it if needed."

# A cron schedule (host local time; --timezone <IANA zone> or --utc to change it)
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
| `cron` | Cron expression, e.g. `0 8 * * 1-5` | On the schedule, in local time, `--timezone` or `--utc` |
| `every` | Seconds, e.g. `300` | At a fixed interval |
| `at` | A time such as `+2h`, `tomorrow 09:00` or ISO 8601 (stored as an RFC 3339 instant) | Once |
| `heartbeat` | Seconds | At an interval; the bot calls `nothing_to_do` when there is nothing to report |
| `webhook` | A label | On `POST /hooks/<job-id>` with the routine's Bearer secret |
| `file-watch` | A directory | When files in the directory change |
| `feed-watch` | A feed URL with options, e.g. `https://example.org/feed.xml every=30m` | When the feed has new items ([event triggers](../concepts/jobs.md#event-triggers)) |
| `calendar-watch` | An iCalendar URL or `.ics` file with options, e.g. `team.ics lead=30m` | Before events, or when the coming window changes |

### Options that keep routines cheap and quiet

- `--pre-check <cmd>`: a shell command that runs before the bot wakes up. Exit code 0 with empty output skips the run, so no tokens are spent.
- `--active-hours HH:MM-HH:MM`: run only inside this window.
- `--timezone <IANA zone>`: evaluate cron, active hours and `at` times in this zone; cron
  follows the zone's wall clock across DST changes.
- `--idle-only`: skip the run while the bot is busy.
- `--target main|thread`: run in the bot's main thread, or in a separate routine thread (default).

### Delivery

`--delivery` decides what happens with a run's output:

| `--delivery` | Result |
|---|---|
| `silent` | Run history only |
| `inbox-on-output` (default) | An Inbox item when the run produced something to act on |
| `inbox-always` | An Inbox item for every run |
| `channel-push` | Straight to the chat channels (the `--to` targets, or each bridge's Inbox chats), recorded quietly in the Inbox |
| `digest` | Recorded quietly in the Inbox and collected by a digest job (below) |

`--to` (repeatable or comma-separated) names where output goes: `inbox`, `ntfy`,
`telegram[:chat_id]`, `discord[:channel_id]`, `slack[:channel_id]`. A channel without an id
means that bridge's Inbox chats (see [routes](chat-channels.md#routes)). Channel targets
must be in the bridge's allowlist; others are dropped with a warning. Output sent to
explicit targets is recorded quietly in the Inbox, so it never arrives twice.

Inbox items also become [notifications](notifications.md) of kind `inbox`.

### Digests

Instead of one message per run, let routines report into a digest:

```bash
hespa job update <job-id> --delivery digest          # collect this routine's output quietly
hespa job create --bot coder --name evening-digest --kind cron --spec "0 18 * * *" \
  --action digest --to slack:D0123456789               # one summary per evening
```

The `digest` action collects unread Inbox items since the previous digest into one list,
without an LLM call; `--summarize` lets the job's bot write the summary instead. When
nothing new arrived, no message is sent.

### Quiet heartbeats

A routine run in its own thread that ends with `nothing_to_do` is archived automatically,
so a 30-minute heartbeat does not leave dozens of threads a day. Turn this off with
`[jobs] archive_nothing_to_do = false` in `config.toml`.

## Manage routines

```bash
hespa job list
hespa job run <job-id>                # run now and print the outcome
hespa job runs <job-id> --limit 20    # run history
hespa job update <job-id> --spec "0 9 * * 1-5" --delivery channel-push --to telegram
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
