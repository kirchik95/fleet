set -eu
# An immutable supplement belongs to exactly one generation. Never write the
# active metadata pointer or another client's base, even if HEAD has changed.
root="$HOME/.local/state/fleet/sync/bases"
base="$root/$BKEY"
meta="$base.meta"
for p in "$HOME/.local/state/fleet" "$HOME/.local/state/fleet/sync" "$root" "$base" "$base/$BGEN" "$RDIR"; do
  [ -d "$p" ] && [ ! -L "$p" ] || exit 1
done
[ -f "$meta" ] && [ ! -L "$meta" ] || exit 1
command -v git >/dev/null || exit 1
fix="$base/.restored-$BGEN"
mkdir -m 700 "$fix"
cleanup() { rm -rf -- "$fix"; }
trap cleanup EXIT
trap 'exit 1' HUP TERM INT
case "$(uname -s)" in
  Darwin) mode() { stat -f %Lp "$1"; } ;;
  *) mode() { stat -c %a "$1"; } ;;
esac
: > "$fix/dirs"
printf 'DIR=%s\nCOMMIT=%s\n' "$BGEN" "$BCOMMIT" > "$fix/pending"
tab="$(printf '\t')"
count=0
set --
while IFS= read -r line; do
  spec="${line%%"$tab"*}"
  rel="${line#*"$tab"}"
  case "$rel" in ""|/*|.|./*|*/.|*/./*|..|../*|*/..|*/../*) exit 1 ;; esac
  src="$RDIR/$rel"
  [ -f "$src" ] && [ ! -L "$src" ] || exit 1
  # With --files-from, openrsync may only set directory permissions on the
  # second pass. Record that result, nearest parent first, without caching paths.
  # directory.sh may only narrow ordinary permissions on its own private copy.
  parent="${src%/*}"
  while [ "$parent" != "$RDIR" ]; do
    [ -d "$parent" ] && [ ! -L "$parent" ] || exit 1
    mode "$parent" >> "$fix/dirs"
    parent="${parent%/*}"
  done
  count=$((count + 1))
  dst="$fix/$count"
  cp -Pp "$src" "$dst"
  [ -f "$dst" ] && [ ! -L "$dst" ] || exit 1
  case "${spec%% *}" in
    100755) [ -x "$dst" ] || exit 1 ;;
    100644) [ ! -x "$dst" ] || exit 1 ;;
    *) exit 1 ;;
  esac
  printf '%s\n' "${spec#* }" >> "$fix/ids"
  printf 'OMIT=%s\n' "$rel" >> "$fix/pending"
  set -- "$@" "$dst"
done
[ "$#" -gt 0 ] || exit 1
git hash-object --no-filters -- "$@" | cmp -s - "$fix/ids"
cmp -s "$fix/pending" "$meta"
# Readers only use completed supplements. The publication is an atomic rename.
mv "$fix/pending" "$fix/ready"
trap - EXIT HUP TERM INT
