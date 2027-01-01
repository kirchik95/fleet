STATE="$HOME/.local/state/fleet"
WORK="$HOME/fleet-work"
for path in "$STATE" "$WORK" "$STATE/jobs" "$STATE/logs" "$STATE/out" "$STATE/results" "$STATE/history.jsonl" "$STATE/sync" "$STATE/sync/bases" "$STATE/images"; do
  [ ! -L "$path" ] || { echo "Refusing a linked directory or history" >&2; exit 2; }
done
AGE=""
if [ "$GC_DAYS" -gt 0 ]; then AGE="-mmin +$((GC_DAYS * 1440))"; fi
# A runner can end without its cleanup while its command still runs. The supervisor of the
# command has the path of the job's .pgid file in its arguments. Only a job with a dead
# runner needs this search.
fl_job_alive() {
  if [ -n "$1" ] && kill -0 "$1" 2>/dev/null; then return 0; fi
  case "$2" in ""|*[!A-Za-z0-9._-]*) return 1 ;; esac
  pgrep -f "/jobs/$2[.]pgid" >/dev/null 2>&1
}
ACTIVE_IDS=" "
ACTIVE_CWDS=""
STARTING=0
for f in "$STATE/jobs"/*.starting; do
  [ -f "$f" ] || continue
  # A launch claims its marker within seconds. An old one is left over from a restart of
  # the worker or from a Rex tab that never ran the command.
  [ -z "$(find "$f" -maxdepth 0 -mmin +10 2>/dev/null)" ] || continue
  ACTIVE_IDS="$ACTIVE_IDS$(basename "$f" .starting) "
  STARTING=1
done
if [ -d "$STATE/jobs" ]; then
  for f in "$STATE/jobs"/*.json; do
    [ -f "$f" ] || continue
    JPID="$(sed -n 's/.*"pid"[[:space:]]*:[[:space:]]*\([0-9][0-9]*\).*/\1/p' "$f" | head -n 1)"
    JID="$(basename "$f" .json)"
    if fl_job_alive "$JPID" "$JID"; then
      ACTIVE_IDS="$ACTIVE_IDS$JID "
      # The job can start outside its copy with --cwd and still use $FLEET_WORK_DIR.
      JCWD="$(sed -n 's/.*"cwd"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$f" | head -n 1)"
      JWORK="$(sed -n 's/^WORK_DIR=//p' "$STATE/logs/$JID.run.sh" 2>/dev/null | head -n 1 | tr -d "'")"
      for JPATH in "$JCWD" "$JWORK"; do
        case "$JPATH" in "") continue ;; "~") JPATH="$HOME" ;; "~/"*) JPATH="$HOME/${JPATH#"~/"}" ;; esac
        ACTIVE_CWDS="$ACTIVE_CWDS
$JPATH"
      done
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
TAB="$(printf '\t')"
NL="
"
# Items pass from `find` as lines. Each line of a name with a line break could be the path of
# another item, so `find` leaves out such names. It compares bytes for that, because in another
# locale a name with invalid characters matches no pattern.
ODD="*$NL*"
# Arguments: type, path and the size in KB if it is known.
gc_item() {
  [ ! -L "$2" ] || return 0
  case "$1" in
    WORK) [ "${2%/*}" = "$WORK" ] && [ -d "$2" ] || return 0 ;;
    OUT) [ "${2%/*}" = "$STATE/out" ] && [ -d "$2" ] || return 0 ;;
    LOG) [ "${2%/*}" = "$STATE/logs" ] && [ -f "$2" ] || return 0 ;;
    RESULT) [ "${2%/*}" = "$STATE/results" ] && [ -f "$2" ] || return 0 ;;
    *) return 0 ;;
  esac
  KB="${3:-}"
  [ -n "$KB" ] || KB="$(du -sk "$2" 2>/dev/null | awk '{print $1}')"
  if [ "$GC_APPLY" = "1" ]; then
    case "$2" in
      "$STATE/logs/"?*|"$STATE/results/"?*) rm -f -- "$2" ;;
      "$STATE/out/"?*) rm -rf -- "$2" ;;
      "$WORK/"?*)
        rm -rf -- "$2" 2>/dev/null || true
        ;;
    esac
    # Report an item as removed only when it is gone.
    if [ -e "$2" ]; then printf 'FAILED\t0\t%s\n' "$2"; return 0; fi
  fi
  printf '%s\t%s\t%s\n' "$1" "${KB:-0}" "$2"
}
# Pass the items in $LIST to `gc_item`, which still checks each one right before its removal.
gc_items() {
  set -- $LIST
  SIZES=""
  MEASURED=""
  # One `du` measures all items, because a worker keeps thousands of small ones. It counts a
  # file with several names only once, so such a file rules it out. So does a search that
  # failed. The search prints "." at the end, and only if it could read everything.
  if [ $# -gt 1 ] && [ "$(find "$@" ! -type d -links +1 -print 2>/dev/null && echo .)" = . ] \
    && SIZES="$(du -sk "$@" 2>/dev/null)"; then
    for line in $SIZES; do
      case "${line%%"$TAB"*}" in ""|*[!0-9]*) MEASURED=""; break ;; esac
      MEASURED="$MEASURED${line#*"$TAB"}$NL"
    done
  fi
  if [ "$MEASURED" = "$LIST" ]; then
    for line in $SIZES; do gc_item "$KIND" "${line#*"$TAB"}" "${line%%"$TAB"*}"; done
  else
    # `du` can also leave out an unreadable directory or print another name for an item.
    for item; do gc_item "$KIND" "$item"; done
  fi
}
# Read the paths in directory $2 from stdin and leave out the files of active jobs.
gc_list() (
  # Split lists only at line breaks, and do not expand patterns in names.
  set -f
  IFS="$NL"
  KIND="$1"
  LIST=""
  COUNT=0
  while IFS= read -r p; do
    # `find` leaves out names with a line break. Skip any other line that is not a path of
    # an item, because `find` and `du` could take it for an option or for the whole directory.
    case "$p" in "$2"/?*) ;; *) continue ;; esac
    id="${p##*/}"
    case "$KIND" in
      LOG) id="${id%.log}"; id="${id%.rc}"; id="${id%.run.sh}" ;;
      RESULT) id="${id%.json}" ;;
    esac
    is_active_id "$id" && continue
    LIST="$LIST$p$NL"
    COUNT=$((COUNT + 1))
    [ "$COUNT" -lt 100 ] || { gc_items; LIST=""; COUNT=0; }
  done
  [ "$COUNT" = 0 ] || gc_items
)
if [ -d "$STATE/logs" ]; then
  LC_ALL=C find "$STATE/logs" -maxdepth 1 -type f ! -name "$ODD" $AGE 2>/dev/null \
    | gc_list LOG "$STATE/logs"
fi
if [ -d "$STATE/results" ]; then
  LC_ALL=C find "$STATE/results" -maxdepth 1 -type f -name '*.json' ! -name "$ODD" $AGE 2>/dev/null \
    | gc_list RESULT "$STATE/results"
fi
if [ -d "$STATE/out" ]; then
  LC_ALL=C find "$STATE/out" -mindepth 1 -maxdepth 1 -type d ! -name "$ODD" $AGE 2>/dev/null \
    | gc_list OUT "$STATE/out"
fi
if [ -d "$WORK" ] && [ "$STARTING" = 0 ]; then
  LC_ALL=C find "$WORK" -mindepth 1 -maxdepth 1 -type d ! -name "$ODD" \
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
      if [ "$GC_APPLY" = "1" ]; then
        # Invalidate readers before removing any files in the current generation.
        [ ! -L "$bmeta" ] && rm -f -- "$bmeta" 2>/dev/null && rm -rf -- "$bdir" 2>/dev/null
        if [ -e "$bdir" ]; then printf 'FAILED\t0\t%s\n' "$bdir"; continue; fi
      fi
      printf 'BASE\t%s\t%s\n' "${KB:-0}" "$bdir"
    elif [ "$GC_APPLY" = "1" ] && [ -f "$bmeta" ] && [ ! -L "$bmeta" ]; then
      cur="$(sed -n 's/^DIR=//p' "$bmeta" | head -n 1)"
      find "$bdir" -mindepth 1 -maxdepth 1 -type d -name 'g-*' ! -name "$cur" -mmin +10 -exec rm -rf -- {} + 2>/dev/null || true
      find "$bdir" -mindepth 1 -maxdepth 1 -type d -name '.restored-g-*' ! -name ".restored-$cur" -mmin +10 -exec rm -rf -- {} + 2>/dev/null || true
    fi
  done
fi
# Profile images. The stamp's age is the last use. Keep them while any job runs or starts here,
# because a job may be between its image check and `docker run`.
IMAGES="$STATE/images"
# The same search order as the job runner, so cleanup sees the Docker that jobs used.
PATH="$HOME/.local/share/mise/shims:/opt/homebrew/bin:/usr/local/bin:$HOME/.local/bin:$PATH"
if [ -d "$IMAGES" ] && [ "$STARTING" = 0 ] && [ "$ACTIVE_IDS" = " " ] && command -v docker >/dev/null 2>&1; then
  if [ "$GC_APPLY" = "1" ]; then
    find "$IMAGES" -mindepth 1 -maxdepth 1 -type d -name 'context.*' -mmin +120 -exec rm -rf -- {} + 2>/dev/null || true
  fi
  LC_ALL=C find "$IMAGES" -mindepth 1 -maxdepth 1 -type f ! -name "$ODD" $AGE 2>/dev/null | while IFS= read -r p; do
    [ ! -L "$p" ] || continue
    tag="$(head -n 1 "$p" 2>/dev/null)"
    case "$tag" in ""|*[!a-z0-9._:-]*|*:*:*) continue ;; ?*:fleet-?*) ;; *) continue ;; esac
    BYTES="$(docker image inspect --format '{{.Size}}' "$tag" 2>/dev/null)"
    case "$BYTES" in
      ""|*[!0-9]*)
        # The image is already gone. Drop its stamp.
        [ "$GC_APPLY" != "1" ] || rm -f -- "$p"
        continue ;;
    esac
    if [ "$GC_APPLY" = "1" ]; then
      # Docker refuses while a container uses the image. Keep the stamp for the next run.
      docker image rm "$tag" >/dev/null 2>&1 || continue
      rm -f -- "$p"
    fi
    printf 'IMAGE\t%s\t%s\n' "$((BYTES / 1024))" "$tag"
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
