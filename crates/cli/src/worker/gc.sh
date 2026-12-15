STATE="$HOME/.local/state/fleet"
WORK="$HOME/fleet-work"
for path in "$STATE" "$WORK" "$STATE/jobs" "$STATE/logs" "$STATE/out" "$STATE/results" "$STATE/history.jsonl" "$STATE/sync" "$STATE/sync/bases"; do
  [ ! -L "$path" ] || { echo "Refusing a linked directory or history" >&2; exit 2; }
done
AGE=""
if [ "$GC_DAYS" -gt 0 ]; then AGE="-mmin +$((GC_DAYS * 1440))"; fi
ACTIVE_IDS=" "
ACTIVE_CWDS=""
STARTING=0
for f in "$STATE/jobs"/*.starting; do
  [ -f "$f" ] || continue
  ACTIVE_IDS="$ACTIVE_IDS$(basename "$f" .starting) "
  STARTING=1
done
if [ -d "$STATE/jobs" ]; then
  for f in "$STATE/jobs"/*.json; do
    [ -f "$f" ] || continue
    JPID="$(sed -n 's/.*"pid"[[:space:]]*:[[:space:]]*\([0-9][0-9]*\).*/\1/p' "$f" | head -n 1)"
    if [ -n "$JPID" ] && kill -0 "$JPID" 2>/dev/null; then
      ACTIVE_IDS="$ACTIVE_IDS$(basename "$f" .json) "
      JCWD="$(sed -n 's/.*"cwd"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$f" | head -n 1)"
      case "$JCWD" in "~") JCWD="$HOME" ;; "~/"*) JCWD="$HOME/${JCWD#"~/"}" ;; esac
      ACTIVE_CWDS="$ACTIVE_CWDS
$JCWD"
    fi
  done
fi
is_active_id() { case "$ACTIVE_IDS" in *" $1 "*) return 0 ;; esac; return 1; }
is_active_dir() {
  printf '%s\n' "$ACTIVE_CWDS" | {
    while IFS= read -r c; do
      case "$c" in "$1"|"$1"/*) exit 0 ;; esac
    done
    exit 1
  }
}
gc_item() {
  [ ! -L "$2" ] || return 0
  case "$1" in
    WORK) [ "${2%/*}" = "$WORK" ] && [ -d "$2" ] || return 0 ;;
    OUT) [ "${2%/*}" = "$STATE/out" ] && [ -d "$2" ] || return 0 ;;
    LOG) [ "${2%/*}" = "$STATE/logs" ] && [ -f "$2" ] || return 0 ;;
    RESULT) [ "${2%/*}" = "$STATE/results" ] && [ -f "$2" ] || return 0 ;;
    *) return 0 ;;
  esac
  KB="$(du -sk "$2" 2>/dev/null | awk '{print $1}')"
  printf '%s\t%s\t%s\n' "$1" "${KB:-0}" "$2"
  [ "$GC_APPLY" = "1" ] || return 0
  case "$2" in
    "$STATE/logs/"?*|"$STATE/results/"?*) rm -f -- "$2" ;;
    "$STATE/out/"?*) rm -rf -- "$2" ;;
    "$WORK/"?*)
      rm -rf -- "$2" 2>/dev/null || true
      ;;
  esac
  if [ -e "$2" ]; then printf 'FAILED\t0\t%s\n' "$2"; fi
}
if [ -d "$STATE/logs" ]; then
  find "$STATE/logs" -maxdepth 1 -type f $AGE 2>/dev/null | while IFS= read -r p; do
    b="$(basename "$p")"; id="${b%.log}"; id="${id%.rc}"; id="${id%.run.sh}"
    is_active_id "$id" && continue
    gc_item LOG "$p"
  done
fi
if [ -d "$STATE/results" ]; then
  find "$STATE/results" -maxdepth 1 -type f -name '*.json' $AGE 2>/dev/null | while IFS= read -r p; do
    b="$(basename "$p")"
    is_active_id "${b%.json}" && continue
    gc_item RESULT "$p"
  done
fi
if [ -d "$STATE/out" ]; then
  find "$STATE/out" -mindepth 1 -maxdepth 1 -type d $AGE 2>/dev/null | while IFS= read -r p; do
    is_active_id "$(basename "$p")" && continue
    gc_item OUT "$p"
  done
fi
if [ -d "$WORK" ] && [ "$STARTING" = 0 ]; then
  find "$WORK" -mindepth 1 -maxdepth 1 -type d \
    -name '*-[0-9][0-9][0-9][0-9][0-9][0-9]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]' $AGE 2>/dev/null | while IFS= read -r p; do
    # Recheck the basename after reading the newline-delimited find stream.
    case "${p%/*}" in "$WORK") ;; *) continue ;; esac
    case "${p##*/}" in *-[0-9][0-9][0-9][0-9][0-9][0-9]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]) ;; *) continue ;; esac
    is_active_dir "$p" && continue
    gc_item WORK "$p"
  done
fi
if [ -d "$STATE/sync/bases" ] && [ "$STARTING" = 0 ]; then
  for bdir in "$STATE/sync/bases"/base-*; do
    [ -d "$bdir" ] && [ ! -L "$bdir" ] || continue
    case "${bdir##*/}" in base-*[!0-9a-f]*) continue ;; base-?*) ;; *) continue ;; esac
    bmeta="$bdir.meta"
    target="$bdir"
    if [ -f "$bmeta" ] && [ ! -L "$bmeta" ]; then
      target="$bmeta"
    fi
    if [ -n "$(find "$target" -maxdepth 0 $AGE 2>/dev/null)" ]; then
      KB="$(du -sk "$bdir" 2>/dev/null | awk '{print $1}')"
      printf 'BASE\t%s\t%s\n' "${KB:-0}" "$bdir"
      if [ "$GC_APPLY" = "1" ]; then
        # Invalidate readers before removing any files in the current generation.
        [ ! -L "$bmeta" ] && rm -f -- "$bmeta" 2>/dev/null || continue
        rm -rf -- "$bdir" 2>/dev/null || true
      fi
    elif [ "$GC_APPLY" = "1" ] && [ -f "$bmeta" ] && [ ! -L "$bmeta" ]; then
      cur="$(sed -n 's/^DIR=//p' "$bmeta" | head -n 1)"
      find "$bdir" -mindepth 1 -maxdepth 1 -type d -name 'g-*' -mmin +10 2>/dev/null | while IFS= read -r old; do
        [ "${old##*/}" != "$cur" ] || continue
        [ ! -L "$old" ] || continue
        rm -rf -- "$old" 2>/dev/null || true
      done
    fi
  done
fi
if [ -f "$STATE/history.jsonl" ]; then
  HL="$(wc -l < "$STATE/history.jsonl" | tr -d ' ')"
  if [ "$HL" -gt "$GC_KEEP_HIST" ]; then
    printf 'HIST\t%s\t%s\n' "$((HL - GC_KEEP_HIST))" "$STATE/history.jsonl"
    if [ "$GC_APPLY" = "1" ]; then
      tail -n "$GC_KEEP_HIST" "$STATE/history.jsonl" > "$STATE/history.jsonl.gc.$$" \
        && mv -f "$STATE/history.jsonl.gc.$$" "$STATE/history.jsonl"
    fi
  fi
fi
