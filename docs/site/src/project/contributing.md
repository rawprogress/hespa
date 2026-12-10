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
