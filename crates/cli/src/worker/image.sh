# Print NAME:fleet-HASH for a profile image. Build it on this worker when the tag is missing.
# HASH covers the CPU architecture, the Dockerfile and every input file. Only these files
# enter the build context. $$ stays the job shell, so a waiter can detect a dead builder.
__fleet_image() (
  name=$1
  dockerfile=$2
  shift 2
  cd "${FLEET_WORK_DIR:-.}" || exit 2
  command -v docker >/dev/null 2>&1 || { echo "fleet: image $name needs Docker on this worker" >&2; exit 127; }
  if command -v sha256sum >/dev/null 2>&1; then
    sum() { sha256sum; }
    sum_files() { xargs -0 sha256sum --; }
  else
    sum() { shasum -a 256; }
    sum_files() { xargs -0 shasum -a 256 --; }
  fi
  fail() { echo "fleet: image $name: $1" >&2; exit 2; }
  for path in "$dockerfile" "$@"; do [ -e "$path" ] || fail "missing $path"; done
  [ -f "$dockerfile" ] || fail "$dockerfile is not a file"
  # Any failed step ends the job here: the tag of a part of the inputs can name another image.
  # A profile can export these names. Then a long value would not fit into the environment.
  unset list sums
  list=$(LC_ALL=C find "$dockerfile" "$@" -path '*
*' -print) || fail "cannot list inputs"
  [ -z "$list" ] || fail "a name has a line break: $list"
  list=$(find "$dockerfile" "$@" -type f -print) || fail "cannot list inputs"
  list=$(printf '%s\n' "$list" | LC_ALL=C sort -u) && [ -n "$list" ] || fail "cannot list inputs"
  sums=$(printf '%s\n' "$list" | { LC_ALL=C tr '\n' '\0' || printf '/cannot split the list\0'; } |
    sum_files) || fail "cannot read inputs"
  # Checksum tools change some names in their output, so take the names from the list.
  sums=$(printf '%s\n\n%s\n' "$sums" "$list" | LC_ALL=C awk '
    $0 == "" { names = 1; next }
    !names { sub(/^\\/, ""); if (length($1) != 64) bad = 1; hash[++files] = $1; next }
    { print $0 "\n" hash[++paths] "  -" }
    END { exit bad || files != paths }') || fail "cannot hash inputs"
  arch=$(uname -m) && hash=$(printf '%s\n' "$arch" "$sums" | sum) || fail "cannot hash inputs"
  hash=$(printf %.16s "$hash")
  [ "${#hash}" = 16 ] || fail "cannot hash inputs"
  tag="$name:fleet-$hash"
  dir="${FLEET_OUT%/out/*}/images"
  mkdir -p "$dir" && [ ! -L "$dir" ] || { echo "fleet: image $name: cannot use $dir" >&2; exit 2; }
  stamp="$dir/$(printf '%s' "$tag" | tr -c 'A-Za-z0-9._-' '_')"
  if ! docker image inspect "$tag" >/dev/null 2>&1; then
    lock="$stamp.lock"
    waited=0
    # The hard link chooses the builder and publishes its PID: with some versions of mkdir
    # two callers can both create one directory.
    until mkdir "$lock" 2>/dev/null && { echo "$$" > "$lock/pid.$$"; } 2>/dev/null &&
      ln "$lock/pid.$$" "$lock/pid" 2>/dev/null && [ "$lock/pid.$$" -ef "$lock/pid" ]; do
      owner=$(cat "$lock/pid" 2>/dev/null || true)
      case "$owner" in *[!0-9]*) owner="" ;; esac
      # Take over when the builder has exited, or never recorded itself.
      if { [ -n "$owner" ] && ! kill -0 "$owner" 2>/dev/null; } || { [ -z "$owner" ] && [ "$waited" -ge 30 ]; }; then
        rm -rf "$lock"
        waited=0
        continue
      fi
      [ "$waited" -lt 1800 ] || { echo "fleet: another build of $tag did not finish" >&2; exit 1; }
      [ $((waited % 30)) != 0 ] || echo "fleet: waiting for another build of $tag" >&2
      sleep 2
      waited=$((waited + 2))
    done
    code=0
    if ! docker image inspect "$tag" >/dev/null 2>&1; then
      echo "fleet: building image $tag" >&2
      context=$(mktemp -d "$dir/context.XXXXXX") &&
        tar cf - "$dockerfile" "$@" | tar xf - -C "$context" &&
        docker build -f "$context/$dockerfile" -t "$tag" --label "fleet.image=$name" "$context" >&2 || code=$?
      [ -z "${context:-}" ] || rm -rf "$context"
    fi
    rm -rf "$lock"
    [ "$code" = 0 ] || { echo "fleet: image $tag failed to build" >&2; exit "$code"; }
  fi
  # Cleanup reads this file's age as the last use of the image.
  printf '%s\n' "$tag" > "$stamp" 2>/dev/null || true
  printf '%s\n' "$tag"
)
