STATE="$HOME/.local/state/fleet"
WORK="$HOME/fleet-work"
# More processes gain little time and cost much more CPU time in the file system.
cores="$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo 2)"
[ "$cores" -le 6 ] || cores=6

# The state is one long walk, so it goes first. GNU xargs starts the command even without
# a path, so the list is never empty.
paths() {
  printf '%s\0' "$STATE"
  for d in "$STATE/logs" "$STATE/out"; do
    [ -d "$d" ] && printf '%s\0' "$d"
  done
  for d in "$WORK"/*; do
    [ -e "$d" ] && printf '%s\0' "$d"
  done
}
images() {
  export PATH="/opt/homebrew/bin:/usr/local/bin:$PATH"
  docker system df --format 'docker\t{{.Type}}\t{{.Size}}\t{{.Reclaimable}}' 2>/dev/null
}

# One `du` counts a hard link once, so each path stays in one process. An unreadable
# directory is normal. Any other failure stops xargs: a part of the list has no value.
rows="$(
  images &
  paths | nice -n 5 xargs -0 -n 1 -P "$cores" \
    sh -c 'du -sk "$0" 2>/dev/null || [ $? -lt 126 ] || exit 255'
  code=$?
  wait
  exit "$code"
)" || { echo "The disk scan stopped halfway" >&2; exit 1; }

pick() {
  printf '%s\n' "$rows" | STATE="$STATE" WORK="$WORK" LC_ALL=C awk -F '\t' "$1"
}
echo "===STATE_DU==="
pick 'BEGIN { s = ENVIRON["STATE"]; n[s] = "total"; n[s "/logs"] = "logs"; n[s "/out"] = "out" }
  $2 in n { print n[$2] "\t" $1 }'
echo "===WORK_DU==="
pick 'index($2, ENVIRON["WORK"] "/") == 1' | sort -rn | head -n 10
echo "===DF==="
pick '$1 == "docker"' | cut -f 2-
