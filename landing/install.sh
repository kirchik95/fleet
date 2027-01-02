#!/bin/sh
# Install Fleet on this computer.
#
#   curl -fsSL https://kirchik95.github.io/fleet/install.sh | sh
#   curl -fsSL https://kirchik95.github.io/fleet/install.sh | sh -s -- --no-app
#
# The script downloads the archive for this computer from GitHub, compares it with
# SHA256SUMS and starts install.sh of the archive. It does not ask for a password. It writes
# to the home directory and, if Homebrew is there, links the command in /opt/homebrew/bin.
#
# Options, after `sh -s --`:
#   --no-app     leave out the Mac app Fleet Next Live
#   --no-skill   leave out the rules for AI agents
#
# FLEET_VERSION=X.Y.Z selects another release. FLEET_DOWNLOADS is another address of the
# release files, for the tests.
#
# Everything runs from main on the last line, so half of a download does nothing.
set -eu

die() {
  echo "Fleet: $*" >&2
  exit 1
}

# True if version $1 is lower than version $2.
older() {
  [ "$1" != "$2" ] && [ "$(printf '%s\n%s\n' "$1" "$2" | sort -t . -k 1,1n -k 2,2n -k 3,3n | head -n 1)" = "$1" ]
}

main() {
  site=https://kirchik95.github.io/fleet
  latest=0.37.0
  version="${FLEET_VERSION:-$latest}"
  downloads="${FLEET_DOWNLOADS:-https://github.com/kirchik95/fleet/releases/download}/v$version"
  app=--app
  skill=--skill
  for option in "$@"; do
    case "$option" in
      --no-app) app= ;;
      --no-skill) skill= ;;
      *) die "unknown option $option. Use --no-app or --no-skill." ;;
    esac
  done

  source="Build it from source: $site/docs/#2-install-fleet"
  case "$(uname -s)" in
    Darwin)
      # A shell under Rosetta reports x86_64 on Apple Silicon.
      [ "$(uname -m)" = arm64 ] || [ "$(sysctl -n hw.optional.arm64 2>/dev/null)" = 1 ] ||
        die "there is no build for Intel Macs. $source"
      if [ -n "$app" ] && older "$(sw_vers -productVersion)" 14; then
        die "the Mac app needs macOS 14 or later. Add --no-app to install only the command."
      fi
      if [ -n "$app" ] && ps -axww -o comm= |
        grep -Fxq "$HOME/Applications/Fleet Next Live.app/Contents/MacOS/FleetLive"; then
        die "quit Fleet Next Live first. Running jobs continue on the workers."
      fi
      system=macOS
      name="fleet-$version-macos-arm64"
      archive="$name.zip"
      ;;
    Linux)
      [ "$(uname -m)" = x86_64 ] || die "there is no Linux build for $(uname -m). $source"
      glibc="$(getconf GNU_LIBC_VERSION 2>/dev/null | cut -d ' ' -f 2)"
      if [ -z "$glibc" ] || older "$glibc" 2.39; then
        die "the Linux build needs glibc 2.39 or later, for example Ubuntu 24.04. $source"
      fi
      app=
      system=Linux
      name="fleet-$version-linux-x86_64"
      archive="$name.tar.gz"
      ;;
    *) die "there is no build for $(uname -s)." ;;
  esac

  installed=
  for program in "$HOME/.local/bin/fleet" "$(command -v fleet || true)"; do
    if [ -z "$installed" ] && [ -x "$program" ]; then
      installed="$("$program" --version 2>/dev/null | sed -n 's/^fleet \([0-9][0-9.]*\)$/\1/p')"
    fi
  done
  if [ -n "$installed" ] && [ -z "${FLEET_VERSION:-}" ] && older "$version" "$installed"; then
    die "version $installed is already installed and is newer than $version."
  fi

  folder="$(mktemp -d)"
  trap 'rm -rf "$folder"' EXIT
  trap 'exit 1' HUP INT TERM
  cd "$folder"
  echo "Downloading Fleet $version for $system"
  curl -fL --progress-bar -o "$archive" "$downloads/$archive" || die "the download of $archive failed."
  curl -fsSL -o SHA256SUMS "$downloads/SHA256SUMS" || die "the download of SHA256SUMS failed."
  grep "  $archive\$" SHA256SUMS >expected || die "SHA256SUMS does not list $archive."
  if command -v sha256sum >/dev/null; then
    sha256sum -c expected >/dev/null || die "the checksum of $archive is wrong. Nothing was installed."
  else
    shasum -a 256 -c expected >/dev/null || die "the checksum of $archive is wrong. Nothing was installed."
  fi
  case "$archive" in
    *.zip) unzip -q "$archive" ;;
    *) tar -xzf "$archive" ;;
  esac
  # The shell reads this script from its input, so the installer gets an empty one.
  (cd "$name" && ./install.sh --from-dist ${app:+"$app"} ${skill:+"$skill"} </dev/null) ||
    die "the installer stopped. The message above names the reason."

  echo
  case ":$PATH:" in
    *":$HOME/.local/bin:"* | *:/opt/homebrew/bin:*) ;;
    *) echo "Add the command to PATH: export PATH=\"\$HOME/.local/bin:\$PATH\"" ;;
  esac
  if [ -n "$app" ]; then
    echo "To connect your first worker, open Fleet Next Live, click Add machine and check SSH."
  fi
  echo "Worker setup: $site/docs/#3-add-the-worker"
}

main "$@"
