# Reuse a base for `--ref`. The copy must hold exactly the files of the commit $BCOMMIT.
# directory.sh, base_apply.sh and base_seed.sh copy the files. Nobody can promise that a base is
# still right: it can come from a working tree, and a job can start while the worker saves its
# copy as the next base. So fl_finish reads every file of the finished copy.
fl_bases="$HOME/.local/state/fleet/sync/bases"
fl_git=$(command -v git) || fl_git=
if [ "$(uname -s)" = Darwin ]; then
  # Without the command line tools /usr/bin/git opens a dialog on the worker.
  [ "$fl_git" != /usr/bin/git ] || fl_git="$(/usr/bin/xcode-select -p 2>/dev/null)/usr/bin/git"
  fl_list() { find . "$@" -exec /usr/bin/stat -f '%Xp %N' {} +; }
else
  fl_list() { find . "$@" -exec stat -c '%f %n' {} +; }
fi
# A project directory or $HOME can be a repository with its own settings.
fl_hash() { GIT_DIR=/dev/null "$fl_git" hash-object --no-filters "$@"; }
fl_ready() {
  [ -x "$fl_git" ] || return 1
  for p in "$HOME/.local/state/fleet" "$HOME/.local/state/fleet/sync" "$fl_bases"; do
    [ ! -L "$p" ] || return 1
  done
}
# Copies of commits have their own base ($BKEY), so they never replace the one that ordinary
# syncs use ($BALT). Take the base that already holds the commit, else the own one.
fl_choose() {
  near=
  for key in "$BKEY" "$BALT"; do
    meta="$fl_bases/$key.meta"
    [ -f "$meta" ] && [ ! -L "$meta" ] || continue
    if grep -qx "COMMIT=$BCOMMIT" "$meta" && ! grep -q '^OMIT=' "$meta"; then near=$key; break; fi
    near=${near:-$key}
  done
  BKEY=$near
}
fl_current() { sed -n 's/^DIR=//p' "$fl_bases/$1.meta" 2>/dev/null; }
# A link in place of the copy leads to files of somebody else.
fl_enter() { [ ! -L "$RDIR" ] && cd "$RDIR"; }
# Names, types and permissions of the whole copy. Systems differ in the mode of a link, and a
# directory can inherit the group bit of its parent.
fl_same() (
  LC_ALL=C; export LC_ALL
  fl_enter || exit 1
  names=$(fl_list -mindepth 1 | sed -e 's/^a1../a1ff/' -e 's/^\([48]\)./\11/' | sort | fl_hash --stdin)
  [ "$names" = "$BNAMES" ]
)
# The bytes of all files and the targets of all links, in the order of their names. $BREADERS
# processes share the files: one of them would need most of the time of the launch.
fl_contents() (
  LC_ALL=C; export LC_ALL
  fl_enter || exit 1
  files=$(find . -type f | sort)
  found=$({
    n=0
    while [ "$n" -lt "$BREADERS" ]; do
      printf '%s\n' "$files" | awk "/./ && NR % $BREADERS == $n" |
        { fl_hash --stdin-paths || echo failed; } | fl_hash --stdin | sed "s/^/$n /" &
      n=$((n + 1))
    done | sort
    find . -type l | sort | tr '\n' '\0' | xargs -0 readlink 2>/dev/null
  } | fl_hash --stdin)
  [ "$found" = "$BPROOF" ]
)
# Unpacking the archive gives every file the time of the commit. Do the same here: with the
# time of the base a changed file could look older than a build of other code.
fl_finish() (
  fl_enter || exit 1
  printf '%s\n' "$BHOLLOW" | while IFS= read -r dir; do
    [ -n "$dir" ] || continue
    # A damaged base can have a link here. mkdir would follow it out of the copy.
    p="./$dir"
    while [ "$p" != . ]; do
      [ ! -L "$p" ] || exit 1
      p="${p%/*}"
    done
    mkdir -p "./$dir" || exit 1
  done || exit 1
  find . \( -type d ! -perm "$BDIR" -exec chmod "$BDIR" {} + \) \
    -o \( -type f -perm -100 ! -perm "$BEXEC" -exec chmod "$BEXEC" {} + \) \
    -o \( -type f ! -perm -100 ! -perm "$BFILE" -exec chmod "$BFILE" {} + \) || exit 1
  TZ=UTC0 find . -mindepth 1 -exec touch -h -t "$BTIME" {} + && touch . || exit 1
  fl_same && fl_contents
)
# One of several simultaneous launches is enough. $BSEEN is the generation that this launch saw.
# Nobody removes the pointer to a base, also not to a wrong one: the next base replaces it.
fl_claim() {
  fl_ready || return 1
  own="$fl_bases/$BKEY"
  [ ! -L "$own" ] && mkdir -p "$own" || return 1
  find "$own" -maxdepth 1 -type d -name .ref.tmp.lock -mmin +10 -exec rm -rf {} + 2>/dev/null
  # The hard link chooses the owner: with some versions of mkdir two callers can both create one
  # directory.
  lock="$own/.ref.tmp.lock"
  mkdir "$lock" 2>/dev/null && { echo > "$lock/$$"; } 2>/dev/null &&
    ln "$lock/$$" "$lock/owner" 2>/dev/null && [ "$lock/$$" -ef "$lock/owner" ] || return 1
  [ "$(fl_current "$BKEY")" != "$BSEEN" ] || return 0
  fl_release
  return 1
}
# A launch that lost can add its file while the first rm works.
fl_release() {
  rm -rf "$fl_bases/$BKEY/.ref.tmp.lock" 2>/dev/null || rm -rf "$fl_bases/$BKEY/.ref.tmp.lock" || true
}
