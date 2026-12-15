set -eu
case "$RDIR" in
  "~/"*) RDIR="$HOME/${RDIR#"~/"}" ;;
  /*) ;;
  *) RDIR="$HOME/$RDIR" ;;
esac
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
cleanup() { rm -rf -- "$TMP" "$META" 2>/dev/null || true; }
trap cleanup EXIT
mkdir "$TMP"
if [ -n "$(ls -A "$RDIR" 2>/dev/null)" ]; then
  case "$(uname -s)" in
    Darwin) cp -cRPp "$RDIR/." "$TMP/" 2>/dev/null || cp -RPp "$RDIR/." "$TMP/" ;;
    *) cp -a --reflink=auto "$RDIR/." "$TMP/" 2>/dev/null || cp -a "$RDIR/." "$TMP/" ;;
  esac
fi
printf 'DIR=%s\nCOMMIT=%s\n' "$BGEN" "$BCOMMIT" > "$META"
TAB="$(printf '\t')"
while IFS= read -r line; do
  [ -n "$line" ] || continue
  kind="${line%%"$TAB"*}"
  rel="${line#*"$TAB"}"
  [ "$rel" != "$line" ] || continue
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
mv "$TMP" "$BASES/$BKEY/$BGEN"
mv -f "$META" "$BASES/$BKEY.meta"
find "$BASES/$BKEY" -mindepth 1 -maxdepth 1 -type d -name 'g-*' -mmin +5 2>/dev/null | while IFS= read -r old; do
  [ "${old##*/}" != "$BGEN" ] || continue
  [ ! -L "$old" ] || continue
  rm -rf -- "$old" 2>/dev/null || true
done
find "$BASES/$BKEY" -mindepth 1 -maxdepth 1 -name '.*.tmp.*' -mmin +10 2>/dev/null | while IFS= read -r old; do
  [ ! -L "$old" ] || continue
  rm -rf -- "$old" 2>/dev/null || true
done
find "$BASES/$BKEY" -mindepth 1 -maxdepth 1 -name '.*.meta.*' -mmin +10 2>/dev/null | while IFS= read -r old; do
  [ ! -L "$old" ] || continue
  rm -f -- "$old" 2>/dev/null || true
done
