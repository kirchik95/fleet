#!/bin/sh
# Test double for ssh: runs the "remote" command locally with HOME set to a per-host directory.
while [ $# -gt 0 ]; do
  case "$1" in
    -o) shift 2 ;;
    -*) shift ;;
    *) break ;;
  esac
done
host="$1"
shift
root="${FLEET_FAKE_ROOT:?}/$host"
if [ ! -d "$root" ]; then
  echo "ssh: Could not resolve hostname $host" >&2
  exit 255
fi
export HOME="$root"
cd "$HOME" || exit 255
exec /bin/sh -c "$*"
