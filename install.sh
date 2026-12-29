#!/usr/bin/env bash
# Install Rust from a local build. The simulator is never an installation source.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")" && pwd)"
cd "$ROOT"
app=0
skill=0
update_skill=0
prebuilt=0
usage() {
  cat <<'HELP'
Usage: ./install.sh [--app] [--skill | --update-skill] [--from-dist]
  Default         Build and install the Rust fleet command.
  --app           Also install Fleet Next Live in ~/Applications on macOS.
  --skill         Install remote-hosts. Keep existing custom instructions.
  --update-skill  Migrate custom instructions into a new LOCAL.md with a backup.
  --from-dist     Use the verified build in dist/compat instead of building.
HELP
}
for arg in "$@"; do
  case "$arg" in
    --app) app=1 ;;
    --skill) skill=1 ;;
    --update-skill) skill=1; update_skill=1 ;;
    --from-dist) prebuilt=1 ;;
    -h|--help) usage; exit 0 ;;
    *) usage >&2; exit 2 ;;
  esac
done

die() { echo "$*" >&2; exit 1; }
if command -v shasum >/dev/null 2>&1; then
  sha256=(shasum -a 256)
elif command -v sha256sum >/dev/null 2>&1; then
  sha256=(sha256sum)
else
  die "Fleet installation requires shasum or sha256sum"
fi
home_bin="$HOME/.local/bin"
brew_bin="${FLEET_HOMEBREW_BIN-/opt/homebrew/bin}"
skill_dir="$HOME/.agents/skills/remote-hosts"
config_dir="$HOME/.config/fleet"
store="$HOME/.local/share/fleet"
bundle="Fleet Next Live.app"
dest="$HOME/Applications/$bundle"
package="$ROOT/dist/compat"
if [ "$app" = 1 ]; then
  [ "$(uname -s)" = Darwin ] || die "Fleet Next Live requires macOS"
  if [ -z "${FLEET_CONFIG:-}" ] && [ ! -e "$config_dir/hosts.json" ]; then
    [ ! -L "$config_dir" ] && [ ! -L "$config_dir/hosts.json" ] || die "Refusing a linked catalog"
  fi
  [ ! -L "$dest" ] || die "Refusing to replace a linked application"
  if [ -e "$dest" ]; then
    id="$(plutil -extract CFBundleIdentifier raw "$dest/Contents/Info.plist")"
    [ "$id" = io.github.kirchik95.fleet.next.live ] || die "Unexpected application at $dest"
    running="$(ps -axww -o comm=)"
    if grep -Fxq "$dest/Contents/MacOS/FleetLive" <<<"$running"; then
      die "Quit Fleet Next Live before updating the installed app"
    fi
  fi
fi

if [ "$prebuilt" = 1 ] || [ "$app" = 1 ]; then
  if [ "$prebuilt" = 0 ]; then "$ROOT/Packaging/build-app.sh" --live; fi
  (cd "$package" && "${sha256[@]}" -c SHA256SUMS)
  binary="$package/fleet"
  if [ "$app" = 1 ]; then
    codesign --verify --deep --strict "$package/$bundle"
    cmp "$binary" "$package/$bundle/Contents/Resources/cli/fleet"
    "$ROOT/Packaging/check-live.sh" "$package"
  fi
else
  cargo build --locked --release --bin fleet
  binary="${CARGO_TARGET_DIR:-$ROOT/target}/release/fleet"
fi
[ -f "$binary" ] && [ -x "$binary" ] && [ ! -L "$binary" ] || die "Missing Rust CLI"
version="$("$binary" --version)"
expected="$(awk -F '"' '/^version = "/ {print $2; exit}' Cargo.toml)"
[ "$version" = "fleet $expected" ] || die "Expected fleet $expected, got $version. Rebuild before installing."
if [ "$app" = 1 ]; then
  app_version="$(plutil -extract CFBundleShortVersionString raw "$package/$bundle/Contents/Info.plist")"
  [ "$app_version" = "$expected" ] || die "App and CLI versions differ"
fi
digest="$("${sha256[@]}" "$binary" | cut -c1-16)"
release="$store/releases/${version#fleet }-$digest"
program="$release/fleet"

links=("$home_bin/fleet")
if [ -n "$brew_bin" ] && [ -d "$brew_bin" ] && [ "$brew_bin" != "$home_bin" ]; then
  if [ -w "$brew_bin" ]; then
    links+=("$brew_bin/fleet")
  elif [ -e "$brew_bin/fleet" ] || [ -L "$brew_bin/fleet" ]; then
    die "Cannot update $brew_bin/fleet"
  fi
fi
if [ "$skill" = 1 ] || [ -L "$skill_dir/scripts/fleet" ]; then
  [ ! -L "$skill_dir" ] && [ ! -L "$skill_dir/scripts" ] || die "Unexpected linked skill directory"
  links+=("$skill_dir/scripts/fleet")
fi
# Validate all destinations before replacing even the first link.
previous=()
for link in "${links[@]}"; do
  if [ -L "$link" ]; then
    old="$(readlink "$link")"
    case "$old" in
      "$store"/releases/*/fleet|"$ROOT/cli/fleet"|"$home_bin/fleet") ;;
      *) die "Unmanaged link at $link" ;;
    esac
    [ ! -d "$link" ] || die "Unexpected directory at $link"
  else
    [ ! -e "$link" ] || die "Existing file at $link"
    old=""
  fi
  previous+=("$old")
done
mkdir -p "$release" "$home_bin"
[ ! -L "$program" ] || die "Unexpected link at $program"
if [ ! -e "$program" ]; then
  staged="$(mktemp "$release/.fleet.XXXXXXXX")"
  install -m 755 "$binary" "$staged"
  mv "$staged" "$program"
fi
cmp "$program" "$binary"
if [ "$skill" = 1 ]; then
  mkdir -p "$skill_dir/scripts"
  if [ "$update_skill" = 1 ]; then
    "$program" skill migrate
  else
    "$program" skill sync
  fi
  # Codex reads the shared skill directly. Keep each agent's own overrides.
  for agent in .claude .cursor .gemini .grok .zcode .omp/agent; do
    target="$HOME/$agent/skills/remote-hosts"
    if [ -d "$HOME/$agent" ] && [ ! -e "$target" ] && [ ! -L "$target" ]; then
      mkdir -p "$(dirname "$target")"
      ln -s "$skill_dir" "$target"
    fi
  done
fi
first_worker=0
if [ -z "${FLEET_CONFIG:-}" ] && [ ! -e "$config_dir/hosts.json" ]; then
  # Leave hosts.json for the first worker. Made-up machines would only hide that it is missing.
  (umask 077; mkdir -p "$config_dir")
  first_worker=1
fi

# Replace each link with rename(2). Already running clients keep their executable.
point() {
  local link="$1" to="$2" tmp
  tmp="$(mktemp -d "$(dirname "$link")/.fleet-link.XXXXXXXX")"
  ln -s "$to" "$tmp/fleet"
  mv -f "$tmp/fleet" "$link"
  rmdir "$tmp"
}
changed=0
old_app=""
new_app=""
restore() {
  local i
  for ((i=changed-1; i>=0; i--)); do
    if [ "$(readlink "${links[i]}")" = "$program" ]; then
      if [ -n "${previous[i]}" ]; then
        point "${links[i]}" "${previous[i]}"
      else
        unlink "${links[i]}"
      fi
    fi
  done
  if [ -n "$old_app" ] && [ -d "$old_app" ] && [ ! -e "$dest" ]; then
    mv "$old_app" "$dest"
  fi
}
trap restore EXIT
if [ "$app" = 1 ]; then
  mkdir -p "$HOME/Applications" "$store/rollback"
  new_app="$(mktemp -d "$HOME/Applications/.fleet.XXXXXXXX")"
  ditto "$package/$bundle" "$new_app/$bundle"
  codesign --verify --deep --strict "$new_app/$bundle"
fi
for link in "${links[@]}"; do
  if [ -n "${previous[changed]}" ]; then
    [ "$(readlink "$link")" = "${previous[changed]}" ] || die "Link changed: $link"
  else
    [ ! -e "$link" ] && [ ! -L "$link" ] || die "File appeared: $link"
  fi
  point "$link" "$program"
  changed=$((changed + 1))
done
if [ "$app" = 1 ]; then
  if [ -d "$dest" ]; then
    old_app="$(mktemp -d "$store/rollback/app.XXXXXXXX")/$bundle"
    mv "$dest" "$old_app"
    echo "Previous app saved at $old_app"
  fi
  mv "$new_app/$bundle" "$dest"
fi
trap - EXIT
if [ -n "$new_app" ]; then rmdir "$new_app"; fi
# The updater extracts only binaries. Read the guide bundled in the newly selected CLI.
# Refresh only an existing installation. A local conflict must not break a client upgrade.
if [ "$skill" = 0 ] && [ -f "$skill_dir/SKILL.md" ] &&
   { [ -L "$skill_dir/scripts/fleet" ] || [ -f "$skill_dir/.fleet-skill.sha256" ]; }; then
  "$program" skill sync || echo "Skill unchanged. Check fleet skill status." >&2
fi
echo "Installed $version at $program"
if [ "$first_worker" = 1 ] && [ "$app" = 0 ]; then
  echo "Add your first worker: fleet hosts add SSH_ADDRESS"
fi
