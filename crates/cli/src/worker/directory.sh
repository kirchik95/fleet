set -eu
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
  if [ -f "$index" ] && [ ! -L "$index" ]; then
    # Older workers without a hash utility still use the full prune pass.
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
if [ -n "${BKEY:-}" ]; then
  bases="$HOME/.local/state/fleet/sync/bases"
  bmeta="$bases/$BKEY.meta"
  broot="$bases/$BKEY"
  if [ ! -L "$HOME/.local/state/fleet" ] \
     && [ ! -L "$HOME/.local/state/fleet/sync" ] \
     && [ ! -L "$bases" ] \
     && [ -f "$bmeta" ] && [ ! -L "$bmeta" ] \
     && [ -d "$broot" ] && [ ! -L "$broot" ]; then
    bdir=""
    bcommit=""
    bomits=""
    while IFS= read -r line; do
      case "$line" in
        DIR=*) bdir="${line#DIR=}" ;;
        COMMIT=*) bcommit="${line#COMMIT=}" ;;
        OMIT=*) bomits="${bomits}FLEET_BASE_OMIT=${line#OMIT=}
" ;;
      esac
    done < "$bmeta"
    case "$bdir" in
      g-*[!A-Za-z0-9._-]*) bdir="" ;;
      g-?*) ;;
      *) bdir="" ;;
    esac
    if [ -n "$bdir" ] && [ -n "$bcommit" ] && [ -d "$broot/$bdir" ] && [ ! -L "$broot/$bdir" ]; then
      printf 'FLEET_BASE_DIR=%s\nFLEET_BASE_COMMIT=%s\n' "$bdir" "$bcommit"
      if [ -n "$bomits" ]; then
        printf '%s' "$bomits"
      fi
    fi
  fi
fi
