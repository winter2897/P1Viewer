#!/usr/bin/env bash
# Regenerate AppIcon.icns from AppIcon.svg (needs: brew install librsvg).
set -euo pipefail
cd "$(dirname "$0")"
S=$(mktemp -d)/AppIcon.iconset; mkdir -p "$S"
for s in 16 32 128 256 512; do
  rsvg-convert -w $s -h $s AppIcon.svg -o "$S/icon_${s}x${s}.png"
  rsvg-convert -w $((s*2)) -h $((s*2)) AppIcon.svg -o "$S/icon_${s}x${s}@2x.png"
done
iconutil -c icns "$S" -o AppIcon.icns
