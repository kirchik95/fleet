if [ -n "$X_CWD" ]; then
  case "$X_CWD" in "~") X_CWD="$HOME" ;; "~/"*) X_CWD="$HOME/${X_CWD#"~/"}" ;; esac
  cd "$X_CWD" || { echo "fleet: cannot cd to $X_CWD" >&2; exit 2; }
fi
if [ "$X_TIMEOUT" -eq 0 ]; then
  exec /bin/sh -c "$X_CMD"
fi
fl_supervise "$X_TIMEOUT" "" "$X_CMD"
