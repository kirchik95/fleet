# Measures the directories of Fleet and the space of Docker for `fleet clean`. Prints one row per
# item, and then `end` with the number of rows. SCAN_MAX is the limit in seconds.
STATE="$HOME/.local/state/fleet"
WORK="$HOME/fleet-work"
# More processes gain little time and cost much more CPU time in the file system.
cores="$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo 2)"
[ "$cores" -le 6 ] || cores=6
SCAN_END=$(($(date +%s) + SCAN_MAX))
export SCAN_END

# Prints the type, the size in KB and the path, or the table of Docker instead of a path.
measure='
# Each program has a timer of its own. It ends in time even if the rest of the scan is gone.
limited() {
  left=$((SCAN_END - $(date +%s)))
  [ "$left" -gt 0 ] || exit 124
  command -v timeout >/dev/null && exec timeout -s KILL "$left" "$@"
  # Older macOS has no `timeout`. An alarm stays with the program that replaces perl.
  exec perl -e "alarm shift; exec @ARGV" "$left" "$@"
}
kb=-
if [ "$0" = docker ]; then
  PATH="/opt/homebrew/bin:/usr/local/bin:$PATH"
  rows=
  if command -v docker >/dev/null; then
    rows="$(limited docker system df --format "{{.Type}}\t{{.Size}}\t{{.Reclaimable}}")"
    [ "$?" -lt 124 ] || exit 255
  fi
  set -- "$(printf %s "$rows" | tr "\n" "\t")"
elif [ -e "$1" ]; then
  # Only the number comes from `du`, because `du` on macOS changes names outside ASCII.
  kb="$(limited du -sk "$1")"
  code=$?
  kb="${kb%%[!0-9]*}"
  [ "$code" -lt 124 ] || exit 255
  # An unreadable directory is normal and has no size.
  [ -n "$kb" ] || { [ "$code" != 0 ] && kb=-; } || exit 255
fi
case "$1" in
  *"
"*) set -- "$(printf %s "$1" | tr "\n" "?")" ;;
esac
printf "%s\t%s\t%s\n" "$0" "$kb" "$1" || exit 255'

# The state is one long walk, so it goes first. One `du` counts a hard link once, so each directory
# gets its own. Code 255 stops xargs: a failure, the end of the time or a closed connection.
set -- "$WORK"/*
{
  printf 'total\0%s\0logs\0%s\0out\0%s\0docker\0-\0' "$STATE" "$STATE/logs" "$STATE/out"
  printf 'work\0%s\0' "$@"
} | nice -n 5 xargs -0 -n 2 -P "$cores" sh -c "$measure" 2>/dev/null || {
  echo "The disk scan stopped halfway" >&2
  exit 1
}
printf 'end\t%s\n' "$(($# + 4))"
