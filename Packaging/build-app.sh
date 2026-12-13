#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
usage() { echo "Usage: $0 [--live|--preview|--release]" >&2; exit 2; }
[ "$#" -le 1 ] || usage

# Keep the preview and the real dashboard separate, including their bundle IDs.
NAME="Fleet Next"
EXECUTABLE=FleetNext
STANDALONE=fleet-next-rs
PRIVATE=fleet-next
case "${1:-}" in
  --preview|--release) DEST="$ROOT/dist/release" ;;
  ""|--live)
    DEST="$ROOT/dist/compat"
    NAME="Fleet Next Live"
    EXECUTABLE=FleetLive
    STANDALONE=fleet
    PRIVATE=fleet
    ;;
  *) usage ;;
esac

BINARY="${FLEET_APP_BINARY:-}"
if [ -z "$BINARY" ]; then
  cargo build --locked --release -p fleet-app -p fleet-next-rs
  BINARY="${CARGO_TARGET_DIR:-$ROOT/target}/release/$EXECUTABLE"
fi
NATIVE="${FLEET_NATIVE_BINARY:-$(dirname "$BINARY")/$STANDALONE}"
for file in "$BINARY" "$NATIVE"; do
  if [ ! -x "$file" ]; then
    echo "Missing Fleet Next executable: $file" >&2
    exit 1
  fi
done

mkdir -p "$ROOT/dist"
STAGE="$(mktemp -d "$ROOT/dist/.next.XXXXXX")"
APP_DIR="$STAGE/new/$NAME.app"
PLIST="$APP_DIR/Contents/Info.plist"
MAC="$APP_DIR/Contents/MacOS/$EXECUTABLE"
CLI="$STAGE/new/$STANDALONE"
RES="$APP_DIR/Contents/Resources"
BUNDLED="$RES/cli/$PRIVATE"
mkdir -p "$APP_DIR/Contents/MacOS" "$RES/cli"

cp "$BINARY" "$MAC"
cp "$NATIVE" "$CLI"
cp "$NATIVE" "$BUNDLED"
cp "$ROOT/Packaging/Info.plist" "$PLIST"
cp "$ROOT/Packaging/AppIcon.icns" "$RES/AppIcon.icns"
if [ "$EXECUTABLE" = FleetLive ]; then
  plutil -replace CFBundleDisplayName -string "$NAME" "$PLIST"
  plutil -replace CFBundleName -string "$NAME" "$PLIST"
  plutil -replace CFBundleExecutable -string "$EXECUTABLE" "$PLIST"
  plutil -replace CFBundleIdentifier -string io.github.kirchik95.fleet.next.live "$PLIST"
  # Include offline installers in the signed app. A local source build can
  # supply only the native agent. Release builds supply the verified pair.
  agents="$RES/cli/agents"
  # Never take an old release from dist/agents implicitly.
  source_agents="${FLEET_AGENT_DIR:-}"
  if [ -n "$source_agents" ]; then
    for platform in macos-arm64 linux-x86_64; do
      mkdir -p "$agents/$platform"
      install -m 755 "$source_agents/$platform/fleet-agent" "$agents/$platform/fleet-agent"
    done
    (cd "$agents" && shasum -a 256 macos-arm64/fleet-agent linux-x86_64/fleet-agent > SHA256SUMS)
    for platform in macos-arm64 linux-x86_64; do
      entry="$(grep -F "  $platform/fleet-agent" "$agents/SHA256SUMS")"
      grep -Fxq "$entry" "$source_agents/SHA256SUMS" || { echo "Invalid agent digest for $platform" >&2; exit 1; }
    done
  elif [ "$(uname -m)" = arm64 ] && [ -x "$(dirname "$BINARY")/fleet-agent" ]; then
    mkdir -p "$agents/macos-arm64"
    install -m 755 "$(dirname "$BINARY")/fleet-agent" "$agents/macos-arm64/fleet-agent"
    (cd "$agents" && shasum -a 256 macos-arm64/fleet-agent > SHA256SUMS)
  fi
  if [ -d "$agents" ] && [ "$(uname -m)" = arm64 ]; then
    expected="$(awk -F '"' '/^version = "/ {print $2; exit}' Cargo.toml)"
    [ "$("$agents/macos-arm64/fleet-agent" --version)" = "fleet-agent $expected" ] || {
      echo "Bundled agent does not match Fleet $expected" >&2; exit 1
    }
  fi
fi
chmod +x "$CLI" "$MAC" "$BUNDLED"
plutil -lint "$PLIST"
for item in "$BUNDLED" "$CLI" "$APP_DIR"; do
  codesign --force --sign - "$item"
  codesign --verify --strict "$item"
done
codesign --verify --deep --strict "$APP_DIR"

# Verify the signed files with an isolated home before publishing either profile.
if [ "$EXECUTABLE" = FleetLive ]; then
  bash "$ROOT/Packaging/check-live.sh" "$STAGE/new"
else
  mkdir -p "$STAGE/home"
  preview() { env -i HOME="$STAGE/home" PATH=/nonexistent "$@"; }
  preview "$MAC" --check-next
  preview "$CLI" hosts --json >/dev/null
  preview "$BUNDLED" hosts --json >/dev/null
  if preview "$BUNDLED" --config "$STAGE/home/.config/fleet-next/hosts.json" hosts --json >/dev/null 2>&1; then
    echo "Packaged simulator unexpectedly accepted an external catalog" >&2
    exit 1
  fi
  rm -f "$STAGE/home/.config/fleet-next/hosts.json"
  rmdir "$STAGE/home/.config/fleet-next" "$STAGE/home/.config" "$STAGE/home"
fi
(
  cd "$STAGE/new"
  shasum -a 256 "$STANDALONE" "$NAME.app/Contents/MacOS/$EXECUTABLE" \
    "$NAME.app/Contents/Resources/cli/$PRIVATE" > SHA256SUMS
)

# A local rollback copy protects the previous version of this profile.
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
echo "Built $DEST/$NAME.app and $DEST/$STANDALONE"
