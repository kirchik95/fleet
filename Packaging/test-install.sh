#!/usr/bin/env bash
# Exercise the installer only in a disposable home, including the Homebrew link.
set -euo pipefail
cd "$(dirname "$0")/.."
temp="$(mktemp -d "${TMPDIR:-/tmp}/fleet-install.XXXXXXXX")"
trap 'rm -rf -- "$temp"' EXIT
export HOME="$temp/test user"
export CFFIXED_USER_HOME="$HOME" FLEET_HOMEBREW_BIN="$HOME/brew"
unset FLEET_CONFIG FLEET_STATE_DIR FLEET_SSH
skill="$HOME/.agents/skills/remote-hosts"
app="$HOME/Applications/Fleet Next Live.app"
cli="$HOME/.local/bin/fleet"
brew="$FLEET_HOMEBREW_BIN/fleet"
config="$HOME/.config/fleet/hosts.json"
mkdir -p "$skill" "$FLEET_HOMEBREW_BIN" "$HOME"/{.claude,.codex,.cursor,.gemini,.grok,.zcode,.omp/agent}
echo "Local instructions" > "$skill/SKILL.md"

# A CLI-only install writes no made-up machines and names the command for the first real one.
(
  export HOME="$temp/cli user"
  export CFFIXED_USER_HOME="$HOME" FLEET_HOMEBREW_BIN=""
  FLEET_CONFIG="$temp/alternate.json" ./install.sh --from-dist > "$temp/log"
  test ! -e "$temp/alternate.json"
  test ! -e "$HOME/.config/fleet"
  if grep -Fq 'fleet hosts add' "$temp/log"; then exit 1; fi
  ./install.sh --from-dist > "$temp/log"
  grep -Fq 'fleet hosts add' "$temp/log"
  test ! -e "$HOME/.config/fleet/hosts.json"
  "$HOME/.local/bin/fleet" init
  cmp hosts.example.json "$HOME/.config/fleet/hosts.json"
  ./install.sh --from-dist > "$temp/log"
  if grep -Fq 'fleet hosts add' "$temp/log"; then exit 1; fi
)

# The app must reject linked destinations even before the first worker exists.
reject_linked_catalog() {
  if ./install.sh --from-dist --app > "$temp/log" 2>&1; then exit 1; fi
  grep -Fq 'Refusing a linked catalog' "$temp/log"
  test ! -e "$temp/other/hosts.json"
  test ! -e "$cli"
}
mkdir -p "$HOME/.config" "$temp/other"
ln -s "$temp/other" "$HOME/.config/fleet"
reject_linked_catalog
unlink "$HOME/.config/fleet"
mkdir "$HOME/.config/fleet"
ln -s "$temp/other/hosts.json" "$config"
reject_linked_catalog
unlink "$config"
rmdir "$HOME/.config/fleet"

./install.sh --from-dist --app --skill
cmp "$cli" dist/compat/fleet
cmp "$cli" "$app/Contents/Resources/cli/fleet"
agents="$app/Contents/Resources/cli/agents"
if [ -n "${FLEET_AGENT_DIR:-}" ]; then
  test -f "$agents/SHA256SUMS"
fi
if [ -d "$agents" ]; then
  (cd "$agents" && shasum -a 256 -c SHA256SUMS)
  if [ -n "${FLEET_AGENT_DIR:-}" ]; then
    for platform in macos-arm64 linux-x86_64; do
      cmp "$FLEET_AGENT_DIR/$platform/fleet-agent" "$agents/$platform/fleet-agent"
    done
  fi
fi
test -d "$HOME/.config/fleet"
test "$(stat -f %Lp "$HOME/.config/fleet")" = 700
test ! -e "$config"
test ! -L "$config"
"$cli" init
cmp hosts.example.json "$config"
"$cli" hosts --json >/dev/null

# Exercise the installed path, including the space in the test user's home.
# Nothing is registered in the current login session.
login_item="$HOME/Library/LaunchAgents/io.github.kirchik95.fleet.monitor.plist"
test ! -e "$login_item"
"$cli" autostart status --json | grep -F '"enabled":false' >/dev/null
"$cli" autostart enable --json | grep -F '"enabled":true' >/dev/null
plutil -lint "$login_item"
test "$(plutil -extract ProgramArguments.0 raw "$login_item")" = "$cli"
test "$(plutil -extract ProgramArguments.1 raw "$login_item")" = daemon
test "$(plutil -extract ProgramArguments.2 raw "$login_item")" = serve
[ "$(readlink "$brew")" = "$(readlink "$cli")" ]
[ "$(readlink "$skill/scripts/fleet")" = "$(readlink "$cli")" ]
for agent in .claude .cursor .gemini .grok .zcode .omp/agent; do
  target="$HOME/$agent/skills/remote-hosts"
  [ "$(readlink "$target")" = "$skill" ]
  grep -Fxq 'Local instructions' "$target/SKILL.md"
  cmp "$cli" "$target/scripts/fleet"
done
[ ! -L "$HOME/.codex/skills/remote-hosts" ]
# A custom skill in an agent's own directory must survive the shared update.
custom="$HOME/.grok/skills/remote-hosts"
unlink "$custom"
mkdir "$custom"
echo 'Grok only' > "$custom/SKILL.md"
echo '[{"name":"mine","ssh":"mine.invalid"}]' > "$config"
cp "$config" "$temp/custom.json"
echo keep > "$temp/expected"
mkdir -p "$HOME/.local/state/fleet"
index="$HOME/.local/state/fleet/client-jobs.jsonl"
cp "$temp/expected" "$index"
./install.sh --from-dist --app --update-skill
cmp skill/SKILL.md "$skill/SKILL.md"
grep -Fxq 'Grok only' "$custom/SKILL.md"
cmp "$HOME/.omp/agent/skills/remote-hosts/SKILL.md" "$skill/SKILL.md"
grep -Fxq 'Local instructions' "$skill"/SKILL.md.bak.*
cmp "$skill"/SKILL.md.bak.* "$skill/LOCAL.md"
"$cli" skill status --json | grep -F '"state":"current"' >/dev/null
cmp "$temp/custom.json" "$config"
cmp "$temp/expected" "$index"
"$cli" autostart status --json | grep -F '"enabled":true' >/dev/null
"$cli" autostart disable --json | grep -F '"enabled":false' >/dev/null
test ! -e "$login_item"

# An unmanaged second destination must leave even the first link unchanged.
unlink "$brew"
cp "$temp/expected" "$brew"
unlink "$cli"
ln -s "$PWD/cli/fleet" "$cli"
if ./install.sh --from-dist > "$temp/log" 2>&1; then exit 1; fi
grep -Fq "Existing file at $brew" "$temp/log"
[ "$(readlink "$cli")" = "$PWD/cli/fleet" ]
cmp "$temp/expected" "$brew"
bash Packaging/test-skill.sh
echo "Verified installation, repeat update, user files and conflict handling"
