set -eu
case "$BKEY" in
  base-*[!0-9a-f]*) exit 2 ;;
  base-?*) ;;
  *) exit 2 ;;
esac
case "$BGEN" in
  g-*[!A-Za-z0-9._-]*) exit 2 ;;
  g-?*) ;;
  *) exit 2 ;;
esac
BASES="$HOME/.local/state/fleet/sync/bases"
SRC="$BASES/$BKEY/$BGEN"
for p in "$HOME/.local/state/fleet" "$HOME/.local/state/fleet/sync" "$BASES" "$BASES/$BKEY" "$SRC" "$RDIR"; do
  [ ! -L "$p" ] || exit 2
done
[ -d "$SRC" ] && [ -d "$RDIR" ] || exit 2
TMP="$RDIR.base.$$"
mkdir "$TMP"
# A clone can contain closed and protected directories. Open only directories: a file can have a
# second name outside.
cleanup() {
  rm -rf -- "$TMP" || { find "$TMP" -type d -exec chflags 0 {} \; -exec chmod 700 {} \;; rm -rf -- "$TMP"; } || true
} 2>/dev/null
trap cleanup EXIT
case "$(uname -s)" in
  Darwin)
    agent="$HOME/.local/share/fleet/agent/fleet-agent"
    # The agent can be missing, too old or refuse this tree. It can leave a part of a copy, and
    # `cp` must not add to it. If another process takes the name now, keep its directory.
    if ! "$agent" clone-tree "$SRC" "$TMP" </dev/null >/dev/null 2>&1; then
      cleanup
      mkdir "$TMP" || { trap - EXIT; exit 1; }
      cp -cRPp "$SRC/." "$TMP/" 2>/dev/null || cp -RPp "$SRC/." "$TMP/"
    fi ;;
  *) cp -a --reflink=auto "$SRC/." "$TMP/" 2>/dev/null || cp -a "$SRC/." "$TMP/" ;;
esac
# Cleanup can retire this generation while cp is walking it.
[ -d "$SRC" ] || exit 2
IFS= read -r current < "$BASES/$BKEY.meta" || exit 2
[ "$current" = "DIR=$BGEN" ] || exit 2
while IFS= read -r rel; do
  [ -n "$rel" ] || continue
  case "$rel" in
    /*|.|./*|*/.|*/./*|..|../*|*/..|*/../*) exit 2 ;;
  esac
  parent="$TMP/$rel"
  while [ "$parent" != "$TMP" ]; do
    parent="${parent%/*}"
    [ ! -L "$parent" ] || exit 2
  done
  rm -rf -- "$TMP/$rel"
  dir="${TMP}/${rel}"
  dir="${dir%/*}"
  while [ "$dir" != "$TMP" ] && [ -n "$dir" ]; do
    rmdir "$dir" 2>/dev/null || break
    dir="${dir%/*}"
  done
done
rmdir "$RDIR"
mv "$TMP" "$RDIR"
# The copy took the time of the base. `fleet gc` needs the age of the copy.
touch "$RDIR" 2>/dev/null || true
touch "$BASES/$BKEY.meta" 2>/dev/null || true
