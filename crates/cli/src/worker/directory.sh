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
