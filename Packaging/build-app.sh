#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

# A release never replaces either the installed app or the previous Next preview.
case "${1:-}" in
  "") DEST="$ROOT/dist/native" ;;
  --release) DEST="$ROOT/dist/release" ;;
  *) echo "Usage: $0 [--release]" >&2; exit 2 ;;
esac
if [ "$#" -gt 1 ]; then echo "Usage: $0 [--release]" >&2; exit 2; fi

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
APP_DIR="$STAGE/new/Fleet Next.app"
CLI="$STAGE/new/fleet-next-rs"
RES="$APP_DIR/Contents/Resources"
mkdir -p "$APP_DIR/Contents/MacOS" "$RES/cli"

cp "$BINARY" "$APP_DIR/Contents/MacOS/FleetNext"
cp "$NATIVE" "$CLI"
cp "$ROOT/Packaging/Info.plist" "$APP_DIR/Contents/Info.plist"
cp "$ROOT/Packaging/AppIcon.icns" "$RES/AppIcon.icns"
# The private CLI refuses real transports, even with explicit options.
cp "$NATIVE" "$RES/cli/fleet-next"
chmod +x "$CLI" "$APP_DIR/Contents/MacOS/FleetNext" "$RES/cli/fleet-next"

plutil -lint "$APP_DIR/Contents/Info.plist"
for item in "$RES/cli/fleet-next" "$CLI" "$APP_DIR"; do
  codesign --force --sign - "$item"
  codesign --verify --strict "$item"
done
codesign --verify --deep --strict "$APP_DIR"

# Exercise the exact signed files before publishing. Use a disposable HOME and
# no external tools, so an installed Fleet or Python cannot mask missing resources.
mkdir -p "$STAGE/home"
HOME="$STAGE/home" PATH=/nonexistent "$APP_DIR/Contents/MacOS/FleetNext" --check-next
HOME="$STAGE/home" PATH=/nonexistent "$CLI" hosts --json >/dev/null
HOME="$STAGE/home" PATH=/nonexistent "$RES/cli/fleet-next" hosts --json >/dev/null
if HOME="$STAGE/home" PATH=/nonexistent "$RES/cli/fleet-next" \
    --config "$STAGE/home/.config/fleet-next/hosts.json" hosts --json >/dev/null 2>&1; then
  echo "Packaged simulator unexpectedly accepted an external catalog" >&2
  exit 1
fi
rm -f "$STAGE/home/.config/fleet-next/hosts.json"
rmdir "$STAGE/home/.config/fleet-next" "$STAGE/home/.config" "$STAGE/home"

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
