#!/bin/bash
# Lint every shell script of the project with ShellCheck.
#
# The worker scripts are fragments. Rust puts variables in front of them and fills
# the placeholders between double at signs, so this script fills each placeholder with
# a harmless value of the same kind first. A placeholder without a rule below fails
# the check. SC2050 and SC2157 report those constant values, so they are off.
#
# Usage: Packaging/shellcheck.sh [error|warning|info|style]
set -euo pipefail
cd "$(dirname "$0")/.."

severity="${1:-error}"
command -v shellcheck >/dev/null || { echo "Install ShellCheck first" >&2; exit 2; }
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

fill() {
  sed -E \
    -e "s/@@q_[a-z_]+@@/'x'/g" \
    -e 's/@@(env_block|docker_env|helpers|wrapper)@@/:/g' \
    -e 's/@@remote_[a-z]+@@/"$HOME\/x"/g' \
    -e 's/@@eof_tok@@/__FLEET_EOF__/g' \
    -e 's/@@(excl_flag|force_flag|rm_flag|limit_s|max_jobs|new_only)@@/0/g' \
    -e 's/@@(digest|sha256|version|old|next)@@/x/g' \
    "$1"
}

dialect() {
  case "$1" in
    # Fleet starts these two with /bin/bash -c.
    crates/cli/src/worker/supervise.sh | crates/cli/src/worker/artifacts.sh) echo bash ;;
    # SSH starts every other worker script with sh.
    crates/cli/src/worker/* | crates/core/src/monitor/probe.sh) echo sh ;;
    *) if head -n 1 "$1" | grep -q bash; then echo bash; else echo sh; fi ;;
  esac
}

failed=0
count=0
while IFS= read -r file; do
  file="${file#./}"
  copy="$tmp/$(printf '%s' "$file" | tr '/' '_')"
  fill "$file" > "$copy"
  if grep -n '@@[a-z0-9_]*@@' "$copy" >&2; then
    echo "$file: add a rule for this placeholder to Packaging/shellcheck.sh" >&2
    failed=1
    continue
  fi
  count=$((count + 1))
  if ! shellcheck -s "$(dialect "$file")" -S "$severity" -e SC2050,SC2157 "$copy" > "$tmp/report" 2>&1; then
    sed "s|$copy|$file|g" "$tmp/report" >&2
    failed=1
  fi
done < <(
  find . \( -path ./target -o -path ./dist -o -path ./.git -o -path ./fleet-out \) -prune -o \
    -type f \( -name '*.sh' -o -path ./cli/fleet -o -path ./cli/fleet-next \) -print | sort
)

[ "$failed" = 0 ] || exit 1
echo "ShellCheck found nothing at the $severity level in $count scripts"
