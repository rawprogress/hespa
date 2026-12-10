#!/usr/bin/env bash
# Packages a built `hespa` binary into the release archive layout that install.sh,
# self-update, Homebrew and cargo-binstall expect:
#
#   hespa-<tag>-<target>.tar.gz
#     hespa                      the binary (top level; self-update extracts only this)
#     README.md LICENSE CHANGELOG.md
#     completions/               hespa.bash _hespa hespa.fish hespa.ps1 hespa.elv
#     man/                       hespa.1 and one hespa-<command>.1 page per subcommand
#
# Usage: scripts/package-release.sh <binary> <tag> <target> [out-dir (default: dist)]
# The binary must run on the build machine (completions and man pages come from it).
# Published archives use `cargo build --profile dist` (target/<triple>/dist/hespa).
set -euo pipefail

if [ "$#" -lt 3 ]; then
  echo "usage: $0 <binary> <tag> <target> [out-dir]" >&2
  exit 2
fi

bin="$1"
tag="$2"
target="$3"
out_dir="${4:-dist}"
root="$(cd "$(dirname "$0")/.." && pwd)"

[ -x "$bin" ] || { echo "not an executable: $bin" >&2; exit 1; }
case "$tag" in
  v*) ;;
  *) tag="v${tag}" ;;
esac

archive="hespa-${tag}-${target}.tar.gz"
mkdir -p "$out_dir"
out_dir="$(cd "$out_dir" && pwd)"
pkg="$(mktemp -d "${TMPDIR:-/tmp}/hespa-pkg.XXXXXX")"
trap 'rm -rf "$pkg"' EXIT

cp "$bin" "$pkg/hespa"
chmod 0755 "$pkg/hespa"
cp "$root/README.md" "$root/LICENSE" "$root/CHANGELOG.md" "$pkg/"

# Generation never reads a config or data dir; point both at the scratch dir anyway.
run() { HESPA_CONFIG="$pkg/.config.toml" HESPA_DATA_DIR="$pkg/.data" "$pkg/hespa" "$@"; }

mkdir -p "$pkg/completions"
run completions bash > "$pkg/completions/hespa.bash"
run completions zsh > "$pkg/completions/_hespa"
run completions fish > "$pkg/completions/hespa.fish"
run completions powershell > "$pkg/completions/hespa.ps1"
run completions elvish > "$pkg/completions/hespa.elv"
run man --out-dir "$pkg/man" > /dev/null
rm -rf "$pkg/.config.toml" "$pkg/.data"

[ -s "$pkg/completions/_hespa" ] || { echo "empty zsh completion script" >&2; exit 1; }
[ -s "$pkg/man/hespa.1" ] || { echo "hespa.1 was not generated" >&2; exit 1; }

tar -czf "$out_dir/$archive" -C "$pkg" hespa README.md LICENSE CHANGELOG.md completions man
echo "$out_dir/$archive"
