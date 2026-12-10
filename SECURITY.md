# Security Policy

## Trust Model

Hespa follows an **honest single-operator trust model**:

- **Single trusted operator:** Hespa is designed for one operator running bots across their own workstation(s), servers, and private Tailscale network (Tailnet). It is **not** a multi-tenant sandbox for untrusted users.
- **OS user boundary, not regex theater:** Hespa avoids fragile command-string regex filters as a pretend security boundary. Because Hespa runs Claude Code, Codex CLI, and Gemini CLI completely untouched, in-session tool execution is governed by:
  1. The OS user account and filesystem permissions under which the daemon runs.
  2. Each CLI's native permission modes (`manual`, `acceptEdits`, `plan`, `dontAsk`, `bypassPermissions`) and native hooks.
  3. Interactive `can_use_tool` prompts surfaced directly in the TUI, Web PWA, CLI, Editor ACP (`hespa acp`), and Telegram/Discord/Slack bridges (`--permission-prompt-tool stdio`), plus optional `tool_pre` shell hooks (registered as Claude Code `PreToolUse` callbacks, so they also apply in `bypassPermissions`).
  4. Optional per-bot **fail-closed Docker/Podman container sandboxing** (`--cap-drop ALL`, `--security-opt no-new-privileges`, `--pids-limit 256`, `--memory 4g`, and optional `--network none`).

When connecting external event sources (webhooks, GitHub events, Telegram/Discord/Slack bridges) or working with untrusted repositories, use restricted permission modes (`manual` or `acceptEdits`) and container sandboxing (`hespa bot sandbox <bot> docker --network-none`).

---

## Operational Security Controls

### 1. Never Run the Daemon as `root`

Always run `hespa daemon` as a normal, unprivileged OS user:

- Claude Code itself refuses `bypassPermissions` when executed as `root`.
- Running as an unprivileged user ensures OS permissions remain a real containment boundary for every bot workspace.

### 2. Daemon Auth Token, OpenAI `/v1/*` API, Mesh Auth & CSWSH `Origin` Protection

Even when bound to loopback, browser-based Cross-Site WebSocket Hijacking (CSWSH) and DNS rebinding attacks are actively mitigated:

- **256-bit `0o600` daemon auth token:** On startup, the daemon ensures a cryptographically random 256-bit hex auth token exists at `<data_dir>/auth.token` with `0o600` permissions (overridable via `HESPA_AUTH_TOKEN`). CLI clients, channel bridges, Editor ACP, and OpenAI `/v1/*` clients present this token via `Authorization: Bearer <token>` (or `?token=` for browser endpoints). The raw token is never accepted as a cookie value; browsers sign in with device sessions (§11b). The `<data_dir>` itself is restricted to the owner (`0o700`) at daemon start.
- **Per-peer mesh tokens:** Outbound connections to Tailscale mesh peers authenticate only with the token configured for *that* peer (`hespa host auth <host> --token-env <VAR>`). The daemon never presents its own auth token (`HESPA_AUTH_TOKEN` / `auth.token`) to a peer; without a per-peer token it connects without `Authorization` and logs a warning once per host.
- **Strict `Origin` validation:** On `/ws`, `/mcp`, and `/v1/*`, whenever an HTTP `Origin` header is present, the daemon rejects any cross-origin request whose host/port does not match loopback or the request's `Host` header.
- **Authenticated non-loopback access:** Non-loopback peers and cross-site requests must present a valid daemon auth token (or, on `/ws`, `/deliverables/{id}`, `/upload` and `/push/*`, a valid Web PWA device-session cookie) on `/ws`, `/v1/*`, and `/deliverables/{id}`.

### 2b. Fail-Closed Container Sandbox (`docker` / `podman`)

Per-bot container sandboxing (`hespa bot sandbox <bot> docker|podman [--network-none]`) wraps official CLI execution in an ephemeral container with hardened Linux isolation:

- **Strict fail-closed behavior:** If `docker` or `podman` is missing from `PATH` or cannot launch, Hespa returns an explicit `EngineError::Spawn` error and **never** silently falls back to host execution.
- **Hardened container runtime flags:** `--rm -i --cap-drop ALL --security-opt no-new-privileges --pids-limit 256 --memory 4g`, binding only the bot workspace (`-v <workspace>:<workspace> -w <workspace>`) and read-only `:ro` MCP config if needed.
- **Fail-closed configuration:** If a bot's sandbox configuration cannot be read, or holds an unrecognized mode, the engine is not spawned. It never degrades to host execution.
- **Hardened daemon-side git:** The daemon runs `git` on the host against bot-writable repositories (turn checkpoints, `@diff`, worktree diff/merge/PR). Every such call disables repository hooks (`core.hooksPath=/dev/null`), `core.fsmonitor`, external diff drivers and textconv filters, pagers and editors, and the `ext::` transport, so a bot that controls `.git/` cannot make the daemon execute host commands. Daemon-driven commits therefore skip repository pre-commit hooks.
- **No sandbox laundering via MCP:** `bot_create` called from a sandboxed bot creates a child with the same sandbox mode, image and network policy, and only in a new directory or inside the caller's own workspace. Agents can never schedule `backup` jobs, which would copy every bot's databases to an arbitrary path.
- **Scoped env forwarding:** Passes only explicit `-e KEY` environment names (never raw secret values on argv, never leaking the full host environment), plus optional `--network none` for zero-egress execution.
- **Daemon-run shell commands stay in the sandbox:** Goal/Kanban quality gates, job `pre_check_cmd`s, `.hespa.toml` `worktree_setup` and Evolution `eval_cmd`s of a sandboxed bot run as one-shot `<runtime> run --rm … <image> sh -c <cmd>` containers with the same hardening flags, image, workspace bind mount and network policy as its engine container (no stdin, no MCP mount). A missing runtime or unreadable sandbox config fails closed.
- **Agent-authored commands vs. untrusted sessions:** Hespa records who wrote each command. `pre_check_cmd` from MCP `schedule_create`, `quality_gate_cmd` from MCP `kanban_create`, and `.hespa.toml` `default_gates` / `worktree_setup` (the workspace is agent-writable) count as agent-authored. For bots without a sandbox that are not in `bypassPermissions`, agent-authored gates and `worktree_setup` are refused with an explicit error whenever the session carries the untrusted taint, because the daemon would otherwise skip the engine's permission prompts; a refused goal is paused and its Kanban task blocked. `bypassPermissions` host bots keep running them (host, filtered env): their own shell tool is already unrestricted. Agent-authored job pre-checks persist as recurring jobs, so they are refused in every mode once the session that wrote them is tainted. Commands the operator sets through the CLI, TUI or Web always run.

### 3. Loopback Harness-MCP Isolation (`/mcp`) & Untrusted-Turn Privilege Dropping

Each spawned session connects back to the Hespa daemon's loopback MCP server (`POST /mcp`) using an ephemeral config file:

- **Per-session random Bearer token:** Every session receives a unique random Bearer token (`hsp_...`) written to an ephemeral MCP config file and mapped in memory to its `(bot_id, session_id)`. Files holding tokens (MCP configs, `auth.token`) are created `0o600` *before* any content is written and atomically renamed into place inside an owner-only (`0o700`) `<data_dir>/run/`, so they are never briefly world-readable. Requests without a valid token receive `401 Unauthorized`, and tokens are revoked when the session terminates.
- **Proxy bypass (`NO_PROXY` isolation):** Hespa appends `127.0.0.1,localhost,::1` to both `NO_PROXY` and `no_proxy` in every spawned subprocess so loopback MCP traffic and per-session Bearer tokens are never routed through system or corporate HTTP proxies.
- **Own-bot reads by default:** MCP `history_search`, `schedule_list` and `evolution_status` only return the calling bot's data. `all_bots: true` is honored only when the operator sets `allow_cross_bot_history = true` in `config.toml`, and never for tainted sessions.
- **Bot ownership & non-escalation:** MCP mutating tools (`schedule_delete`, `memory_invalidate`, `kanban_complete`, `kanban_block`) enforce bot ownership; `bot_create` inherits the caller's `PermissionMode` (or defaults to `manual`, never silently escalating to `bypassPermissions`); `memory_remember` rejects LLM self-promotion to `Confirmed`.
- **Job delivery stays inside the allowlists:** a job's `deliver_to` channel targets (also when set by an agent through MCP `schedule_create`) are only delivered by a bridge when the chat is in that bridge's `allowed_chat_ids` / `allowed_channel_ids`; other targets are dropped with a warning. Inbox pushes go to direct-message chats, or to allowlisted chats routed with `inbox = true`.
- **Durable untrusted taint with an MCP allowlist:** A session that ingests external content (webhook payloads, GitHub issues, PR review comments, CI events) is tainted *before* the payload is enqueued. The taint is persisted in `hespa.db` and is sticky for the session's lifetime, because the engine keeps that content in context across turns and `--resume`; a daemon restart never clears it. Tainted sessions may only call an explicit allowlist of read-only or self-scoped Harness-MCP tools (e.g. `thread_done`, `history_search` limited to the bot's own history, `memory_recall`, `kanban_list`/`kanban_show`/`kanban_comment`/`kanban_block`/`kanban_request_review`/`kanban_review_verdict`, `goal_status`/`goal_complete`). A `kanban_review_verdict` approval from a tainted session never ships or completes the task; it stays in review until the operator approves. Every other tool, including any tool added in the future, is denied by default (`memory_remember`, `bot_create`, `schedule_create`, `kanban_create`, `kanban_create_batch`, `kanban_complete`, `bot_message`, `remote_bot_message`, `skill_propose`, `job_scratch_write`, …).
- **No taint laundering:** `thread_open` from a tainted session creates a tainted child thread; cross-engine reviewers of untrusted Kanban tasks run tainted and leave final completion to the operator; untrusted Kanban tasks keep their flag across restarts.
- **Webhooks never enter Main:** Untrusted webhook jobs configured with target `Main` are redirected into a fresh `webhook: <job>` thread so the operator's long-lived Main conversation is never tainted.
- **No self-completion of checked work:** `kanban_complete` refuses a task that has a reviewer unless the caller is the reviewer and the task is in review. It also refuses a task with quality gates (goal mode or `quality_gate_cmd`); the coder finishes those through `goal_complete`, which runs the gates first. When a goal-mode task without a reviewer reaches its goal, the CI completion contract is checked before the task moves to Done. If the contract isn't satisfied, the task goes to Blocked.
- **Ship pipeline & merge queue:** Only the configured reviewer bot (in a session other than the coder's) can record `kanban_review_verdict`, and only while the task is in review. With `ship = "pr"`, the daemon pushes the worktree branch and runs `gh` with the same hardened git configuration as other daemon git calls (no hooks, no fsmonitor) and without any `HESPA_*` variables. Tasks created from untrusted input (GitHub issues, webhooks) are never pushed, opened as pull requests or merged until the operator approves them, and `auto_merge` never applies to them. CI logs fetched with `gh run view --log-failed` are tail-truncated and reach the coder with the task's own trust level; logs triggered by a GitHub webhook are always delivered as untrusted. A task with a CI completion contract never counts as green when its pull request reports no checks. Rebases (onto the moved base or after a stacked parent merges) push with `--force-with-lease` pinned to the remote branch's current commit, so they never overwrite commits pushed by someone else; conflict hunks reach the coder's resolver turn with the task's own trust level.
- **Epic plans:** Tasks an architect creates while planning an epic (`kanban_create_batch`, or `kanban_create` from the planning session) stay `planned` and are never dispatched until the operator approves the plan, unless the operator enabled `auto_approve_plan` for that board or passed `--auto-approve`.
- **Supply-chain-safe portable skills:** `hespa library install` only fetches `https://` URLs. The host is resolved once, *every* address must be public (no loopback, RFC 1918, link-local/metadata, CGNAT `100.64.0.0/10`, ULA, or embedded-IPv4 forms), and the connection is pinned to those addresses (raw files via a pinned client, Git ≥ 2.37 via `http.curloptResolve`) with proxies bypassed. Redirects are re-validated hop by hop (raw files) or refused (Git), and symlinked `SKILL.md` files in a repository are ignored. Optional pins must be complete: the full 64-hex SHA-256 of a raw `SKILL.md` or the full 40-hex commit id of a repository. **Proxy trade-off:** with `[network] fetch_via_proxy = true` (default `false`), library and Playbook fetches use the system HTTP(S) proxy. The proxy then resolves host names, so DNS pinning cannot apply and a rebinding DNS server could steer the proxy's connection; the URL host, any local DNS answer, and every redirect hop are still validated, and Git still refuses redirects. Only enable it behind a proxy you trust; agent-authored skills via `skill_propose` are activated automatically only from trusted turns when `auto_confirm_evolution = true` (the default; GEPA auto-rollback retires skills that regress). With `auto_confirm_evolution = false` they are created `archived: true` and wait in the Inbox for operator approval. Tainted sessions can never propose skills.
- **Bot-to-bot wakeup budgets:** `bot_message` enforces a rolling rate limit (5 messages per 10 minutes per sender) to prevent infinite bot-to-bot loops.

### 4. Inbound Webhooks (`POST /hooks/{job_id}` & `POST /hooks/github`)

- **Per-job Bearer authentication (`POST /hooks/{job_id}`):** Every webhook job generates a random `webhook_secret`. Requests must present `Authorization: Bearer <webhook_secret>`.
- **Fail-closed GitHub webhook (`POST /hooks/github`):** Requires a non-empty `HESPA_GITHUB_WEBHOOK_SECRET` and valid `X-Hub-Signature-256` HMAC-SHA256 verification. When the secret is unset, `/hooks/github` fails closed (`503`/`401`). All dispatched GitHub turns are marked untrusted.
- **GitHub trigger trust:** Only people with write access can start autonomous work. Issues and PR comments must come from an `OWNER`, `MEMBER` or `COLLABORATOR` (`author_association`), or a trusted person must apply the trigger label to someone else's issue. Self-applied labels (e.g. from issue templates) do not count. CI failure events from fork branches are ignored, and each `X-GitHub-Delivery` id is processed only once, so signed replays and redeliveries never re-run a turn.
- **Untrusted payload tagging:** Inbound webhook bodies are wrapped and explicitly tagged as untrusted external input before delivery to a session.
- **Network exposure:** Bind the daemon to `127.0.0.1` for local use or to your private Tailscale interface for multi-host access. Never expose `/ws`, `/`, `/deliverables/*`, or `/hooks/*` directly to the public internet without an authenticating TLS reverse proxy.

### 5. Inline `@`-ContextRef Containment & Sensitive-Path Blocklist

Inline context expansion (`@file:path[:start-end]`, `@folder:path`, `@diff`, `@staged`, `@git:N`) enforces strict local boundaries before injecting anything into a prompt:

- **Workspace-root containment:** Every resolved path is canonicalized and verified to stay inside the active session's workspace or Git worktree root. Relative `..` traversals and symlinks escaping the workspace are rejected.
- **Sensitive-path blocklist:** Expansion refuses sensitive locations and credential files including `~/.ssh`, `~/.aws`, `~/.gnupg`, `~/.kube`, `.claude`, `.codex`, `.gemini`, `.config/hespa`, `.env`, `.env.*`, `*.pem`, `*.key`, `id_rsa`, `id_ed25519`, `credentials.json`, `auth.json`, `oauth_creds.json`, `.npmrc`, `.netrc`, `.zshrc`, and `.bashrc`.
- **Payload bounds:** Binary files containing null bytes are rejected; folder listings cap at 200 entries, `@git:N` caps at 10 commits, and total expanded context is capped at 128 KiB.

### 6. Event-Hooks & Signed Outbound Webhooks

- **`tool_pre` Shell hooks:** Shell hooks receive event JSON on stdin under a bounded timeout (writing stdin concurrently to avoid pipe deadlocks). For Claude Code bots the daemon registers a `PreToolUse` hook callback through the official `initialize` control request whenever an enabled `tool_pre` shell hook exists, so these hooks run for every tool call, including in `bypassPermissions`; for other engines they run on interactive permission requests. Exit code `2`, stdout JSON `{"decision": "deny", "reason": "..."}` or the legacy `{"block": true}` reject the call before it runs, and a database error while loading hooks rejects it too. A hook that cannot run or times out, and any other non-zero exit, rejects the call as well (fail-closed), unless the hook explicitly opts out with `fail_open = true`; such failures are then audited as `hook_error` and the call continues. When the hook callback itself does not answer in time, the call is denied unless every `tool_pre` hook is `fail_open`. Changes to `tool_pre` hooks reach warm Claude processes at their next idle point (the process restarts before its next turn).
- **HMAC-SHA256 outbound webhooks (`X-Hespa-Signature-256`):** Outbound webhook hooks dispatch asynchronously and optionally compute an HMAC-SHA256 signature (`sha256=<hex>`) in `X-Hespa-Signature-256` using a signing secret read strictly from the configured `secret_env` environment variable. Raw secrets are never stored in `config.toml` or SQLite.

### 7. Playbook Network & Ingestion Guards

- **SSRF protection:** External Playbook HTTP/media URL fetches reject private, loopback, link-local, CGNAT, and cloud metadata IP ranges (`127.0.0.0/8`, `::1`, `169.254.0.0/16`, `10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `100.64.0.0/10`, `fc00::/7`, `fe80::/10`, and IPv4-mapped/NAT64/6to4 forms of these). Every resolved address is checked, connections are pinned to the validated addresses, and each redirect hop is re-validated.
- **Response byte caps:** Playbook downloads enforce hard streaming size caps to prevent memory exhaustion.

### 8. Transcript Export (`/save`) Secret Redaction

Session exports (`hespa export`, TUI/Web/channel `/save`) enable `redact_secrets: true` by default across Markdown, JSON, and HTML outputs:

- Common credential patterns (`sk-ant-`, `sk-`, `ghp_`, `github_pat_`, `xoxb-`, `AIza`, `AKIA`, `Bearer ` tokens, and Telegram/Discord tokens) are replaced with redacted placeholders before writing or downloading, and the exact `redacted_count` is reported back to the caller.

### 9. Deliverable Mode Workspace Jail (`GET /deliverables/{id}`)

- **Workspace-jailed registration & UUID-only serving:** Deliverable auto-detection canonicalizes every candidate path and requires `canonical.starts_with(&canon_workspace)` so files outside the bot's workspace or worktree can never be registered or served. `GET /deliverables/{id}` serves only registered UUIDs and requires auth for non-loopback/cross-site requests.
- **Use-time re-validation:** Before a deliverable is served or uploaded to a chat bridge, its path must still canonicalize to exactly the registered (in-workspace) path, the file is opened with `O_NOFOLLOW` and must be a regular file, and the opened inode must match the path after opening. A file or directory swapped for a symlink after registration is refused.
- **Allowlisted extensions & sandbox headers:** Auto-detection ignores fenced code blocks and inline backticks, allows only safe deliverable formats, excludes source code and sensitive paths, and serves responses with `X-Content-Type-Options: nosniff`, `Content-Security-Policy: default-src 'none'; sandbox`, and `Content-Disposition: attachment` for non-raster/SVG files.

### 10. Chat Bridges (Telegram, Discord, Slack, Matrix, Signal & Email), DM Pairing & `secret_cmd`

All `hespa-channels` bridges connect to the local daemon over `/ws` (passing `Authorization: Bearer` when `<data_dir>/auth.token` or `HESPA_AUTH_TOKEN` is set) with defense-in-depth defaults:

- **Strict fail-closed allowlists & DM pairing:** Telegram enforces `allowed_chat_ids` and Discord/Slack enforce `allowed_channel_ids` (Matrix, Signal and Email: see below). Unauthorized group/guild channels are rejected silently; unauthorized DMs emit a rate-limited 8-char 1-hour TTL pairing code (`hespa pairing approve <channel> <CODE>`) and remain strictly fail-closed until explicitly approved by the operator.
- **Per-sender allowlist for shared chats:** In group chats, server channels and shared Slack channels, every member of an allowed chat can otherwise prompt bots and answer permission buttons. Set `allowed_user_ids` under `[telegram]`, `[discord]` or `[slack]` to restrict this to specific people; senders who are not listed or can't be identified are then rejected, for messages, commands and permission buttons alike. DMs are authorized by the chat allowlist alone. Bridges log a startup warning when shared chats are allowed without `allowed_user_ids`.
- **Matrix, Signal & Email allowlists:** Matrix enforces `allowed_room_ids` (DM rooms outside it get a pairing code; invites are only auto-joined for allowlisted rooms or inviters in `allowed_user_ids`), Signal enforces `allowed_chat_ids` (numbers, ACI UUIDs, `group.<id>`; unknown DMs get a pairing code), Email enforces `allowed_senders` (addresses or `@domain`). The Matrix password-login session is cached in `<data_dir>/channels/matrix-session.json` (`0o600`). End-to-end encrypted Matrix rooms are not supported; encrypted events are ignored. `signal-cli` is auto-detected on `PATH` (or `cli_path`) and runs without Hespa's `HESPA_*` environment.
- **Email is always untrusted:** The `From` header is spoofable, so the sender allowlist is a filter, not authentication. Every mail conversation gets its own thread that is tainted when it is created (`CreateThread { untrusted: true }`) and every mail is sent with `SendMessage { untrusted: true }`; the daemon refuses untrusted channel messages to a Main session and prefixes untrusted text that starts with `/` so it is never read as an engine slash command. Mail never picks a bot by `@name` (it goes to the channel's `default_bot` or route), never gets a pairing code (no backscatter), and cannot answer permission prompts, questions or plan reviews (remote control is off: only `/help` and `/status` work). Mail whose topmost `Authentication-Results` header reports `dmarc=fail`, or `spf=fail` together with `dkim=fail`, is dropped; auto-submitted, mailing-list and bounce mail is ignored and replies carry `Auto-Submitted: auto-replied` (RFC 3834) to prevent loops. IMAP/SMTP use implicit TLS or STARTTLS (refused if the server does not offer it) with WebPKI roots; `security = "none"` is only accepted for loopback hosts.
- **Environment-variable & external secret helper isolation (`secret_cmd`):** Bot/app tokens are never stored in `~/.config/hespa/config.toml`; config files store only an env var name or `secret:<ref>` pointer hydrated at startup via `secret_cmd` (`op`, `bws`, `pass`). `secret_cmd` is executed directly via argv (never `sh -c`), preventing shell metacharacter injection via secret references.
- **Token redaction:** In-memory token wrappers redact their contents as `[REDACTED]` in `Debug` implementations so bot/app credentials are never leaked into logs or errors.
- **Config backup ring:** Every `config.toml` write maintains a 5-file rolling backup (`config.toml.bak.1..5`) plus `config.toml.last-good`.

### 11. Push Notifications (`ntfy` & Native Desktop)

- **`ntfy` token env isolation:** Bearer tokens for authenticated/self-hosted `ntfy` endpoints are read exclusively from `notifications.ntfy_token_env` and are never written to `config.toml`.
- **Topic redaction:** The `ntfy` topic acts as a shared secret, so logs and `hespa config` show only the scheme and host of `notifications.ntfy_url`. Outbound webhook errors never echo the webhook URL.
- **Header & script sanitization:** HTTP header values passed to `ntfy` strip `\r`, `\n`, and control characters. Native macOS AppleScript notifications escape quotes, backslashes, and control characters before invoking `osascript`.

### 11b. Web PWA Device Sessions, QR Pairing, Web Push & Notification Actions

- **Token never stays in the URL:** `GET /?token=<daemon token>` is exchanged server-side for a device session and answered with a `303` redirect to the same URL without the token (`Cache-Control: no-store`, `Referrer-Policy: no-referrer`), so the token does not remain in the address bar, history or bookmarks. A wrong token redirects to `/?auth_error=invalid_token`. The Web PWA no longer keeps the token in `sessionStorage`.
- **Device-session cookie:** `hespa_session` is an opaque random 256-bit secret (`HttpOnly`, `SameSite=Strict`, `Path=/`, `Secure` when the request arrived over HTTPS directly, via `X-Forwarded-Proto`/`Forwarded`, or matching an `https` `[remote] public_url`). The daemon stores only a SHA-256 hash in `<data_dir>/remote/web_sessions.json` (`0o600`). Sessions expire after `[remote] session_days` (default 30) without use (sliding expiry), are capped at 64, and can be listed and revoked with `hespa auth sessions` / `hespa auth revoke <id>|--all`, the TUI Devices dialog (`/devices`) or Web settings. Revoking a session closes its open WebSocket connections and drops its push subscriptions. `Origin`/CSWSH checks are unchanged; `SameSite=Strict` additionally keeps the cookie off cross-site requests.
- **One-time pairing codes:** `hespa pair`, TUI `/pair` and Web settings create an 8-character code (32-symbol alphabet, 40 bits) that is single use, expires after 5 minutes by default (at most 15), lives only in memory, and is exchanged by `POST /auth/pair` for a device session. At most 5 codes are outstanding; after 10 wrong attempts every outstanding code is cancelled. Creating a code requires an authenticated client. The QR code encodes `<base_url>/?pair=<code>`; the base URL is `[remote] public_url`, else the Tailscale MagicDNS name or IP (detected via `tailscale` on `PATH`), else a LAN address, else loopback with a warning.
- **Web Push:** Push messages are encrypted end-to-end per RFC 8291 (`aes128gcm`) with each browser's keys and authenticated with VAPID (RFC 8292, ES256). The VAPID private key lives in `<data_dir>/remote/vapid.pk8` (`0o600`). Push messages travel through the browser vendor's push service (for example Google FCM, Mozilla autopush, Apple Web Push); Hespa uses no other relay and sends no telemetry. Payloads carry the title, a short body, a deep link and action tokens; disable Web Push with `[notifications] web_push = false`. Subscriptions are stored in `<data_dir>/remote/push_subscriptions.json` (`0o600`), require an `https` endpoint, are bound to the device session that created them and are removed when the push service reports them gone.
- **Notification actions:** Allow / Deny buttons (Web Push and `ntfy` `Actions`) call `POST /push/action/<token>`. The token is an HMAC-SHA256 signature under a daemon-held key (`<data_dir>/remote/action.key`, `0o600`) that names one session, one pending prompt and one decision, expires after one hour and is accepted once. It is never the daemon auth token and authorizes nothing else. `ntfy` action URLs pass through the `ntfy` server; set `[notifications] ntfy_actions = false` to send plain `ntfy` messages without buttons or links.

### 12. Environment Scrubbing & Subprocess Hygiene

Every engine subprocess spawned by `hespa-engine` undergoes strict environment hygiene:

- **Allowlisted environment:** Engine CLIs (Claude Code, Codex, Gemini, Antigravity, including `--version` / auth-status probes), the `docker` / `podman` CLI, and daemon-run shell commands start from an empty environment. They only inherit system, locale, proxy/TLS, SSH-agent, git-identity and common toolchain variables (`PATH`, `HOME`, `USER`, `LANG`, `LC_*`, `TERM`, `TMPDIR`, `SHELL`, `XDG_*`, `*_PROXY`, `SSH_AUTH_SOCK`, `CARGO_HOME`, `GOPATH`, `JAVA_HOME`, …), plus the engine's own variables (`ANTHROPIC_*`/`CLAUDE_*`/`AWS_*`/`CLOUD_ML_REGION`/`VERTEX_REGION_*`/`DISABLE_*` for Claude Code, `OPENAI_*`/`CODEX_*`/`AZURE_OPENAI_*` for Codex, `GEMINI_*`/`GOOGLE_*` for Gemini and Antigravity, `DOCKER_*`/`CONTAINER_*`/`CONTAINERS_*`/`PODMAN_*` for the container runtime). Hespa then adds what it sets explicitly (the bot's `api_key_env` value and base URL, `DISABLE_AUTOUPDATER`, `NO_PROXY`, the per-session MCP token). The daemon auth token, GitHub webhook secret, chat-bridge and `ntfy` tokens and any other daemon secret are never inherited; `HESPA_*` names are always stripped.
- **Passthrough escape hatch:** `[engine] env_passthrough = ["NAME", …]` in `config.toml` adds names to the allowlist (e.g. `GH_TOKEN` for `gh` inside engine shells). It cannot re-enable `HESPA_*`.

- `DISABLE_AUTOUPDATER=1` is always set so pinned CLI versions cannot self-update underneath the daemon.
- `CLAUDE_CODE_SIMPLE` is always removed.
- **Subscription mode (`AuthMode::Subscription`):** `ANTHROPIC_API_KEY` and `ANTHROPIC_BASE_URL` are explicitly stripped from the child process environment.
- **API Key & Custom Endpoint modes:** Only the explicitly configured environment variable and optional base URL are passed through; missing variables fail fast instead of falling back silently.
- **Model verification:** If a bot specifies an explicit `model`, any mismatch reported by Claude Code in `system/init` is emitted as an error rather than silently accepted.

### 13. Zero Telemetry, Zero Credential Extraction & Database Isolation

- **Zero telemetry:** Hespa sends no usage analytics, crash reports, or remote catalogs. Its only self-initiated network call is the documented, opt-out update check (section 14), which carries no user, machine, or usage data.
- **Zero keychain or token extraction:** Hespa never reads `~/.claude` auth files, never queries OS keychains, and never proxies or spoofs OAuth tokens.
- **No global config bleed:** Claude Code is launched with `--setting-sources project,local` so personal global `~/.claude` settings, plugins, and MCP servers do not leak unexpectedly into isolated bot workspaces.
- **Approval-gated shared memory (`shared/USER.md`):** Bots can read `shared/USER.md` via native `@` import, but cannot write to it directly. Changes must be submitted via `user_core_propose`. With `auto_confirm_memory = true` (the default) proposals from trusted turns are appended right away and recorded in the Inbox; set `auto_confirm_memory = false` to require explicit operator approval (`hespa inbox approve <id>` or TUI/Web Inbox). Untrusted turns can never propose changes.
- **Single-owner SQLite stores:** Both `hespa.db` and `memory.db` run in `WAL` mode with `PRAGMA synchronous = FULL`, guarded by an exclusive OS file lock (`daemon.lock`), with WAL-checkpointed pre-migration backups and a live audit trail.

### 14. Signed Self-Updates & Release Supply Chain

- **Signed releases:** every release's `SHA256SUMS.txt` is signed with a dedicated minisign (Ed25519) key in CI (`SHA256SUMS.txt.minisig`). The public key is embedded in the `hespa` binary; the secret key exists only as a GitHub Actions secret, and the release job fails instead of publishing unsigned artifacts.
- **Verify before install:** the updater refuses any release whose signature is missing or invalid, checks the archive's SHA-256 against the signed manifest, enforces size limits and timeouts, extracts only the top-level `hespa` entry in-process (no shell, no other archive members), and runs `hespa --version` on the staged binary before it may replace anything. Only strictly newer, non-draft, non-prerelease versions are considered, so a compromised API response cannot downgrade the binary.
- **Minimal network surface:** one unauthenticated `GET` to the GitHub Releases API (with `If-None-Match`) and asset downloads; the only identifying header is `User-Agent: hespa-updater/<version>`. Opt out with `[update] check = false` or `HESPA_DISABLE_UPDATE_CHECK=1`; keep checks but disable automatic installation with `[update] auto = false` or `HESPA_DISABLE_AUTOUPDATE=1`.
- **Safe apply & rollback:** updates are applied only while idle, after a `VACUUM INTO` backup to `<data_dir>/backups/pre-update-v<version>/`, via an atomic rename next to the binary that keeps `hespa.prev`. A boot guard restores `hespa.prev` after three failed starts and blocks that version from being auto-installed again; `hespa update --rollback` does the same on demand.
- **No self-replacement of managed installs:** `cargo install`, Homebrew, read-only directories, and source builds never overwrite themselves; they only report the command to run.
- **Installer:** `install.sh` verifies SHA-256 checksums and, when a `minisign` binary is on `PATH`, the release signature as well.

---

## Reporting a Vulnerability

If you discover a security vulnerability in Hespa:

1. **Do not open a public GitHub issue.**
2. Report it privately via **GitHub Security Advisories** ("Report a vulnerability") on the `rawprogress/hespa` repository.
3. Include a clear description of the issue, reproduction steps, affected version/commit, and any suggested mitigation.

We aim to acknowledge reports within 72 hours and coordinate a fix and disclosure timeline with the reporter.
