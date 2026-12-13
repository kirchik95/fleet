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
[ -f "$config" ]
"$cli" hosts --json >/dev/null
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
echo keep > "$temp/expected"
mkdir -p "$HOME/.local/state/fleet"
index="$HOME/.local/state/fleet/client-jobs.jsonl"
cp "$temp/expected" "$index"
./install.sh --from-dist --update-skill
cmp skill/SKILL.md "$skill/SKILL.md"
grep -Fxq 'Grok only' "$custom/SKILL.md"
cmp "$HOME/.omp/agent/skills/remote-hosts/SKILL.md" "$skill/SKILL.md"
grep -Fxq 'Local instructions' "$skill"/SKILL.md.bak.*
grep -Fq mine.invalid "$config"
cmp "$temp/expected" "$index"

# An unmanaged second destination must leave even the first link unchanged.
unlink "$brew"
cp "$temp/expected" "$brew"
unlink "$cli"
ln -s "$PWD/cli/fleet" "$cli"
if ./install.sh --from-dist > "$temp/log" 2>&1; then exit 1; fi
grep -Fq "Existing file at $brew" "$temp/log"
[ "$(readlink "$cli")" = "$PWD/cli/fleet" ]
cmp "$temp/expected" "$brew"
echo "Verified installation, repeat update, user files and conflict handling"
