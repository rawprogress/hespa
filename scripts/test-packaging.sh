#!/usr/bin/env sh
# Offline checks for the packaging templates: renders the Homebrew formula and the AUR
# PKGBUILD from a fake SHA256SUMS.txt and checks that every placeholder was filled and the
# results parse (bash -n; ruby -c when Ruby is installed). Never downloads anything.
set -eu

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT INT TERM
fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }
pass() { printf 'ok   %s\n' "$*"; }

tag=v9.8.7
i=0
for target in aarch64-apple-darwin x86_64-apple-darwin aarch64-unknown-linux-gnu \
  x86_64-unknown-linux-gnu aarch64-unknown-linux-musl x86_64-unknown-linux-musl; do
  i=$((i + 1))
  printf '%064d  hespa-%s-%s.tar.gz\n' "$i" "$tag" "$target"
done > "$TMP/SHA256SUMS.txt"
printf '%064d  hespa-%s-sbom.cdx.json\n' 9 "$tag" >> "$TMP/SHA256SUMS.txt"
sha_of() { awk -v n="hespa-$tag-$1.tar.gz" '$2 == n { print $1 }' "$TMP/SHA256SUMS.txt"; }

# Homebrew formula
bash "$ROOT/scripts/render-homebrew-formula.sh" "$tag" "$TMP/SHA256SUMS.txt" acme/hespa > "$TMP/hespa.rb" \
  || fail "render-homebrew-formula.sh failed"
! grep -q '@[A-Z0-9_]*@' "$TMP/hespa.rb" || fail "unfilled placeholder in hespa.rb"
grep -q "$(sha_of x86_64-unknown-linux-gnu)" "$TMP/hespa.rb" || fail "formula lacks the gnu checksum"
! grep -q "musl" "$TMP/hespa.rb" || fail "formula references a musl archive"
if command -v ruby >/dev/null 2>&1; then
  ruby -c "$TMP/hespa.rb" >/dev/null || fail "hespa.rb is not valid Ruby"
fi
pass "Homebrew formula renders with all checksums"

# AUR PKGBUILD
bash "$ROOT/scripts/render-aur-pkgbuild.sh" "$tag" "$TMP/SHA256SUMS.txt" acme/hespa > "$TMP/PKGBUILD" \
  || fail "render-aur-pkgbuild.sh failed"
! grep -q '@[A-Z0-9_]*@' "$TMP/PKGBUILD" || fail "unfilled placeholder in PKGBUILD"
bash -n "$TMP/PKGBUILD" || fail "PKGBUILD is not valid bash"
out="$(cd "$TMP" && bash -c '. ./PKGBUILD; printf "%s|%s|%s|%s|%s" "$pkgver" "$url" "${sha256sums_x86_64[0]}" "${sha256sums_aarch64[0]}" "${source_x86_64[0]}"')"
expected="9.8.7|https://github.com/acme/hespa|$(sha_of x86_64-unknown-linux-gnu)|$(sha_of aarch64-unknown-linux-gnu)|hespa-v9.8.7-x86_64.tar.gz::https://github.com/acme/hespa/releases/download/v9.8.7/hespa-v9.8.7-x86_64-unknown-linux-gnu.tar.gz"
[ "$out" = "$expected" ] || fail "PKGBUILD fields: got '$out', expected '$expected'"
pass "AUR PKGBUILD renders version, sources and checksums"

grep -v "x86_64-unknown-linux-gnu" "$TMP/SHA256SUMS.txt" > "$TMP/partial.txt"
if bash "$ROOT/scripts/render-aur-pkgbuild.sh" "$tag" "$TMP/partial.txt" >/dev/null 2>&1; then
  fail "render-aur-pkgbuild.sh accepted a missing checksum"
fi
if bash "$ROOT/scripts/render-aur-pkgbuild.sh" v1.0.0-rc.1 "$TMP/SHA256SUMS.txt" >/dev/null 2>&1; then
  fail "render-aur-pkgbuild.sh accepted a prerelease tag"
fi
pass "missing checksums and prerelease tags are rejected"
