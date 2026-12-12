STATE="$HOME/.local/state/fleet"
WORK="$HOME/fleet-work"
echo "===STATE_DU==="
if [ -d "$STATE" ]; then
  du -sk "$STATE" 2>/dev/null | awk '{print "total\t"$1}' || true
  [ -d "$STATE/logs" ] && du -sk "$STATE/logs" 2>/dev/null | awk '{print "logs\t"$1}' || true
  [ -d "$STATE/out" ] && du -sk "$STATE/out" 2>/dev/null | awk '{print "out\t"$1}' || true
fi
echo "===WORK_DU==="
if [ -d "$WORK" ]; then
  for d in "$WORK"/*; do
    [ -e "$d" ] || continue
    du -sk "$d" 2>/dev/null || true
  done | sort -rn | head -n 10
fi
