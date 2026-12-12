#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")" && pwd)"
# The isolated branch must not install a symlink over the working Fleet CLI.
case "\${1:-}" in
  --app) exec "$ROOT/Packaging/build-app.sh" ;;
  *) printf '%s\n' "Fleet Next is local only. Use ./cli/fleet-next or ./Packaging/build-app.sh." ;;
esac
