#!/usr/bin/env bash
# Local benchmark driver. Run from a checkout root, with fleet and jq on PATH.
set -euo pipefail
export LC_ALL=C

launch() {
    local group=$1 d=$2 host job result
    mkdir "$d"
    fleet run --host auto --need macos --sync --isolated --no-profile --exclusive \
        --task "Fleet split $group $name" --no-rex --bg --json -- \
        bash docs/experiments/split-tests.sh "$group" > "$d/run.json" ||
        { cat "$d/run.json"; return 1; }
    host=$(jq -er .host "$d/run.json")
    job=$(jq -er .job_id "$d/run.json")
    jq -c '{host, job_id}' "$d/run.json"
    while true; do
        result=0
        fleet wait "$host" "$job" --timeout 600 --json > "$d/wait.json" || result=$?
        jq -e '.status == "timeout"' "$d/wait.json" > /dev/null || break
    done
    jq -e '.status == "finished"' "$d/wait.json" > /dev/null
    fleet pull "$host" "$job" --to "$d" --json > "$d/pull.json"
    return "$result"
}

batch() {
    local first second failed=0
    if [[ $1 == all ]]; then
        launch all "$root/all"
    else
        launch odd "$root/odd" &
        first=$!
        launch even "$root/even" &
        second=$!
        wait "$first" || failed=$?
        wait "$second" || failed=$?
        return "$failed"
    fi
}

latest() {
    local d=$1
    while [[ -d $d/retry ]]; do d=$d/retry; done
    printf '%s\n' "$d"
}

# Never replace a failed attempt. Include only the latest attempt of each group.
summary() {
    local odd even
    odd=$(latest "$root/odd")
    even=$(latest "$root/even")
    jq -sc '{ok: (length == 2 and all(.ok and .host and .exit_code == 0)),
             odd: (.[0] | {host, job_id, exit_code}),
             even: (.[1] | {host, job_id, exit_code})}
            | if .odd.host and .odd.host == .even.host then
                .ok = false
                | .error = ("Both groups ran on \(.odd.host). The two-Mac comparison is invalid. " +
                            "Run split again with a fresh name.")
              else . end' \
        "$odd/wait.json" "$even/wait.json" | tee "$root/summary.json"
    jq -r '.error // empty' "$root/summary.json" >&2
    jq -e '.ok' "$root/summary.json" >/dev/null
}

name=${2:-}
[[ $name =~ ^[a-zA-Z0-9_-]+$ ]] || exit 2
root=fleet-out/$name
case "${1:-}" in
    all|split)
        [[ $# == 2 ]] || exit 2
        mkdir -p fleet-out
        mkdir "$root"
        TIMEFORMAT='%3R'
        { time batch "$1"; } 2> "$root/wall.txt" &
        pid=$!
        code=0
        wait "$pid" || code=$?
        cat "$root/wall.txt"
        if [[ $1 == split ]]; then summary || exit 1; fi
        exit "$code"
        ;;
    retry)
        [[ ${3:-} == odd || ${3:-} == even ]] || exit 2
        previous=$(latest "$root/$3")
        jq -e --arg rev "$(git rev-parse HEAD)" \
          '.status == "finished" and .exit_code > 0 and .commit == $rev' \
          "$previous/wait.json" >/dev/null || {
            echo "Retry requires a completed, failed group at this revision." >&2
            exit 2
        }
        launch "$3" "$previous/retry" &
        pid=$!
        code=0
        wait "$pid" || code=$?
        summary || exit 1
        exit "$code"
        ;;
    verify)
        [[ $# == 3 && $3 =~ ^[a-zA-Z0-9_-]+$ ]] || exit 2
        single=$root/all
        root=fleet-out/$3
        odd=$(latest "$root/odd")
        even=$(latest "$root/even")
        ;;
    *)
        echo "Usage: $0 all|split NAME   or   $0 retry NAME odd|even   or   $0 verify SINGLE PAIR" >&2
        exit 2
        ;;
esac

# Compare every target and test, retaining repeated names and invocations.
field() { jq -er "$2" "$1/run.json"; }
results() { jq -er '.dest' "$1/pull.json"; }
ids() {
    awk '
      /Running .* \(.*\)$/ {
          binary=$NF
          sub(/^.*\//, "", binary)
          sub(/-[0-9a-f]+\)$/, "", binary)
      }
      /: test$/ {
          sub(/: test$/, "")
          print binary "\t" $0
      }
      /^test .* \.\.\. / {
          if (pending) exit 1
          sub(/^test /, "")
          pending=$0
          sub(/ \.\.\. .*/, "", pending)
          # A subprocess such as plutil can write between the name and "ok".
          sub(/^.* \.\.\. /, "")
      }
      /^ok$/ && pending {
          print binary "\t" pending
          pending=""
          passed++
      }
      /^test result: ok\./ {
          if (pending || passed+0 != $4+0) exit 1
          passed=0
      }
      END { if (pending || passed) exit 1 }
    ' "$@" | sort
}
summary
ref=$single/reference.txt
ids "$(results "$single")/cold-list.log" > "$ref"
test -s "$ref"
test -z "$(uniq -d "$ref")"
revision=$(jq -er .commit "$single/wait.json")
for dir in "$single" "$odd" "$even"; do
    jq -e --arg rev "$revision" '.ok and .exit_code == 0 and .commit == $rev' "$dir/wait.json" >/dev/null
    dest=$(results "$dir")
    for p in cold warm; do
        ids "$dest/$p-list.log" > "$dir/$p-list.txt"
        cmp "$ref" "$dir/$p-list.txt"
        ids "$dest/$p-test.log" > "$dir/$p-passed.txt"
        test -s "$dir/$p-passed.txt"
    done
    cmp "$dir/cold-passed.txt" "$dir/warm-passed.txt"
    fleet stats "$(field "$dir" .host)" --job "$(field "$dir" .job_id)" --days 1 --json > "$dir/stats.json"
    cat "$dir/stats.json" "$dest/versions.txt" "$dest/times.txt"
done
for p in cold warm; do
    cmp "$ref" "$single/$p-passed.txt"
    cmp "$ref" <(sort "$odd/$p-passed.txt" "$even/$p-passed.txt")
done
awk 'END { print NR " passed per run on one Mac and on two combined, cold and warm" }' "$ref"
shasum -a 256 "$ref"
if [[ $odd == */retry || $even == */retry ]]; then
    echo "Retry included. Discard wall times for this comparison."
else
    printf 'Elapsed seconds (one Mac, two Macs)\n'
    cat "fleet-out/$name/wall.txt" "$root/wall.txt"
fi
