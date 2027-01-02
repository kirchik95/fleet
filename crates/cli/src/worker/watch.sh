STATE="$HOME/.local/state/fleet"
JF="$STATE/jobs/$JOB_ID.json"
SF="$STATE/jobs/$JOB_ID.starting"
RF="$STATE/logs/$JOB_ID.run.sh"
RESF="$STATE/results/$JOB_ID.json"
HF="$STATE/history.jsonl"
LF="$STATE/logs/$JOB_ID.log"
W_T0="$(date +%s)"
W_SEEN=0
W_RES_SINCE=""
W_DEAD_SINCE=""
W_START_SINCE=""
W_UNK_SINCE=""
W_ITER=0
W_BEAT=""
fl_mark() { printf '__FLEET__ %s\n' "$*" >&2; }
fl_busy() {
  # Reading the log can take long. The client takes a silence for a loss only after UP.
  W_BEAT=""
  fl_mark BUSY
}
fl_emit() {
  [ "$W_STREAM" = "1" ] || return 0
  [ -f "$LF" ] || return 0
  W_SIZE="$(wc -c < "$LF" 2>/dev/null | tr -d ' ')"
  [ -n "$W_SIZE" ] || return 0
  if [ "$W_SIZE" -gt "$W_OFF" ]; then
    fl_busy
    tail -c "+$((W_OFF + 1))" "$LF" 2>/dev/null | head -c "$((W_SIZE - W_OFF))"
    W_OFF="$W_SIZE"
  fi
}
fl_tail() {
  [ "$W_STREAM" = "1" ] && return 0
  [ "$1" -gt 0 ] 2>/dev/null || return 0
  fl_busy
  tail -n "$1" "$LF" 2>/dev/null || true
}
fl_started() {
  sed -n 's/.*"started_at"[[:space:]]*:[[:space:]]*\([0-9][0-9]*\).*/\1/p' "$JF" 2>/dev/null | head -n 1
}
fl_test_log() {
  # Advertise a candidate without sending extra bytes in the watch window.
  [ "${W_TEST_MAX:-0}" -gt 0 ] || return 1
  [ -f "$LF" ] && [ ! -L "$LF" ] && [ ! -L "$STATE/logs" ] || return 1
  W_SIZE="$(wc -c < "$LF" 2>/dev/null | tr -d ' ')"
  [ "${W_SIZE:-0}" -gt 0 ] && [ "$W_SIZE" -le "$W_TEST_MAX" ] || return 1
  fl_busy
  # Cheap hints only. Rust verifies the bytes and parses the report.
  LC_ALL=C grep -Eq "$W_TEST_HINT" "$LF" 2>/dev/null || return 1
  fl_mark "TEST_LOG $W_SIZE"
}
fl_finish() {
  fl_emit
  fl_tail "$W_TAIL_DONE"
  if [ "${1%% *}" = "DONE" ]; then
    fl_test_log || true
  fi
  fl_mark "OFF $W_OFF"
  fl_mark "$1"
  exit 0
}
if [ "$W_STREAM" = "1" ] && [ "${W_START_TAIL:-0}" -gt 0 ]; then
  # Say where the output begins before the first byte. After a lost connection the client
  # adds the bytes that it got and continues from there.
  W_SIZE="$([ ! -f "$LF" ] || wc -c < "$LF" 2>/dev/null | tr -d ' ')"
  if [ "${W_SIZE:-0}" -gt 0 ]; then
    W_LAST="$(head -c "$W_SIZE" "$LF" | tail -n "$W_START_TAIL" | wc -c | tr -d ' ')"
    W_OFF=$((W_SIZE - W_LAST))
  fi
  fl_mark "FROM $W_OFF"
fi
while :; do
  W_NOW="$(date +%s)"
  if [ -f "$RESF" ]; then
    [ -n "$W_RES_SINCE" ] || W_RES_SINCE="$W_NOW"
    # Report only after the wrapper released its slot (job file removed).
    if [ ! -f "$JF" ] || [ $((W_NOW - W_RES_SINCE)) -ge 3 ]; then
      fl_finish "DONE $(tr -d '\n' < "$RESF")"
    fi
  elif [ -f "$JF" ]; then
    W_SEEN=1
    W_PID="$(sed -n 's/.*"pid"[[:space:]]*:[[:space:]]*\([0-9][0-9]*\).*/\1/p' "$JF" 2>/dev/null | head -n 1)"
    if [ -n "$W_PID" ] && kill -0 "$W_PID" 2>/dev/null; then
      W_DEAD_SINCE=""
    else
      [ -n "$W_DEAD_SINCE" ] || W_DEAD_SINCE="$W_NOW"
      if [ $((W_NOW - W_DEAD_SINCE)) -ge 3 ]; then
        fl_finish "LOST"
      fi
    fi
  else
    W_MATCH="$(grep -F "\"$JOB_ID\"" "$HF" 2>/dev/null | tail -n 1 || true)"
    if [ -n "$W_MATCH" ]; then
      fl_finish "DONE $W_MATCH"
    elif [ -f "$SF" ] || [ -f "$RF" ]; then
      [ -n "$W_START_SINCE" ] || W_START_SINCE="$W_NOW"
      if [ $((W_NOW - W_START_SINCE)) -ge 20 ]; then
        fl_mark "STUCK"
        exit 0
      fi
    else
      [ -n "$W_UNK_SINCE" ] || W_UNK_SINCE="$W_NOW"
      if [ $((W_NOW - W_UNK_SINCE)) -ge 4 ]; then
        if [ "$W_SEEN" = "1" ]; then fl_finish "LOST"; fi
        fl_mark "UNKNOWN"
        exit 0
      fi
    fi
  fi
  fl_emit
  if [ "${W_MAX:-0}" -gt 0 ] && [ $((W_NOW - W_T0)) -ge "$W_MAX" ]; then
    fl_tail "$W_TAIL_RUN"
    fl_mark "OFF $W_OFF"
    fl_mark "RUNNING started_at=$(fl_started) now=$W_NOW"
    exit 0
  fi
  if [ "$W_NOW" != "$W_BEAT" ]; then
    # Once a second, and after each read: now the script only waits.
    W_BEAT="$W_NOW"
    fl_mark UP
  fi
  W_ITER=$((W_ITER + 1))
  # Poll fast at first (most jobs are short), then back off.
  if [ "$W_ITER" -lt 20 ]; then sleep 0.05; elif [ "$W_ITER" -lt 150 ]; then sleep 0.2; else sleep 0.5; fi
done
