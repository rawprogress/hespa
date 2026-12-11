#!/usr/bin/env bash
# Renders packaging/aur/PKGBUILD.in into a PKGBUILD for one release, filling in the version
# and the Linux archive SHA-256s from the release's SHA256SUMS.txt.
#
# Usage: scripts/render-aur-pkgbuild.sh <tag> <SHA256SUMS.txt> [owner/repo]
#   owner/repo defaults to $GITHUB_REPOSITORY, then to the upstream repository.
# Verify SHA256SUMS.txt against SHA256SUMS.txt.minisig first (see the install guide).
# Writes the PKGBUILD to stdout; fails when an archive checksum is missing.
set -euo pipefail

if [ "$#" -lt 2 ]; then
  echo "usage: $0 <tag> <SHA256SUMS.txt> [owner/repo]" >&2
  exit 2
fi

tag="$1"
sums="$2"
repo="${3:-${GITHUB_REPOSITORY:-rawprogress/hespa}}"
root="$(cd "$(dirname "$0")/.." && pwd)"
template="$root/packaging/aur/PKGBUILD.in"

case "$tag" in
  v*) ;;
  *) tag="v${tag}" ;;
esac
version="${tag#v}"
# pkgver may not contain hyphens; Hespa only publishes plain X.Y.Z releases.
if ! printf '%s' "$version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+$'; then
  echo "not a plain X.Y.Z release tag: ${tag}" >&2
  exit 1
fi

sha_for() {
  local name="hespa-${tag}-$1.tar.gz" sha
  sha="$(awk -v name="$name" '$2 == name || $2 == "*"name { print $1; exit }' "$sums")"
  if ! printf '%s' "$sha" | grep -Eq '^[0-9a-f]{64}$'; then
    echo "no SHA-256 for ${name} in ${sums}" >&2
    exit 1
  fi
  printf '%s' "$sha"
}

# Assignments (not inline substitutions) so a missing checksum aborts under `set -e`.
sha_linux_arm="$(sha_for aarch64-unknown-linux-gnu)"
sha_linux_intel="$(sha_for x86_64-unknown-linux-gnu)"

sed \
  -e "s|@REPO@|${repo}|g" \
  -e "s|@VERSION@|${version}|g" \
  -e "s|@SHA256_AARCH64_UNKNOWN_LINUX_GNU@|${sha_linux_arm}|g" \
  -e "s|@SHA256_X86_64_UNKNOWN_LINUX_GNU@|${sha_linux_intel}|g" \
  "$template"
