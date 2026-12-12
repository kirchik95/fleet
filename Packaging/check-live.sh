#!/usr/bin/env bash
# Run only against the bundled binaries and a fake SSH worker. No network or Python.
set -euo pipefail
ROOT="${1:-$(cd "$(dirname "$0")/.." && pwd)/dist/compat}"
APP="$ROOT/Fleet Next Live.app/Contents"
MAC="$APP/MacOS/FleetLive"
TEMP_HOME="$(mktemp -d "${TMPDIR:-/tmp}/fleet-live.XXXXXXXX")"
SOURCE="$TEMP_HOME/.config/fleet/hosts.json"
COPY="$TEMP_HOME/.config/fleet-next-live/hosts.json"
cleanup() {
  rm -f "$TEMP_HOME/fake-ssh" "$SOURCE" "$COPY"
  rmdir "$TEMP_HOME/.config/fleet" "$TEMP_HOME/.config/fleet-next-live" \
    "$TEMP_HOME/.config" "$TEMP_HOME" 2>/dev/null || true
}
trap cleanup EXIT
mkdir -p "$(dirname "$SOURCE")"
printf '%s\n' '[{"name":"fleet-check","ssh":"probe.invalid"}]' > "$SOURCE"
cat > "$TEMP_HOME/fake-ssh" <<'SCRIPT'
#!/bin/sh
[ "$7" = probe.invalid ] || exit 44
printf '===META===\nCORES=8\n===JOBS===\nSTARTING_COUNT=0\n===HIST===\n===DOCKER===\n===PROCS===\n'
SCRIPT
chmod 700 "$TEMP_HOME/fake-ssh"
isolated() {
  env -i HOME="$TEMP_HOME" CFFIXED_USER_HOME="$TEMP_HOME" PATH=/nonexistent \
    FLEET_SSH="$TEMP_HOME/fake-ssh" "$@"
}
for cli in "$ROOT/fleet" "$APP/Resources/cli/fleet"; do
  isolated "$cli" status --json --compact --no-rex | grep -q '"reachable":true'
done
isolated "$MAC" --check-live
cmp "$SOURCE" "$COPY"
# A change to the original must not overwrite edits in the live profile.
printf '%s\n' '[]' > "$SOURCE"
isolated "$MAC" --check-live
grep -q 'fleet-check' "$COPY"
if isolated "$ROOT/fleet" hosts --json >/dev/null 2>&1; then
  echo "An empty catalog must not fall back to simulated workers" >&2
  exit 1
fi
echo "Live profile, bundled CLI, SSH probe and one-time import passed"
