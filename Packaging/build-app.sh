#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

# FLEET_APP_BINARY: package a prebuilt binary (for example one built on a worker)
# instead of compiling here.
BINARY="${FLEET_APP_BINARY:-}"
if [ -z "$BINARY" ]; then
  cargo build --locked --release -p fleet-app
  BINARY="${CARGO_TARGET_DIR:-$ROOT/target}/release/FleetNext"
fi
if [ ! -f "$BINARY" ]; then
  echo "Fleet binary not found: $BINARY" >&2
  exit 1
fi

# Stage before replacing an older *Next* build. Never touch dist/Fleet.app or global links.
mkdir -p "$ROOT/dist"
STAGE="$(mktemp -d "$ROOT/dist/.next.XXXXXX")"
APP_DIR="$STAGE/Fleet Next.app"
RES="$APP_DIR/Contents/Resources"
mkdir -p "$APP_DIR/Contents/MacOS" "$RES/cli"

cp "$BINARY" "$APP_DIR/Contents/MacOS/FleetNext"
cp "$ROOT/Packaging/Info.plist" "$APP_DIR/Contents/Info.plist"
cp "$ROOT/Packaging/AppIcon.icns" "$RES/AppIcon.icns"
cp "$ROOT/cli/fleet" "$ROOT/cli/fleet-next" "$ROOT/cli/next-hosts.json" "$RES/cli/"
chmod +x "$APP_DIR/Contents/MacOS/FleetNext" "$RES/cli/fleet-next"
chmod -x "$RES/cli/fleet"

plutil -lint "$APP_DIR/Contents/Info.plist"
codesign --force --sign - "$APP_DIR"
codesign --verify --strict "$APP_DIR"
DEST="$ROOT/dist/Fleet Next.app"
if [ -e "$DEST" ]; then
  mv "$DEST" "$STAGE/previous.app"
fi
if ! mv "$APP_DIR" "$DEST"; then
  [ ! -e "$STAGE/previous.app" ] || mv "$STAGE/previous.app" "$DEST"
  exit 1
fi
if [ -d "$STAGE/previous.app" ]; then
  echo "Previous Next bundle saved at $STAGE/previous.app"
else
  rmdir "$STAGE"
fi
echo "Built $DEST"
