set -e
umask 077
STATE="$HOME/.local/state/fleet"
JDIR="$STATE/jobs"
LDIR="$STATE/logs"
RES_DIR="$STATE/results"
EXCL="$STATE/exclusive.lock"
ADMIT="$STATE/admit.lock"
for path in "$STATE" "$JDIR" "$LDIR" "$RES_DIR" "$STATE/out" "$EXCL" "$ADMIT"; do
  [ ! -L "$path" ] || { echo "Refusing a linked state directory" >&2; exit 2; }
done
mkdir -p "$JDIR" "$LDIR" "$RES_DIR"
chmod 700 "$STATE" "$JDIR" "$LDIR" "$RES_DIR" 2>/dev/null || true

ADMIT_TRY=0
ADMIT_GOT=0
# Share the directory with older agents. Only the process that publishes
# the timestamp by an exclusive link may admit a job or release the guard.
TICKET="$(mktemp "$STATE/.admit.XXXXXXXX")"
release_admit() {
  if [ "$TICKET" -ef "$ADMIT/ts" ]; then
    rm -f "$ADMIT/ts" 2>/dev/null || true
    rmdir "$ADMIT" 2>/dev/null || true
  fi
  rm -f "$TICKET" 2>/dev/null || true
}
trap release_admit EXIT
trap 'exit 1' HUP INT TERM
while [ "$ADMIT_TRY" -lt 50 ]; do
  if mkdir "$ADMIT" 2>/dev/null; then
    printf '%s' "$(date +%s)" > "$TICKET"
    if ln "$TICKET" "$ADMIT/ts" 2>/dev/null && [ "$TICKET" -ef "$ADMIT/ts" ]; then
      ADMIT_GOT=1
      break
    fi
    rmdir "$ADMIT" 2>/dev/null || true
  fi
  # A cleanup can take longer than a normal admission. Recover its lock only
  # after the storage helper exited without running its destructor.
  CLEAN_PID="$(cat "$ADMIT/cleanup.pid" 2>/dev/null || true)"
  case "$CLEAN_PID" in
    ""|*[!0-9]*) ;;
    *) if ! kill -0 "$CLEAN_PID" 2>/dev/null; then
         rm -f "$ADMIT/cleanup.pid" 2>/dev/null || true
         rmdir "$ADMIT" 2>/dev/null || true
       fi ;;
  esac
  ATS="$(cat "$ADMIT/ts" 2>/dev/null || true)"
  NOW_A="$(date +%s)"
  if [ -z "$ATS" ] && [ -z "$CLEAN_PID" ] && [ -d "$ADMIT" ]; then
    # A launcher may have stopped between mkdir and publishing its timestamp.
    MTIME="$(stat -c %Y "$ADMIT" 2>/dev/null || stat -f %m "$ADMIT" 2>/dev/null || true)"
    case "$MTIME" in
      ""|*[!0-9]*) ;;
      *) if [ $((NOW_A - MTIME)) -ge 15 ]; then rmdir "$ADMIT" 2>/dev/null || true; fi ;;
    esac
  elif [ -n "$ATS" ] && [ $((NOW_A - ATS)) -ge 15 ] &&
     [ "$(cat "$ADMIT/ts" 2>/dev/null || true)" = "$ATS" ]; then
    rm -f "$ADMIT/ts" 2>/dev/null || true
    rmdir "$ADMIT" 2>/dev/null || true
  fi
  sleep 0.1
  ADMIT_TRY=$((ADMIT_TRY + 1))
done
if [ "$ADMIT_GOT" != "1" ]; then
  echo "FLEET_BUSY: admission lock timeout" >&2
  exit 75
fi

# A runner can end without its cleanup while its command still runs. The supervisor of the
# command has the path of the job's .pgid file in its arguments. Only a job with a dead
# runner needs this search.
fl_job_alive() {
  if [ -n "$1" ] && kill -0 "$1" 2>/dev/null; then return 0; fi
  case "$2" in ""|*[!A-Za-z0-9._-]*) return 1 ;; esac
  pgrep -f "/jobs/$2[.]pgid" >/dev/null 2>&1
}

NOW_S="$(date +%s)"
ACTIVE_JOBS=0
# A runner publishes its JSON before removing the starting marker. Look at
# markers first, then count each ID once even if it started during this scan.
PENDING=" "
for sf in "$JDIR"/*.starting; do
  [ -f "$sf" ] || continue
  STS="$(cat "$sf" 2>/dev/null || true)"
  if [ -z "$STS" ] && [ -f "${sf%.starting}.locks" ] && [ -f "$sf" ]; then
    echo "FLEET_BUSY: cannot verify starting reservation" >&2
    exit 75
  fi
  if [ -n "$STS" ] && [ $((NOW_S - STS)) -lt 30 ]; then
    ACTIVE_JOBS=$((ACTIVE_JOBS + 1))
    name="${sf##*/}"
    PENDING="$PENDING${name%.starting} "
  else
    rm -f "$sf" "${sf%.starting}.claim" 2>/dev/null || true
  fi
done
for f in "$JDIR"/*.json; do
  [ -f "$f" ] || continue
  JPID="$(sed -n 's/.*"pid"[[:space:]]*:[[:space:]]*\([0-9][0-9]*\).*/\1/p' "$f" | head -n 1)"
  if [ -z "$JPID" ] && [ -f "${f%.json}.locks" ] && [ -f "$f" ]; then
    echo "FLEET_BUSY: cannot verify resource owner" >&2
    exit 75
  fi
  name="${f##*/}"
  if fl_job_alive "$JPID" "${name%.json}"; then
    case "$PENDING" in
      *" ${name%.json} "*) ;;
      *) ACTIVE_JOBS=$((ACTIVE_JOBS + 1)) ;;
    esac
  else
    rm -f "$f" "${f%.json}.pgid" "${f%.json}.pgid.outcome" 2>/dev/null || true
  fi
done

# Reserve all names together under admit.lock, even with --force. Keep the
# record tied to the job ID so a late cleanup cannot release a newer owner.
LOCK_NAMES=@@q_locks@@
for held in "$JDIR"/*.locks; do
  [ ! -L "$held" ] || { echo "Refusing a linked locks file" >&2; exit 2; }
  [ -f "$held" ] || continue
  owner="${held%.locks}"
  if [ ! -f "$owner.starting" ] && [ ! -f "$owner.json" ]; then
    rm -f "$held"
    continue
  fi
  [ -n "$LOCK_NAMES" ] || continue
  if ! names="$(cat "$held" 2>/dev/null)"; then
    [ ! -f "$held" ] && continue
    echo "Cannot read resource locks" >&2
    exit 2
  fi
  for resource in $LOCK_NAMES; do
    case " $names " in
      *" $resource "*)
        echo "FLEET_LOCKED: resource $resource held by job ${owner##*/}" >&2
        exit 75 ;;
    esac
  done
done
if [ -d "$EXCL" ]; then
  LPID="$(cat "$EXCL/pid" 2>/dev/null || true)"
  LPTS="$(cat "$EXCL/pending_ts" 2>/dev/null || true)"
  if fl_job_alive "$LPID" "$(cat "$EXCL/job_id" 2>/dev/null || true)"; then
    if [ "@@force_flag@@" != "1" ]; then
      echo "FLEET_LOCKED: active exclusive lock (pid=$LPID)" >&2
      exit 75
    fi
  elif [ -n "$LPTS" ] && [ $((NOW_S - LPTS)) -lt 30 ]; then
    if [ "@@force_flag@@" != "1" ]; then
      echo "FLEET_LOCKED: another exclusive job is starting" >&2
      exit 75
    fi
  else
    rm -rf "$EXCL" 2>/dev/null || true
  fi
fi

if [ "@@force_flag@@" != "1" ]; then
  if [ "@@excl_flag@@" = "1" ]; then
    if [ "$ACTIVE_JOBS" -gt 0 ]; then
      echo "FLEET_BUSY: $ACTIVE_JOBS active job(s), cannot start --exclusive" >&2
      exit 75
    fi
  else
    if [ "$ACTIVE_JOBS" -ge @@max_jobs@@ ]; then
      echo "FLEET_BUSY: slots full ($ACTIVE_JOBS/@@max_jobs@@)" >&2
      exit 75
    fi
  fi
fi

# Reserve only a fresh ID. Do not truncate a job left by a different client.
if [ ! "$TICKET" -ef "$ADMIT/ts" ]; then
  echo "FLEET_BUSY: admission ownership changed" >&2
  exit 75
fi
for path in @@remote_runner@@ @@remote_starting@@ @@remote_out@@ "$RES_DIR/"@@q_job_id@@.json "$JDIR/"@@q_job_id@@.json "$JDIR/"@@q_job_id@@.locks; do
  if [ -e "$path" ] || [ -L "$path" ]; then echo "Job ID already exists" >&2; exit 2; fi
done
if [ "@@excl_flag@@" = "1" ]; then
  if [ "@@force_flag@@" = "1" ]; then
    mkdir -p "$EXCL"
    printf '%s' "$NOW_S" > "$EXCL/pending_ts"
  else
    # Until .starting is published, only this admission owns the reservation.
    # A timeout must not remove a lock reclaimed by another client.
    abort_exclusive() {
      if [ "$TICKET" -ef "$ADMIT/ts" ] && [ "$TICKET" -ef "$EXCL/pending_ts" ] &&
         [ ! -e @@remote_starting@@ ] && [ ! -e "$EXCL/pid" ] &&
         { [ ! -e "$EXCL/job_id" ] || [ "$(cat "$EXCL/job_id" 2>/dev/null)" = @@q_job_id@@ ]; }; then
        rm -f "$EXCL/meta" "$EXCL/job_id" "$EXCL/pending_ts" 2>/dev/null || true
        rmdir "$EXCL" 2>/dev/null || true
      fi
      release_admit
    }
    trap abort_exclusive EXIT
    # A late runner may take this directory after the check above. Only a
    # competing owner is retryable. Keep filesystem failures as errors.
    exclusive_busy() {
      echo "FLEET_LOCKED: another job took the exclusive lock" >&2
      exit 75
    }
    if ! mkdir "$EXCL"; then
      [ -d "$EXCL" ] || exit 2
      exclusive_busy
    elif ! ln "$TICKET" "$EXCL/pending_ts"; then
      [ -e "$EXCL/pending_ts" ] || exit 2
      exclusive_busy
    elif [ ! "$TICKET" -ef "$EXCL/pending_ts" ] || [ -e "$EXCL/claim" ] ||
         [ -e "$EXCL/job_id" ] || [ -e "$EXCL/pid" ]; then
      exclusive_busy
    fi
  fi
  printf '%s' @@q_job_id@@ > "$EXCL/job_id"
  printf '%s' @@q_reserve_meta@@ > "$EXCL/meta"
fi
mkdir -p "$STATE/out"
mkdir @@remote_out@@
cat > @@remote_runner@@ <<'@@eof_tok@@'
@@wrapper@@
@@eof_tok@@
if [ -n "$LOCK_NAMES" ]; then
  printf '%s\n' "$LOCK_NAMES" > "$JDIR/"@@q_job_id@@.locks
fi
printf '%s' "$NOW_S" > @@remote_starting@@
release_admit
trap - EXIT HUP INT TERM
printf '__FLEET__ STAGED %s\n' "$HOME" >&2
