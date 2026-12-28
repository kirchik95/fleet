export PATH="/opt/homebrew/bin:/usr/local/bin:$HOME/.local/bin:$PATH"
STATE="$HOME/.local/state/fleet"
JOB_ID=@@q_jid@@
JF="$STATE/jobs/$JOB_ID.json"
PF="$STATE/jobs/$JOB_ID.pgid"
SF="$STATE/jobs/$JOB_ID.starting"
RF="$STATE/logs/$JOB_ID.run.sh"
RESF="$STATE/results/$JOB_ID.json"
OUTD="$STATE/out/$JOB_ID"
EXCL="$STATE/exclusive.lock"
HIST="$STATE/history.jsonl"
STOPF="$STATE/jobs/$JOB_ID.stopped"

FOUND=0
[ -f "$SF" ] && FOUND=1
[ -f "$JF" ] && FOUND=1
if [ -d "$EXCL" ] && [ "$(cat "$EXCL/job_id" 2>/dev/null || true)" = "$JOB_ID" ]; then
  FOUND=1
fi
if [ "$FOUND" != "1" ]; then
  echo "The job is not running" >&2
  exit 1
fi

META="$(sed -n 's/^BASE_META=//p' "$RF" 2>/dev/null | head -n 1)"
# Invalidate the reservation before looking up the PID. A runner publishes its
# PID, then checks the marker before running user code. One of the two sees the other.
rm -f "$SF" || exit 2
JOB_SNAPSHOT=""
JPID=""
if [ -f "$JF" ]; then
  JOB_SNAPSHOT="$(tr -d '\n' < "$JF" 2>/dev/null || true)"
  JPID="$(sed -n 's/.*"pid"[[:space:]]*:[[:space:]]*\([0-9][0-9]*\).*/\1/p' "$JF" 2>/dev/null | head -n 1)"
fi
if [ -z "$JOB_SNAPSHOT" ] && [ -n "$META" ]; then
  # Stopped before the runner published its PID. The quoted description in the runner
  # is enough for a result, so a launch that waits for this job learns its end.
  eval "JOB_SNAPSHOT=$META"
  JOB_SNAPSHOT="${JOB_SNAPSHOT%?},\"started_at\":$(date +%s),\"log\":\"$STATE/logs/$JOB_ID.log\",\"out_dir\":\"$OUTD\"}"
fi
CPGID="$(cat "$PF" 2>/dev/null || true)"

# A missing PID is possible while a job is starting. Never signal pid 0, pid 1 or a malformed group.
for pid in "$JPID" "$CPGID"; do
  case "$pid" in "") continue ;; 0*|1|*[!0-9]*) echo "Invalid job PID" >&2; exit 2 ;; esac
done
if [ -n "$JPID" ] && kill -0 "$JPID" 2>/dev/null; then
  runner="$(ps -p "$JPID" -o command= 2>/dev/null || true)"
  case "$runner" in
    *"/logs/$JOB_ID.run.sh"*) ;;
    # A runner that has just ended leaves nothing to signal.
    *) if kill -0 "$JPID" 2>/dev/null; then echo "Stale job PID" >&2; exit 2; fi ;;
  esac
fi
# Say who ended the job before the first signal: the runner writes the result, and a waiting
# client reads it at once. A command that has already ended, or that is gone without a result,
# was not stopped here. An empty PID means that the job is still starting.
STOP_JSON=""
if [ ! -f "$RESF" ] && [ ! -f "$STATE/logs/$JOB_ID.rc" ] &&
   { [ -z "$JPID" ] || kill -0 "$JPID" 2>/dev/null ||
     { [ -n "$CPGID" ] && kill -0 "-$CPGID" 2>/dev/null; }; }; then
  STOP_JSON=',"stopped":true'
  : > "$STOPF" 2>/dev/null || true
fi
DOCKER_REMOVED=0
if command -v docker >/dev/null 2>&1; then
  DCIDS="$(docker ps -q --filter "label=fleet.job=$JOB_ID" 2>/dev/null || true)"
  if [ -n "$DCIDS" ]; then
    docker rm -f $DCIDS >/dev/null 2>&1 || true
    DOCKER_REMOVED="$(printf '%s\n' "$DCIDS" | wc -l | tr -d ' ')"
  fi
fi

if [ -n "$CPGID" ]; then
  kill -TERM "-$CPGID" 2>/dev/null || true
fi
if [ -n "$JPID" ] && kill -0 "$JPID" 2>/dev/null; then
  pkill -TERM -P "$JPID" 2>/dev/null || true
  kill -TERM "$JPID" 2>/dev/null || true
fi

WAIT_I=0
while [ "$WAIT_I" -lt 10 ]; do
  ALIVE=0
  [ -n "$JPID" ] && kill -0 "$JPID" 2>/dev/null && ALIVE=1
  [ -n "$CPGID" ] && kill -0 "-$CPGID" 2>/dev/null && ALIVE=1
  [ "$ALIVE" = "0" ] && break
  sleep 0.2
  WAIT_I=$((WAIT_I + 1))
done

if [ -n "$CPGID" ] && kill -0 "-$CPGID" 2>/dev/null; then
  kill -KILL "-$CPGID" 2>/dev/null || true
fi
if [ -n "$JPID" ] && kill -0 "$JPID" 2>/dev/null; then
  pkill -KILL -P "$JPID" 2>/dev/null || true
  kill -KILL "$JPID" 2>/dev/null || true
fi

if [ -d "$EXCL" ]; then
  LJOB="$(cat "$EXCL/job_id" 2>/dev/null || true)"
  if [ "$LJOB" = "$JOB_ID" ]; then
    rm -rf "$EXCL" 2>/dev/null || true
  fi
fi

END_TS="$(date +%s)"
# Two stops of one job can reach this point together. Each checks for a result and for a
# history line before it writes. Let one finish first. The guard is a hard link, as in the
# admission: with some versions of mkdir two callers can both create one directory.
# A stop that was cut off can leave the guard behind, so wait for it only for a short time.
END_GUARD="$STATE/jobs/$JOB_ID.ending"
END_MINE="$END_GUARD.$$"
: > "$END_MINE" 2>/dev/null || true
GUARD_I=0
until { ln "$END_MINE" "$END_GUARD" 2>/dev/null && [ "$END_MINE" -ef "$END_GUARD" ]; } ||
      [ "$GUARD_I" -ge 20 ]; do
  sleep 0.1
  GUARD_I=$((GUARD_I + 1))
done
if [ -n "$JOB_SNAPSHOT" ]; then
  ST_TS="$(printf '%s' "$JOB_SNAPSHOT" | sed -n 's/.*"started_at"[[:space:]]*:[[:space:]]*\([0-9][0-9]*\).*/\1/p' | head -n 1)"
  [ -z "$ST_TS" ] && ST_TS="$END_TS"
  DUR=$((END_TS - ST_TS))
  if [ ! -f "$RESF" ]; then
    SNAP_PRE="$(printf '%s' "$JOB_SNAPSHOT" | sed 's/}$//')"
    # The runner ended before it could list its files. Do not report an empty list for them.
    ARTIFACT_JSON=',"artifacts":[]'
    if [ -n "$(find "$OUTD" -type f 2>/dev/null | head -n 1)" ]; then
      ARTIFACT_JSON=',"artifact_error":true,"artifacts":[]'
    fi
    (umask 077
     printf '%s%s,"schema_version":1,"finished_at":%s,"duration_s":%s,"exit_code":137,"result":"%s"%s}\n' \
       "$SNAP_PRE" "$STOP_JSON" "$END_TS" "$DUR" "$RESF" "$ARTIFACT_JSON" > "$RESF.tmp.$$" &&
       mv -f "$RESF.tmp.$$" "$RESF") || true
  fi
  if ! grep -Fq "\"$JOB_ID\"" "$HIST" 2>/dev/null; then
    # A runner can end between its result and its history line. Keep the code of that result.
    END_RC="$(sed -n 's/.*"exit_code"[[:space:]]*:[[:space:]]*\([0-9][0-9]*\).*/\1/p' "$RESF" 2>/dev/null | head -n 1)"
    grep -Fq '"stopped":true' "$RESF" 2>/dev/null || STOP_JSON=""
    SNAP_PRE="$(printf '%s' "$JOB_SNAPSHOT" | sed 's/}$//')"
    printf '%s%s,"finished_at":%s,"duration_s":%s,"exit_code":%s}\n' "$SNAP_PRE" "$STOP_JSON" "$END_TS" "$DUR" "${END_RC:-137}" >> "$HIST"
  fi
fi
rm -f "$END_GUARD" "$END_MINE" 2>/dev/null || true

rm -f "$JF" "$PF" "$PF.outcome" "$SF" "$RF" "$STOPF" "$STATE/jobs/$JOB_ID.claim" "$STATE/jobs/$JOB_ID.setupdone" "$STATE/jobs/$JOB_ID.locks" 2>/dev/null || true
echo "KILLED=pid:${JPID:-none},pgid:${CPGID:-none},docker:${DOCKER_REMOVED}"
