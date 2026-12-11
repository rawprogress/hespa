# Security

Hespa runs agents that can execute code on your machine, so its defaults are
conservative where it matters and explicit everywhere else. The full security model and
threat model are in
[SECURITY.md](https://github.com/rawprogress/hespa/blob/main/SECURITY.md); this page
summarizes it.

## Trust model

Hespa assumes **one trusted operator**: you, on your own machines. It is not a
multi-tenant sandbox. What matters is where a piece of text came from, because whatever
reaches an engine can steer what the agent does next.

### Trusted and untrusted sources

| Source | Trust | Opt-in to keep the bot's mode |
|---|---|---|
| TUI, Web PWA, CLI, OpenAI-compatible API, editor ACP | Trusted (authenticated with your token or a paired device) | — |
| Telegram, Discord, Slack, Matrix, Signal messages from allowlisted chats and users | Trusted | — |
| Messages from your other hosts through the [hub](../guides/hub.md) (peer tokens) | Trusted | — |
| **Email** (always: `From` can be forged) | Untrusted | `[email] trust_tools = true` |
| **Webhook jobs** (`POST /hooks/<job>`) | Untrusted | `[webhooks] trust_tools = true` |
| **GitHub** events, untrusted Kanban tasks, CI and review follow-ups | Untrusted | `[github] trust_tools = true` |
| **Feed and calendar watches** (`feed_watch`, `calendar_watch`) | Untrusted | `[watch] trust_tools = true` |

### What "untrusted" does

A session is **tainted** before untrusted content is queued. The taint is stored in
`hespa.db` and is sticky: the engine keeps the content in its context across turns and
`--resume`, so a restart never clears it. A tainted session:

- **Runs with `manual` instead of `bypassPermissions` or `acceptEdits`.** The engine asks
  before it runs commands or edits files, and the prompts show up in Needs-You, chat
  buttons and push notifications. Other modes (`manual`, `plan`, …) are kept. This applies
  when the engine starts, when a warm process takes in the content, and when you change the
  bot's mode later.
- **May only call an allowlist of read-only or self-scoped Harness-MCP tools.** Memory
  writes, `USER.md` proposals, skill proposals, scheduling, Kanban task creation, bot
  messages and scratchpad writes are denied; every tool not on the list, including future
  ones, is denied by default.
- **Cannot pass its taint on.** Child threads inherit it, untrusted content never enters a
  bot's Main session (webhook jobs aimed at Main get their own thread), and autopilot work
  born from untrusted input is never pushed, opened as a pull request or merged without
  your approval.
- **Does not see your knowledge vault** unless `[knowledge] vault_untrusted_access = true`;
  the curated `shared/KNOWLEDGE/` notes stay readable.

`trust_tools = true` for a source keeps the bot's permission mode for sessions tainted by
that source only. The MCP allowlist still applies, and `hespa config validate`,
`hespa doctor` and the daemon log warn about every opt-in. Once a session holds content
from a source without the opt-in, it stays restricted.

Inbox items carry the taint of their source, so a digest that summarizes them runs
restricted. Untrusted text is framed and tagged as untrusted, it is always queued (never
steered into a running turn), and a leading `/` is neutralized so it cannot run an engine
slash command.

### Channel identity

- **Allowlists fail closed.** Unknown group chats are ignored; unknown DMs get a short-lived
  pairing code you approve with `hespa pairing approve`. In shared chats, set
  `allowed_user_ids` so only specific people can prompt bots and answer permission buttons.
- **Email** needs authentication by your own mail server: set `[email]
  trusted_authserv_id` to the authserv-id your server writes into `Authentication-Results`.
  Only mail with `dmarc=pass` or an aligned `dkim=pass` from that header is accepted;
  everything else is dropped. Mail with several `From` headers or addresses is rejected.
  `require_authentication = false` turns the check off and is reported as a warning.
- **Matrix** applies `allowed_user_ids` in every room, recognizes direct chats by the
  homeserver's joined-member count, and a paired DM room only accepts the user who paired
  it.
- **Signal** identifies senders by their ACI UUID; pairing pins the UUID, the phone number
  is only a display name.

### Hub peers

A peer token (`hespa hub token create`) stands for one of your own hosts, so its messages
are trusted operator input: they run on the bot's Main session with the bot's own
permission mode. The hub only forwards trusted input in the first place; email, webhooks,
watches and GitHub events have no `@bot@host` path. Peer connections pass a default-deny
frame allowlist (no shell, permission answers, configuration or token management). Treat a
`message`-scoped peer token like the daemon's own token: give it only to hosts you control
and give `read` to anything else. See [Hub](../guides/hub.md).

## Highlights

- **Authenticated daemon.** Every client presents a 256-bit token (`<data_dir>/auth.token`,
  mode `0600`) or a revocable browser device session; browser connections also pass an
  `Origin` check. The data directory is owner-only.
- **No credential scraping.** Hespa never reads engine credential files or OS keychains.
  Chat and push tokens come from environment variables, `secret_cmd` or a `0600`
  `secrets.env`, never from `config.toml`.
- **Allowlisted environments.** Engines, sandboxes and shell commands start from an empty
  environment plus an allowlist; daemon secrets and `HESPA_*` variables are never
  inherited.
- **Per-session MCP tokens** that are revoked when the session ends, on a loopback-only
  endpoint.
- **Fail-closed sandbox.** Bots can run in a hardened `docker`/`podman` container; if the
  runtime is missing, the bot does not fall back to the host.
- **Guard hooks** run before every tool call, also in `bypassPermissions`.
- **Outbound fetches** for feeds, calendars, library skills and Playbook sources only reach
  public addresses, with size and time limits.
- **Hard forget.** `hespa memory forget <id> --hard` removes a fact with its whole history,
  access log and embeddings and scrubs audit entries. Copies outside `memory.db` (backups,
  earlier exports, transcripts) are not touched.
- **Signed updates.** Releases are verified with a minisign signature before they are
  installed, and a failing update rolls back.
- **SBOM and provenance.** Every release attaches a CycloneDX SBOM
  (`hespa-<tag>-sbom.cdx.json`) and GitHub build provenance attestations for its archives;
  check one with `gh attestation verify <archive> --repo rawprogress/hespa`.
- **No telemetry.** The only network call Hespa makes on its own is the opt-out update
  check.

## Reporting a vulnerability

Please report vulnerabilities privately as described in
[SECURITY.md](https://github.com/rawprogress/hespa/blob/main/SECURITY.md), not in public
issues.
