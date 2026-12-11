# Contributing to Hespa

Thank you for your interest in contributing to Hespa. Hespa is deliberately lean and opinionated; please read the architectural invariants below before opening a PR.

---

## Core Architectural Invariants

1. **Never touch or replace an engine CLI's system prompt or native tools.**
   Hespa works *around* the official CLIs (`claude`, `codex`, `gemini`), never *inside* them. Do not pass `--system-prompt`, do not disable native Bash/Read/Edit tools, and do not re-implement an agent loop, tool suite, or context compactor. New capabilities belong in official extension points: Loopback Harness-MCP tools, generated project files (`CLAUDE.md`, `.claude/skills/`, `.mcp.json`), `--permission-prompt-tool stdio`, or hooks.
2. **Respect the 8-crate workspace boundaries.**
   Keep the dependency graph clean and acyclic:
   - `hespa-proto` — Wire protocol frames (`ClientFrame`, `ServerFrame`, `PROTOCOL_VERSION = 5`), domain types (bots, sessions, memory, goals, loops, Kanban, Playbooks, hooks, deliverables), and `HespaConfig`. Pure data types; no I/O or async runtime.
   - `hespa-memory` — Bi-temporal ACT-R cognitive memory engine (`memory.db`, FTS5, power-law activation decay, 1-hop entity spreading, scope-safe non-destructive invalidation).
   - `hespa-engine` — `EngineFactory` / `EngineHandle` traits, untouched `claude`, `codex`, and `gemini` CLI adapters (including `.gemini/settings.json` loopback MCP injection and fail-closed `docker`/`podman` container sandboxing), persistent cross-restart session resume + pre-resume transcript guards, version pinning, stream parser, and offline replay engine.
   - `hespa-channels` — Telegram long-polling, Discord Gateway v10, and Slack Socket Mode bridges. Talks strictly to the daemon over `/ws` (with Bearer auth when configured); enforces fail-closed allowlists + 8-char DM pairing codes, interactive permission buttons (inline keyboards, ActionRows, Block Kit `block_actions`), durable JSONL `OutboundQueue` retries, `CollectDebouncer` burst coalescing, HTTP 429 retries, token redaction, deliverable file uploads, and chat slash commands.
   - `hespa-web` — Embedded mobile/desktop Web PWA built with React + TypeScript + Vite + Tailwind CSS v4 + shadcn/ui in `crates/hespa-web/frontend/` and compiled statically into `crates/hespa-web/assets/` so it ships inside the single `hespa` binary.
   - `hespa-daemon` — Single-owner SQLite + FTS5 store (`hespa.db`, `daemon.lock`, atomic `VACUUM INTO` backup), daemon auth token & CSWSH Origin protection, OpenAI-compatible HTTP API (`/v1/models`, `/v1/chat/completions`, `/v1/runs`), durable inbox, `SessionManager`, Native Multi-Media AI Playbooks, Coding Autopilot (`.hespa.toml`, `hespa epic`, cross-engine review, GitHub CI completion contracts, fail-closed `/hooks/github`), portable `agentskills.io` library curation & Inbox-gated `skill_propose`, per-job 64 KiB scratchpads, DM pairing store, Ralph-loop goals & quality gates, recurring loops, multi-agent Kanban board, `@`-ContextRef expansion, session ops (`/btw`, `/bg`, `/handoff`, `/save`), workspace-jailed deliverable registry (`/deliverables/{id}`), event-hooks & signed webhooks, Git worktrees, War-Rooms, scheduler/webhooks/file-watch, live audit trail, notifications, Bearer-authenticated Tailscale mesh, loopback `/mcp` server, and Axum WebSocket server.
   - `hespa-tui` — 60 FPS Ratatui TUI, Sidebar Workspace Dock, startup intro animation, markdown & diff renderer, macOS-native keybindings (Ctrl / Shift+Tab / mouse wheel & click hit-testing), full-canvas Kanban/Playbooks/DiffView/Hooks/Memory/Inbox/Jobs/Library/Hosts views with full v0.4.0 parity, TOML themes, and `--demo` mode. Never opens SQLite directly; talks only over WebSocket frames.
   - `hespa-cli` — Single `hespa` binary combining daemon lifecycle (with graceful `SIGTERM`/`SIGINT` shutdown), OS service installer (`launchd`/`systemd`), unified TUI launcher, stdio Editor ACP server (`hespa acp`), `hespa onboard` wizard, `hespa pairing`, `hespa backup`/`restore`, 5-file config backup ring + `secret_cmd` hydration, diagnostics (`doctor`), and CLI subcommands (`bot`, `session`, `send`, `kanban`, `playbook`, `epic`, `hook`, `goal`, `loop`, `export`, `btw`, `handoff`, `memory`, `room`, `audit`, `quota`, `job`, `inbox`, `needs`, `ps`, `knowledge`, `library`, `host`).
3. **Strict Rust safety and lint discipline.**
   The workspace `Cargo.toml` enforces:
   - `unsafe_code = "forbid"` — zero `unsafe` blocks anywhere.
   - `clippy::unwrap_used = "deny"` and `clippy::expect_used = "deny"` — zero `.unwrap()` or `.expect()` in non-test code; propagate errors with `thiserror` / `anyhow`.
   - `clippy::await_holding_lock = "deny"` — never hold a synchronous `std::sync::Mutex` / `RwLock` guard across an `.await`.
   - `clippy::dbg_macro = "deny"`, `clippy::todo = "deny"`, `clippy::unimplemented = "deny"`.
4. **Single-owner SQLite & single-artifact versioning.**
   Only the daemon opens `hespa.db` and `memory.db`. Any wire-protocol change must preserve compatibility with `MIN_PROTOCOL_VERSION` or bump `PROTOCOL_VERSION` intentionally.
5. **No silent magic.**
   No telemetry, no hidden network calls (the only self-initiated one is the documented, opt-out, signed-release update check in `hespa-daemon::update`), no silent model/provider fallbacks, no unsolicited LLM memory injection, and no hidden auxiliary LLM calls.
6. **General-purpose open-source design.**
   Never hardcode personal paths, personal projects, machine-specific hardware/RAM guards, local start scripts, specific local model names, or single-domain assumptions. Optional external tools (`yt-dlp`, `ffmpeg`, `whisper-cli`, `gh`, `tailscale`, etc.) must be auto-detected gracefully at runtime, and optional local LLM integrations must use generic OpenAI-compatible configuration.
7. **Full TUI ↔ Web PWA ↔ CLI feature parity.**
   Every user-facing capability added to the Web PWA must also be implemented natively in the Ratatui TUI (modals/views, slash commands, command menu, demo mode) and CLI. Never leave the TUI behind the Web PWA.

---

## Local Development Checks

Hespa builds with the current **stable** Rust (pinned by channel in `rust-toolchain.toml`, with `rustfmt` and `clippy`) and supports **Rust 1.91+** (Edition 2024; `rust-version` in `Cargo.toml`). The `msrv` CI job runs `cargo check --workspace --all-targets` on exactly that version, so raise `rust-version` in the same pull request when a dependency bump or a newly stabilized API needs a newer compiler, and note it in the CHANGELOG. Before submitting a pull request, run the exact checks enforced by CI:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check advisories licenses bans sources   # optional locally; enforced in CI via deny.toml
```

When adding or upgrading a dependency, make sure its license is on the `deny.toml` allowlist and that `cargo deny check` reports no new advisories.

For Web PWA changes (`crates/hespa-web/frontend/`), also run typecheck and rebuild the embedded assets (CI verifies `crates/hespa-web/assets/` is up to date):

```bash
pnpm --dir crates/hespa-web/frontend typecheck
pnpm --dir crates/hespa-web/frontend lint
pnpm --dir crates/hespa-web/frontend test
pnpm --dir crates/hespa-web/frontend build
```

ESLint (`eslint.config.js`) checks TypeScript, the rules of hooks and hook dependencies, and fast-refresh boundaries; it has no formatting rules. Disable a rule narrowly and with a reason: for one line (`// eslint-disable-next-line <rule> -- <why>`), or for a whole file only for `react-refresh/only-export-components` in modules that deliberately export helpers next to components.

`vite build` writes the entry (`app.js`, `app.css`, `index.html`) and content-hashed chunks in `assets/chunks/` (lazily loaded views and dialogs, plus `vendor-react` and `vendor-radix`). `hespa-web/build.rs` embeds every file in that directory, the daemon serves them at `/chunks/<name>` with immutable caching and lists them in `sw.js`, which precaches them for offline use. Load a view or dialog that is not on the first screen with `lazyNamed()` (`src/lib/lazy.ts`) and mount it through `<MountWhen>` or `<Suspense>` (`src/components/Deferred.tsx`); a module that is also imported statically elsewhere stays in the entry (Vite warns about it).

The Web PWA's wire types are generated from `hespa-proto` with [ts-rs](https://github.com/Aleph-Alpha/ts-rs) into `crates/hespa-web/frontend/src/lib/proto/` (committed; `src/lib/types.ts` re-exports them and adds UI-only types). After changing any `hespa-proto` type, regenerate them; `make check` and CI fail when they are stale:

```bash
scripts/gen-ts-types.sh           # regenerate
scripts/gen-ts-types.sh --check   # verify (what CI runs)
```

Every serializable `hespa-proto` type carries `#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "proto.gen.ts"))]`. 64-bit integers are exported as `number` (`.cargo/config.toml`). Types only sent by clients (`ClientFrame` and its specs) use `optional_fields = nullable`, and their non-`Option` fields with `#[serde(default)]` get `#[cfg_attr(feature = "ts", ts(as = "Option<T>", optional))]`, so the PWA may omit them. The client routes the daemon serves the app shell for live in `crates/hespa-web/frontend/src/lib/routes.json`, read by both the frontend router and `hespa-web`.

For changes to schema migrations (`crates/hespa-daemon/src/db/migrations.rs`, `memory.db`) or to how stored data is read, also run the upgrade smoke test:

```bash
make upgrade-smoke                                   # latest release -> current build
make upgrade-smoke UPGRADE_ARGS="--from v0.4.3"      # a specific release (or a hespa binary / .tar.gz)
make upgrade-smoke UPGRADE_ARGS="--db /path/to/hespa.db"   # upgrade a COPY of an existing database
```

`scripts/upgrade-smoke.sh` downloads the previous release (SHA-256 and minisign signature verified against the release key; needs `minisign`), starts it on a fresh scratch data dir with a fake Claude CLI and seeds a bot, sessions, a thread, a Kanban card, a routine with an Inbox result and memory. It then starts the current build (`--to`, default `<CARGO_TARGET_DIR or target>/release|debug/hespa`, built if missing) on the same data dir and asserts that the migrations ran with pre-migration backups, the CLI reads everything back (`bot list`, `session list`, `kanban list`, `job list`, `inbox list`, `memory recall`, `search`), a new turn works and the Web PWA index is served. `--db` skips seeding and upgrades a copy of the given `hespa.db` (and `memory.db` next to it); the copy is defused first (routines and hooks disabled, workspaces pointed into the scratch dir), and the original is only read. Everything runs in one temp dir (own `HOME`, XDG dirs, `bots_dir`, config) on `127.0.0.1:17650` (`--port`), with auto-update and update checks off; `--keep` keeps the scratch dir. The release workflow runs it on every target before publishing.

### Property tests and render snapshots

Parsers that take untrusted or engine input have [`proptest`](https://docs.rs/proptest) property tests: the WebSocket/upload `Origin` guard (`server/http_security.rs`, `hespa-web`), the engine stream parsers (`crates/hespa-engine/tests/parser_proptests.rs`), the ACP fs jail (`acp_fs_jail_proptests.rs`), path containment and name sanitizers in the daemon (`crates/hespa-daemon/src/proptests.rs`), `deliver_to` / `[[routes]]` (`crates/hespa-proto/tests/delivery_proptests.rs`) and the channel bridges (`crates/hespa-channels/src/proptests.rs`, `signal_proptests.rs`, `matrix_proptests.rs`). They run in `cargo test` with moderate case counts; for a longer local run set `PROPTEST_CASES`:

```bash
PROPTEST_CASES=20000 cargo test -p hespa-engine --test parser_proptests
```

When one fails, proptest prints the shrunk input (and may write a `proptest-regressions` file). Fix the bug, add that input as a plain `#[test]` next to the code, and delete the regressions file. Longer fuzzing runs use the `cargo-fuzz` targets in [`fuzz/`](fuzz/README.md), which are not part of the workspace.

Key TUI screens have [`insta`](https://insta.rs) render snapshots (`crates/hespa-tui/src/ui/snapshot_tests.rs`, committed under `crates/hespa-tui/src/ui/snapshots/`): demo mode at a fixed size, wall-clock values masked and versions pinned. A visible TUI change fails them on purpose; review and accept the new screens with [`cargo-insta`](https://insta.rs/docs/cli/):

```bash
cargo install cargo-insta                  # once
cargo insta test -p hespa-tui --review     # or: cargo test -p hespa-tui snapshot_tests && cargo insta review
```

Without `cargo-insta`, `INSTA_UPDATE=always cargo test -p hespa-tui snapshot_tests` rewrites the snapshots; check the diff before committing. Snapshots must not depend on the machine: no real paths, host names, clock values or versions (extend `redact` in `snapshot_tests.rs` if a new screen shows one).

For TUI changes, also verify offline demo rendering interactively:

```bash
cargo run -p hespa-cli -- --demo
```

### End-to-end tests (Web PWA)

`make e2e` runs a Playwright smoke suite (`crates/hespa-web/frontend/e2e/`) against a **real daemon in replay mode**: every engine replays the scripted scenario `builtin:e2e` (`crates/hespa-engine/fixtures/replay/e2e.json`), so no engine CLI, account or network is needed. The target rebuilds the Web PWA assets, runs `cargo build -p hespa-cli` (the assets are compiled into the binary), installs Playwright's Chromium if missing and runs every spec on a desktop (1440×900) and a mobile (Pixel 7) project. It is not part of `make check`; CI runs it as the `e2e` job.

```bash
make e2e                                   # build + run everything
make e2e E2E_ARGS="--project desktop -g kanban"
cd crates/hespa-web/frontend && pnpm e2e   # re-run without rebuilding (binary must be current)
```

- **Isolation:** each test starts its own `hespa daemon run --replay builtin:e2e` with a fresh temp dir (data dir, `config.toml`, `HOME`/XDG dirs, bot workspace) that is deleted afterwards; inherited `HESPA_*` variables are dropped. Your real data dir, config and port 7420 are never touched.
- **Binary:** `HESPA_BIN=/path/to/hespa` overrides the default `<CARGO_TARGET_DIR or target>/debug/hespa`. After changing frontend sources, rebuild the assets *and* the binary before re-running.
- **Ports:** worker *n* binds `127.0.0.1:$((HESPA_E2E_PORT + n))`, `HESPA_E2E_PORT` defaulting to `17690` (4 workers locally, 2 in CI).
- **Slow runners:** CI machines are several times slower than a laptop. `HESPA_E2E_CPU_THROTTLE=6 pnpm e2e --repeat-each=3` slows every page's CPU (Chromium's DevTools throttling) to reproduce timing failures locally; `test.use({ cpuSlowdown: n })` pins a slowdown for one spec. Wait on state (`toBeVisible`, `toBeInViewport`, `expect.poll`), never on sleeps; scroll the timeline the way a user does (a wheel event before setting `scrollTop`), because only user scrolls leave the follow-the-bottom mode.
- **New scenario turns:** add a turn to `e2e.json` (`match` substrings, then `text` / `thinking` / `tool` / `permission` / `subagent` / `todo` / `write_file` / `delay` / `fail` steps; see the module docs in `crates/hespa-engine/src/scenario.rs`), rebuild the binary (built-in scenarios are embedded) and drive it from a spec by sending a matching prompt. `HESPA_E2E_SCENARIO=path/to/scenario.json` runs the suite against another scenario file.
- **Failures:** the HTML report, traces and screenshots land in `crates/hespa-web/frontend/playwright-report/` and `test-results/` (the daemon log is attached to failed tests); open a trace with `pnpm exec playwright show-trace <trace.zip>`.
- **Screenshots / visual checks:** `hespa daemon run --demo` starts a replay daemon with seeded sample data (bots, a conversation waiting at a permission prompt, a plan review, Kanban cards, Needs-You items) in a throwaway temp dir on `http://127.0.0.1:7430`.
- **Visual smoke (`e2e/visual.spec.ts`):** runs on a `--demo` daemon (`test.use({ hespaDemo: true })`) and opens every main view in dark and light on both projects. It is not a pixel diff (fonts differ between macOS and the Linux runner): each view must settle without a `Loading…` placeholder, no button or field may be cut off at the right edge (toolbars wrap; only `overflow-x-auto` scrollers may scroll), and every visible input, select and textarea needs an accessible name (a placeholder alone does not count). A screenshot of each view is attached to the HTML report for review. It also checks the keyboard focus ring and the disconnect banner. Shared empty / loading / error placeholders live in `src/components/ui/states.tsx`.

### Channel integration tests (real servers, opt-in)

Changes to the Matrix, Email or Signal bridges (`crates/hespa-channels`) should also pass the real-server tests. They start pinned server images with Podman or Docker (whichever works, `HESPA_IT_RUNTIME=podman|docker` to choose) on random loopback ports and remove the containers afterwards:

```bash
make it-channels
```

| Bridge | Server | Covered |
|---|---|---|
| Matrix | Conduit (`matrixconduit/matrix-conduit`) | registration and password login, invite auto-join, `/sync`, send/receive, `m.in_reply_to` quoting, Markdown HTML, `allowed_user_ids` in shared rooms, DM detection (`is_direct`) with pairing, the DM pinned to the paired user (another allowlisted member cannot act there), restart without replaying history |
| Email | GreenMail (`greenmail/standalone`) | IMAP IDLE (polling disabled), untrusted threads, `In-Reply-To` / `References` threading in both directions, `Auto-Submitted`, sender verification against `trusted_authserv_id` (DMARC fail, SPF only, unaligned DKIM, foreign authserv-id, no header, mixed results, two `From` addresses; aligned DKIM without DMARC accepted), allowlist, `\Seen` only on handled mail |
| Signal | `signal-cli` (official image, amd64; emulated on arm64) | JSON-RPC and the HTTP event endpoint against the real program, stdio `jsonRpc` and `daemon --http`, an unregistered account fails cleanly. Message exchange is not covered: Signal has no test server and registration needs a real phone number. |

Without a container runtime the tests print a note and pass. `HESPA_IT_REQUIRED=1` turns that into a failure, and `HESPA_IT_MATRIX_IMAGE`, `HESPA_IT_MAIL_IMAGE` and `HESPA_IT_SIGNAL_IMAGE` override the images. The tests are `#[ignore]`d, so `make check` never runs them; CI runs them nightly and on manual dispatch (`Channel integration tests` workflow, not a required check).

---

## Documentation

User documentation is an [mdBook](https://rust-lang.github.io/mdBook/) in `docs/site/` (published to GitHub Pages from `main`). The README is a short overview; feature details belong in the book.

- A user-facing change updates the matching page under `docs/site/src/` (concept, guide or reference) in the same pull request.
- `docs/site/src/reference/generated/` is generated from the clap definitions (CLI reference) and the committed JSON Schemas under `docs/` (config references). Run `./scripts/gen-docs.sh` after changing a command, a flag or a config key, and commit the result. `cargo test` (and therefore `make check` and CI) fails when these pages are stale or a relative link in the book points nowhere.
- The README stays short and jargon-free: what Hespa is, screenshots, a few highlights, a diagram, the quickstart and links into the book. `cargo test` also checks that every relative link and image in it resolves. Its screenshots come from demo mode: `docs/assets/tui-*.svg` are rendered from the TUI's `TestBackend` (`HESPA_TUI_SCREENSHOTS=docs/assets cargo test -p hespa-tui readme_screenshots -- --ignored`), `docs/assets/web-*.png` are taken from `hespa daemon run --demo` in a headless browser (dark theme, desktop at 1280×800 and a phone viewport, kept under 400 KB each). Retake them when the views they show change visibly.
- Preview locally with `cargo install mdbook --locked` and `./scripts/gen-docs.sh --serve`. `make check` builds the book when `mdbook` is on `PATH`.

---

## Replay-Fixture Policy for Claude CLI Version Bumps

Because Hespa relies on Claude Code's `stream-json` wire format and interactive control messages (`initialize`, `can_use_tool`, `rate_limit_event`, `background_tasks_changed`, `result`), **any change to the supported or pinned Claude Code CLI version requires a recorded replay fixture**:

1. **Record a real session transcript** against the target `claude --version` in `stream-json` mode and save it under `crates/hespa-engine/tests/fixtures/` using the naming convention:
   ```text
   crates/hespa-engine/tests/fixtures/claude_<major>_<minor>_<patch>_turn.jsonl
   ```
   (See `crates/hespa-engine/tests/fixtures/claude_2_1_336_turn.jsonl` for an example.)
2. **Sanitize the fixture before committing:** Strip all personal paths, usernames, emails, organization IDs, API keys, Bearer tokens, and private repository contents.
3. **Verify full parser & replay coverage:** Ensure `hespa-engine` tests exercise `system/init` (model, version, permission mode, auth source, MCP server status, slash commands), partial text/thinking deltas, native tool calls and results, interactive permission prompts (`can_use_tool`), `rate_limit_event`, `background_tasks_changed`, and `TurnComplete` usage metrics against the new fixture.
   `every_claude_parser_event_kind_is_covered_by_a_recorded_fixture` (in `crates/hespa-engine/tests/conformance.rs`) fails when the Claude stream parser can emit an event kind that no fixture in `ALL_CLAUDE_FIXTURES` produces. When you add a parser mapping, record a small fixture for it (e.g. with `--model haiku` in a scratch workspace) or, if the frame cannot be recorded cheaply, add the kind with a reason to `UNCOVERED_KIND_ALLOWLIST`.
4. **Keep context budgets bounded:** Verify that generated `CLAUDE.md` boilerplate and Harness-MCP tool schemas stay concise and pass existing budget assertions.
5. **Gate version bumps on green CI:** Never update a recommended or pinned Claude Code version until all replay and workspace tests pass on both Linux and macOS.

---

## Submitting Pull Requests

- Keep PRs focused and scoped to a single feature, bug fix, or fixture update.
- Include unit or integration tests for new behavior (use `hespa-engine`'s replay engine for deterministic daemon/session tests without spawning a live `claude` process).
- Never commit personal email addresses, credentials, or internal/private paths in code, fixtures, or documentation.
- Breaking or behaviour-changing work follows the [stability policy](docs/site/src/project/stability.md): renamed config keys keep a serde alias (and bump `CONFIG_VERSION` when the format changes), new wire frames are feature-gated, removals are deprecated first, and anything users must act on goes under **Upgrade notes** in the CHANGELOG.
- Everyone taking part follows the [Code of Conduct](CODE_OF_CONDUCT.md). Questions go through [SUPPORT.md](SUPPORT.md).

## License

By contributing to Hespa, you agree that your contributions will be licensed under the MIT License ([LICENSE](LICENSE)).
