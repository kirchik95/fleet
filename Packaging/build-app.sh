#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

# The Rust pilot lives alongside the previous Next preview and the working Fleet.
BINARY="${FLEET_APP_BINARY:-}"
if [ -z "$BINARY" ]; then
  cargo build --locked --release -p fleet-app -p fleet-next-rs
  BINARY="${CARGO_TARGET_DIR:-$ROOT/target}/release/FleetNext"
fi
NATIVE="${FLEET_NATIVE_BINARY:-$(dirname "$BINARY")/fleet-next-rs}"
for file in "$BINARY" "$NATIVE"; do
  if [ ! -x "$file" ]; then
    echo "Missing Fleet Next executable: $file" >&2
    exit 1
  fi
done

mkdir -p "$ROOT/dist"
STAGE="$(mktemp -d "$ROOT/dist/.next.XXXXXX")"
DEST="$ROOT/dist/rust"
APP_DIR="$STAGE/new/Fleet Next.app"
CLI="$STAGE/new/fleet-next-rs"
RES="$APP_DIR/Contents/Resources"
mkdir -p "$APP_DIR/Contents/MacOS" "$RES/cli"

cp "$BINARY" "$APP_DIR/Contents/MacOS/FleetNext"
cp "$NATIVE" "$CLI"
cp "$ROOT/Packaging/Info.plist" "$APP_DIR/Contents/Info.plist"
cp "$ROOT/Packaging/AppIcon.icns" "$RES/AppIcon.icns"
# Task execution, logs and cleanup still use the private Python simulator.
cp "$ROOT/cli/fleet" "$ROOT/cli/fleet-next" "$ROOT/cli/next-hosts.json" "$RES/cli/"
chmod +x "$CLI" "$APP_DIR/Contents/MacOS/FleetNext" "$RES/cli/fleet-next"
chmod -x "$RES/cli/fleet"

plutil -lint "$APP_DIR/Contents/Info.plist"
for item in "$APP_DIR" "$CLI"; do
  codesign --force --sign - "$item"
  codesign --verify --strict "$item"
done

# Stage both executables before swapping a previous Rust pilot. Leave a local rollback copy.
if [ -e "$DEST" ]; then
  mv "$DEST" "$STAGE/previous"
fi
if ! mv "$STAGE/new" "$DEST"; then
  [ ! -e "$STAGE/previous" ] || mv "$STAGE/previous" "$DEST"
  exit 1
fi
if [ -d "$STAGE/previous" ]; then
  echo "Previous Rust build saved at $STAGE/previous"
else
  rmdir "$STAGE"
fi
echo "Built $DEST/Fleet Next.app and $DEST/fleet-next-rs"
