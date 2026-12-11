# Stability and breaking changes

This page describes what you can rely on when you upgrade Hespa, how deprecations work and
where breaking changes are announced.

## Release channels

| Channel | What it is | How to get it |
|---|---|---|
| **Stable** | Tagged, signed GitHub releases (`vX.Y.Z`) that passed CI and the upgrade smoke test from the previous release | Installer script, self-update, Homebrew formula, `cargo binstall`, the [Nix and AUR templates](../getting-started/install.md#option-f-nix-flake), `ghcr.io/rawprogress/hespa:latest` or `:vX.Y.Z` |
| **Edge** | Every commit on `main` after CI passed. No compatibility promise between two edge builds | `ghcr.io/rawprogress/hespa:edge` (or `:sha-<commit>`), or a source build of `main` |

Releases are the stable channel; there is no separate beta channel. The self-updater only
installs stable releases: drafts, prereleases and versions with a prerelease suffix
(`v1.2.0-rc.1`) are ignored.

Data written by an edge build migrates forward into the next release, because releases are
cut from `main`. It cannot go back to the previous release (see
[Going back to an older release](#going-back-to-an-older-release)).

## Version numbers

Hespa follows [Semantic Versioning](https://semver.org/) with the usual pre-1.0 reading of
`0.MINOR.PATCH`:

- **MINOR** releases (`0.5.x` to `0.6.0`) may contain breaking changes to the wire protocol,
  the config format or the CLI. They are listed under **Upgrade notes** in the
  [changelog](changelog.md).
- **PATCH** releases contain fixes and backward-compatible features. When a patch release
  changes behaviour you may notice (a removed theme, a new default, bots in group chats
  answering only when addressed), it is listed under **Upgrade notes** too, with the setting
  that restores the old behaviour where one exists.
- Any release may migrate the databases. Migrations run automatically, see
  [What is stable](#what-is-stable).

## What is stable

| Surface | Promise |
|---|---|
| `config.toml` and `.hespa.toml` keys | A key is never silently dropped or renamed: renamed keys keep working through an alias (for example `[engines]` for `[engine]`), and removals go through [deprecation](#deprecations). `config_version` (currently `1`) marks the file format; a build reports a file whose `config_version` is newer than it understands. Unknown keys are reported with "did you mean" hints instead of being fatal, see [config validation](../reference/config.md#validation). |
| CLI commands and flags | Documented commands and flags in the [CLI reference](../reference/cli.md) keep working within a minor release. `--json` output only gains fields; scripts should ignore fields they do not know. Human-readable output may change in any release. |
| WebSocket protocol | Versioned with `protocol_version` in `hello` / `hello_ack` (currently `5`). The daemon accepts clients down to `min_protocol_version` (currently `1`), new fields always have defaults, and frames older clients cannot handle are only sent to clients that opt in through `features`. Breaking changes bump the protocol version. See the [wire protocol compatibility rules](../reference/protocol.md#compatibility-rules). |
| Databases (`hespa.db`, `memory.db`) | Migrated automatically and in place on the first start of a new version, after a consistent backup to `<data_dir>/backups/pre-migrate-v<N>-<time>/`. A failed migration is rolled back and the daemon refuses to start instead of running on a half-migrated database. A build never opens a database with a newer schema than it knows. Every release is tested by starting it on data written by the previous release. |
| Harness MCP tools and OpenAI-compatible API | Tool names and existing arguments are kept within a minor release; tools and endpoints may gain optional arguments and fields. |
| Self-update and release assets | Archive names (`hespa-vX.Y.Z-<target>.tar.gz`), `SHA256SUMS.txt` and its minisign signature, and the release key stay stable, so every released binary can update to newer ones. |

**Not covered:** the Rust crates' internal APIs (they are not published as libraries), the
SQLite schema itself (only the daemon may open the databases), the layout of the data
directory beyond the documented files, TUI layout and Web PWA design, and the behaviour of
the engine CLIs, which belong to their vendors. Changes to keybindings are still listed in
the changelog.

## Deprecations

1. A feature, key, flag or frame that is going away is first marked **Deprecated** in the
   changelog, together with its replacement. The documentation says so where it is described.
2. It keeps working for at least the rest of that minor release series and one more minor
   release (deprecated in `0.6.x` means removed in `0.8.0` at the earliest). Config keys keep
   working through an alias for that whole time.
3. The removal is listed under **Upgrade notes** and **Removed** in the release that removes
   it, with what to do instead.

Security fixes are the exception: when keeping old behaviour would leave users exposed, it
can change in a patch release. The changelog then says why.

## Upgrade notes

Every release section in the [changelog](changelog.md) starts with **Upgrade notes** when an
upgrade needs your attention: removed or renamed settings, new defaults, schema versions, or
manual steps. Read them before upgrading across several releases. The same notes are shown
once in the TUI, the Web PWA and as a desktop notification after a self-update.

## Going back to an older release

`hespa update --rollback` restores the previous binary (`hespa.prev`) and restarts the
daemon. If the newer release migrated a database, the older binary refuses to open it,
because it does not know the new schema. Restore the copies taken before the update with
the older binary:

```bash
hespa restore "<data_dir>/backups/pre-update-v<new version>" --stop-daemon
```

`hespa config` prints `<data_dir>`. Self-updates write `pre-update-v<version>/` before
swapping the binary; every migration also writes `pre-migrate-v<N>-<time>/`. Changes made
after the update are not in these copies.
