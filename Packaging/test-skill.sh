#!/usr/bin/env bash
# Run against the packaged CLI on either platform. No real catalog or SSH access.
set -euo pipefail
cd "$(dirname "$0")/.."
temp="$(mktemp -d "${TMPDIR:-/tmp}/fleet-skill.XXXXXXXX")"
trap 'rm -rf -- "$temp"' EXIT
export HOME="$temp/test user"
export CFFIXED_USER_HOME="$HOME" FLEET_HOMEBREW_BIN="$HOME/brew"
unset FLEET_CONFIG FLEET_STATE_DIR FLEET_SSH
cli="$HOME/.local/bin/fleet"
skill="$HOME/.agents/skills/remote-hosts"
guide="$skill/SKILL.md"
mkdir -p "$HOME/.claude" "$HOME/.cursor/skills/remote-hosts"
echo "My override" > "$HOME/.cursor/skills/remote-hosts/SKILL.md"
./install.sh --from-dist
"$cli" skill status --json | grep -F '"state":"missing"' >/dev/null
test ! -e "$skill"
./install.sh --from-dist --skill
cmp "$guide" skill/SKILL.md
cmp "$HOME/.claude/skills/remote-hosts/SKILL.md" skill/SKILL.md
grep -Fxq "My override" "$HOME/.cursor/skills/remote-hosts/SKILL.md"
echo "Worker preferences" > "$temp/expected"
cp "$temp/expected" "$skill/LOCAL.md"
# Simulate a previous managed release and an updater with only the dist tree.
printf 'Previous guide\n' > "$guide"
if command -v shasum >/dev/null 2>&1; then
  sum=(shasum -a 256)
else
  sum=(sha256sum)
fi
hash="$("${sum[@]}" "$guide" | cut -d' ' -f1)"
printf '%s' "$hash" > "$skill/.fleet-skill.sha256"
"$cli" skill status --json | grep -F '"state":"outdated"' >/dev/null
mkdir -p "$temp/upgrade/dist/compat"
cp install.sh Cargo.toml "$temp/upgrade/"
cp dist/compat/fleet "$temp/upgrade/dist/compat/"
(cd "$temp/upgrade/dist/compat" && "${sum[@]}" fleet > SHA256SUMS)
"$temp/upgrade/install.sh" --from-dist
cmp "$guide" skill/SKILL.md
cmp "$skill/LOCAL.md" "$temp/expected"
"$cli" skill sync --json | grep -F '"changed":false' >/dev/null
# Custom changes are never consumed automatically, even if a marker remains.
echo "Hand edited" > "$guide"
"$temp/upgrade/install.sh" --from-dist
"$cli" skill status --json | grep -F '"state":"custom"' >/dev/null
"$cli" skill status > "$temp/advice"
grep -Fq 'fleet skill sync' "$temp/advice"
if grep -Fq 'fleet skill migrate' "$temp/advice"; then exit 1; fi
if "$cli" skill migrate --json > "$temp/conflict"; then exit 1; else test "$?" -eq 1; fi
grep -Fq 'LOCAL.md already exists' "$temp/conflict"
cmp "$skill/LOCAL.md" "$temp/expected"
grep -Fxq "Hand edited" "$guide"
# Rehearse the manual recovery documented for two existing files.
cp "$guide" "$temp/original"
cat "$temp/expected" "$temp/original" > "$temp/merged"
cp "$temp/merged" "$skill/LOCAL.md"
mv "$guide" "$temp/custom-guide"
"$cli" skill sync --json | grep -F '"state":"current"' >/dev/null
cmp "$guide" skill/SKILL.md
cmp "$skill/LOCAL.md" "$temp/merged"
cmp "$temp/custom-guide" "$temp/original"
# A custom guide without LOCAL.md still supports automatic migration.
mv "$skill/LOCAL.md" "$temp/saved"
cp "$temp/custom-guide" "$guide"
"$cli" skill migrate --json | grep -F '"state":"current"' >/dev/null
grep -Fxq "Hand edited" "$skill/LOCAL.md"
cmp "$skill/LOCAL.md" "$skill"/SKILL.md.bak.*
cmp "$guide" skill/SKILL.md
echo "Verified stock install, binary-only update, local rules, migration and conflict handling"
