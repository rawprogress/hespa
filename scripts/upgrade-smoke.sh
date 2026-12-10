#!/usr/bin/env bash
# Hespa upgrade smoke test: data written by the previous release must survive the
# current build's migrations.
#
#   1. Fetch the previous signed release (SHA-256 + minisign verified), or use the
#      binary / archive given with --from.
#   2. Start it on a fresh scratch data dir with fake engine CLIs and create bots,
#      sessions, a thread, a Kanban card, a routine with an Inbox result and memory.
#   3. Stop it and start the current build on the same data dir.
#   4. Assert the schema migrations ran (with pre-migration backups), the daemon stays
#      up, the CLI still reads everything back, a new turn works and the Web PWA index
#      is served.
#
# With --db the seeding step is skipped: a COPY of the given hespa.db (and memory.db
# next to it) is upgraded instead. The copy is defused first (routines and hooks
# disabled, bot workspaces and Kanban workspaces pointed into the scratch dir), so no
# command ever runs against the original's directories.
#
# Isolation: everything lives in one temporary directory (data dir, config.toml,
# bots_dir, HOME, XDG dirs, fake engines); PATH only holds the fake engines and the
# system directories; auto-update and update checks are off; the daemon binds a
# scratch port on 127.0.0.1 (never 7420). Nothing outside the scratch dir is written.
#
# Usage:
#   scripts/upgrade-smoke.sh [--from <vX.Y.Z|X.Y.Z|path to hespa or .tar.gz>]
#                            [--to <path to hespa>] [--db <hespa.db | data dir>]
#                            [--port <port>] [--keep]
#
#   --from   previous release (default: the latest published release, or the newest
#            one older than --to's version)
#   --to     build under test (default: ${CARGO_TARGET_DIR:-target}/release/hespa, else
#            debug; built with `cargo build -p hespa-cli` when neither exists)
#   --db     upgrade a copy of an existing hespa.db / memory.db instead of seeding one
#   --port   daemon port (default 17650)
#   --keep   keep the scratch dir (printed at the end) for inspection
#
# Environment: HESPA_REPO (default rawprogress/hespa), HESPA_MINISIGN_PUBKEY,
# GITHUB_TOKEN / GH_TOKEN (optional, raises the GitHub API rate limit).
# Needs bash, curl, tar, python3 and minisign (only when downloading a release).

set -euo pipefail

REPO="${HESPA_REPO:-rawprogress/hespa}"
# Must match `RELEASE_PUBLIC_KEY` in crates/hespa-daemon/src/update/mod.rs and install.sh.
MINISIGN_PUBKEY="${HESPA_MINISIGN_PUBKEY:-RWQwCpJHimub+6+v4itpBB3IhqM0OH4oW2AAQaabpqbuLAv0O2dnM01a}"
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

FROM=""
TO=""
DB=""
PORT=17650
KEEP=0

log()  { printf '\033[1;34m[upgrade-smoke]\033[0m %s\n' "$*"; }
ok()   { printf '\033[1;32m[ok]\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33m[warn]\033[0m %s\n' "$*"; }
die()  { printf '\033[1;31m[error]\033[0m %s\n' "$*" >&2; exit 1; }

usage() { sed -n '2,/^set -euo/p' "${BASH_SOURCE[0]}" | sed -e '$d' -e 's/^# \{0,1\}//'; }

while [[ $# -gt 0 ]]; do
  case "$1" in
    --from) FROM="${2:?--from needs a value}"; shift 2 ;;
    --to) TO="${2:?--to needs a value}"; shift 2 ;;
    --db) DB="${2:?--db needs a value}"; shift 2 ;;
    --port) PORT="${2:?--port needs a value}"; shift 2 ;;
    --keep) KEEP=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) die "unknown argument: $1 (see --help)" ;;
  esac
done

[[ "$PORT" =~ ^[0-9]+$ ]] && (( PORT >= 1024 && PORT <= 65000 )) || die "--port must be 1024..65000"
(( PORT != 7420 )) || die "refusing port 7420 (the default production port)"
for bin in curl tar python3; do
  command -v "$bin" >/dev/null 2>&1 || die "'$bin' is required"
done
PY="$(command -v python3)"

# --- scratch root -------------------------------------------------------------------
SCRATCH="$(mktemp -d "${TMPDIR:-/tmp}/hespa-upgrade-smoke.XXXXXX")"
SCRATCH="$(cd "$SCRATCH" && pwd -P)"
DATA="$SCRATCH/data"
DAEMON_PID=""
COPY_BOTS=""

cleanup() {
  local code=$?
  stop_daemon || true
  if [[ $code -ne 0 ]]; then
    for f in "$SCRATCH"/daemon-*.log; do
      [[ -f "$f" ]] || continue
      warn "last lines of $(basename "$f"):"
      tail -n 40 "$f" >&2 || true
    done
  fi
  if [[ $KEEP -eq 1 || $code -ne 0 && -n "${CI:-}" ]]; then
    log "scratch dir kept: $SCRATCH"
  else
    rm -rf "$SCRATCH"
  fi
  exit $code
}
trap cleanup EXIT

mkdir -p "$DATA" "$SCRATCH/home" "$SCRATCH/xdg/config" "$SCRATCH/xdg/data" \
  "$SCRATCH/xdg/state" "$SCRATCH/xdg/cache" "$SCRATCH/bots" "$SCRATCH/ws" \
  "$SCRATCH/fakebin" "$SCRATCH/dl"

cat > "$SCRATCH/config.toml" <<EOF
daemon_bind = "127.0.0.1:$PORT"
bots_dir = "$SCRATCH/bots"
claude_bin = "$SCRATCH/fakebin/claude"
codex_bin = "$SCRATCH/fakebin/codex"
gemini_bin = "$SCRATCH/fakebin/gemini"
agy_bin = "$SCRATCH/fakebin/agy"
EOF

# Fake Claude Code: answers every user message with one assistant text and a result,
# in the stream-json shape the daemon reads. Everything else is ignored.
cat > "$SCRATCH/fakebin/claude" <<'EOF'
#!/bin/sh
case "${1:-}" in
  --version|-v) echo "2.1.340 (Claude Code)"; exit 0 ;;
  auth) echo '{"loggedIn":true,"authMethod":"none"}'; exit 0 ;;
esac
sid=""
prev=""
for arg in "$@"; do
  if [ "$prev" = "--resume" ] || [ "$prev" = "--session-id" ]; then sid="$arg"; fi
  prev="$arg"
done
if [ -z "$sid" ]; then
  hex=$(od -An -N16 -tx1 /dev/urandom | tr -d ' \n')
  sid=$(printf '%s-%s-%s-%s-%s' "$(echo "$hex" | cut -c1-8)" "$(echo "$hex" | cut -c9-12)" \
    "$(echo "$hex" | cut -c13-16)" "$(echo "$hex" | cut -c17-20)" "$(echo "$hex" | cut -c21-32)")
fi
n=0
while IFS= read -r line; do
  case "$line" in
    *'"type":"user"'*)
      n=$((n+1))
      echo "{\"type\":\"system\",\"subtype\":\"init\",\"cwd\":\"$PWD\",\"session_id\":\"$sid\",\"tools\":[],\"mcp_servers\":[],\"model\":\"fake-model\",\"permissionMode\":\"default\",\"apiKeySource\":\"none\",\"claude_code_version\":\"2.1.340\"}"
      echo "{\"type\":\"assistant\",\"message\":{\"id\":\"msg_fake_$n\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"fake-model\",\"content\":[{\"type\":\"text\",\"text\":\"upgrade smoke reply $n\"}],\"stop_reason\":null,\"usage\":{\"input_tokens\":1,\"output_tokens\":1}},\"session_id\":\"$sid\"}"
      echo "{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"duration_ms\":1,\"num_turns\":1,\"result\":\"upgrade smoke reply $n\",\"session_id\":\"$sid\",\"usage\":{\"input_tokens\":1,\"output_tokens\":1}}"
      ;;
  esac
done
EOF
for b in codex gemini agy; do
  printf '#!/bin/sh\n[ "${1:-}" = "--version" ] && echo "%s 0.0.0-fake"\nexit 0\n' "$b" > "$SCRATCH/fakebin/$b"
done
chmod +x "$SCRATCH"/fakebin/*

# Runs "$@" in the isolated environment (`--exec` replaces the current shell, so a
# backgrounded daemon's $! is the daemon itself).
run_env() {
  local exec_cmd=""
  if [[ "${1:-}" == "--exec" ]]; then exec_cmd="exec"; shift; fi
  $exec_cmd env -i \
    HOME="$SCRATCH/home" \
    USER="${USER:-hespa}" \
    LANG="${LANG:-C.UTF-8}" \
    TMPDIR="$SCRATCH" \
    PATH="$SCRATCH/fakebin:/usr/bin:/bin:/usr/sbin:/sbin" \
    XDG_CONFIG_HOME="$SCRATCH/xdg/config" \
    XDG_DATA_HOME="$SCRATCH/xdg/data" \
    XDG_STATE_HOME="$SCRATCH/xdg/state" \
    XDG_CACHE_HOME="$SCRATCH/xdg/cache" \
    HESPA_DATA_DIR="$DATA" \
    HESPA_CONFIG="$SCRATCH/config.toml" \
    HESPA_BIND="127.0.0.1:$PORT" \
    HESPA_URL="ws://127.0.0.1:$PORT/ws" \
    HESPA_CLAUDE_BIN="$SCRATCH/fakebin/claude" \
    HESPA_CODEX_BIN="$SCRATCH/fakebin/codex" \
    HESPA_GEMINI_BIN="$SCRATCH/fakebin/gemini" \
    HESPA_AGY_BIN="$SCRATCH/fakebin/agy" \
    HESPA_DISABLE_AUTOUPDATE=1 \
    HESPA_DISABLE_UPDATE_CHECK=1 \
    NO_COLOR=1 \
    "$@"
}

# --- binaries -----------------------------------------------------------------------
host_target() {
  local os arch
  os="$(uname -s)"; arch="$(uname -m)"
  case "$arch" in
    arm64|aarch64) arch="aarch64" ;;
    x86_64|amd64) arch="x86_64" ;;
    *) die "unsupported CPU architecture: $arch" ;;
  esac
  case "$os" in
    Darwin) echo "${arch}-apple-darwin" ;;
    Linux) echo "${arch}-unknown-linux-gnu" ;;
    *) die "unsupported OS: $os" ;;
  esac
}

github_api() {
  local token="${GITHUB_TOKEN:-${GH_TOKEN:-}}"
  if [[ -n "$token" ]]; then
    curl -fsSL -H "Authorization: Bearer $token" -H "Accept: application/vnd.github+json" "$1"
  else
    curl -fsSL -H "Accept: application/vnd.github+json" "$1"
  fi
}

semver_of() { "$1" --version 2>/dev/null | awk '{print $2}' | sed 's/^v//'; }

# Newest published (non-draft, non-prerelease) tag not newer than $1 (empty: newest).
# On a release tag the new version is not published yet, so this is the previous one;
# on main (still carrying the last released version) it is that release.
pick_previous_tag() {
  local below="$1"
  github_api "https://api.github.com/repos/$REPO/releases?per_page=50" | "$PY" -c '
import json, re, sys
below = sys.argv[1]
def key(v):
    m = re.match(r"^v?(\d+)\.(\d+)\.(\d+)", v)
    return tuple(int(x) for x in m.groups()) if m else None
cands = []
for r in json.load(sys.stdin):
    if r.get("draft") or r.get("prerelease"):
        continue
    k = key(r.get("tag_name", ""))
    if k is None or (below and key(below) is not None and k > key(below)):
        continue
    cands.append((k, r["tag_name"]))
print(max(cands)[1] if cands else "")
' "$below"
}

download_release() {
  local tag="$1" target archive base
  target="$(host_target)"
  archive="hespa-${tag}-${target}.tar.gz"
  base="https://github.com/$REPO/releases/download/$tag"
  command -v minisign >/dev/null 2>&1 || die "minisign is required to verify $tag (or pass --from <binary>)"
  log "downloading $archive ($REPO $tag)"
  curl -fsSL -o "$SCRATCH/dl/$archive" "$base/$archive"
  curl -fsSL -o "$SCRATCH/dl/SHA256SUMS.txt" "$base/SHA256SUMS.txt"
  curl -fsSL -o "$SCRATCH/dl/SHA256SUMS.txt.minisig" "$base/SHA256SUMS.txt.minisig"
  minisign -Vq -P "$MINISIGN_PUBKEY" -m "$SCRATCH/dl/SHA256SUMS.txt" \
    -x "$SCRATCH/dl/SHA256SUMS.txt.minisig" >/dev/null \
    || die "minisign signature of SHA256SUMS.txt for $tag does not verify"
  local want got
  want="$(awk -v f="$archive" '$2 == f || $2 == "*"f {print $1}' "$SCRATCH/dl/SHA256SUMS.txt")"
  [[ -n "$want" ]] || die "$archive is not listed in SHA256SUMS.txt"
  if command -v sha256sum >/dev/null 2>&1; then
    got="$(sha256sum "$SCRATCH/dl/$archive" | awk '{print $1}')"
  else
    got="$(shasum -a 256 "$SCRATCH/dl/$archive" | awk '{print $1}')"
  fi
  [[ "$want" == "$got" ]] || die "SHA-256 mismatch for $archive"
  ok "signature and checksum of $tag verified"
  extract_archive "$SCRATCH/dl/$archive"
}

extract_archive() {
  mkdir -p "$SCRATCH/old"
  tar -xzf "$1" -C "$SCRATCH/old"
  [[ -x "$SCRATCH/old/hespa" ]] || die "archive $1 has no hespa binary"
  echo "$SCRATCH/old/hespa" > "$SCRATCH/old.path"
}

resolve_to() {
  if [[ -n "$TO" ]]; then
    [[ -x "$TO" ]] || die "--to $TO is not an executable"
    TO="$(cd "$(dirname "$TO")" && pwd -P)/$(basename "$TO")"
    return
  fi
  local target_dir="${CARGO_TARGET_DIR:-$ROOT_DIR/target}"
  for p in "$target_dir/release/hespa" "$target_dir/debug/hespa"; do
    if [[ -x "$p" ]]; then TO="$p"; return; fi
  done
  log "building the current hespa binary (cargo build -p hespa-cli)"
  (cd "$ROOT_DIR" && cargo build -q -p hespa-cli)
  TO="$target_dir/debug/hespa"
  [[ -x "$TO" ]] || die "build produced no binary at $TO"
}

resolve_from() {
  if [[ -z "$FROM" ]]; then
    local tag
    tag="$(pick_previous_tag "$(semver_of "$TO")")"
    [[ -n "$tag" ]] || die "no published release older than $(semver_of "$TO") found in $REPO"
    download_release "$tag"
  elif [[ -f "$FROM" && "$FROM" == *.tar.gz ]]; then
    extract_archive "$FROM"
  elif [[ -f "$FROM" ]]; then
    [[ -x "$FROM" ]] || die "--from $FROM is not executable"
    echo "$(cd "$(dirname "$FROM")" && pwd -P)/$(basename "$FROM")" > "$SCRATCH/old.path"
  else
    local tag="$FROM"
    [[ "$tag" == v* ]] || tag="v$tag"
    download_release "$tag"
  fi
  OLD="$(cat "$SCRATCH/old.path")"
}

# --- daemon control -------------------------------------------------------------------
start_daemon() {
  local bin="$1" label="$2"
  local logf="$SCRATCH/daemon-$label.log"
  if curl -fsS -o /dev/null "http://127.0.0.1:$PORT/" 2>/dev/null; then
    die "something already answers on 127.0.0.1:$PORT; pick another --port"
  fi
  run_env --exec "$bin" daemon run >"$logf" 2>&1 &
  DAEMON_PID=$!
  for _ in $(seq 1 120); do
    if ! kill -0 "$DAEMON_PID" 2>/dev/null; then
      DAEMON_PID=""
      die "$label daemon exited during startup (see $logf)"
    fi
    if curl -fsS -o /dev/null "http://127.0.0.1:$PORT/" 2>/dev/null; then
      ok "$label daemon ($("$bin" --version)) up on 127.0.0.1:$PORT"
      return 0
    fi
    sleep 0.5
  done
  die "$label daemon did not answer on 127.0.0.1:$PORT within 60 s"
}

stop_daemon() {
  [[ -n "$DAEMON_PID" ]] || return 0
  kill -TERM "$DAEMON_PID" 2>/dev/null || true
  for _ in $(seq 1 60); do
    if ! kill -0 "$DAEMON_PID" 2>/dev/null; then
      wait "$DAEMON_PID" 2>/dev/null || true
      DAEMON_PID=""
      return 0
    fi
    sleep 0.25
  done
  warn "daemon did not stop within 15 s; killing it"
  kill -KILL "$DAEMON_PID" 2>/dev/null || true
  wait "$DAEMON_PID" 2>/dev/null || true
  DAEMON_PID=""
}

# Runs a CLI command with a timeout; prints its output.
cli() {
  local bin="$1"; shift
  local out
  if ! out="$(run_env "$PY" -c '
import subprocess, sys
try:
    r = subprocess.run(sys.argv[1:], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=90)
except subprocess.TimeoutExpired:
    print("timed out after 90 s: " + " ".join(sys.argv[1:]))
    sys.exit(124)
sys.stdout.write(r.stdout.decode("utf-8", "replace"))
sys.exit(r.returncode)
' "$bin" "$@")"; then
    printf '%s\n' "$out" >&2
    die "hespa $* failed"
  fi
  printf '%s\n' "$out"
}

expect_contains() {
  local what="$1" needle="$2" haystack="$3"
  if [[ "$haystack" != *"$needle"* ]]; then
    printf '%s\n' "$haystack" >&2
    die "$what: expected to find '$needle'"
  fi
  ok "$what"
}

user_version() {
  [[ -f "$1" ]] || { echo 0; return; }
  "$PY" - "$1" <<'EOF'
import sqlite3, sys
con = sqlite3.connect(f"file:{sys.argv[1]}?mode=ro", uri=True)
print(con.execute("PRAGMA user_version").fetchone()[0])
EOF
}

# Copies a SQLite database including its WAL into the scratch data dir.
copy_db() {
  local src="$1" name="$2"
  "$PY" - "$src" "$DATA/$name" <<'EOF'
import sqlite3, sys
src = sqlite3.connect(f"file:{sys.argv[1]}?mode=ro", uri=True)
dst = sqlite3.connect(sys.argv[2])
src.backup(dst)
dst.close(); src.close()
EOF
}

# Points every directory the copied hespa.db refers to into the scratch dir and
# switches off everything that would run commands on its own.
defuse_copy() {
  "$PY" - "$DATA/hespa.db" "$SCRATCH/ws" <<'EOF'
import os, sqlite3, sys
con = sqlite3.connect(sys.argv[1])
ws = sys.argv[2]
def cols(table):
    return {r[1] for r in con.execute(f"PRAGMA table_info({table})")}
tables = {r[0] for r in con.execute("SELECT name FROM sqlite_master WHERE type='table'")}
changed = []
if "bots" in tables and "workspace_path" in cols("bots"):
    for (bid,) in con.execute("SELECT id FROM bots").fetchall():
        path = os.path.join(ws, str(bid))
        os.makedirs(path, exist_ok=True)
        con.execute("UPDATE bots SET workspace_path = ? WHERE id = ?", (path, bid))
    changed.append("bot workspaces")
for table in ("jobs", "hooks"):
    if table in tables and "enabled" in cols(table):
        con.execute(f"UPDATE {table} SET enabled = 0")
        changed.append(table + " disabled")
if "kanban_tasks" in tables and "workspace_mode_json" in cols("kanban_tasks"):
    con.execute("""UPDATE kanban_tasks SET workspace_mode_json = '{"kind":"bot_cwd"}'""")
    changed.append("kanban workspaces")
if "sessions" in tables and "worktree_path" in cols("sessions"):
    con.execute("UPDATE sessions SET worktree_path = NULL")
    changed.append("session worktrees detached")
con.commit()
print(", ".join(changed))
EOF
}

# --- main -------------------------------------------------------------------------------
resolve_to
NEW_VERSION="$(semver_of "$TO")"
OLD=""

if [[ -n "$DB" ]]; then
  if [[ -d "$DB" ]]; then DB="$DB/hespa.db"; fi
  [[ -f "$DB" ]] || die "--db: $DB not found"
  log "upgrading a copy of $DB with hespa $NEW_VERSION"
  copy_db "$DB" hespa.db
  mem="$(dirname "$DB")/memory.db"
  if [[ -f "$mem" ]]; then copy_db "$mem" memory.db; fi
  log "defused the copy: $(defuse_copy)"
  # Up to 20 bot names of the copy, checked against `bot list` after the upgrade.
  COPY_BOTS="$("$PY" - "$DATA/hespa.db" <<'EOF'
import sqlite3, sys
con = sqlite3.connect(sys.argv[1])
try:
    for (name,) in con.execute("SELECT name FROM bots ORDER BY name LIMIT 20"):
        print(name)
except sqlite3.Error:
    pass
EOF
)"
else
  resolve_from
  OLD_VERSION="$(semver_of "$OLD")"
  [[ -n "$OLD_VERSION" ]] || die "could not run $OLD --version (wrong platform?)"
  log "upgrade path: $OLD_VERSION -> $NEW_VERSION"

  start_daemon "$OLD" old
  log "seeding data with $OLD_VERSION"
  cli "$OLD" bot create upgrade-bot --engine claude --workspace "$SCRATCH/ws/upgrade-bot" >/dev/null
  cli "$OLD" send upgrade-bot "upgrade smoke hello from the old release" >/dev/null
  cli "$OLD" session create upgrade-bot "upgrade-thread" >/dev/null
  cli "$OLD" send upgrade-bot "upgrade smoke thread message" --session upgrade-thread >/dev/null
  cli "$OLD" kanban create "Upgrade smoke card" --body "created by $OLD_VERSION" >/dev/null
  cli "$OLD" job create --bot upgrade-bot --name upgrade-smoke-job --kind every --spec 86400 \
    --prompt "Report the upgrade smoke status" --delivery inbox-always >/dev/null
  job_id="$(cli "$OLD" --json job list | "$PY" -c '
import json, sys
d = json.load(sys.stdin)
d = d.get("jobs", d) if isinstance(d, dict) else d
print(next(j["id"] for j in d if j["name"] == "upgrade-smoke-job"))
')"
  cli "$OLD" job run "$job_id" >/dev/null
  cli "$OLD" memory remember "upgrade smoke" "verifies" "schema migrations" >/dev/null
  # The job run delivers its Inbox item asynchronously.
  for _ in $(seq 1 20); do
    [[ "$(cli "$OLD" inbox list)" == *upgrade-smoke-job* ]] && break
    sleep 0.5
  done
  ok "seeded bots, sessions, a thread, a Kanban card, a routine run, an Inbox item and memory"
  stop_daemon
fi

OLD_DB_V="$(user_version "$DATA/hespa.db")"
OLD_MEM_V="$(user_version "$DATA/memory.db")"
log "schema before the upgrade: hespa.db v$OLD_DB_V, memory.db v$OLD_MEM_V"

start_daemon "$TO" new
sleep 2
kill -0 "$DAEMON_PID" 2>/dev/null || die "new daemon exited after startup"
if grep -qiE 'panicked|thread .* panicked' "$SCRATCH/daemon-new.log"; then
  die "new daemon log contains a panic"
fi

NEW_DB_V="$(user_version "$DATA/hespa.db")"
NEW_MEM_V="$(user_version "$DATA/memory.db")"
log "schema after the upgrade: hespa.db v$NEW_DB_V, memory.db v$NEW_MEM_V"
(( NEW_DB_V >= OLD_DB_V )) || die "hespa.db schema went backwards ($OLD_DB_V -> $NEW_DB_V)"
(( NEW_MEM_V >= OLD_MEM_V )) || die "memory.db schema went backwards ($OLD_MEM_V -> $NEW_MEM_V)"

check_backup() {
  local pattern="$1" file="$2" label="$3"
  if compgen -G "$DATA/backups/$pattern/$file" >/dev/null; then
    ok "$label pre-migration backup written ($(basename "$(dirname "$(compgen -G "$DATA/backups/$pattern/$file" | head -1)")"))"
  else
    die "$label was migrated but no backups/$pattern/$file exists"
  fi
}
if (( NEW_DB_V > OLD_DB_V && OLD_DB_V > 0 )); then
  check_backup "pre-migrate-v${OLD_DB_V}-*" hespa.db "hespa.db v$OLD_DB_V -> v$NEW_DB_V"
else
  log "hespa.db needed no migration"
fi
if (( NEW_MEM_V > OLD_MEM_V && OLD_MEM_V > 0 )); then
  check_backup "pre-migrate-memory-v${OLD_MEM_V}-*" memory.db "memory.db v$OLD_MEM_V -> v$NEW_MEM_V"
else
  log "memory.db needed no migration"
fi

log "reading the data back with $NEW_VERSION"
bots="$(cli "$TO" bot list)"
kanban="$(cli "$TO" kanban list)"
jobs="$(cli "$TO" job list)"
inbox="$(cli "$TO" inbox list)"
if [[ -z "$DB" ]]; then
  expect_contains "bot list" "upgrade-bot" "$bots"
  expect_contains "session list" "upgrade-thread" "$(cli "$TO" session list upgrade-bot)"
  expect_contains "kanban list" "Upgrade smoke card" "$kanban"
  expect_contains "job list" "upgrade-smoke-job" "$jobs"
  expect_contains "inbox list" "upgrade-smoke-job" "$inbox"
  expect_contains "memory recall" "schema migrations" "$(cli "$TO" memory recall "upgrade smoke")"
  expect_contains "history search" "old release" "$(cli "$TO" search "upgrade smoke hello")"
  sent="$(cli "$TO" send upgrade-bot "postupgrademarker message")"
  expect_contains "new turn after the upgrade (fake engine reply)" "upgrade smoke reply" "$sent"
  expect_contains "new turn is persisted" "postupgrademarker" "$(cli "$TO" search postupgrademarker)"
else
  cli "$TO" memory list >/dev/null
  while IFS= read -r name; do
    [[ -n "$name" ]] || continue
    [[ "$bots" == *"$name"* ]] || { printf '%s\n' "$bots" >&2; die "bot list: '$name' from the copy is missing"; }
  done <<<"$COPY_BOTS"
  ok "bot list, kanban list, job list, inbox list and memory list read the upgraded copy ($(grep -c . <<<"$COPY_BOTS" || true) bots checked by name)"
fi

index="$(curl -fsS "http://127.0.0.1:$PORT/")" || die "GET / failed"
expect_contains "Web PWA index served" "<div id=\"root\"" "$index"

kill -0 "$DAEMON_PID" 2>/dev/null || die "new daemon died during the checks"
ok "upgrade smoke passed (${OLD_VERSION:-copy of $DB} -> $NEW_VERSION)"
