# Give Cargo a build directory that keeps compiled dependencies of earlier jobs.
# Cargo compares file times, so two trees that share a directory can get each other's
# build. Here each running job has its own directory and reuses only the dependencies.
# $$ stays the job shell. A lease of a shell that has exited is free, so nobody has to
# release it, even after a killed job or a reboot.
__fleet_cargo_refresh() {
  # Replaced dependencies add up. The limit is 10 GB.
  [ -d "$1" ] && [ "$(du -sk "$1" | cut -f1)" -lt 10000000 ] || return 1
  # Integration tests keep their files here, and Cargo never removes them.
  find "$1"/tmp "$1"/*/tmp -mindepth 1 -delete 2>/dev/null
  # Make every file of the copy newer than the builds, so that Cargo also rebuilds local
  # packages outside the workspace. The clock may have moved back since the last build.
  touch "$1.lease-$$" && [ -z "$(find "$1" -newer "$1.lease-$$" | head -n 1)" ] || return 1
  find "$FLEET_WORK_DIR" -type f -exec touch -r "$PWD/$1.lease-$$" {} +
}
__fleet_cargo_lease() (
  mkdir -p "$1" && [ ! -L "$1" ] && cd "$1" || exit 1
  dir=
  # The last used directory has the best chance to hold the right dependencies.
  for lease in $(ls -t | grep '^build-[A-Za-z0-9]*\.lease-[0-9][0-9]*$'); do
    # One directory is enough. The others go after a week without use.
    [ -z "$dir" ] || [ -n "$(find "$lease" -mtime +7 2>/dev/null)" ] || continue
    ! kill -0 "${lease##*-}" 2>/dev/null || continue
    name=${lease%.lease-*}
    # Only one of several starting jobs can rename the lease.
    mv "$lease" "$name.lease-$$" 2>/dev/null || continue
    if [ -z "$dir" ] && __fleet_cargo_refresh "$name"; then
      dir=$name
    else
      # An interrupted removal must not leave a partial build under the usual name.
      mv "$name" "$name.old" 2>/dev/null
      rm -rf "$name.old" "$name.lease-$$"
    fi
  done
  if [ -z "$dir" ]; then
    dir=$(mktemp -d build-XXXXXXXX) && : > "$dir.lease-$$" || exit 1
  fi
  printf '%s\n' "$PWD/$dir"
)
# $1 is the project name. Without a lease Cargo builds inside the copy as usual.
__fleet_cargo() {
  [ -z "${CARGO_TARGET_DIR:-}${CARGO_BUILD_BUILD_DIR:-}" ] || return 0
  __fleet_lock=$(find "$FLEET_WORK_DIR" -type f -name Cargo.lock)
  [ -n "$__fleet_lock" ] || return 0
  # Cargo confuses packages with the same name from two workspaces, so accept one lock file.
  # The clean removes the workspace packages with everything that their build scripts wrote.
  if [ -f "$__fleet_lock" ] &&
    __fleet_dir=$(__fleet_cargo_lease "${FLEET_OUT%/.local/state/fleet/out/*}/fleet-cache/cargo-target/$1") &&
    (cd "${__fleet_lock%/*}" && CARGO_TARGET_DIR=$__fleet_dir CARGO_BUILD_BUILD_DIR=$__fleet_dir \
      cargo clean --workspace --locked) >/dev/null 2>&1; then
    export CARGO_BUILD_BUILD_DIR="$__fleet_dir"
  else
    echo "fleet: no saved Cargo dependencies. They need Cargo 1.93 and one current Cargo.lock" >&2
  fi
}
