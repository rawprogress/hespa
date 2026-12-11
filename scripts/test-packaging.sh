#!/usr/bin/env sh
# Offline checks for the packaging templates: renders the Homebrew formula and the AUR
# PKGBUILD from a fake SHA256SUMS.txt and checks that every placeholder was filled and the
# results parse (bash -n; ruby -c when Ruby is installed), and checks the release SBOM
# post-processing (scripts/sbom-serial.py). Never downloads anything.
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

# Release SBOM: cargo-cyclonedx output without `serialNumber` (SOURCE_DATE_EPOCH) gets a
# deterministic one that GitHub's SBOM attestation accepts.
if command -v python3 >/dev/null 2>&1; then
  sbom() { printf '{"bomFormat":"CycloneDX","specVersion":"1.5","version":1,"components":[]}\n' > "$1"; }
  sbom "$TMP/a.cdx.json"
  sbom "$TMP/b.cdx.json"
  python3 "$ROOT/scripts/sbom-serial.py" "$TMP/a.cdx.json" v9.8.7 abc123 >/dev/null || fail "sbom-serial.py failed"
  python3 "$ROOT/scripts/sbom-serial.py" "$TMP/b.cdx.json" v9.8.7 abc123 >/dev/null || fail "sbom-serial.py failed"
  cmp -s "$TMP/a.cdx.json" "$TMP/b.cdx.json" || fail "SBOM serial number is not deterministic"
  grep -Eq '"serialNumber": "urn:uuid:[0-9a-f]{8}-[0-9a-f]{4}-5[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}"' "$TMP/a.cdx.json" \
    || fail "SBOM lacks a UUID v5 serial number"
  python3 "$ROOT/scripts/sbom-serial.py" "$TMP/a.cdx.json" v9.8.7 abc123 >/dev/null || fail "sbom-serial.py is not idempotent"
  cmp -s "$TMP/a.cdx.json" "$TMP/b.cdx.json" || fail "a second run changed the SBOM"
  sbom "$TMP/c.cdx.json"
  python3 "$ROOT/scripts/sbom-serial.py" "$TMP/c.cdx.json" v9.8.8 abc123 >/dev/null || fail "sbom-serial.py failed"
  ! cmp -s "$TMP/a.cdx.json" "$TMP/c.cdx.json" || fail "different tags got the same serial number"
  printf '{"specVersion":"1.5"}\n' > "$TMP/bad.cdx.json"
  if python3 "$ROOT/scripts/sbom-serial.py" "$TMP/bad.cdx.json" v9.8.7 abc123 >/dev/null 2>&1; then
    fail "sbom-serial.py accepted a document without bomFormat"
  fi
  pass "release SBOM gets a deterministic serial number; invalid SBOMs are rejected"
else
  printf 'skip release SBOM check (python3 not found)\n'
fi
