#!/usr/bin/env bash
# Renders packaging/homebrew/hespa.rb.in into a Homebrew formula for one release,
# filling in the archive SHA-256s from the release's SHA256SUMS.txt.
#
# Usage: scripts/render-homebrew-formula.sh <tag> <SHA256SUMS.txt> [owner/repo]
#   owner/repo defaults to $GITHUB_REPOSITORY, then to the upstream repository.
# Writes the formula to stdout; fails when an archive checksum is missing.
set -euo pipefail

if [ "$#" -lt 2 ]; then
  echo "usage: $0 <tag> <SHA256SUMS.txt> [owner/repo]" >&2
  exit 2
fi

tag="$1"
sums="$2"
repo="${3:-${GITHUB_REPOSITORY:-rawprogress/hespa}}"
root="$(cd "$(dirname "$0")/.." && pwd)"
template="$root/packaging/homebrew/hespa.rb.in"

case "$tag" in
  v*) ;;
  *) tag="v${tag}" ;;
esac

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
sha_mac_arm="$(sha_for aarch64-apple-darwin)"
sha_mac_intel="$(sha_for x86_64-apple-darwin)"
sha_linux_arm="$(sha_for aarch64-unknown-linux-gnu)"
sha_linux_intel="$(sha_for x86_64-unknown-linux-gnu)"

sed \
  -e "s|@REPO@|${repo}|g" \
  -e "s|@TAG@|${tag}|g" \
  -e "s|@SHA256_AARCH64_APPLE_DARWIN@|${sha_mac_arm}|g" \
  -e "s|@SHA256_X86_64_APPLE_DARWIN@|${sha_mac_intel}|g" \
  -e "s|@SHA256_AARCH64_UNKNOWN_LINUX_GNU@|${sha_linux_arm}|g" \
  -e "s|@SHA256_X86_64_UNKNOWN_LINUX_GNU@|${sha_linux_intel}|g" \
  "$template"
