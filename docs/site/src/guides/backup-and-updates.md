# Backup, restore and updates

All Hespa state that is not in a bot workspace lives in the data directory (`<data_dir>`, shown by `hespa config`): the session store `hespa.db`, the memory store `memory.db`, shared notes, playbooks and tool images. This guide covers snapshots of that state and how Hespa updates itself.

## Back up

```bash
hespa backup ./hespa-snapshot.tar.gz     # or a directory
```

A snapshot contains `hespa.db`, `memory.db`, `config.toml`, `shared/`, `playbooks/` and `tool-images/`. The databases are copied with SQLite `VACUUM INTO`, so the copy is consistent: through the running daemon when there is one, otherwise directly while holding the data-directory lock.

Read Inbox items, finished dispatch-queue rows and old audit entries are pruned by the daily maintenance run (conversation history only if you opt in); see [Maintenance and data retention](../concepts/daemon.md#maintenance-and-data-retention) to keep them longer (or forever).

**Not included:** bot workspaces (by default under `~/hespa/bots/<bot>/`) and your repositories. Back them up with Git or your usual backup tool.

### Scheduled backups

Create a routine with the `backup` action:

```bash
hespa job create --bot coder --name nightly-backup --kind cron --spec "30 2 * * *" \
  --action backup --keep-last 14 --delivery silent
```

Snapshots go to `<data_dir>/backups/` unless you pass `--backup-dir`, and only the newest `--keep-last` (default 7) are kept. Agents cannot create backup routines. The TUI (`/jobs`) and Web PWA Routines view offer the same action.

## Restore

```bash
hespa restore ./hespa-snapshot.tar.gz
```

Restore refuses to run while the daemon is running. Stop it first, or let the command stop and restart it:

```bash
hespa restore ./hespa-snapshot.tar.gz --stop-daemon
```

Before overwriting anything, restore writes an undo point to `<data_dir>/undo-restore-<timestamp>/`.

### Moving to a new machine

1. `hespa backup ./hespa.tar.gz` on the old machine; copy the bot workspaces as well.
2. Install Hespa and the engine CLIs on the new machine and log in to the engines.
3. `hespa restore ./hespa.tar.gz`, put the bot workspaces at the same paths as before, then start the daemon.

## Updates

Automatic updates are on by default for installs from the installer script or the release archives.

- **Checking**: the daemon checks GitHub Releases a few minutes after start and then every 12 hours.
- **Verifying**: the release's `SHA256SUMS.txt` must carry a valid minisign signature from the Hespa release key built into the binary, and the archive must match its checksum. The new binary must report the expected version before it is staged.
- **Applying**: only when idle (no running turn, pending prompt, job, loop, War-Room turn or Kanban dispatch). Before the swap, both databases are copied to `<data_dir>/backups/pre-update-v<version>/`. The daemon restarts in place; sessions continue with the next message.
- **Release notes** are shown once in the TUI, the Web PWA and as a desktop notification.
- **Tested upgrades**: before a release is published, an upgrade smoke test starts the new build on a data directory written by the previous signed release (migrations, existing bots, sessions, Kanban, routines, Inbox and memory, a new turn). To try it against your own data, run `make upgrade-smoke UPGRADE_ARGS="--db <path to hespa.db>"` from a source checkout; it upgrades a copy.

### Update by hand

```bash
hespa update              # check, show release notes, confirm, install
hespa update --check      # only check (--json for scripts)
hespa update --rollback   # go back to the previous binary and restart the daemon
```

The previous binary is kept as `hespa.prev` next to `hespa`. If a new version fails to start three times in a row, Hespa restores the previous one by itself and never installs that version automatically again.

### Turn automatic updates off

| Setting | Effect |
|---|---|
| `[update] auto = false`, or the toggle in the TUI / Web PWA | Keep checking and notify, install only with `hespa update` |
| `HESPA_DISABLE_AUTOUPDATE=1` | Same, for one environment |
| `[update] check = false`, or `HESPA_DISABLE_UPDATE_CHECK=1` | Never contact the network for updates |

Environment variables win over `config.toml`.

### What the update check sends

One unauthenticated `GET https://api.github.com/repos/<owner>/<repo>/releases/latest` with `User-Agent: hespa-updater/<version>`, and the release downloads when updating. No telemetry, user, machine or usage data.

### Mirrors and air-gapped setups

Point `[update] api_base_url` (or `HESPA_UPDATE_API_URL`) at a server that answers `GET <base>/repos/<owner>/<repo>/releases/latest` with GitHub-style release JSON. Assets must still carry the official signature. Use `[update] repo = "owner/hespa"` to follow a fork's releases.

### Installs that never replace themselves

`cargo install` and Homebrew installs, binaries in directories the daemon cannot write, and binaries running from a Cargo `target/` directory do not self-update. They report new versions with the matching upgrade command (for example `brew upgrade hespa`), and builds from `target/` do not check at all.

## See also

- [Install](../getting-started/install.md)
- [`hespa backup`](../reference/cli.md#hespa-backup), [`hespa restore`](../reference/cli.md#hespa-restore), [`hespa update`](../reference/cli.md#hespa-update)
- [Security model](../project/security.md)
