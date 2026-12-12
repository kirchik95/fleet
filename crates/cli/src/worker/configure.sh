set -eu
export PATH="$HOME/.local/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"
config="$HOME/.config/mise/config.toml"
if [ -L "$config" ] || [ -L "$HOME/.config/mise" ]; then
  echo "Refusing a linked mise configuration" >&2
  exit 3
fi
if [ -f "$config" ] && [ "$force" != 1 ] && ! head -1 "$config" | grep -qF "$marker"; then
  echo "Existing mise configuration was not written by fleet" >&2
  exit 3
fi
command -v mise >/dev/null 2>&1 || { echo "Install mise on the worker first" >&2; exit 4; }
umask 077
mkdir -p "$HOME/.config/mise"
temp="$(mktemp "$config.XXXXXX")"
trap 'rm -f "$temp"' EXIT
cat > "$temp"
mv "$temp" "$config"
