#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")" && pwd)"
# The isolated branch must not install a symlink over the working Fleet CLI.
case "${1:-}" in
  --app) exec "$ROOT/Packaging/build-app.sh" ;;
  --live) exec "$ROOT/Packaging/build-app.sh" --live ;;
  *) printf '%s\n' "Use ./install.sh --app for the simulator or ./install.sh --live for real workers. Both builds stay in dist/." ;;
esac
