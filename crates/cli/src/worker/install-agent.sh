set -eu
umask 077
dir="$HOME/.local/share/fleet/agent"
bin="$dir/fleet-agent"
new_only=@@new_only@@
[ ! -L "$dir" ] && [ ! -L "$bin" ] || { echo "Refusing linked agent path" >&2; exit 1; }
if [ "$new_only" = 1 ] && [ -e "$bin" ]; then
  echo "Agent already installed. Check its status again." >&2; exit 1
fi
mkdir -p "$dir"
if [ -e "$bin" ] && { [ ! -f "$bin" ] || [ ! -f "$dir/managed-v1" ]; }; then
  echo "Refusing to overwrite an unmanaged file" >&2
  exit 1
fi
tmp=$(mktemp "$dir/.install.XXXXXXXX")
trap 'rm -f -- "$tmp"' EXIT
cat > "$tmp"
if command -v sha256sum >/dev/null 2>&1; then
  sum=$(sha256sum < "$tmp")
else
  sum=$(shasum -a 256 < "$tmp")
fi
[ "${sum%% *}" = "@@sha256@@" ] || { echo "Fleet agent checksum mismatch" >&2; exit 1; }
chmod 700 "$tmp"
[ "$("$tmp" protocol)" = 1 ] && [ "$("$tmp" --version)" = "fleet-agent @@version@@" ] || {
  echo "Expected fleet-agent @@version@@ built for $(uname -sm)" >&2; exit 1
}
[ ! -L "$dir/managed-v1" ] || exit 1
if [ "$new_only" = 1 ]; then
  # Publish without replacing a concurrent installation.
  ln "$tmp" "$bin"
  rm -f -- "$tmp"
  touch "$dir/managed-v1"
else
  touch "$dir/managed-v1"
  mv -f "$tmp" "$bin"
fi
exec "$bin" status
