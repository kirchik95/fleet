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
case "$BCOMMIT" in
  *[!0-9a-f]*|"") exit 2 ;;
esac
BASES="$HOME/.local/state/fleet/sync/bases"
for p in "$HOME/.local/state/fleet" "$HOME/.local/state/fleet/sync" "$BASES" "$BASES/$BKEY" "$RDIR"; do
  [ ! -L "$p" ] || exit 2
done
[ -d "$RDIR" ] || exit 2
mkdir -p "$BASES/$BKEY"
chmod 700 "$HOME/.local/state/fleet/sync" "$BASES" 2>/dev/null || true
TMP="$BASES/$BKEY/.$BGEN.tmp.$$"
META="$BASES/$BKEY/.$BGEN.meta.$$"
# `own` is set while the name in TMP belongs to this script. Clear it before the name becomes free:
# a signal can come at any time, and then another process can own the name.
mkdir "$TMP"; own=1
# A clone can contain closed and protected directories. Open only directories: a file can have a
# second name outside.
cleanup() {
  [ "$own" ] || return 0; own=
  rm -rf -- "$TMP" || { find "$TMP" -type d -exec chflags 0 {} \; -exec chmod 700 {} \;; rm -rf -- "$TMP"; } || true
} 2>/dev/null
trap 'cleanup; rm -f -- "$META" || true' EXIT
case "$(uname -s)" in
  Darwin)
    # The agent can be missing, too old or refuse this tree. It can leave a part of a copy, and
    # `cp` must not add to it.
    "$HOME/.local/share/fleet/agent/fleet-agent" clone-tree "$RDIR" "$TMP" </dev/null >/dev/null 2>&1 || {
      cleanup
      mkdir "$TMP" || exit 1; own=1
      cp -cRPp "$RDIR/." "$TMP/" 2>/dev/null || cp -RPp "$RDIR/." "$TMP/"
    } ;;
  *) cp -a --reflink=auto "$RDIR/." "$TMP/" 2>/dev/null || cp -a "$RDIR/." "$TMP/" ;;
esac
printf 'DIR=%s\nCOMMIT=%s\n' "$BGEN" "$BCOMMIT" > "$META"
TAB="$(printf '\t')"
complete=0
while IFS= read -r line; do
  if [ "$line" = / ]; then complete=1; break; fi
  kind="${line%%"$TAB"*}"
  rel="${line#*"$TAB"}"
  case "$rel" in
    ""|/*|.|./*|*/.|*/./*|..|../*|*/..|*/../*) exit 2 ;;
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
  if [ "$kind" = "O" ]; then
    printf 'OMIT=%s\n' "$rel" >> "$META"
  fi
done
# After a lost connection the list is cut. The base would keep the rest of the local files.
[ "$complete" = 1 ] || exit 1
own=
mv "$TMP" "$BASES/$BKEY/$BGEN"
mv -f "$META" "$BASES/$BKEY.meta"
find "$BASES/$BKEY" -mindepth 1 -maxdepth 1 ! -type l \( -type d -name 'g-*' ! -name "$BGEN" -mmin +5 \
  -o -type d -name '.restored-g-*' ! -name ".restored-$BGEN" -mmin +5 \
  -o -name '.*.tmp.*' -mmin +10 -o ! -type d -name '.*.meta.*' -mmin +10 \) -exec rm -rf -- {} + 2>/dev/null || true
