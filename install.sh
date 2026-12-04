#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")" && pwd)"
INSTALL_SKILL=0
UPDATE_SKILL=0
BUILD_APP=0

for arg in "$@"; do
  case "$arg" in
    --skill) INSTALL_SKILL=1 ;;
    --update-skill) INSTALL_SKILL=1; UPDATE_SKILL=1 ;;
    --app) BUILD_APP=1 ;;
    -h|--help)
      cat <<'EOF'
Usage: ./install.sh [--skill] [--update-skill] [--app]

  (default)       Symlink cli/fleet to ~/.local/bin/fleet and create ~/.config/fleet/hosts.json if missing.
  --skill         Also install skill/SKILL.md into ~/.agents/skills/remote-hosts (and link for Claude/Cursor).
                  An existing SKILL.md is kept; the script reports when it differs from the repository copy.
  --update-skill  Like --skill, but replace an existing SKILL.md (the old file is saved as SKILL.md.bak-<time>).
  --app           Also build dist/Fleet.app on macOS (requires Rust toolchain).
EOF
      exit 0
      ;;
    *)
      echo "Unknown option: $arg" >&2
      exit 1
      ;;
  esac
done

mkdir -p "$HOME/.local/bin"
ln -sfn "$ROOT/cli/fleet" "$HOME/.local/bin/fleet"
chmod +x "$ROOT/cli/fleet"
echo "Linked $HOME/.local/bin/fleet -> $ROOT/cli/fleet"

if [ -d "/opt/homebrew/bin" ] && [ -w "/opt/homebrew/bin" ]; then
  ln -sfn "$ROOT/cli/fleet" "/opt/homebrew/bin/fleet"
  echo "Linked /opt/homebrew/bin/fleet -> $ROOT/cli/fleet"
fi

CFG_DIR="$HOME/.config/fleet"
CFG_FILE="$CFG_DIR/hosts.json"
if [ ! -f "$CFG_FILE" ]; then
  mkdir -p "$CFG_DIR"
  chmod 700 "$CFG_DIR"
  cp "$ROOT/hosts.example.json" "$CFG_FILE"
  chmod 600 "$CFG_FILE"
  echo "Created starter config at $CFG_FILE — edit it to match your SSH hosts."
else
  echo "Keeping existing config at $CFG_FILE"
fi

if [ "$INSTALL_SKILL" = "1" ]; then
  SKILL_DIR="$HOME/.agents/skills/remote-hosts"
  mkdir -p "$SKILL_DIR/scripts"
  if [ ! -f "$SKILL_DIR/SKILL.md" ]; then
    cp "$ROOT/skill/SKILL.md" "$SKILL_DIR/SKILL.md"
    echo "Installed agent skill to $SKILL_DIR/SKILL.md"
  elif cmp -s "$ROOT/skill/SKILL.md" "$SKILL_DIR/SKILL.md"; then
    echo "Agent skill is up to date: $SKILL_DIR/SKILL.md"
  elif [ "$UPDATE_SKILL" = "1" ]; then
    BACKUP="$SKILL_DIR/SKILL.md.bak-$(date +%Y%m%d-%H%M%S)"
    cp "$SKILL_DIR/SKILL.md" "$BACKUP"
    cp "$ROOT/skill/SKILL.md" "$SKILL_DIR/SKILL.md"
    echo "Updated agent skill at $SKILL_DIR/SKILL.md (previous version: $BACKUP)"
  else
    echo "Keeping existing $SKILL_DIR/SKILL.md — it differs from skill/SKILL.md."
    echo "  It may describe an older fleet CLI. Compare: diff $SKILL_DIR/SKILL.md $ROOT/skill/SKILL.md"
    echo "  Replace it (with a backup): ./install.sh --update-skill"
  fi
  ln -sfn "$ROOT/cli/fleet" "$SKILL_DIR/scripts/fleet"
  for target in "$HOME/.claude/skills" "$HOME/.cursor/skills"; do
    if [ -d "$(dirname "$target")" ]; then
      mkdir -p "$target"
      ln -sfn "$SKILL_DIR" "$target/remote-hosts"
      echo "Linked $target/remote-hosts -> $SKILL_DIR"
    fi
  done
fi

if [ "$BUILD_APP" = "1" ]; then
  if [ "$(uname -s)" != "Darwin" ]; then
    echo "Skipping --app: Fleet.app is macOS-only." >&2
  else
    "$ROOT/Packaging/build-app.sh"
  fi
fi

echo ""
echo "Done. Next steps:"
echo "  1. Edit $CFG_FILE with your SSH host aliases"
echo "  2. Run: fleet status"
echo "  3. Run: fleet doctor"
