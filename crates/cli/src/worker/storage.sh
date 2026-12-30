# Measures the directories of Fleet for `fleet clean`. Prints one row per directory as soon as
# its size is known, and then `end` with the number of rows. SCAN_MAX is the limit in seconds.
STATE="$HOME/.local/state/fleet"
WORK="$HOME/fleet-work"
# More processes gain little time and cost much more CPU time in the file system.
cores="$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo 2)"
[ "$cores" -le 6 ] || cores=6
# Bash job control gives the scan a process group of its own, so that it can be ended as a
# whole. Bash also reports on its children in stderr. Descriptor 3 keeps it for real errors.
set -m || exit 125
exec 3>&2 2>/dev/null

# Prints the type, the size in KB and the path. Only the number comes from `du`, because `du` on
# macOS changes names outside ASCII. An unreadable or absent directory is normal and has no size.
# Any other failure stops xargs.
measure='
kb=-
if [ -e "$1" ]; then
  kb="$(du -sk "$1" 2>/dev/null)"
  code=$?
  kb="${kb%%[!0-9]*}"
  [ "$code" -lt 126 ] || exit 255
  [ -n "$kb" ] || { [ "$code" != 0 ] && kb=-; } || exit 255
fi
case "$1" in
  *"
"*) set -- "$(printf %s "$1" | tr "\n" "?")" ;;
esac
printf "%s\t%s\t%s\n" "$0" "$kb" "$1" || exit 255'

images() {
  PATH="/opt/homebrew/bin:/usr/local/bin:$PATH"
  export PATH
  rows="$(docker system df --format 'docker\t{{.Type}}\t{{.Size}}\t{{.Reclaimable}}')"
  [ -z "$rows" ] || printf '%s\n' "$rows"
}
# The caller belongs to the group itself, so its number cannot be the one of another group.
end_group() {
  exec >/dev/null 3>&-
  trap '' TERM
  kill -TERM -- "-$1"
  sleep 1
  kill -KILL -- "-$1"
}
# Ends the whole scan when nobody reads the answer any more or the time is over.
guard() {
  trap '' PIPE
  left="$SCAN_MAX"
  while [ "$left" -gt 0 ]; do
    sleep 1 </dev/null >/dev/null
    left=$((left - 1))
    printf '\n' || break
  done
  end_group "$1"
}
scan() {
  set +m
  group="$(exec sh -c 'echo "$PPID"')"
  guard "$group" &
  guard=$!
  images &
  images=$!
  # The state is one long walk, so it goes first. One `du` counts a hard link once, so each
  # directory gets its own.
  {
    printf 'total\0%s\0logs\0%s\0out\0%s\0' "$STATE" "$STATE/logs" "$STATE/out"
    printf 'work\0%s\0' "$@"
  } | nice -n 5 xargs -0 -n 2 -P "$cores" sh -c "$measure" || end_group "$group"
  wait "$images"
  printf 'end\t%s\n' "$(($# + 3))"
  kill "$guard"
}

set -- "$WORK"/*
scan "$@" &
pid=$!
trap 'kill -TERM -- "-$pid"' HUP INT TERM
wait "$pid" || { echo "The disk scan stopped halfway" >&3; exit 1; }
