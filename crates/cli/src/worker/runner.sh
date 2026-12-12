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
mkdir -p "$JDIR" "$LDIR" "$RES_DIR" "$OUT_DIR"
chmod 700 "$STATE" "$JDIR" "$LDIR" "$RES_DIR" "$OUT_DIR" 2>/dev/null || true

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
EXCL_REQ=@@excl_flag@@
FORCE=@@force_flag@@
TIMEOUT_S=@@limit_s@@
WORK_DIR=@@q_work@@
case "$WORK_DIR" in
  "~") WORK_DIR="$HOME" ;;
  "~/"*) WORK_DIR="$HOME/${WORK_DIR#"~/"}" ;;
esac
RM_WORK=@@rm_flag@@
START_TS="$(date +%s)"
BASE_META=@@q_meta@@
PREFIX="$(printf '%s' "$BASE_META" | sed 's/}$//')"
LOCK_OWNED=0
CLEANED=0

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
    if [ -n "$LPID" ] && kill -0 "$LPID" 2>/dev/null; then
      echo "FLEET_LOCKED: host has active exclusive lock (pid=$LPID)" >&2
      rm -f "$START_MARKER" "$CLAIM" "$RUNNER_FILE" 2>/dev/null || true
      exit 75
    elif [ -n "$LPTS" ] && [ $((NOW_CHK - LPTS)) -lt 30 ]; then
      echo "FLEET_LOCKED: host has pending exclusive lock" >&2
      rm -f "$START_MARKER" "$CLAIM" "$RUNNER_FILE" 2>/dev/null || true
      exit 75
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
      if [ -n "$OPID" ] && kill -0 "$OPID" 2>/dev/null; then
        echo "FLEET_BUSY: job $(basename "$f" .json) (pid=$OPID) is active" >&2
        rm -f "$START_MARKER" "$CLAIM" "$RUNNER_FILE" 2>/dev/null || true
        exit 75
      else
        rm -f "$f" "${f%.json}.pgid" 2>/dev/null || true
      fi
    done
  fi
  if ! mkdir "$EXCL" 2>/dev/null; then
    if [ "$FORCE" != "1" ]; then
      echo "FLEET_LOCKED: could not acquire exclusive lock" >&2
      rm -f "$START_MARKER" "$CLAIM" "$RUNNER_FILE" 2>/dev/null || true
      exit 75
    fi
  fi
  printf '%s' "$$" > "$EXCL/pid"
  printf '%s' "$JOB_ID" > "$EXCL/job_id"
  printf '%s' "$BASE_META" > "$EXCL/meta"
  rm -f "$EXCL/pending_ts" 2>/dev/null || true
  LOCK_OWNED=1
fi

printf '%s,"pid":%s,"started_at":%s,"log":"%s","out_dir":"%s"}\n' "$PREFIX" "$$" "$START_TS" "$LOG_FILE" "$OUT_DIR" > "$JOB_FILE"
chmod 600 "$JOB_FILE" 2>/dev/null || true
rm -f "$START_MARKER" "$CLAIM" 2>/dev/null || true

cleanup() {
  SIG_RC=$?
  [ "$CLEANED" = "1" ] && return
  CLEANED=1
  if [ ! -f "$RC_FILE" ]; then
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
  FINAL_RC="$SIG_RC"
  if [ -f "$RC_FILE" ]; then
    FINAL_RC="$(cat "$RC_FILE" 2>/dev/null || echo "$SIG_RC")"
    rm -f "$RC_FILE" 2>/dev/null || true
  fi
  FAILED_STAGE=""
  STAGE_JSON=""
  if [ -f "$SETUP_MARK" ]; then
    FAILED_STAGE="setup"
    STAGE_JSON=',"failed_stage":"setup"'
    rm -f "$SETUP_MARK" 2>/dev/null || true
  fi
  END_TS="$(date +%s)"
  DUR=$((END_TS - START_TS))
  RES_WRITTEN=0
  if command -v python3 >/dev/null 2>&1; then
    if python3 - "$RES_FILE" "$OUT_DIR" "$BASE_META" "$$" "$START_TS" "$END_TS" "$DUR" "$FINAL_RC" "$LOG_FILE" "$FAILED_STAGE" <<'__FLEET_RES_PY__'
import hashlib, json, os, sys
res_file, out_dir, base_meta, pid_s, start_s, end_s, dur_s, rc_s, log_file, failed_stage = sys.argv[1:11]
meta = json.loads(base_meta)
if failed_stage:
    meta["failed_stage"] = failed_stage
artifacts = []
if os.path.isdir(out_dir):
    for root, dirnames, filenames in os.walk(out_dir, followlinks=False):
        dirnames[:] = sorted(d for d in dirnames if not os.path.islink(os.path.join(root, d)))
        for fn in sorted(filenames):
            full = os.path.join(root, fn)
            if os.path.islink(full) or not os.path.isfile(full):
                continue
            rel = os.path.relpath(full, out_dir).replace(os.sep, "/")
            h = hashlib.sha256()
            size = 0
            with open(full, "rb") as fp:
                while True:
                    chunk = fp.read(65536)
                    if not chunk:
                        break
                    h.update(chunk)
                    size += len(chunk)
            artifacts.append({"path": rel, "size": size, "sha256": h.hexdigest()})
meta.update({
    "schema_version": 1,
    "pid": int(pid_s),
    "started_at": int(start_s),
    "finished_at": int(end_s),
    "duration_s": int(dur_s),
    "exit_code": int(rc_s),
    "log": log_file,
    "out_dir": out_dir,
    "result": res_file,
    "artifacts": artifacts,
})
tmp_file = res_file + ".tmp." + str(os.getpid())
with open(tmp_file, "w", encoding="utf-8") as f:
    print(json.dumps(meta, ensure_ascii=False, separators=(",", ":")), file=f)
os.chmod(tmp_file, 0o600)
os.replace(tmp_file, res_file)
__FLEET_RES_PY__
    then
      RES_WRITTEN=1
    fi
  fi
  if [ "$RES_WRITTEN" != "1" ]; then
    RES_TMP="$RES_FILE.tmp.$$"
    printf '%s%s,"schema_version":1,"pid":%s,"started_at":%s,"finished_at":%s,"duration_s":%s,"exit_code":%s,"log":"%s","out_dir":"%s","result":"%s","artifacts":[]}\n'       "$PREFIX" "$STAGE_JSON" "$$" "$START_TS" "$END_TS" "$DUR" "$FINAL_RC" "$LOG_FILE" "$OUT_DIR" "$RES_FILE" > "$RES_TMP"
    chmod 600 "$RES_TMP" 2>/dev/null || true
    mv -f "$RES_TMP" "$RES_FILE" 2>/dev/null || true
  fi
  printf '%s%s,"pid":%s,"started_at":%s,"finished_at":%s,"duration_s":%s,"exit_code":%s,"log":"%s","out_dir":"%s","result":"%s"}\n'     "$PREFIX" "$STAGE_JSON" "$$" "$START_TS" "$END_TS" "$DUR" "$FINAL_RC" "$LOG_FILE" "$OUT_DIR" "$RES_FILE" >> "$HIST"
  rm -f "$JOB_FILE" "$PGID_FILE" "$START_MARKER" "$RUNNER_FILE" 2>/dev/null || true
  if [ "$EXCL_REQ" = "1" ] && [ -d "$EXCL" ]; then
    LPID="$(cat "$EXCL/pid" 2>/dev/null || true)"
    LJOB="$(cat "$EXCL/job_id" 2>/dev/null || true)"
    if [ "$LJOB" = "$JOB_ID" ]; then
      rm -rf "$EXCL" 2>/dev/null || true
    fi
  fi
  if [ "$RM_WORK" = "1" ] && [ "$FINAL_RC" = "0" ]; then
    # One-off copy of a successful job: remove it. Only a direct child of ~/fleet-work qualifies.
    WNAME="${WORK_DIR#"$HOME/fleet-work/"}"
    case "$WNAME" in
      ""|"$WORK_DIR"|*/*|.|..) ;;
      *)
        cd "$HOME" 2>/dev/null || true
        rm -rf -- "$WORK_DIR" 2>/dev/null || true
        ;;
    esac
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
  cd "$TARGET_CWD" || { echo "FLEET_ERROR: cannot cd to $TARGET_CWD" >&2; exit 2; }
fi

if [ -n "$WORK_DIR" ]; then
  export FLEET_WORK_DIR="$WORK_DIR"
fi
@@env_block@@

rm -f "$RC_FILE" "$PGID_FILE" "$SETUP_MARK"
(
  if command -v python3 >/dev/null 2>&1; then
    python3 -c '
import os, signal, subprocess, sys
pgid_file, cmd, limit = sys.argv[1], sys.argv[2], int(sys.argv[3] or 0)
def _default_signals():
    # The detached runner ignores HUP/INT/QUIT; the job itself must see them as usual.
    for s in (signal.SIGHUP, signal.SIGINT, signal.SIGQUIT):
        signal.signal(s, signal.SIG_DFL)
proc = subprocess.Popen(["/bin/sh", "-c", cmd], start_new_session=True, preexec_fn=_default_signals)
with open(pgid_file, "w") as f:
    f.write(str(proc.pid))
def _fwd(signum, _frame):
    try:
        os.killpg(proc.pid, signum)
    except ProcessLookupError:
        pass
signal.signal(signal.SIGTERM, _fwd)
signal.signal(signal.SIGINT, _fwd)
try:
    rc = proc.wait(timeout=limit if limit > 0 else None)
except subprocess.TimeoutExpired:
    sys.stderr.write("[fleet] timeout: the job ran longer than %d s and was stopped\n" % limit)
    sys.stderr.flush()
    for sig, grace in ((signal.SIGTERM, 10), (signal.SIGKILL, 5)):
        try:
            os.killpg(proc.pid, sig)
        except OSError:
            break
        try:
            proc.wait(timeout=grace)
            break
        except subprocess.TimeoutExpired:
            pass
    try:
        os.killpg(proc.pid, signal.SIGKILL)
    except OSError:
        pass
    sys.exit(124)
sys.exit(128 - rc if rc < 0 else rc)
' "$PGID_FILE" @@q_cmd@@ "$TIMEOUT_S"
  else
    sh -c @@q_cmd@@
  fi
  printf '%s' "$?" > "$RC_FILE"
) 2>&1 | (umask 077; tee "$LOG_FILE")

FINAL_RC="$(cat "$RC_FILE" 2>/dev/null || echo 1)"
if [ "$TIMEOUT_S" -gt 0 ] && [ "$FINAL_RC" = "124" ] && command -v docker >/dev/null 2>&1; then
  DCIDS="$(docker ps -q --filter "label=fleet.job=$JOB_ID" 2>/dev/null || true)"
  if [ -n "$DCIDS" ]; then
    docker rm -f $DCIDS >/dev/null 2>&1 || true
  fi
fi
exit "$FINAL_RC"
