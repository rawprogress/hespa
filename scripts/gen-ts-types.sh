#!/usr/bin/env bash
# Regenerates the Web PWA's TypeScript wire types from `hespa-proto` (ts-rs).
#
#   scripts/gen-ts-types.sh          write crates/hespa-web/frontend/src/lib/proto/
#   scripts/gen-ts-types.sh --check  fail if the committed files are stale
#
# Export settings (output dir, 64-bit integers as `number`) live in .cargo/config.toml.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_DIR="crates/hespa-web/frontend/src/lib/proto"
cd "$ROOT_DIR"

rm -rf "$OUT_DIR"
cargo test --quiet -p hespa-proto --features ts --lib export_bindings >/dev/null

if [[ "${1:-}" == "--check" ]]; then
  if ! git diff --quiet -- "$OUT_DIR" || [[ -n "$(git status --porcelain -- "$OUT_DIR")" ]]; then
    git status --short -- "$OUT_DIR"
    echo "error: generated TypeScript types are stale; run scripts/gen-ts-types.sh and commit the result." >&2
    exit 1
  fi
  echo "Generated TypeScript types are up to date."
fi
