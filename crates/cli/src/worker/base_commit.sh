# Reuse a base for `--ref`. The copy must hold exactly the files of the commit $BCOMMIT.
# directory.sh, base_apply.sh and base_seed.sh copy the files, the functions below check them.
fl_bases="$HOME/.local/state/fleet/sync/bases"
fl_git=$(command -v git) || fl_git=
if [ "$(uname -s)" = Darwin ]; then
  # Without the command line tools /usr/bin/git opens a dialog on the worker.
  [ "$fl_git" != /usr/bin/git ] || fl_git="$(/usr/bin/xcode-select -p 2>/dev/null)/usr/bin/git"
  fl_list() { find . "$@" -exec /usr/bin/stat -f '%Xp %N' {} +; }
  fl_state() { find . ! -type d -exec /usr/bin/stat -f '%i %Fc %Fm %z %Xp %N' {} +; }
else
  fl_list() { find . "$@" -exec stat -c '%f %n' {} +; }
  fl_state() { find . ! -type d -exec stat -c '%i %z %y %s %f %n' {} +; }
fi
# A project directory or $HOME can be a repository with its own settings.
fl_hash() { GIT_DIR=/dev/null "$fl_git" hash-object --no-filters "$@"; }
fl_links() { tr '\n' '\0' | xargs -0 -n 1 readlink 2>/dev/null; }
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
fl_mark() { # GENERATION: remember the checked files by inode, times, size and mode.
  mark="$fl_bases/$BKEY/.$1.meta.exact"
  printf '%s %s\n' "$BPROOF" "$2" > "$mark.$$" && mv -f "$mark.$$" "$mark"
}
# Does the generation $1 hold exactly the files that $BPROOF names? It can come from a working
# tree, so compare all file contents once. Later calls only look for a change since then.
fl_exact() (
  LC_ALL=C TZ=UTC0; export LC_ALL TZ
  cd "$fl_bases/$BKEY/$1" || exit 1
  state=$(fl_state | sort | fl_hash --stdin) && [ -n "$state" ] || exit 1
  known=
  if [ -f "../.$1.meta.exact" ] && [ ! -L "../.$1.meta.exact" ]; then
    IFS= read -r known < "../.$1.meta.exact" || known=
  fi
  [ "$known" != "$BPROOF $state" ] || exit 0
  proof=$({
    find . -type f | sort; echo
    find . -type f | sort | fl_hash --stdin-paths; echo
    find . -type f -perm -100 | sort; echo
    find . -type l | sort; echo
    find . -type l | sort | fl_links
  } | fl_hash --stdin)
  [ "$proof" = "$BPROOF" ] || exit 1
  fl_mark "$1" "$state" || true
)
# A new base is a copy of a tree that was checked file by file.
fl_trust() (
  LC_ALL=C TZ=UTC0; export LC_ALL TZ
  cd "$fl_bases/$BKEY/$BGEN" && state=$(fl_state | sort | fl_hash --stdin) && fl_mark "$BGEN" "$state"
)
fl_current() { sed -n 's/^DIR=//p' "$fl_bases/$1.meta" 2>/dev/null; }
# Forget the generation $1. Every reader checks this pointer after its copy. The base of
# ordinary syncs stays as it is.
fl_retire() {
  if [ "$BKEY" = "$BOWN" ] && [ "$(fl_current "$BKEY")" = "$1" ]; then
    rm -f -- "$fl_bases/$BKEY.meta"
  fi
}
# Names, types and permissions of the whole copy. Systems differ in the mode of a link, and a
# directory can inherit the group bit of its parent.
fl_same() (
  LC_ALL=C; export LC_ALL
  cd "$RDIR" || exit 1
  names=$(fl_list -mindepth 1 | sed -e 's/^a1../a1ff/' -e 's/^\([48]\)./\11/' | sort | fl_hash --stdin)
  [ "$names" = "$BNAMES" ]
)
# Unpacking the archive gives every file the time of the commit. Do the same here: with the
# time of the base a changed file could look older than a build of other code.
# The standard input lists the files that rsync has just sent.
fl_finish() (
  LC_ALL=C; export LC_ALL
  cd "$RDIR" || exit 1
  if [ -n "$BSENT" ]; then
    sent=$(cat)
    ids=$({
      printf '%s\n' "$sent" | sed -n 's/^F//p' | fl_hash --stdin-paths
      printf '%s\n' "$sent" | sed -n 's/^L//p' | fl_links
    } | fl_hash --stdin)
    [ "$ids" = "$BSENT" ] || exit 1
  fi
  printf '%s\n' "$BHOLLOW" | while IFS= read -r dir; do
    [ -z "$dir" ] || mkdir -p "./$dir" || exit 1
  done || exit 1
  find . \( -type d ! -perm "$BDIR" -exec chmod "$BDIR" {} + \) \
    -o \( -type f -perm -100 ! -perm "$BEXEC" -exec chmod "$BEXEC" {} + \) \
    -o \( -type f ! -perm -100 ! -perm "$BFILE" -exec chmod "$BFILE" {} + \) || exit 1
  fl_same || exit 1
  TZ=UTC0 find . -mindepth 1 -exec touch -h -t "$BTIME" {} + && touch .
)
fl_verdict() { if "$@"; then echo FLEET_REF=exact; else echo FLEET_REF=differs; return 1; fi; }
# One of several simultaneous launches is enough. $BSEEN is the generation that this launch saw.
fl_claim() {
  fl_ready || return 1
  own="$fl_bases/$BKEY"
  [ ! -L "$own" ] && mkdir -p "$own" || return 1
  find "$own" -maxdepth 1 -type d -name .ref.tmp.lock -mmin +10 -exec rmdir {} \; 2>/dev/null
  mkdir "$own/.ref.tmp.lock" 2>/dev/null || return 1
  [ "$(fl_current "$BKEY")" != "$BSEEN" ] || return 0
  fl_release
  return 1
}
fl_release() { rmdir "$fl_bases/$BKEY/.ref.tmp.lock" 2>/dev/null || true; }
