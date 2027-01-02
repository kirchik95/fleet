# Measures the directories of Fleet and the space of Docker for `fleet clean`. Prints one row per
# item, and then `end` with the number of rows. SCAN_MAX is the limit in seconds.
STATE="$HOME/.local/state/fleet"
WORK="$HOME/fleet-work"
# More processes gain little time and cost much more CPU time in the file system.
cores="$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo 2)"
[ "$cores" -le 6 ] || cores=6
SCAN_END=$(($(date +%s) + SCAN_MAX))
# Linux has `timeout`, older macOS only perl. Perl stays the parent, because Docker cancels an alarm
# of its own. Parent and child both give the child a group, so the group exists before the alarm.
SCAN_TIMER='$left = shift; defined($child = fork) or exit 125; setpgrp $child, $child;
$child or exec @ARGV or exit 127;
$SIG{ALRM} = sub { waitpid($child, 1) or kill "KILL", -$child; waitpid $child, 0; exit 124 };
alarm $left; waitpid $child, 0; exit($? & 127 ? 125 : $? >> 8)'
# The length of a row counts in bytes.
LC_ALL=C
export SCAN_END SCAN_TIMER LC_ALL

# Prints the type, the size in KB and the name, or the table of Docker instead of a name.
measure='
# Each program has a timer of its own. It ends in time even if the rest of the scan is gone.
limited() {
  now=$(date +%s) || exit 255
  [ "$now" -lt "$SCAN_END" ] || exit 255
  command -v timeout >/dev/null && exec timeout -s KILL "$((SCAN_END - now))" "$@"
  exec perl -e "$SCAN_TIMER" "$((SCAN_END - now))" "$@"
}
kb=-
name="${1##*/}"
gap="?"
if [ "$0" = docker ]; then
  PATH="/opt/homebrew/bin:/usr/local/bin:$PATH"
  name=
  gap="\t"
  if command -v docker >/dev/null; then
    name="$(limited docker system df --format "{{.Type}}\t{{.Size}}\t{{.Reclaimable}}")"
    [ "$?" -lt 124 ] || exit 255
  fi
elif [ -e "$1" ]; then
  kb="$(limited du -sk "$1")"
  code=$?
  kb="${kb%%[!0-9]*}"
  [ "$code" -lt 124 ] || exit 255
  # An unreadable directory is normal and has no size.
  [ -n "$kb" ] || { [ "$code" != 0 ] && kb=-; } || exit 255
fi
case "$name" in
  *"
"*) name="$(printf %s "$name" | tr "\n" "$gap")" || exit 255 ;;
esac
# Only a short row is one write, which cannot mix with the rows of other processes.
[ "$((${#kb} + ${#name}))" -lt 500 ] || exit 255
printf "%s\t%s\t%s\n" "$0" "$kb" "$name" || exit 255'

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
