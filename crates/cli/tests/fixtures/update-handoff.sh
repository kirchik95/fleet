#!/bin/sh
set -eu
case "$*" in
  *'--plan client-only --handoff') name=manual;;
  *'--plan with-agents --agents --when-idle --handoff') name=background;;
  *) echo '{"error":"wrong arguments"}'; exit 1;;
esac
echo FLEET_READY
if read -r reply && [ "$reply" = confirm ]; then echo yes > "$HOME/$name"; else echo no > "$HOME/$name"; fi
