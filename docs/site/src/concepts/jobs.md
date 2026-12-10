# Jobs and routines

A **job** (shown as a *routine* in the TUI and Web PWA) runs something for a bot on a
trigger. Most jobs send a prompt; some run built-in system actions.

## Triggers

| Kind | `--spec` | Example |
|---|---|---|
| `cron` | Cron expression (local time, `--timezone <IANA>` or `--utc`) | `0 8 * * 1-5` |
| `every` | Interval in seconds | `1800` |
| `at` | One-shot time: `+2h`, `tomorrow 09:00`, `fri 18:00` or ISO 8601 | `tomorrow 09:00` |
| `heartbeat` | Interval in seconds; the bot calls `nothing_to_do` when nothing needs attention | `3600` |
| `webhook` | Label; triggered by `POST /hooks/<job-id>` with the job's Bearer secret | `pr-review` |
| `file-watch` | Directory to watch | `./incoming` |
| `feed-watch` | RSS / Atom feed: `<url> [every=30m] [mode=batch\|per_item] [max=10]` | `https://example.org/feed.xml every=1h` |
| `calendar-watch` | iCalendar URL (`webcal://` too) or `.ics` file: `<source> [every=15m] [lead=60m] [mode=reminder\|briefing] [window=24h]` | `https://example.org/cal.ics mode=briefing` |

```bash
hespa job create --bot coder --name ci-watch --kind every --spec 1800 \
  --pre-check "./scripts/has-failures.sh" --prompt "Inspect the failing CI run"
hespa job list
hespa job toggle <job-id> --enabled false
```

## Actions

`--action` picks what runs: `bot-prompt` (default), `reminder` (a fixed text, no LLM call;
`hespa job remind`), `digest` (one summary of unread Inbox items), `backup`,
`playbook-queue`, `epic-report` (the autopilot morning digest), `memory-review` (the
[memory review](memory.md#export-review-and-deleting-for-good) checklist), and the
experimental `evolve-a` / `evolve-b`. Feed and calendar watches accept only `bot-prompt`
and `reminder`.

## Event triggers

`feed-watch` and `calendar-watch` wake a bot when something changes outside Hespa:

- **Feeds** (RSS 2.0, RSS 1.0, Atom) are polled with `ETag` / `Last-Modified`. The first
  poll only records the existing items; later polls hand new items to the bot in one batch
  or one run per item (`mode=per_item`), at most `max` per poll.
- **Calendars** either remind once per event within `lead` (`mode=reminder`) or brief you
  on the coming `window` whenever it changes (`mode=briefing`). Recurring events
  (RRULE with `INTERVAL`, `COUNT`, `UNTIL`, `BYDAY`, `BYMONTHDAY`, `EXDATE`, overrides) and
  time zones are expanded.
- A poll that finds nothing new costs no tokens and records one quiet `nothing_to_do` run.
  "Run now" (`hespa job run`, TUI, Web) polls immediately.
- Fetched content is **untrusted**: it is framed as untrusted feed or calendar content and
  the run is tainted, so it runs with `manual` permissions unless `[watch] trust_tools =
  true` (see [Permissions](permissions.md#untrusted-input)). With the `reminder` action the
  list is delivered as plain text without an LLM call.

```bash
hespa job create --bot research --name news --kind feed-watch \
  --spec "https://example.org/feed.xml every=1h" --prompt "Summarize what matters to me"
hespa job create --bot assistant --name agenda --kind calendar-watch \
  --spec "webcal://example.org/team.ics mode=briefing window=24h" --action reminder
```

## Pre-checks

A `--pre-check` command runs before the bot is woken. When it exits 0 with empty output, the
turn is skipped and no tokens are spent. Pre-checks run in the bot's sandbox when it has
one.

## Delivery

`--delivery` decides where the output goes: `silent`, `inbox-on-output` (default),
`inbox-always`, `channel-push` (straight to chat channels), or `digest` (collected
quietly for a digest job). `--to` names explicit targets: `inbox`, `ntfy`,
`telegram[:chat]`, `discord[:channel]`, `slack[:channel]`. Job threads that end with
`nothing_to_do` are archived automatically.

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
