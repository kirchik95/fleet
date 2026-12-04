#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

# FLEET_APP_BINARY: package a prebuilt binary (for example one built on a worker)
# instead of compiling here.
BINARY="${FLEET_APP_BINARY:-}"
if [ -z "$BINARY" ]; then
  cargo build --release -p fleet-app
  BINARY="${CARGO_TARGET_DIR:-$ROOT/target}/release/Fleet"
fi
if [ ! -f "$BINARY" ]; then
  echo "Fleet binary not found: $BINARY" >&2
  exit 1
fi

APP_DIR="$ROOT/dist/Fleet.app"
rm -rf "$APP_DIR"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources"

cp "$BINARY" "$APP_DIR/Contents/MacOS/Fleet"
cp "$ROOT/Packaging/Info.plist" "$APP_DIR/Contents/Info.plist"
cp "$ROOT/Packaging/AppIcon.icns" "$APP_DIR/Contents/Resources/AppIcon.icns"
chmod +x "$APP_DIR/Contents/MacOS/Fleet"

codesign --force --deep --sign - "$APP_DIR"
touch "$APP_DIR"

echo "Built $APP_DIR"
