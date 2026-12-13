# Update a managed installation only. Preserve inactive monitoring and keep a rollback copy.
set -eu
umask 077
dir="$HOME/.local/share/fleet/agent"
bin="$dir/fleet-agent"
[ ! -L "$dir" ] && [ -f "$dir/managed-v1" ] && [ ! -L "$dir/managed-v1" ] &&
  [ ! -L "$bin" ] && [ -x "$bin" ] || { echo "Expected a managed installation" >&2; exit 1; }
tmp=$(mktemp "$dir/.update.XXXXXXXX")
trap 'rm -f -- "$tmp"' EXIT
cat > "$tmp"
if command -v sha256sum >/dev/null 2>&1; then sum=$(sha256sum < "$tmp"); else sum=$(shasum -a 256 < "$tmp"); fi
[ "${sum%% *}" = "@@digest@@" ] || { echo "Agent checksum mismatch" >&2; exit 1; }
chmod 700 "$tmp"
[ "$("$tmp" protocol)" = 1 ] && [ "$("$tmp" --version)" = "fleet-agent @@next@@" ] || exit 1
# Check the installed version again after the transfer. Never re-enable a stopped monitor.
[ "$("$bin" --version)" = "fleet-agent @@old@@" ] || { echo "Agent changed during update" >&2; exit 1; }
state=$("$bin" status) || { echo "Cannot determine current agent status" >&2; exit 1; }
case "$state" in
  *'"running":true'*) running=1;;
  *'"running":false'*) running=0;;
  *) echo "Invalid agent state" >&2; exit 1;;
esac
previous=$(mktemp -d "$dir/.previous.XXXXXXXX")
ln "$bin" "$previous/fleet-agent"
mv -f "$tmp" "$bin"
action=status
[ "$running" = 0 ] || action=restart
if reply=$("$bin" "$action"); then
  case "$reply" in
    *'"installed_version":"@@next@@"'*)
      case "$running:$reply" in
        0:*'"running":false'*) printf '%s\n' "$reply"; exit 0;;
        1:*'"running":true'*)
          case "$reply" in *'"version":"@@next@@"'*) printf '%s\n' "$reply"; exit 0;; esac;;
      esac;;
  esac
fi
mv -f "$previous/fleet-agent" "$bin"
if [ "$running" = 1 ]; then "$bin" restart >/dev/null; fi
echo "Restored previous agent" >&2
exit 1
