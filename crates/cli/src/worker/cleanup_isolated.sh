set -eu
case "$RDIR" in
  "~/"*) RDIR="$HOME/${RDIR#"~/"}" ;;
  /*) ;;
  *) RDIR="$HOME/$RDIR" ;;
esac
WORK="$HOME/fleet-work"
[ ! -L "$WORK" ] || exit 0
[ "${RDIR%/*}" = "$WORK" ] || exit 0
case "${RDIR##*/}" in
  *-[0-9][0-9][0-9][0-9][0-9][0-9]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]) ;;
  *) exit 0 ;;
esac
[ -d "$RDIR" ] && [ ! -L "$RDIR" ] || exit 0
rm -rf -- "$RDIR" 2>/dev/null || true
