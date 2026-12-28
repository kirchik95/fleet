#!/bin/sh
export PATH="$HOME/.local/share/mise/shims:/opt/homebrew/bin:/usr/local/bin:$HOME/.local/bin:$HOME/.cargo/bin:$HOME/.rbenv/shims:$HOME/.bun/bin:$PATH"
STATE="$HOME/.local/state/fleet"
JDIR="$STATE/jobs"
LDIR="$STATE/logs"
RES_DIR="$STATE/results"
EXCL="$STATE/exclusive.lock"
HIST="$STATE/history.jsonl"

JOB_ID=@@q_job_id@@
OUT_DIR="$STATE/out/$JOB_ID"

export FLEET_JOB_ID="$JOB_ID"
export FLEET_OUT="$OUT_DIR"
LOG_FILE="$LDIR/$JOB_ID.log"
RES_FILE="$RES_DIR/$JOB_ID.json"
JOB_FILE="$JDIR/$JOB_ID.json"
PGID_FILE="$JDIR/$JOB_ID.pgid"
START_MARKER="$JDIR/$JOB_ID.starting"
# Only one of Rex and an SSH fallback can claim this launch. A late retry
# cannot claim a marker that the winning process has already removed.
CLAIM="$JDIR/$JOB_ID.claim"
ln "$START_MARKER" "$CLAIM" 2>/dev/null || exit 75
RC_FILE="$LDIR/$JOB_ID.rc"
RUNNER_FILE="$LDIR/$JOB_ID.run.sh"
SETUP_MARK="$JDIR/$JOB_ID.setupfail"
SETUP_DONE="$JDIR/$JOB_ID.setupdone"
STOP_MARK="$JDIR/$JOB_ID.stopped"
EXCL_REQ=@@excl_flag@@
FORCE=@@force_flag@@
TIMEOUT_S=@@limit_s@@
WORK_DIR=@@q_work@@
case "$WORK_DIR" in
  "~") WORK_DIR="$HOME" ;;
  "~/"*) WORK_DIR="$HOME/${WORK_DIR#"~/"}" ;;
esac
RM_WORK=@@rm_flag@@
# The device and inode of the one-off copy before the job runs. GNU stat takes -c, BSD stat -f.
fl_dir_id() { stat -c '%d:%i' "$1" 2>/dev/null || stat -f '%d:%i' "$1" 2>/dev/null || true; }
WORK_ID=""
if [ "$RM_WORK" = "1" ]; then WORK_ID="$(fl_dir_id "$WORK_DIR")"; fi
START_TS="$(date +%s)"
BASE_META=@@q_meta@@
PREFIX="$(printf '%s' "$BASE_META" | sed 's/}$//')"
LOCK_OWNED=0
CLEANED=0

# A runner can end without its cleanup while its command still runs. The supervisor of the
# command has the path of the job's .pgid file in its arguments. Only a job with a dead
# runner needs this search.
fl_job_alive() {
  if [ -n "$1" ] && kill -0 "$1" 2>/dev/null; then return 0; fi
  case "$2" in ""|*[!A-Za-z0-9._-]*) return 1 ;; esac
  pgrep -f "/jobs/$2[.]pgid" >/dev/null 2>&1
}

abort_start() {
  rm -f "$START_MARKER" "$CLAIM" "$RUNNER_FILE" "$JDIR/$JOB_ID.locks" 2>/dev/null || true
  exit 75
}

if [ -d "$EXCL" ]; then
  LOCK_JOB="$(cat "$EXCL/job_id" 2>/dev/null || true)"
  if [ "$EXCL_REQ" = "1" ] && [ "$LOCK_JOB" = "$JOB_ID" ]; then
    printf '%s' "$$" > "$EXCL/pid"
    printf '%s' "$BASE_META" > "$EXCL/meta"
    rm -f "$EXCL/pending_ts" 2>/dev/null || true
    LOCK_OWNED=1
  elif [ "$FORCE" != "1" ]; then
    LPID="$(cat "$EXCL/pid" 2>/dev/null || true)"
    LPTS="$(cat "$EXCL/pending_ts" 2>/dev/null || true)"
    NOW_CHK="$(date +%s)"
    if fl_job_alive "$LPID" "$LOCK_JOB"; then
      echo "FLEET_LOCKED: host has active exclusive lock (pid=$LPID)" >&2
      abort_start
    elif [ -n "$LPTS" ] && [ $((NOW_CHK - LPTS)) -lt 30 ]; then
      echo "FLEET_LOCKED: host has pending exclusive lock" >&2
      abort_start
    else
      rm -rf "$EXCL" 2>/dev/null || true
    fi
  fi
fi

if [ "$EXCL_REQ" = "1" ] && [ "$LOCK_OWNED" != "1" ]; then
  if [ "$FORCE" != "1" ]; then
    for f in "$JDIR"/*.json; do
      [ -f "$f" ] || continue
      OPID="$(sed -n 's/.*"pid"[[:space:]]*:[[:space:]]*\([0-9][0-9]*\).*/\1/p' "$f" | head -n 1)"
      if fl_job_alive "$OPID" "$(basename "$f" .json)"; then
        echo "FLEET_BUSY: job $(basename "$f" .json) (pid=$OPID) is active" >&2
        abort_start
      else
        rm -f "$f" "${f%.json}.pgid" "${f%.json}.pgid.outcome" 2>/dev/null || true
      fi
    done
  fi
  # The hard link chooses the owner: with some versions of mkdir two callers can both
  # create one directory.
  if ! { mkdir "$EXCL" 2>/dev/null && ln "$CLAIM" "$EXCL/claim" 2>/dev/null &&
         [ "$CLAIM" -ef "$EXCL/claim" ]; }; then
    if [ "$FORCE" != "1" ]; then
      echo "FLEET_LOCKED: could not acquire exclusive lock" >&2
      abort_start
    fi
  fi
  printf '%s' "$$" > "$EXCL/pid"
  printf '%s' "$JOB_ID" > "$EXCL/job_id"
  printf '%s' "$BASE_META" > "$EXCL/meta"
  rm -f "$EXCL/pending_ts" 2>/dev/null || true
  LOCK_OWNED=1
fi

# Never expose a partial PID record to concurrent admissions. A marker can
# expire or be cancelled after the claim. Check it after publishing the PID
# so another job cannot acquire the same resource during the handoff, and so
# `fleet kill` right after a launch cannot miss the job.
JOB_TMP="$(mktemp "$JDIR/$JOB_ID.XXXXXXXX")" || abort_start
if ! printf '%s,"pid":%s,"started_at":%s,"log":"%s","out_dir":"%s"}\n' "$PREFIX" "$$" "$START_TS" "$LOG_FILE" "$OUT_DIR" > "$JOB_TMP" ||
   ! mv -f "$JOB_TMP" "$JOB_FILE"; then
  rm -f "$JOB_TMP"
  abort_start
fi
if [ -n @@q_locks@@ ]; then
  staged_at="$(cat "$START_MARKER" 2>/dev/null)"
  if [ -z "$staged_at" ] || [ $((START_TS - staged_at)) -ge 30 ] ||
     [ "$(cat "$JDIR/$JOB_ID.locks" 2>/dev/null)" != @@q_locks@@ ]; then
    rm -f "$JOB_FILE"
    abort_start
  fi
elif [ ! -f "$START_MARKER" ]; then
  rm -f "$JOB_FILE"
  abort_start
fi
rm -f "$START_MARKER" "$CLAIM" 2>/dev/null || true

@@helpers@@

# Snapshot the stop request with the command's code, before cleaning up
# its children. A later stop can still target those children.
fl_record_rc() {
  if [ -f "$3" ]; then
    printf '%s stopped\n' "$1" > "$2"
  else
    printf '%s finished\n' "$1" > "$2"
  fi
}

# A late fleet kill can interrupt an external reader. Read in this shell.
fl_read_rc() {
  FINAL_RC=""
  RC_STATE=""
  if [ -f "$RC_FILE" ] && [ ! -L "$RC_FILE" ]; then
    IFS=' ' read -r FINAL_RC RC_STATE < "$RC_FILE" || true
  fi
}

cleanup() {
  SIG_RC=$?
  trap '' INT TERM HUP
  [ "$CLEANED" = "1" ] && return
  CLEANED=1
  # `fleet kill` can stop the writer of the code after it opened the file. An empty file is
  # no code. A job without a recorded code did not succeed.
  fl_read_rc
  if [ -z "$FINAL_RC" ]; then
    # When fleet kill interrupted the writer, report its TERM instead
    # of the log pipe's status. A recorded command code always wins.
    if [ -f "$STOP_MARK" ]; then
      FINAL_RC=143
    elif [ "$SIG_RC" = 0 ]; then
      FINAL_RC=1
    else
      FINAL_RC="$SIG_RC"
    fi
    if [ -f "$PGID_FILE" ]; then
      CPGID="$(cat "$PGID_FILE" 2>/dev/null || true)"
      if [ -n "$CPGID" ]; then
        kill -TERM "-$CPGID" 2>/dev/null || true
      fi
    fi
    if command -v docker >/dev/null 2>&1; then
      DCIDS="$(docker ps -q --filter "label=fleet.job=$JOB_ID" 2>/dev/null || true)"
      if [ -n "$DCIDS" ]; then
        docker rm -f $DCIDS >/dev/null 2>&1 || true
      fi
    fi
  fi
  FAILED_STAGE=""
  STAGE_JSON=""
  OUTCOME=""
  if [ "$FINAL_RC" != 0 ] && [ -f "$PGID_FILE.outcome" ] && [ ! -L "$PGID_FILE.outcome" ]; then
    OUTCOME="$(head -c 8 "$PGID_FILE.outcome" 2>/dev/null)"
  fi
  if [ -f "$SETUP_MARK" ]; then
    FAILED_STAGE="setup"
    STAGE_JSON=',"failed_stage":"setup"'
    rm -f "$SETUP_MARK" 2>/dev/null || true
  elif [ "$OUTCOME" = command ]; then
    STAGE_JSON=',"failed_stage":"run"'
  fi
  if [ "$FINAL_RC" = 124 ]; then
    case "$OUTCOME" in
      timeout) STAGE_JSON="$STAGE_JSON,\"timed_out\":true" ;;
      command) STAGE_JSON="$STAGE_JSON,\"timed_out\":false" ;;
    esac
  fi
  # Only consult the live marker if the writer could not record the state.
  if [ "$RC_STATE" = stopped ] || { [ -z "$RC_STATE" ] && [ -f "$STOP_MARK" ]; }; then
    STAGE_JSON="$STAGE_JSON,\"stopped\":true"
  fi
  rm -f "$STOP_MARK" 2>/dev/null || true
  END_TS="$(date +%s)"
  DUR=$((END_TS - START_TS))
  # Measure setup inside the same remote clock as the total. An absent marker is unknown.
  if [ "$FAILED_STAGE" = setup ]; then
    STAGE_JSON="$STAGE_JSON,\"setup_s\":$DUR"
  elif [ -f "$SETUP_DONE" ]; then
    SETUP_END=$(head -c 12 "$SETUP_DONE" 2>/dev/null)
    case "$SETUP_END" in
      ""|*[!0-9]*|0*) ;;
      *) if [ "$SETUP_END" -ge "$START_TS" ] && [ "$SETUP_END" -le "$END_TS" ]; then
           STAGE_JSON="$STAGE_JSON,\"setup_s\":$((SETUP_END - START_TS))"
         fi ;;
    esac
  fi
  rm -f "$SETUP_DONE" 2>/dev/null || true
  RES_TMP="$RES_FILE.tmp.$$"
  if ARTIFACTS=$(fl_artifacts "$OUT_DIR"); then
    ARTIFACT_JSON=$(printf ',"artifacts":%s' "$ARTIFACTS")
  else
    echo "[fleet] Could not hash artifacts" >> "$LOG_FILE"
    STAGE_JSON="$STAGE_JSON,\"artifact_error\":true"
    ARTIFACT_JSON=',"artifacts":[]'
    if [ "$FINAL_RC" = 0 ]; then FINAL_RC=1; fi
  fi
  printf '%s%s,"schema_version":1,"pid":%s,"started_at":%s,"finished_at":%s,"duration_s":%s,"exit_code":%s,"log":"%s","out_dir":"%s","result":"%s"%s}\n' \
    "$PREFIX" "$STAGE_JSON" "$$" "$START_TS" "$END_TS" "$DUR" "$FINAL_RC" "$LOG_FILE" "$OUT_DIR" "$RES_FILE" "$ARTIFACT_JSON" > "$RES_TMP"
  chmod 600 "$RES_TMP" 2>/dev/null || true
  mv -f "$RES_TMP" "$RES_FILE" 2>/dev/null || true
  printf '%s%s,"pid":%s,"started_at":%s,"finished_at":%s,"duration_s":%s,"exit_code":%s,"log":"%s","out_dir":"%s","result":"%s"}\n'     "$PREFIX" "$STAGE_JSON" "$$" "$START_TS" "$END_TS" "$DUR" "$FINAL_RC" "$LOG_FILE" "$OUT_DIR" "$RES_FILE" >> "$HIST"
  # A separate receipt identifies only failed disposable copies. Older agents simply skip it.
  if [ "$RM_WORK" = "1" ] && [ "$FINAL_RC" != "0" ] && [ -x "$HOME/.local/share/fleet/agent/fleet-agent" ]; then
    "$HOME/.local/share/fleet/agent/fleet-agent" storage record "$JOB_ID" "$WORK_DIR" >/dev/null 2>&1 || true
  fi
  # A late stop checks for either the recorded code or the published result.
  rm -f "$RC_FILE" "$PGID_FILE.outcome" "$JOB_FILE" "$PGID_FILE" "$START_MARKER" "$RUNNER_FILE" "$JDIR/$JOB_ID.locks" 2>/dev/null || true
  if [ "$EXCL_REQ" = "1" ] && [ -d "$EXCL" ]; then
    LJOB="$(cat "$EXCL/job_id" 2>/dev/null || true)"
    if [ "$LJOB" = "$JOB_ID" ]; then
      rm -rf "$EXCL" 2>/dev/null || true
    fi
  fi
  if [ "$RM_WORK" = "1" ] && [ "$FINAL_RC" = "0" ]; then
    # One-off copy of a successful job: remove it. Only a direct child of ~/fleet-work with
    # the name of a one-off copy qualifies, and only while it is the directory that the job
    # started in. The same rules guard the removal after a refused launch.
    WNAME="${WORK_DIR#"$HOME/fleet-work/"}"
    KEPT=""
    case "$WNAME" in
      ""|"$WORK_DIR"|*/*|.|..) KEPT="it is outside ~/fleet-work" ;;
      *-[0-9][0-9][0-9][0-9][0-9][0-9]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]) ;;
      *) KEPT="its name is not the name of a one-off copy" ;;
    esac
    if [ -z "$KEPT" ] && [ -L "$HOME/fleet-work" ]; then KEPT="$HOME/fleet-work is a link"; fi
    if [ -z "$KEPT" ] && [ -L "$WORK_DIR" ]; then KEPT="a link replaced it"; fi
    if [ -z "$KEPT" ] && [ -d "$WORK_DIR" ] && [ -n "$WORK_ID" ] &&
       [ "$(fl_dir_id "$WORK_DIR")" != "$WORK_ID" ]; then
      KEPT="another directory replaced it"
    fi
    if [ -n "$KEPT" ]; then
      echo "[fleet] Kept $WORK_DIR: $KEPT" >> "$LOG_FILE"
    elif [ -d "$WORK_DIR" ]; then
      cd "$HOME" 2>/dev/null || true
      rm -rf -- "$WORK_DIR" 2>/dev/null || true
    fi
  fi
  exit "$FINAL_RC"
}
trap cleanup EXIT INT TERM HUP

TARGET_CWD=@@q_cwd@@
if [ -n "$TARGET_CWD" ]; then
  case "$TARGET_CWD" in
    "~") TARGET_CWD="$HOME" ;;
    "~/"*) TARGET_CWD="$HOME/${TARGET_CWD#"~/"}" ;;
  esac
  cd "$TARGET_CWD" || {
    : > "$SETUP_MARK"
    echo "FLEET_ERROR: cannot cd to $TARGET_CWD" >> "$LOG_FILE"
    exit 2
  }
fi

if [ -n "$WORK_DIR" ]; then
  export FLEET_WORK_DIR="$WORK_DIR"
fi
@@docker_env@@

# The command has ended. Stop the processes that it left in its group. A process that still
# holds the log keeps the job and its slot, even past the time limit. A process that must
# outlive the job has to leave the group of the command.
fl_stop_rest() {
  [ -f "$1" ] || return 0
  FL_GROUP=""
  read -r FL_GROUP < "$1" || true
  case "$FL_GROUP" in ""|0*|1|*[!0-9]*) return 0 ;; esac
  kill -0 "-$FL_GROUP" 2>/dev/null || return 0
  echo "[fleet] Stopping the processes that the command left running"
  kill -TERM "-$FL_GROUP" 2>/dev/null || true
  FL_TRY=0
  while [ "$FL_TRY" -lt 20 ] && kill -0 "-$FL_GROUP" 2>/dev/null; do
    /bin/sleep 0.1
    FL_TRY=$((FL_TRY + 1))
  done
  kill -KILL "-$FL_GROUP" 2>/dev/null || true
}

rm -f "$RC_FILE" "$PGID_FILE" "$SETUP_MARK" "$SETUP_DONE"
# A supervisor can report the actual cause independently of the exit code.
# An older supervisor leaves this empty.
(umask 077; set -C; : > "$PGID_FILE.outcome") 2>/dev/null || true
(
  # The project's variables stay in this subshell. They can have the same names as the
  # variables above, and cleanup deletes the paths that those hold.
  set -- "$TIMEOUT_S" "$PGID_FILE" @@q_cmd@@ "$RC_FILE" "$STOP_MARK"
@@env_block@@
  fl_supervise "$1" "$2" "$3"
  # Record the exit code first. `fleet kill` can end this subshell at any moment, and a job
  # without a recorded code would get the code of the log pipe.
  fl_record_rc "$?" "$4" "$5"
  fl_stop_rest "$2"
) 2>&1 | (umask 077; tee "$LOG_FILE")

fl_read_rc
FINAL_RC="${FINAL_RC:-1}"
if [ "$TIMEOUT_S" -gt 0 ] && [ "$FINAL_RC" = "124" ] && command -v docker >/dev/null 2>&1; then
  DCIDS="$(docker ps -q --filter "label=fleet.job=$JOB_ID" 2>/dev/null || true)"
  if [ -n "$DCIDS" ]; then
    docker rm -f $DCIDS >/dev/null 2>&1 || true
  fi
fi
exit "$FINAL_RC"
