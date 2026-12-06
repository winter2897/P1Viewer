#!/usr/bin/env bash
# Regenerate P1Viewer.ico from ../AppIcon-1024.png (macOS only: sips + stdlib python3).
# Crops the macOS 100px grid margin so the icon fills the Windows tile; every
# size is stored as a PNG entry (valid in .ico since Windows Vista).
set -euo pipefail
cd "$(dirname "$0")"
T=$(mktemp -d)
sips --cropToHeightWidth 824 824 ../AppIcon-1024.png --out "$T/body.png" >/dev/null
SIZES="16 24 32 48 64 128 256"
for s in $SIZES; do sips -z $s $s "$T/body.png" --out "$T/$s.png" >/dev/null; done
python3 - "$T" $SIZES <<'PY'
import struct, sys
d, sizes = sys.argv[1], [int(s) for s in sys.argv[2:]]
pngs = [open(f"{d}/{s}.png", "rb").read() for s in sizes]
out = struct.pack("<HHH", 0, 1, len(sizes))
off = 6 + 16 * len(sizes)
for s, p in zip(sizes, pngs):
    out += struct.pack("<BBBBHHII", s % 256, s % 256, 0, 0, 1, 32, len(p), off)
    off += len(p)
open("P1Viewer.ico", "wb").write(out + b"".join(pngs))
PY
rm -rf "$T"
