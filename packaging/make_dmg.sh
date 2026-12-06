#!/usr/bin/env bash
# Build target/P1Viewer.dmg containing P1Viewer.app and an /Applications symlink.
set -euo pipefail
cd "$(dirname "$0")/.."
TARGET=${CARGO_TARGET_DIR:-$PWD/target}
APP=$("$PWD/packaging/build_app.sh" | tail -1)
DMG=$TARGET/P1Viewer.dmg

STAGE=$(mktemp -d)
trap 'rm -rf "$STAGE"' EXIT
cp -R "$APP" "$STAGE/"
ln -s /Applications "$STAGE/Applications"

rm -f "$DMG"
hdiutil create -volname P1Viewer -srcfolder "$STAGE" -ov -format UDZO "$DMG" >/dev/null
echo "$DMG"
