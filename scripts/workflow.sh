#!/usr/bin/env bash
# Hespa End-to-End Free Dev -> Test -> Staging -> Production Workflow Helper
#
# Portable across macOS and Linux. Auto-detects Podman (preferred) with Docker fallback.
# Never hardcodes personal paths or machine-specific assumptions.
#
# Usage:
#   scripts/workflow.sh check                     # Local CI (Web PWA + fmt + clippy + tests)
#   scripts/workflow.sh e2e [playwright args]     # Web PWA Playwright smoke suite against a replay daemon
#   scripts/workflow.sh container-check [--scan]  # Containerized Linux test + OCI image (+ Trivy)
#   scripts/workflow.sh stage [--port 7421] [--keep]
#                                                 # Isolated Staging daemon + Smoke Tests (never touches prod)
#   scripts/workflow.sh promote [--offline]       # Backup -> Release install -> Restart -> Healthcheck + Auto-Rollback
#   scripts/workflow.sh rollback                  # Roll back ~/.cargo/bin/hespa to hespa.prev
#   scripts/workflow.sh release-prepare [patch|minor|major|X.Y.Z]
#                                                 # Bump version + CHANGELOG on a release branch
#   scripts/workflow.sh release-tag               # Tag main's version and push (signed release)

set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

log()  { printf '\033[1;34m[workflow]\033[0m %s\n' "$*"; }
ok()   { printf '\033[1;32m[ok]\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33m[warn]\033[0m %s\n' "$*"; }
err()  { printf '\033[1;31m[error]\033[0m %s\n' "$*" >&2; }

detect_container_runtime() {
  if [[ -n "${HESPA_CONTAINER_RUNTIME:-}" ]]; then
    echo "$HESPA_CONTAINER_RUNTIME"
    return 0
  fi
  if command -v podman >/dev/null 2>&1; then
    echo "podman"
    return 0
  fi
  if command -v docker >/dev/null 2>&1; then
    echo "docker"
    return 0
  fi
  return 1
}

resolve_os_data_dir() {
  if [[ -n "${HESPA_DATA_DIR:-}" ]]; then
    echo "$HESPA_DATA_DIR"
  elif [[ "$(uname -s)" == "Darwin" ]]; then
    echo "$HOME/Library/Application Support/dev.hespa.hespa"
  else
    echo "${XDG_DATA_HOME:-$HOME/.local/share}/hespa"
  fi
}

cmd_check() {
  log "0/4 Checking generated Web PWA wire types (hespa-proto → TypeScript)..."
  ./scripts/gen-ts-types.sh --check

  log "1/4 Frontend typecheck, lint & Web PWA build..."
  if command -v pnpm >/dev/null 2>&1; then
    (cd crates/hespa-web/frontend && pnpm run typecheck && pnpm run lint && pnpm run test && pnpm run build)
  else
    warn "pnpm not found on PATH; skipping frontend rebuild (using committed crates/hespa-web/assets/)."
  fi

  log "2/4 Checking Rust formatting..."
  cargo fmt --all -- --check

  log "3/4 Running Clippy (-D warnings)..."
  cargo clippy --workspace --all-targets -- -D warnings
  cargo clippy -p hespa-proto --features ts --all-targets -- -D warnings

  log "4/4 Running full workspace test suite (includes docs reference freshness + link check)..."
  cargo test --workspace

  log "Installer smoke tests (offline)..."
  sh scripts/test-install.sh

  log "Packaging template smoke tests (offline)..."
  sh scripts/test-packaging.sh

  if command -v mdbook >/dev/null 2>&1; then
    log "Docs: building the mdBook site (docs/site)..."
    mdbook build docs/site
  else
    warn "mdbook not found on PATH; skipping the docs site build (CI still builds it)."
  fi

  if command -v cargo-deny >/dev/null 2>&1; then
    log "Supply chain: cargo deny check (advisories, licenses, bans, sources)..."
    cargo deny check advisories licenses bans sources
  else
    warn "cargo-deny not found on PATH; skipping supply-chain check (CI still enforces it)."
  fi

  ok "All local CI checks passed."
}

cmd_e2e() {
  if ! command -v pnpm >/dev/null 2>&1; then
    err "pnpm not found on PATH; the e2e suite needs Node.js + pnpm (see CONTRIBUTING.md)."
    exit 1
  fi
  local frontend="crates/hespa-web/frontend"

  log "1/4 Installing frontend dependencies & building Web PWA assets..."
  (cd "$frontend" && pnpm install --frozen-lockfile && pnpm run build)

  log "2/4 Building the hespa binary (debug; embeds the fresh assets)..."
  cargo build -p hespa-cli

  log "3/4 Ensuring Playwright Chromium is installed..."
  (cd "$frontend" && pnpm exec playwright install chromium)

  log "4/4 Running the Playwright smoke suite (replay daemons on 127.0.0.1:${HESPA_E2E_PORT:-17690}+)..."
  (cd "$frontend" && pnpm exec playwright test "$@")

  ok "E2E smoke suite passed."
}

cmd_container_check() {
  local run_scan=0
  local image_tag="hespa:ci-local"

  while [[ $# -gt 0 ]]; do
    case "$1" in
      --scan) run_scan=1; shift ;;
      --tag)  image_tag="$2"; shift 2 ;;
      *) err "Unknown option for container-check: $1"; exit 2 ;;
    esac
  done

  local rt
  if ! rt="$(detect_container_runtime)"; then
    err "Neither 'podman' nor 'docker' found on PATH. Install Podman (recommended) or Docker first."
    exit 1
  fi
  log "Using container runtime: $rt"

  local format_args=()
  if [[ "$rt" == "podman" ]]; then
    format_args=(--format docker)
  fi

  log "1/3 Running clean Linux CI target inside $rt..."
  "$rt" build "${format_args[@]}" --target test -f Containerfile .

  log "2/3 Building minimal rootless runtime OCI image ($image_tag)..."
  "$rt" build "${format_args[@]}" --target runtime -t "$image_tag" -f Containerfile .

  log "3/3 Running container smoke test on ephemeral loopback port..."
  local cid
  cid="$("$rt" run -d --rm -p 127.0.0.1:17421:7420 "$image_tag")"
  trap '"$rt" rm -f "$cid" >/dev/null 2>&1 || true' RETURN

  local ready=0
  for _ in $(seq 1 30); do
    if curl -fsS --noproxy '*' http://127.0.0.1:17421/health >/dev/null 2>&1; then
      ready=1
      break
    fi
    sleep 0.5
  done
  if [[ "$ready" -ne 1 ]]; then
    err "Container smoke test failed: /health did not respond within 15s"
    "$rt" logs "$cid" || true
    exit 1
  fi
  curl -fsS --noproxy '*' http://127.0.0.1:17421/ >/dev/null
  curl -fsS --noproxy '*' http://127.0.0.1:17421/manifest.webmanifest >/dev/null
  curl -fsS --noproxy '*' http://127.0.0.1:17421/app.js >/dev/null
  curl -fsS --noproxy '*' http://127.0.0.1:17421/app.css >/dev/null
  "$rt" rm -f "$cid" >/dev/null 2>&1 || true
  trap - RETURN
  ok "Container smoke test passed."

  if [[ "$run_scan" -eq 1 ]]; then
    log "Running Trivy security scan (HIGH,CRITICAL)..."
    local tmp_tar
    tmp_tar="$(mktemp -t hespa-image.XXXXXX.tar)"
    trap 'rm -f "$tmp_tar"' RETURN
    "$rt" save -o "$tmp_tar" "$image_tag"
    if command -v trivy >/dev/null 2>&1; then
      trivy image --input "$tmp_tar" --severity HIGH,CRITICAL --exit-code 1
    else
      local tar_dir tar_base
      tar_dir="$(dirname "$tmp_tar")"
      tar_base="$(basename "$tmp_tar")"
      "$rt" run --rm -v "${tar_dir}:/scan:ro" aquasec/trivy:latest image \
        --input "/scan/${tar_base}" --severity HIGH,CRITICAL --exit-code 1
    fi
    rm -f "$tmp_tar"
    trap - RETURN
    ok "Trivy security scan passed with zero HIGH/CRITICAL findings."
  fi
}

cmd_stage() {
  local port="${HESPA_PORT:-7421}"
  local keep=0
  local offline_flag=()

  while [[ $# -gt 0 ]]; do
    case "$1" in
      --port)    port="$2"; shift 2 ;;
      --keep)    keep=1; shift ;;
      --offline) offline_flag=(--offline); shift ;;
      *) err "Unknown option for stage: $1"; exit 2 ;;
    esac
  done

  if [[ "$port" == "7420" ]]; then
    err "Refusing to run staging on production port 7420. Choose another port (default: 7421)."
    exit 1
  fi

  log "Building Hespa binary for isolated Staging..."
  cargo build --release --locked ${offline_flag[@]+"${offline_flag[@]}"} -p hespa-cli

  STAGE_ROOT="$(mktemp -d -t hespa-staging.XXXXXX)"
  STAGE_DATA="${STAGE_ROOT}/data"
  STAGE_CFG="${STAGE_ROOT}/config.toml"
  mkdir -p "$STAGE_DATA"

  STAGE_BIN="${ROOT_DIR}/target/release/hespa"
  STAGE_BIND="127.0.0.1:${port}"
  local base_url="http://${STAGE_BIND}"

  cleanup_stage() {
    if [[ -n "${STAGE_BIN:-}" && -n "${STAGE_DATA:-}" && -n "${STAGE_BIND:-}" ]]; then
      HESPA_DATA_DIR="$STAGE_DATA" HESPA_CONFIG="${STAGE_CFG:-}" \
        "$STAGE_BIN" --data-dir "$STAGE_DATA" daemon --bind "$STAGE_BIND" stop >/dev/null 2>&1 || true
    fi
    if [[ -n "${STAGE_ROOT:-}" && -d "$STAGE_ROOT" ]]; then
      rm -rf "$STAGE_ROOT"
    fi
  }
  trap cleanup_stage EXIT INT TERM

  log "Starting isolated Staging daemon on ${base_url} (data: ${STAGE_DATA})..."
  HESPA_DATA_DIR="$STAGE_DATA" HESPA_CONFIG="$STAGE_CFG" \
    "$STAGE_BIN" --data-dir "$STAGE_DATA" daemon --bind "$STAGE_BIND" start

  local ready=0
  for _ in $(seq 1 30); do
    if curl -fsS --noproxy '*' "${base_url}/health" >/dev/null 2>&1; then
      ready=1
      break
    fi
    sleep 0.5
  done
  if [[ "$ready" -ne 1 ]]; then
    err "Staging daemon failed health check on ${base_url}/health"
    cat "${STAGE_DATA}/daemon.log" 2>/dev/null || true
    exit 1
  fi

  log "Running Staging smoke checks..."
  local health_body
  health_body="$(curl -fsS --noproxy '*' "${base_url}/health")"
  curl -fsS --noproxy '*' "${base_url}/" | grep -qi "hespa"
  curl -fsS --noproxy '*' "${base_url}/manifest.webmanifest" | grep -qi "hespa"
  curl -fsS --noproxy '*' "${base_url}/app.js" >/dev/null
  curl -fsS --noproxy '*' "${base_url}/app.css" >/dev/null
  curl -fsS --noproxy '*' "${base_url}/sw.js" >/dev/null
  ok "Staging smoke tests PASSED (${health_body})."

  if [[ "$keep" -eq 1 ]]; then
    log "Staging is LIVE at ${base_url}/"
    log "Connect TUI against staging in another terminal:"
    printf '  HESPA_DATA_DIR=%q %q --url ws://%s/ws\n' "$STAGE_DATA" "$STAGE_BIN" "$STAGE_BIND"
    log "Press Ctrl+C to stop Staging and wipe temporary staging data."
    while true; do sleep 60; done
  fi
}

cmd_promote() {
  local offline_flag=()
  while [[ $# -gt 0 ]]; do
    case "$1" in
      --offline) offline_flag=(--offline); shift ;;
      *) err "Unknown option for promote: $1"; exit 2 ;;
    esac
  done

  local cargo_bin="${CARGO_HOME:-$HOME/.cargo}/bin"
  local live_bin="${cargo_bin}/hespa"
  local prev_bin="${cargo_bin}/hespa.prev"
  local data_dir
  data_dir="$(resolve_os_data_dir)"
  local backup_dir="${data_dir}/backups"
  local ts
  ts="$(date +%Y%m%d-%H%M%S)"

  if [[ -x "$live_bin" ]]; then
    log "1/5 Backing up current binary to ${prev_bin}..."
    cp -f "$live_bin" "$prev_bin"
  fi

  if [[ -f "${data_dir}/hespa.db" ]]; then
    log "2/5 Backing up SQLite database into ${backup_dir}..."
    mkdir -p "$backup_dir"
    if command -v sqlite3 >/dev/null 2>&1; then
      sqlite3 "${data_dir}/hespa.db" ".backup '${backup_dir}/hespa-${ts}.db'"
    else
      cp -f "${data_dir}/hespa.db" "${backup_dir}/hespa-${ts}.db"
    fi
  fi

  log "3/5 Building & installing release binary..."
  cargo install --path crates/hespa-cli --force --locked ${offline_flag[@]+"${offline_flag[@]}"}

  log "4/5 Restarting production daemon..."
  "$live_bin" daemon stop >/dev/null 2>&1 || true
  sleep 1
  "$live_bin" daemon start

  log "5/5 Verifying production health..."
  local healthy=0
  for _ in $(seq 1 20); do
    if curl -fsS --noproxy '*' http://127.0.0.1:7420/health >/dev/null 2>&1; then
      healthy=1
      break
    fi
    sleep 0.5
  done

  if [[ "$healthy" -ne 1 ]]; then
    err "Production health check failed! Triggering automatic rollback..."
    cmd_rollback
    exit 1
  fi

  ok "Promotion complete and healthy. Previous binary preserved at ${prev_bin}."
}

cmd_rollback() {
  local cargo_bin="${CARGO_HOME:-$HOME/.cargo}/bin"
  local live_bin="${cargo_bin}/hespa"
  local prev_bin="${cargo_bin}/hespa.prev"

  if [[ ! -x "$prev_bin" ]]; then
    err "No rollback binary found at ${prev_bin}."
    exit 1
  fi

  log "Rolling back ${live_bin} <- ${prev_bin}..."
  "$live_bin" daemon stop >/dev/null 2>&1 || true
  sleep 1
  cp -f "$prev_bin" "$live_bin"
  "$live_bin" daemon start
  sleep 1
  curl -fsS --noproxy '*' http://127.0.0.1:7420/health >/dev/null
  ok "Rollback succeeded and daemon is healthy."
}

# --- Releases -------------------------------------------------------------
# Hespa ships many small releases: every release is a PATCH bump (0.4.1, 0.4.2,
# ...). MINOR is reserved for breaking wire-protocol/config changes or a
# deliberate milestone; MAJOR for the 1.0 stability promise.

current_version() {
  awk -F'"' '/^\[workspace.package\]/{p=1} p && /^version *=/{print $2; exit}' "${ROOT_DIR}/Cargo.toml"
}

bump_version() {
  local cur="$1" kind="$2" major minor patch
  IFS=. read -r major minor patch <<EOF2
${cur%%-*}
EOF2
  case "$kind" in
    patch) echo "${major}.${minor}.$((patch + 1))" ;;
    minor) echo "${major}.$((minor + 1)).0" ;;
    major) echo "$((major + 1)).0.0" ;;
    *)
      if echo "$kind" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+$'; then echo "$kind"; else return 1; fi
      ;;
  esac
}

cmd_release_prepare() {
  local kind="${1:-patch}"
  cd "$ROOT_DIR"
  if [[ -n "$(git status --porcelain)" ]]; then
    err "Working tree is not clean; commit or stash first."
    exit 1
  fi
  local cur next today branch
  cur="$(current_version)"
  next="$(bump_version "$cur" "$kind")" || { err "Usage: release-prepare [patch|minor|major|X.Y.Z]"; exit 2; }
  today="$(date +%Y-%m-%d)"
  branch="release/v${next}"

  if ! awk '/^## \[Unreleased\]/{p=1; next} /^## \[/{exit} p && /[^[:space:]]/{found=1} END{exit !found}' CHANGELOG.md; then
    err "CHANGELOG.md has no entries under '## [Unreleased]'. Describe the release first."
    exit 1
  fi

  log "Preparing Hespa v${next} (from v${cur}) on branch ${branch}..."
  git switch -c "$branch"

  # Workspace version (only inside [workspace.package]).
  awk -v v="$next" '
    /^\[workspace.package\]/ { p = 1 }
    /^\[/ && !/^\[workspace.package\]/ { p = 0 }
    p && /^version *=/ && !done { print "version = \"" v "\""; done = 1; next }
    { print }
  ' Cargo.toml > Cargo.toml.tmp && mv Cargo.toml.tmp Cargo.toml

  # Web PWA package version.
  local pkg="crates/hespa-web/frontend/package.json"
  if [[ -f "$pkg" ]]; then
    sed -E "s/^(  \"version\": \")[^\"]+(\",)$/\1${next}\2/" "$pkg" > "$pkg.tmp" && mv "$pkg.tmp" "$pkg"
  fi

  # Refresh workspace entries in Cargo.lock without touching dependencies.
  cargo update --workspace --offline >/dev/null 2>&1 || cargo update --workspace >/dev/null

  # Move [Unreleased] entries into the new version section.
  awk -v v="$next" -v d="$today" '
    /^## \[Unreleased\]/ && !done { print; print ""; print "## [" v "] - " d; done = 1; next }
    { print }
  ' CHANGELOG.md > CHANGELOG.md.tmp && mv CHANGELOG.md.tmp CHANGELOG.md

  git add Cargo.toml Cargo.lock CHANGELOG.md "$pkg" 2>/dev/null || git add Cargo.toml Cargo.lock CHANGELOG.md
  git commit -m "chore(release): v${next}"
  ok "Release commit created. Next: make check, push ${branch}, open a PR, merge it, then run: make release-tag"
}

cmd_release_tag() {
  cd "$ROOT_DIR"
  git fetch -q origin main --tags
  if [[ "$(git rev-parse --abbrev-ref HEAD)" != "main" ]]; then
    err "Switch to main first (git switch main && git pull --ff-only)."
    exit 1
  fi
  if [[ -n "$(git status --porcelain)" ]]; then
    err "Working tree is not clean."
    exit 1
  fi
  if [[ "$(git rev-parse HEAD)" != "$(git rev-parse origin/main)" ]]; then
    err "Local main is not identical to origin/main; run git pull --ff-only."
    exit 1
  fi
  local ver tag
  ver="$(current_version)"
  tag="v${ver}"
  if git rev-parse -q --verify "refs/tags/${tag}" >/dev/null; then
    err "Tag ${tag} already exists."
    exit 1
  fi
  if ! grep -q "^## \[${ver}\]" CHANGELOG.md; then
    err "CHANGELOG.md has no '## [${ver}]' section."
    exit 1
  fi
  git tag -a "$tag" -m "Hespa ${tag}"
  git push origin "$tag"
  ok "Pushed ${tag}. The Release workflow builds, signs and publishes it; installed Hespas pick it up automatically."
}

main() {
  local sub="${1:-help}"
  shift || true
  case "$sub" in
    check)           cmd_check "$@" ;;
    e2e)             cmd_e2e "$@" ;;
    container-check) cmd_container_check "$@" ;;
    stage)           cmd_stage "$@" ;;
    promote)         cmd_promote "$@" ;;
    rollback)        cmd_rollback "$@" ;;
    release-prepare) cmd_release_prepare "$@" ;;
    release-tag)     cmd_release_tag "$@" ;;
    help|-h|--help)
      sed -n '2,19p' "$0" | sed 's/^# \{0,1\}//'
      ;;
    *)
      err "Unknown command: $sub (try: check | e2e | container-check | stage | promote | rollback | release-prepare | release-tag)"
      exit 2
      ;;
  esac
}

main "$@"
