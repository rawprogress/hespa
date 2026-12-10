#!/usr/bin/env bash
# Regenerates the generated reference pages of the documentation site
# (docs/site/src/reference/generated/: CLI reference from clap, config key
# references from docs/*.schema.json) and builds the site with mdBook.
#
#   ./scripts/gen-docs.sh            rewrite the generated pages, then build the site
#   ./scripts/gen-docs.sh --check    fail when a generated page is stale or a link is broken,
#                                    then build the site (skipped when mdbook is not on PATH)
#   ./scripts/gen-docs.sh --serve    rewrite the generated pages and serve the site locally
set -euo pipefail

cd "$(dirname "$0")/.."

mode="${1:-}"
tests=(docs_reference::)

case "$mode" in
  --check)
    cargo test --quiet -p hespa-cli --bin hespa -- "${tests[@]}"
    ;;
  "" | --serve)
    HESPA_UPDATE_DOCS=1 cargo test --quiet -p hespa-cli --bin hespa -- "${tests[@]}"
    ;;
  *)
    echo "usage: $0 [--check|--serve]" >&2
    exit 2
    ;;
esac

if ! command -v mdbook >/dev/null 2>&1; then
  echo "mdbook not found on PATH; skipping the site build (install: cargo install mdbook --locked)." >&2
  exit 0
fi

if [ "$mode" = "--serve" ]; then
  exec mdbook serve docs/site --open
fi
mdbook build docs/site
