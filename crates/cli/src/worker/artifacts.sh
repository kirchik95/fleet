# Bash compatibility path for a worker without fleet-agent. Hash stdin so
# checksum tools never have to escape a path in their output.
set -e
set -o pipefail
export LC_ALL=C
[ -d "$1" ] && [ ! -L "$1" ] || exit 1
cd "$1"
hash=(shasum -a 256)
if command -v sha256sum >/dev/null 2>&1; then hash=(sha256sum); fi
# One perl reads all small files. Bash would wait forever in a file that became a named pipe, so
# perl opens without waiting, follows no link and takes only a regular file. The answer is a pair
# of a name and "SIZE HASH". The second part is empty for a large file: the tools are faster there.
# Each of these variables can make perl read characters or other line ends instead of bytes.
unset PERL_UNICODE PERL5OPT PERLIO
small='use Fcntl; use Digest::SHA "sha256_hex"; $/ = "\0"; $max = 1 << 20;
while (defined($name = <STDIN>)) {
  chomp $name;
  sysopen(F, $name, O_RDONLY | O_NONBLOCK | O_NOFOLLOW) && -f F or exit 1;
  defined(read(F, $data, $max + 1)) or exit 1;
  $size = length $data;
  print "$name\0", $size > $max ? "" : "$size " . sha256_hex($data), "\0";
}'
measure() {
  if perl -MDigest::SHA -e 1 2>/dev/null; then
    perl -e "$small"
  else
    while IFS= read -r -d '' name; do printf '%s\0\0' "$name"; done
  fi
}
printf '['
find . -type f -print0 | measure | (
  separator=
  while IFS= read -r -d '' name && IFS=' ' read -r -d '' bytes sum; do
    if [ -z "$sum" ]; then
      [ ! -L "$name" ] && [ -f "$name" ] || exit 1
      sum=$("${hash[@]}" < "$name")
      bytes=$(wc -c < "$name")
    fi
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
