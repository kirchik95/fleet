export PATH="/opt/homebrew/bin:/usr/local/bin:$HOME/.local/bin:$PATH"
echo "===META==="
OS="$(uname -s)"
NOW="$(date +%s)"
echo "NOW=$NOW"
case "${CARGO_HINT:-}" in 0|1) echo "CARGO_CACHE=$CARGO_HINT" ;; esac
PROCS_RAW="$(LC_ALL=C ps -eo pid=,pcpu=,pmem=,etime=,comm=,args= 2>/dev/null || true)"
if [ -n "$PROCS_RAW" ]; then
  echo "CPU_SUM=$(printf '%s\n' "$PROCS_RAW" | awk '{s+=$2} END {printf "%.1f", s+0}')"
else
  echo "CPU_SUM=0.0"
fi
if [ "$OS" = "Linux" ]; then
  echo "CORES=$(nproc)"
  echo "LOAD=$(cut -d' ' -f1-3 /proc/loadavg)"
  awk '/^MemTotal:|^MemAvailable:/ {print $1, $2}' /proc/meminfo
  df -kP / | tail -n 1 | awk '{print "DISK=" $2 " " $3 " " $4 " " $5}'
else
  echo "CORES=$(sysctl -n hw.ncpu)"
  echo "LOAD=$(sysctl -n vm.loadavg | tr -d '{}')"
  echo "MEMTOTAL=$(sysctl -n hw.memsize)"
  vm_stat
  if [ -d /System/Volumes/Data ]; then
    df -kP /System/Volumes/Data | tail -n 1 | awk '{print "DISK=" $2 " " $3 " " $4 " " $5}'
  else
    df -kP / | tail -n 1 | awk '{print "DISK=" $2 " " $3 " " $4 " " $5}'
  fi
fi
if [ -n "${AFF_DIR:-}" ]; then
  case "$AFF_DIR" in "~/"*) AFF_DIR="$HOME/${AFF_DIR#"~/"}" ;; esac
  if [ -d "$AFF_DIR" ]; then echo "AFFINITY=1"; fi
fi
# A set holds the image stamps for one CPU architecture. Report a set that is complete here.
if [ -n "${IMG_SETS:-}" ]; then
  IMG_DIR="$HOME/.local/state/fleet/images"
  IMG_REST="$IMG_SETS|"
  IMG_READY=0
  while [ -n "$IMG_REST" ]; do
    IMG_SET="${IMG_REST%%|*}"
    IMG_REST="${IMG_REST#*|}"
    IMG_OK=1
    for IMG_STAMP in $IMG_SET; do
      [ -f "$IMG_DIR/$IMG_STAMP" ] || IMG_OK=0
    done
    if [ -n "$IMG_SET" ] && [ "$IMG_OK" = 1 ]; then echo "IMAGES=1"; IMG_READY=1; break; fi
  done
  # Keep the picker's IMAGES signal above. For forecasts, a missing path is
  # evidence only when we could search its parent. Check links before -e.
  fl_image_cache_known() {
    [ ! -L "$HOME" ] && [ -d "$HOME" ] && [ -x "$HOME" ] || return 1
    for IMG_PATH in "$HOME/.local" "$HOME/.local/state" "$HOME/.local/state/fleet" "$IMG_DIR"; do
      [ ! -L "$IMG_PATH" ] || return 1
      [ -e "$IMG_PATH" ] || return 0
      [ -d "$IMG_PATH" ] && [ -x "$IMG_PATH" ] || return 1
    done
  }
  if fl_image_cache_known; then
    echo "IMAGE_CACHE=$IMG_READY"
  fi
fi

echo "===JOBS==="
JDIR="$HOME/.local/state/fleet/jobs"
LDIR="$HOME/.local/state/fleet/exclusive.lock"
PROBE_NOW="${NOW:-$(date +%s)}"
# A runner can end without its cleanup while its command still runs. The supervisor of the
# command has the path of the job's .pgid file in its arguments. Only a job with a dead
# runner needs this search.
fl_job_alive() {
  if [ -n "$1" ] && kill -0 "$1" 2>/dev/null; then return 0; fi
  case "$2" in ""|*[!A-Za-z0-9._-]*) return 1 ;; esac
  pgrep -f "/jobs/$2[.]pgid" >/dev/null 2>&1
}
if [ -d "$LDIR" ]; then
  LPID="$(cat "$LDIR/pid" 2>/dev/null || true)"
  LPTS="$(cat "$LDIR/pending_ts" 2>/dev/null || true)"
  if fl_job_alive "$LPID" "$(cat "$LDIR/job_id" 2>/dev/null || true)"; then
    echo "EXCL_LOCK=$(cat "$LDIR/meta" 2>/dev/null || echo "$LPID")"
  elif [ -n "$LPTS" ] && [ $((PROBE_NOW - LPTS)) -lt 30 ]; then
    echo "EXCL_LOCK=$(cat "$LDIR/meta" 2>/dev/null || echo '{"pending":true}')"
  fi
fi
START_CNT=0
if [ -d "$JDIR" ]; then
  for sf in "$JDIR"/*.starting; do
    [ -f "$sf" ] || continue
    BASE_SF="${sf%.starting}"
    [ -f "${BASE_SF}.json" ] && continue
    STS="$(cat "$sf" 2>/dev/null || echo 0)"
    if [ $((PROBE_NOW - STS)) -lt 30 ]; then
      START_CNT=$((START_CNT + 1))
    fi
  done
  for f in "$JDIR"/*.json; do
    [ -f "$f" ] || continue
    # A worker may release the slot at any point. Keep the PID and job body from one read.
    JOB_JSON="$(tr -d '\n' 2>/dev/null < "$f")" || continue
    JPID="$(printf '%s\n' "$JOB_JSON" | sed -n 's/.*"pid"[[:space:]]*:[[:space:]]*\([0-9][0-9]*\).*/\1/p')"
    JNAME="${f##*/}"
    if fl_job_alive "$JPID" "${JNAME%.json}"; then
      printf 'JOB=%s\n' "$JOB_JSON"
    fi
  done
fi
echo "STARTING_COUNT=$START_CNT"

echo "===HIST==="
if [ "${HIST_N:-0}" -gt 0 ]; then
  tail -n "$HIST_N" "$HOME/.local/state/fleet/history.jsonl" 2>/dev/null || true
fi

echo "===DOCKER==="
if [ "${SKIP_DOCKER:-0}" != "1" ] && command -v docker >/dev/null 2>&1; then
  docker ps --format '{{.Names}}|{{.Status}}|{{.RunningFor}}|{{.Image}}|{{.ID}}' --no-trunc 2>/dev/null || true
fi

echo "===PROCS==="
if [ -n "$PROCS_RAW" ]; then
  printf '%s\n' "$PROCS_RAW" | sort -k2 -nr | head -n 35
fi
