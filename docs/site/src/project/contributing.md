# Contributing

Contributions are welcome. Read
[CONTRIBUTING.md](https://github.com/rawprogress/hespa/blob/main/CONTRIBUTING.md) for the
architectural invariants, lint rules and the replay-fixture policy before opening a pull
request. In short:

- Engines stay untouched ([ADR 0001](adr/0001-untouched-engine-clis.md)).
- Only the daemon opens SQLite ([ADR 0002](adr/0002-single-owner-daemon.md)).
- Every user-facing feature lands in the TUI (including demo mode), the Web PWA and the
  CLI ([ADR 0004](adr/0004-client-parity.md)).
- No `unsafe`, no `.unwrap()` / `.expect()` outside tests, zero clippy warnings.
- `make check` runs the same checks as CI.
- Breaking changes follow the [stability policy](stability.md).
- Everyone follows the
  [Code of Conduct](https://github.com/rawprogress/hespa/blob/main/CODE_OF_CONDUCT.md); for
  help, see [SUPPORT.md](https://github.com/rawprogress/hespa/blob/main/SUPPORT.md).

## Tests

| Command | What it runs |
|---|---|
| `make check` | Web PWA typecheck, ESLint, Vitest and build, `cargo fmt`, clippy `-D warnings`, workspace tests, freshness of generated files (TypeScript wire types, JSON Schemas, docs reference), docs build |
| `make e2e` | Playwright smoke and visual suite (desktop and mobile, dark and light) for the Web PWA against isolated replay daemons (`hespa daemon run --replay builtin:e2e`); no engine CLI or network needed |
| `make it-channels` | Integration tests of the Matrix, Email and Signal bridges against real servers (Conduit, GreenMail, `signal-cli`) in Podman or Docker; skipped without a runtime |
| `make upgrade-smoke` | Seeds a data directory with the previous signed release, then starts the current build on it: migrations (with pre-migration backups), reading bots, sessions, Kanban, routines, Inbox and memory back, a new turn and the Web PWA. The release workflow runs it on every target before publishing |
| `cargo insta review` | Reviews changed TUI render snapshots (`crates/hespa-tui/src/ui/snapshots/`) after a visible TUI change; part of `cargo test` |
| `PROPTEST_CASES=20000 cargo test …` | Longer runs of the property tests for parsers of untrusted input (origin guards, engine streams, path containment, routes, channel bridges); `fuzz/` has optional `cargo-fuzz` targets |

The Web PWA's wire types (`ClientFrame`, `ServerFrame` and every payload) are generated
from `hespa-proto` with ts-rs into `crates/hespa-web/frontend/src/lib/proto/`. After
changing a protocol type, run `scripts/gen-ts-types.sh` and commit the result; `sendFrame`
only accepts valid frames and incoming frames are narrowed by `type`, so the compiler
points at every place that needs an update. The SPA route list lives in
`crates/hespa-web/frontend/src/lib/routes.json`, shared by the router and the daemon.

Details, including how to add replay scenario turns and e2e specs, are in
[CONTRIBUTING.md](https://github.com/rawprogress/hespa/blob/main/CONTRIBUTING.md).

## Working on the documentation

The book lives in `docs/site/`. Pages are Markdown files under `docs/site/src/`, and the
table of contents is `docs/site/src/SUMMARY.md`.

```bash
cargo install mdbook --locked       # once
./scripts/gen-docs.sh --serve       # regenerate reference pages, serve at http://localhost:3000
```

- Pages under `src/reference/generated/` are generated; do not edit them. After changing
  a CLI command or a config key, run `./scripts/gen-docs.sh` and commit the result.
  `make check` fails when they are stale or when a relative link points nowhere.
- Write task-oriented guides: what the reader wants to do, the steps for the CLI, TUI and
  Web PWA, then how it works.
- Keep examples generic: no personal paths, hosts or model names.
- New features update the matching concept or guide page in the same pull request.
