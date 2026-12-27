# Give each running job of a Yarn project its own package cache.
# Yarn 1 deletes a cached package that has no metadata file yet, even while another
# install still writes it. Two installs that share a cache then fail with ENOENT.
# $$ stays the job shell. A lease of a shell that has exited is free, so nobody has to
# release it, even after a killed job or a reboot.
__fleet_yarn_lease() (
  mkdir -p "$1/yarn" && [ ! -L "$1/yarn" ] && cd "$1" || exit 1
  # Only the first job ever creates the lease of the main cache. Later jobs rename it.
  # The hard link chooses that job: with some versions of mkdir two callers can both
  # create one directory.
  if mkdir yarn.leased 2>/dev/null && : > "yarn.leased/$$" &&
    ln "yarn.leased/$$" yarn.leased/first 2>/dev/null &&
    [ "yarn.leased/$$" -ef yarn.leased/first ]; then
    : > "yarn.lease-$$"
  fi
  dir=
  # The main cache comes first, so that the spare ones can expire.
  for lease in yarn.lease-* yarn-*.lease-*; do
    [ -f "$lease" ] || continue
    name=${lease%.lease-*}
    if [ -n "$dir" ]; then
      # A spare cache goes after a week without use.
      [ "$name" != yarn ] && [ -n "$(find "$lease" -mtime +7 2>/dev/null)" ] || continue
    fi
    [ "${lease##*-}" = "$$" ] || ! kill -0 "${lease##*-}" 2>/dev/null || continue
    # Only one of several starting jobs can rename the lease.
    [ "$lease" = "$name.lease-$$" ] || mv "$lease" "$name.lease-$$" 2>/dev/null || continue
    if [ -z "$dir" ] && [ -d "$name" ]; then
      dir=$name
      touch "$name.lease-$$"
    elif [ "$name" != yarn ]; then
      # An interrupted removal must not leave a partial cache under the usual name.
      mv "$name" "$name.old" 2>/dev/null
      rm -rf "$name.old" "$name.lease-$$"
    fi
  done
  if [ -z "$dir" ]; then
    dir=$(mktemp -d yarn-XXXXXXXX) && : > "$dir.lease-$$" || exit 1
  fi
  printf '%s\n' "$PWD/$dir"
)
__fleet_yarn() {
  [ -z "${YARN_CACHE_FOLDER:-}" ] || return 0
  __fleet_caches="${FLEET_OUT%/.local/state/fleet/out/*}/fleet-cache"
  # A job without Yarn must not hold the main cache.
  if [ -f yarn.lock ] || { [ -n "${FLEET_WORK_DIR:-}" ] && [ -n "$(find "$FLEET_WORK_DIR" \
    -maxdepth 4 -name node_modules -prune -o -name yarn.lock -print 2>/dev/null | head -n 1)" ]; }; then
    YARN_CACHE_FOLDER=$(__fleet_yarn_lease "$__fleet_caches") ||
      YARN_CACHE_FOLDER="$__fleet_caches/yarn"
  else
    YARN_CACHE_FOLDER="$__fleet_caches/yarn"
  fi
  export YARN_CACHE_FOLDER
}
__fleet_yarn
