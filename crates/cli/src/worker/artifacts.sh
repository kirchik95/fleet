# Bash compatibility path for a worker without fleet-agent. The loop hashes stdin so
# checksum tools never have to escape a path in their output.
set -e
set -o pipefail
set -f
export LC_ALL=C
[ -d "$1" ] && [ ! -L "$1" ] || exit 1
cd "$1"
hash=(shasum -a 256)
if command -v sha256sum >/dev/null 2>&1; then hash=(sha256sum); fi
format=()
# Read a group of files with one process per step. The loop below reads each file itself if
# a tool fails or if its output does not have exactly one line per file.
measure() {
  local IFS=$'\n' text n=${#names[@]}
  if [ ${#format[@]} = 0 ]; then
    format=(-c '%s %i %f %y %z')
    stat "${format[@]}" . >/dev/null 2>&1 || format=(-f '%z %i %p %Fm %Fc')
    # Some versions of wc pad the number. Keep the text of the loop.
    pad=%s
    [ "$(wc -c < /dev/null)" = 0 ] || pad=' %7s'
  fi
  text=$(stat "${format[@]}" "${names[@]}") || return
  before=($text)
  text=$("${hash[@]}" "${names[@]}") || return
  sums=($text)
  text=$(stat "${format[@]}" "${names[@]}") || return
  after=($text)
  [ "${#before[@]} ${#sums[@]} ${#after[@]}" = "$n $n $n" ]
}
separator=
list() {
  sums=()
  # For a few files the loop starts fewer processes.
  [ ${#names[@]} -lt 4 ] || measure 2>/dev/null || sums=()
  i=0
  for name in "${names[@]}"; do
    [ ! -L "$name" ] && [ -f "$name" ] || exit 1
    # A file that changed in the meantime needs a new hash.
    if [ -n "${sums[i]}" ] && [ "${before[i]}" = "${after[i]}" ]; then
      sum=${sums[i]#\\}
      printf -v bytes "$pad" "${after[i]%% *}"
    else
      sum=$("${hash[@]}" < "$name")
      bytes=$(wc -c < "$name")
    fi
    i=$((i + 1))
    path=${name#./}
    path=${path//\\/\\\\}
    path=${path//\"/\\\"}
    path=${path//$'\n'/\\n}
    path=${path//$'\r'/\\r}
    path=${path//$'\t'/\\t}
    [[ $path != *[[:cntrl:]]* ]] || exit 1
    printf '%s{"path":"%s","size":%s,"sha256":"%s"}' "$separator" "$path" "$bytes" "${sum%% *}"
    separator=,
  done
  names=()
  length=0
}
printf '['
find . -type f -print0 | (
  names=()
  length=0
  while IFS= read -r -d '' name; do
    names+=("$name")
    length=$((length + ${#name}))
    # Arguments of one process have a size limit.
    if [ ${#names[@]} = 500 ] || [ "$length" -gt 100000 ]; then list; fi
  done
  list
)
printf ']\n'
