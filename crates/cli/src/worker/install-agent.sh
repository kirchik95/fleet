set -eu
umask 077
dir="$HOME/.local/share/fleet/agent"
bin="$dir/fleet-agent"
[ ! -L "$dir" ] && [ ! -L "$bin" ] || { echo "Refusing linked agent path" >&2; exit 1; }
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
touch "$dir/managed-v1"
mv -f "$tmp" "$bin"
exec "$bin" status
