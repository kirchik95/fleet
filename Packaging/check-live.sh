#!/usr/bin/env bash
# Run only against the bundled binaries and a fake SSH worker. No network or Python.
set -euo pipefail
ROOT="${1:-$(cd "$(dirname "$0")/.." && pwd)/dist/compat}"
APP="$ROOT/Fleet Next Live.app/Contents"
MAC="$APP/MacOS/FleetLive"
TEMP_HOME="$(mktemp -d "${TMPDIR:-/tmp}/fleet-live.XXXXXXXX")"
SOURCE="$TEMP_HOME/.config/fleet/hosts.json"
PREVIOUS="$TEMP_HOME/.config/fleet-next-live/hosts.json"
cleanup() {
  rm -f "$TEMP_HOME/fake-ssh" "$SOURCE" "$PREVIOUS"
  rmdir "$TEMP_HOME/.config/fleet" "$TEMP_HOME/.config/fleet-next-live" \
    "$TEMP_HOME/.config" "$TEMP_HOME" 2>/dev/null || true
}
trap cleanup EXIT
mkdir -p "$(dirname "$SOURCE")" "$(dirname "$PREVIOUS")"
printf '%s\n' '[]' > "$PREVIOUS"
printf '%s\n' '[{"name":"fleet-check","ssh":"probe.invalid"}]' > "$SOURCE"
cat > "$TEMP_HOME/fake-ssh" <<'SCRIPT'
#!/bin/sh
[ "$7" = probe.invalid ] || exit 44
printf '===META===\nCORES=8\n===JOBS===\nSTARTING_COUNT=0\n===HIST===\n===DOCKER===\n===PROCS===\n'
SCRIPT
chmod 700 "$TEMP_HOME/fake-ssh"
CATALOG=""
isolated() {
  env -i HOME="$TEMP_HOME" CFFIXED_USER_HOME="$TEMP_HOME" PATH=/nonexistent \
    FLEET_SSH="$TEMP_HOME/fake-ssh" FLEET_CONFIG="${CATALOG:-}" "$@"
}
# With pipefail, consume all CLI output. An early grep exit can send SIGPIPE to the producer.
for cli in "$ROOT/fleet" "$APP/Resources/cli/fleet"; do
  isolated "$cli" status --json --compact --no-rex | grep '"reachable":true' >/dev/null
done
isolated "$MAC" --check-live
# Neither the obsolete pilot profile nor the simulator may mask a broken catalog.
grep -q '^\[\]$' "$PREVIOUS"
cp "$SOURCE" "$PREVIOUS"
printf '%s\n' '[]' > "$SOURCE"
if isolated "$MAC" --check-live >/dev/null 2>&1 || isolated "$ROOT/fleet" hosts --json >/dev/null 2>&1; then
  echo "An empty catalog must fail for both the app and CLI" >&2
  exit 1
fi
CATALOG="$PREVIOUS" isolated "$MAC" --check-live
CATALOG="$PREVIOUS" isolated "$ROOT/fleet" hosts --json | grep 'fleet-check' >/dev/null
echo "Shared catalog, explicit override, embedded CLI and SSH probe passed"
