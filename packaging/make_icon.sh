#!/usr/bin/env bash
# Regenerate AppIcon.icns from AppIcon-1024.png (macOS icon grid: 824px body,
# transparent corners). Uses only built-in sips + iconutil.
set -euo pipefail
cd "$(dirname "$0")"
S=$(mktemp -d)/AppIcon.iconset; mkdir -p "$S"
for s in 16 32 128 256 512; do
  sips -z $s $s AppIcon-1024.png --out "$S/icon_${s}x${s}.png" >/dev/null
  sips -z $((s*2)) $((s*2)) AppIcon-1024.png --out "$S/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$S" -o AppIcon.icns
