# Jobs and routines

A **job** (shown as a *routine* in the TUI and Web PWA) runs something for a bot on a
trigger. Most jobs send a prompt; some run built-in system actions.

## Triggers

| Kind | `--spec` | Example |
|---|---|---|
| `cron` | Cron expression (local time, `--utc` for UTC) | `0 8 * * 1-5` |
| `every` | Interval in seconds | `1800` |
| `at` | One-shot RFC 3339 timestamp | `2026-12-24T09:00:00+01:00` |
| `heartbeat` | Interval in seconds; the bot calls `nothing_to_do` when nothing needs attention | `3600` |
| `webhook` | Label; triggered by `POST /hooks/<job-id>` with the job's Bearer secret | `pr-review` |
| `file-watch` | Directory to watch | `./incoming` |

```bash
hespa job create --bot coder --name ci-watch --kind every --spec 1800 \
  --pre-check "./scripts/has-failures.sh" --prompt "Inspect the failing CI run"
hespa job list
hespa job toggle <job-id> --enabled false
```

## Actions

`--action` picks what runs: `bot-prompt` (default), `backup`, `playbook-queue`,
`epic-report` (the autopilot morning digest), and the experimental `evolve-a` /
`evolve-b`.

## Pre-checks

A `--pre-check` command runs before the bot is woken. When it exits 0 with empty output, the
turn is skipped and no tokens are spent. Pre-checks run in the bot's sandbox when it has
one.

## Delivery

`--delivery` decides where the output goes: `silent`, `inbox-on-output` (default),
`inbox-always`, or `channel-push` (Inbox plus push notification and chat channels).

## Scratchpads

Each recurring job has a private 64 KiB scratchpad that survives between runs, for
example "last audited commit". The bot reads and writes it with `job_scratch_read` and
`job_scratch_write`; you can inspect or set it with `hespa job scratch <job-id>`.

## Recipes

Ready-made routines (morning briefing, CI triage, dependency audit, PR review, home
server checks) are one command away:

```bash
hespa job recipes
hespa job from-recipe ci-triage --bot coder
```

See [Reminders and routines](../guides/reminders-and-routines.md).

## Agents scheduling work

Bots can manage their own schedules with `schedule_create`, `schedule_list` and
`schedule_delete`.
