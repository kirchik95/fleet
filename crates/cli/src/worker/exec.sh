if [ -n "$X_CWD" ]; then
  case "$X_CWD" in "~") X_CWD="$HOME" ;; "~/"*) X_CWD="$HOME/${X_CWD#"~/"}" ;; esac
  cd "$X_CWD" || { echo "fleet: cannot cd to $X_CWD" >&2; exit 2; }
fi
if [ "${X_TIMEOUT:-0}" -le 0 ] || ! command -v python3 >/dev/null 2>&1; then
  exec sh -c "$X_CMD"
fi
# The command gets its own process group so a timeout stops its children too.
exec python3 -c '
import os, signal, subprocess, sys
limit, cmd = float(sys.argv[1]), sys.argv[2]
proc = subprocess.Popen(["/bin/sh", "-c", cmd], start_new_session=True)
try:
    rc = proc.wait(timeout=limit)
except subprocess.TimeoutExpired:
    for sig in (signal.SIGTERM, signal.SIGKILL):
        try:
            os.killpg(proc.pid, sig)
        except ProcessLookupError:
            break
        try:
            proc.wait(timeout=2)
            break
        except subprocess.TimeoutExpired:
            pass
    sys.stderr.write("fleet: exec timed out after %ss\n" % sys.argv[1])
    sys.exit(124)
sys.exit(128 - rc if rc < 0 else rc)
' "$X_TIMEOUT" "$X_CMD"
