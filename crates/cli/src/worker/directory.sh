set -eu
regular() { [ -f "$1" ] && [ ! -L "$1" ]; }
directory() { [ -d "$1" ] && [ ! -L "$1" ]; }
case "$RDIR" in
  "~/"*) RDIR="$HOME/${RDIR#"~/"}" ;;
  /*) ;;
  *) RDIR="$HOME/$RDIR" ;;
esac
p="$RDIR"
while [ -n "$p" ] && [ "$p" != "/" ]; do
  [ ! -L "$p" ] || { echo "Refusing linked directory" >&2; exit 2; }
  p="${p%/*}"
done
if [ "$RDIR" = "$HOME" ] || [ "$RDIR" = "$HOME/fleet-work" ]; then
  echo "Refusing broad directory" >&2
  exit 2
fi
if [ -d "$RDIR" ]; then
  echo EXISTS
  [ "$ISOLATED" != 1 ] || { echo "Directory already exists" >&2; exit 2; }
elif [ "$DRY" = 0 ]; then
  if [ "$ISOLATED" = 1 ]; then
    mkdir -p "${RDIR%/*}"
    mkdir "$RDIR"
  else
    mkdir -p "$RDIR"
  fi
fi
if [ "$CACHE" = 1 ] && [ "$DRY" = 0 ]; then
  mkdir -p "$HOME/fleet-cache/bundle" "$HOME/fleet-cache/npm" "$HOME/fleet-cache/uv"
fi
printf 'FLEET_RDIR=%s\n' "$RDIR"
if [ -n "$MKEY" ]; then
  index="$HOME/.local/state/fleet/sync/$MKEY.list"
  if regular "$index"; then
    if digest=$(sha256sum 2>/dev/null < "$index" || shasum -a 256 2>/dev/null < "$index"); then
      printf 'FLEET_INDEX=%s\n' "${digest%% *}"
    fi
  fi
fi
if [ -n "${BKEY:-}" ]; then
  case "$BKEY" in
    base-*[!0-9a-f]*) BKEY="" ;;
    base-?*) ;;
    *) BKEY="" ;;
  esac
fi
case "${BCOMMIT:-}" in
  *[!0-9a-f]*|"") BCOMMIT="" ;;
esac
case "${BMAX_OMITS:-}" in
  *[!0-9]*|"") BMAX_OMITS="" ;;
esac
bapplied=0
if [ -n "${BKEY:-}" ]; then
  bases="$HOME/.local/state/fleet/sync/bases"
  bmeta="$bases/$BKEY.meta"
  broot="$bases/$BKEY"
  if [ ! -L "$HOME/.local/state/fleet" ] \
     && [ ! -L "$HOME/.local/state/fleet/sync" ] \
     && [ ! -L "$bases" ] \
     && regular "$bmeta" && directory "$broot"; then
    bdir=""
    bcommit=""
    bomits=""
    bomit_count=0
    bvalid_omits=1
    TAB="$(printf '\t')"
    CR="$(printf '\r')"
    set --
    while IFS= read -r line; do
      case "$line" in
        DIR=*) bdir="${line#DIR=}" ;;
        COMMIT=*) bcommit="${line#COMMIT=}" ;;
        OMIT=*)
          omit="${line#OMIT=}"
          case "$omit" in
            ""|/*|.|./*|*/.|*/./*|..|../*|*/..|*/../*|*"$TAB"*|*"$CR"*) bvalid_omits=0 ;;
          esac
          bomits="${bomits}FLEET_BASE_OMIT=${omit}
"
          bomit_count=$((bomit_count + 1))
          if [ "$bomit_count" -le 16 ]; then set -- "$@" "$omit"; fi
          ;;
      esac
    done < "$bmeta"
    case "$bdir" in
      g-*[!A-Za-z0-9._-]*) bdir="" ;;
      g-?*) ;;
      *) bdir="" ;;
    esac
    if [ -n "$bdir" ] && [ -n "$bcommit" ] && directory "$broot/$bdir"; then
      if [ "$ISOLATED" = 1 ] && [ "$DRY" = 0 ] \
         && [ -n "$BCOMMIT" ] && [ -n "$BMAX_OMITS" ] \
         && [ "$bvalid_omits" = 1 ] \
         && [ "$bcommit" = "$BCOMMIT" ] \
         && [ "$bomit_count" -le "$BMAX_OMITS" ]; then
        fix="$broot/.restored-$bdir"
        restore=no
        if [ "${BCLEAN:-0}" = 1 ] && [ "$bomit_count" -gt 0 ] && [ "$#" = "$bomit_count" ] \
           && command -v git >/dev/null && command -v cmp >/dev/null \
           && command -v stat >/dev/null && [ ! -L "$fix" ]; then
          if [ ! -e "$fix" ]; then
            if oid=$(git hash-object --no-filters -- "$bmeta" 2>/dev/null) && [ "${#oid}" = "${#bcommit}" ]; then
              restore=offer
            fi
          elif directory "$fix" && regular "$fix/dirs" && regular "$fix/ready" && cmp -s "$fix/ready" "$bmeta"; then
            restore=use
          fi
        fi
        if (
          src="$broot/$bdir"
          directory "$RDIR" && directory "$src" || exit 1
          tmp="$RDIR.base.$$"
          mkdir "$tmp" || exit 1
          cleanup() {
            rm -rf -- "$tmp" || { find "$tmp" -type d -exec chflags 0 {} \; -exec chmod 700 {} \;; rm -rf -- "$tmp"; } || true
          } 2>/dev/null
          trap cleanup EXIT
          trap 'cleanup; trap - EXIT; exit 1' HUP INT TERM
          case "$(uname -s)" in
            Darwin)
              mode() { stat -f %Lp "$1"; }
              agent="$HOME/.local/share/fleet/agent/fleet-agent"
              if ! "$agent" clone-tree "$src" "$tmp" </dev/null >/dev/null 2>&1; then
                cleanup
                mkdir "$tmp" || { trap - EXIT; exit 1; }
                cp -cRPp "$src/." "$tmp/" 2>/dev/null || cp -RPp "$src/." "$tmp/" || exit 1
              fi ;;
            *)
              mode() { stat -c %a "$1"; }
              cp -a --reflink=auto "$src/." "$tmp/" 2>/dev/null || cp -a "$src/." "$tmp/" || exit 1 ;;
          esac
          check_parents() {
            p="$1"
            while [ "$p" != "$tmp" ]; do
              p="${p%/*}"
              [ ! -L "$p" ] || exit 1
            done
          }
          if [ "$restore" != no ]; then
            if [ "$restore" = use ]; then exec 3< "$fix/dirs"; fi
            n=0
            modes=""
            for rel in "$@"; do
              dst="$tmp/$rel"
              [ ! -e "$dst" ] && [ ! -L "$dst" ] || exit 1
              check_parents "$dst"
              parent="${dst%/*}"
              while [ "$parent" != "$tmp" ]; do
                [ -d "$parent" ] || { restore=no; break 2; }
                if [ "$restore" = use ]; then
                  read -r want <&3 || exit 1
                  perm=$(mode "$parent") || exit 1
                  case "$perm:$want" in
                    7??:7[0-7][0-7])
                      if [ "$want" != "$perm" ] && [ "$((0$want & 0$perm))" = "$((0$want))" ]; then
                        chmod "$want" "$parent" || exit 1
                        perm=$(mode "$parent") || exit 1
                      fi ;;
                  esac
                  modes="$modes$perm/"
                fi
                parent="${parent%/*}"
              done
              [ "$restore" = use ] || continue
              n=$((n + 1))
              file="$fix/$n"
              regular "$file" || exit 1
              cp -Pp "$file" "$dst" || exit 1
              regular "$dst" || exit 1
              perm=$(mode "$dst") || exit 1
              modes="$modes$perm:"
              shift
              set -- "$@" "$dst"
            done
          fi
          if [ "$restore" = offer ]; then
            printf 'FLEET_BASE_CAN_RESTORE=1\n'
          elif [ "$restore" = use ]; then
            ids=$(git hash-object --no-filters -- "$@") || exit 1
            set -- $ids
            printf 'FLEET_BASE_RESTORED=%s %s\n' "$modes" "$*"
          fi
          directory "$src" && regular "$bmeta" || exit 1
          IFS= read -r current < "$bmeta" || exit 1
          [ "$current" = "DIR=$bdir" ] || exit 1
          while IFS= read -r rel; do
            [ -n "$rel" ] || continue
            case "$rel" in
              /*|.|./*|*/.|*/./*|..|../*|*/..|*/../*) exit 1 ;;
            esac
            check_parents "$tmp/$rel"
            rm -rf -- "$tmp/$rel" || exit 1
            dir="${tmp}/${rel}"
            dir="${dir%/*}"
            while [ "$dir" != "$tmp" ] && [ -n "$dir" ]; do
              rmdir "$dir" 2>/dev/null || break
              dir="${dir%/*}"
            done
          done
          rmdir "$RDIR" || exit 1
          mv "$tmp" "$RDIR" || exit 1
          touch "$RDIR" 2>/dev/null || true
          touch "$bmeta" 2>/dev/null || true
        ); then
          bapplied=1
          printf 'FLEET_BASE_DIR=%s\nFLEET_BASE_COMMIT=%s\n' "$bdir" "$bcommit"
          if [ -n "$bomits" ]; then
            printf '%s' "$bomits"
          fi
          printf 'FLEET_BASE_APPLIED=1\n'
        else
          [ -d "$RDIR" ] || mkdir "$RDIR"
        fi
      else
        printf 'FLEET_BASE_DIR=%s\nFLEET_BASE_COMMIT=%s\n' "$bdir" "$bcommit"
        if [ -n "$bomits" ]; then
          printf '%s' "$bomits"
        fi
      fi
    fi
  fi
fi
if [ -n "$BCOMMIT" ] && [ "$bapplied" = 0 ]; then
  cat >/dev/null
fi
