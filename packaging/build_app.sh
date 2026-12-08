#!/usr/bin/env bash
# Build target/Rawsight.app (ad-hoc signed). Idempotent.
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT=$PWD
TARGET=${CARGO_TARGET_DIR:-$ROOT/target}
APP=$TARGET/Rawsight.app
VERSION=$(sed -n 's/^version *= *"\(.*\)"/\1/p' app/Cargo.toml | head -1)
[ -n "$VERSION" ] || { echo "cannot read version from app/Cargo.toml" >&2; exit 1; }

MACOSX_DEPLOYMENT_TARGET=13.4 cargo build --release -p rawsight  # ONNX Runtime static lib targets 13.4

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$TARGET/release/Rawsight" "$APP/Contents/MacOS/Rawsight"
sed "s/@VERSION@/$VERSION/g" packaging/Info.plist > "$APP/Contents/Info.plist"
cp packaging/AppIcon.icns "$APP/Contents/Resources/AppIcon.icns"
plutil -lint "$APP/Contents/Info.plist" >/dev/null

codesign --force --deep -s - "$APP"
echo "$APP"
