# Compatibility path for a worker without a Rust binary. Bash job control
# creates a separate process group even for a non-interactive SSH command.
set -m || exit 125
# Bash reports on its children in stderr: a short command is done, or, on macOS, a child could
# not set the process group that this shell has just set. Such reports do not belong in the
# job's log. Descriptor 3 keeps the log for the job and for the messages of Fleet.
exec 3>&2 2>/dev/null
# Start the job before any assignment. The project can export the same names.
/bin/sh -c "$3" <&0 2>&3 3>&- &
pid=$!
limit=$1
pgid=$2
timer=
timed_out=0
trap 'timed_out=1' USR1
if [ -n "$pgid" ]; then
  printf '%s' "$pid" > "$pgid" || {
    echo "[fleet] cannot record the process group" >&3
    kill -TERM -- "-$pid"
    exit 125
  }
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
  ) </dev/null >/dev/null 2>&1 3>&- &
  timer=$!
fi
wait "$pid"
rc=$?
if [ -n "$timer" ]; then
  kill -TERM -- "-$timer" || true
  wait "$timer" || true
fi
if [ "$timed_out" = 1 ]; then
  if [ -n "$pgid" ] && [ -f "$pgid.outcome" ] && [ ! -L "$pgid.outcome" ]; then
    printf timeout > "$pgid.outcome"
  fi
  echo "[fleet] timeout after $limit s" >&3
  kill -TERM -- "-$pid" || true
  for i in {1..20}; do
    kill -0 -- "-$pid" || break
    sleep 0.1
  done
  kill -KILL -- "-$pid" || true
  exit 124
fi
if [ "$rc" != 0 ] && [ -n "$pgid" ] && [ -f "$pgid.outcome" ] && [ ! -L "$pgid.outcome" ]; then
  printf command > "$pgid.outcome"
fi
exit "$rc"
