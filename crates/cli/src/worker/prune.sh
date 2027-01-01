case "$RDIR" in "~") RDIR="$HOME" ;; "~/"*) RDIR="$HOME/${RDIR#"~/"}" ;; esac
MDIR="$HOME/.local/state/fleet/sync"
mkdir -p "$MDIR"
chmod 700 "$MDIR" 2>/dev/null || true
OLD="$MDIR/$MKEY.list"
NEW="$MDIR/$MKEY.new.$$"
LC_ALL=C sort -u > "$NEW"
# After a lost connection the list is cut. Files that are missing in it must stay.
[ "$(wc -c < "$NEW")" -eq "$MBYTES" ] || { rm -f "$NEW"; exit 1; }
REMOVED=0
if [ -f "$OLD" ] && [ -d "$RDIR" ]; then
  LC_ALL=C comm -23 "$OLD" "$NEW" > "$NEW.gone"
  while IFS= read -r f; do
    case "$f" in ""|/*|..|../*|*/..|*/../*) continue ;; esac
    parent="$RDIR/$f"
    linked=0
    while [ "$parent" != "$RDIR" ]; do
      parent="${parent%/*}"
      if [ -L "$parent" ]; then linked=1; break; fi
    done
    [ "$linked" = 0 ] || continue
    if [ -f "$RDIR/$f" ] || [ -L "$RDIR/$f" ]; then
      rm -f -- "$RDIR/$f" && REMOVED=$((REMOVED + 1))
    fi
  done < "$NEW.gone"
  rm -f "$NEW.gone"
fi
mv -f "$NEW" "$OLD"
echo "PRUNED=$REMOVED"
