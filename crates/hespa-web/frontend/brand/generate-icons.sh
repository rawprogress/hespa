#!/usr/bin/env bash
# Regenerates the committed PNG app icons in crates/hespa-web/assets/icons/ from
# brand/hespa-mark.svg. Development-only helper: needs `rsvg-convert` (librsvg) on PATH.
# The daemon never runs this; the generated PNGs are committed and embedded at build time.
set -euo pipefail
export LC_ALL=C

here="$(cd "$(dirname "$0")" && pwd)"
out="$here/../../assets/icons"
mark="$here/hespa-mark.svg"

if ! command -v rsvg-convert >/dev/null 2>&1; then
  echo "rsvg-convert not found on PATH (install librsvg)" >&2
  exit 1
fi

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# Inner markup of the mark (everything between the root <svg> tags).
inner="$(sed -e '1d' -e '$d' "$mark")"

# wrap <size> <bg: none|rounded|full> <mark scale 0..1> <color> <file>
wrap() {
  local size=$1 bg=$2 scale=$3 color=$4 file=$5
  local canvas=512
  local s
  s=$(awk -v k="$scale" -v c="$canvas" 'BEGIN { printf "%.4f", k * c / 32 }')
  local off
  off=$(awk -v k="$scale" -v c="$canvas" 'BEGIN { printf "%.2f", c * (1 - k) / 2 }')
  local back=""
  case "$bg" in
    rounded) back='<rect x="4" y="4" width="504" height="504" rx="112" fill="#09090b" stroke="#27272a" stroke-width="8"/>' ;;
    full) back='<rect width="512" height="512" fill="#09090b"/>' ;;
  esac
  cat >"$tmp/icon.svg" <<SVG
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 $canvas $canvas">
  $back
  <g transform="translate($off $off) scale($s)" fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" color="$color">
$inner
  </g>
</svg>
SVG
  rsvg-convert -w "$size" -h "$size" "$tmp/icon.svg" -o "$out/$file"
}

wrap 192 rounded 0.74 '#fafafa' icon-192.png
wrap 512 rounded 0.74 '#fafafa' icon-512.png
wrap 512 full 0.58 '#fafafa' icon-maskable-512.png
wrap 180 full 0.70 '#fafafa' apple-touch-icon.png
wrap 32 rounded 0.86 '#fafafa' favicon-32.png
# Notification badge: platforms use only the alpha channel, so keep it monochrome.
wrap 96 none 0.92 '#ffffff' badge-96.png

echo "icons written to $out"
