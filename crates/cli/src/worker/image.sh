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
  present() {
    for path in "$@"; do
      [ -e "$path" ] || { echo "fleet: image $name: missing $path" >&2; exit 2; }
    done
  }
  present "$dockerfile" "$@"
  [ -f "$dockerfile" ] || { echo "fleet: image $name: $dockerfile is not a file" >&2; exit 2; }
  # List the files only once. A part of them would give the tag of another image. The dot keeps
  # the newlines at the end of the last name.
  list=$(find "$dockerfile" "$@" -type f -print && echo .) ||
    { echo "fleet: image $name: cannot list inputs" >&2; exit 2; }
  list=$(printf %s "${list%.}" | LC_ALL=C sort -u)
  hash_each() {
    [ -z "$list" ] || printf '%s\n' "$list" | while IFS= read -r path; do
      printf '%s\n' "$path"
      sum < "$path"
    done
  }
  # Print the same lines with a few processes for all files, or nothing on any doubt, such as
  # an unreadable file. A name with a newline takes several lines of the list. Each of them could
  # name another file or an option, so look for such a name first. Checksum tools change some names
  # in their output, so take the names from the list. In the loop bash can lose the bytes \001 and
  # \177 of a name.
  hash_all() {
    [ -z "$(LC_ALL=C find "$dockerfile" "$@" -path '*
*' -print)" ] || return 1
    {
      printf '%s\n' "$list" | LC_ALL=C tr '\n' '\0' | sum_files 2>/dev/null
      echo "$?"
      printf '%s\n' "$list"
    } | LC_ALL=C awk '
      ended { path[++paths] = $0; if (/^-|[\001\177]/) bad = 1; next }
      /^\\?[0-9a-f]+ / { sub(/^\\/, ""); hash[++files] = $1; if (length($1) != 64) bad = 1; next }
      { ended = 1; if ($0 != "0") bad = 1 }
      END {
        if (bad || !files || files != paths) exit 1
        for (i = 1; i <= files; i++) print path[i] "\n" hash[i] "  -"
      }'
  }
  hash=$({ uname -m; hash_all "$@" || hash_each; } | sum | cut -c1-16)
  # An input that is gone has no hash.
  present "$dockerfile" "$@"
  [ "${#hash}" = 16 ] || { echo "fleet: image $name: cannot hash inputs" >&2; exit 2; }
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
