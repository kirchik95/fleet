# A free worker/cargo.sh lease with dependencies shows prior project use.
# It does not identify the profile or target of the requested build.
# An inaccessible cache or an incomplete check leaves the hint unset.
[ -z "${CARGO_TARGET_DIR:-}${CARGO_BUILD_BUILD_DIR:-}" ] || exit 0
[ -n "${HOME:-}" ] && [ ! -L "$HOME" ] && [ -x "$HOME" ] || exit 0
root="$HOME/fleet-cache/cargo-target/$PROJECT"
for path in "$HOME/fleet-cache" "$HOME/fleet-cache/cargo-target" "$root"; do
  [ ! -L "$path" ] || exit 0
  if [ ! -e "$path" ]; then echo 0; exit 0; fi
  [ -d "$path" ] && [ -r "$path" ] && [ -x "$path" ] || exit 0
done

incomplete=0
cache_dir() {
  if [ -L "$1" ]; then incomplete=1; return 1; fi
  [ -d "$1" ] || return 1
  if [ ! -r "$1" ] || [ ! -x "$1" ]; then incomplete=1; return 1; fi
  return 0
}

# Bound the number of checks across all free leases. Expand one component
# at a time: a combined */*/deps glob would traverse intermediate symlinks.
remaining=64
check_profile() {
  remaining=$((remaining - 1))
  [ "$remaining" -ge 0 ] || exit 0
  cache_dir "$1" || return 1
  if cache_dir "$1/deps"; then echo 1; exit 0; fi
  return 0
}

count=0
for lease in "$root"/build-*.lease-*; do
  count=$((count + 1))
  [ "$count" -le 16 ] || exit 0
  if [ -L "$lease" ]; then incomplete=1; continue; fi
  [ -f "$lease" ] || continue
  pid=${lease##*.lease-}
  # macOS sh needs paired case parentheses inside command substitution.
  case "$pid" in (''|*[!0-9]*|0*) continue ;; esac
  dir=${lease%.lease-*}
  case "${dir##*/build-}" in (''|*[!A-Za-z0-9]*) continue ;; esac
  kill -0 "$pid" 2>/dev/null && continue
  cache_dir "$dir" || continue
  for first in "$dir"/*; do
    check_profile "$first" || continue
    for profile in "$first"/*; do
      check_profile "$profile" || continue
    done
  done
done
if [ "$incomplete" = 0 ]; then echo 0; fi
