# Bash compatibility path for a worker without fleet-agent. Hash stdin so
# checksum tools never have to escape a path in their output.
set -e
set -o pipefail
export LC_ALL=C
[ -d "$1" ] && [ ! -L "$1" ] || exit 1
cd "$1"
hash=(shasum -a 256)
if command -v sha256sum >/dev/null 2>&1; then hash=(sha256sum); fi
printf '['
find . -type f -print0 | (
  separator=
  while IFS= read -r -d '' name; do
    [ ! -L "$name" ] && [ -f "$name" ] || exit 1
    sum=$("${hash[@]}" < "$name")
    bytes=$(wc -c < "$name")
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
)
printf ']\n'
