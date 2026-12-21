# Compatibility path for a worker without a Rust binary. Bash job control
# creates a separate process group even for a non-interactive SSH command.
set -m || exit 125
# On macOS bash sometimes reports that the child could not set its process group. The group
# is right because this shell has just set it. Keep the message out of the job's log.
exec 3>&2 2>/dev/null
# Start the job before any assignment. The project can export the same names.
/bin/sh -c "$3" <&0 2>&3 3>&- &
pid=$!
exec 2>&3 3>&-
limit=$1
pgid=$2
timer=
timed_out=0
trap 'timed_out=1' USR1
if [ -n "$pgid" ]; then
  printf '%s' "$pid" > "$pgid" || { kill -TERM -- "-$pid"; exit 125; }
fi
if [ "$limit" -gt 0 ]; then
  (
    sleep "$limit" || exit
    # Some bash versions defer traps until wait returns. Terminate the
    # job independently so a delayed trap cannot let it run past the limit.
    kill -USR1 "$$" || exit
    kill -TERM -- "-$pid" || exit
    sleep 2
    kill -KILL -- "-$pid"
  ) </dev/null >/dev/null 2>&1 &
  timer=$!
fi
wait "$pid" 2>/dev/null
rc=$?
if [ -n "$timer" ]; then
  kill -TERM -- "-$timer" 2>/dev/null || true
  wait "$timer" 2>/dev/null || true
fi
if [ "$timed_out" = 1 ]; then
  echo "[fleet] timeout after $limit s" >&2
  kill -TERM -- "-$pid" 2>/dev/null || true
  for i in {1..20}; do
    kill -0 -- "-$pid" 2>/dev/null || break
    sleep 0.1
  done
  kill -KILL -- "-$pid" 2>/dev/null || true
  exit 124
fi
exit "$rc"
