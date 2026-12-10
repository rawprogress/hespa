# Decision records

Architecture decision records (ADRs) capture why Hespa is built the way it is. Each one
is short: the context, the decision, and its consequences. New records are added when a
decision is hard to reverse or keeps coming up in reviews.

| # | Decision | Status |
|---|---|---|
| [0001](0001-untouched-engine-clis.md) | Run official engine CLIs unmodified | Accepted |
| [0002](0002-single-owner-daemon.md) | One daemon owns all state | Accepted |
| [0003](0003-single-static-binary.md) | Ship one static binary with the Web PWA embedded | Accepted |
| [0004](0004-client-parity.md) | Every feature in TUI, Web PWA and CLI | Accepted |
| [0005](0005-optional-tools-and-generic-endpoints.md) | Optional tools via `PATH`, local models via OpenAI-compatible endpoints | Accepted |
| [0006](0006-recover-instead-of-throttle.md) | Recover from limits instead of capping autonomous work | Accepted |
| [0007](0007-docs-site.md) | Documentation as an mdBook with generated references | Accepted |

To propose a new record, copy the structure of an existing one into
`docs/site/src/project/adr/NNNN-title.md`, add it to this table and to `SUMMARY.md`, and
open a pull request.
