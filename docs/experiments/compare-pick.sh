#!/usr/bin/env bash
# Run from the repository root. See paired-pick.md for the measurement boundaries.
set -euo pipefail
export LC_ALL=C
umask 077
TIMEFORMAT='%3R'
rev=f3307da227b0f808d442cfc95a854f384851c81c
work='rustc -V > "$FLEET_OUT/versions.txt" && cargo -V >> "$FLEET_OUT/versions.txt" && uname -m >> "$FLEET_OUT/versions.txt" && printf "%s\n" "$CARGO_BUILD_BUILD_DIR" > "$FLEET_OUT/cache.txt" && cargo test --locked -p fleet-app --features screenshots gestures > "$FLEET_OUT/tests.log" 2>&1'

start() {
    local worker=$1
    shift
    fleet run --host "$worker" --need macos --sync --isolated --exclusive --no-rex \
        --bg --json --ref "$rev" --task "Fleet gesture pairs" "$@" -- "$work"
}

execute() {
    local d=$1 worker=$2 job host status
    # Even an unconfirmed submission can have a job ID. Never submit it twice.
    start "$worker" > "$d/run.json" 2>"$d/run.err" || cat "$d/run.json"
    job=$(jq -er '.job_id' "$d/run.json")
    host=$(jq -er '.host' "$d/run.json")
    [[ -n $job && -n $host ]]
    echo "$host $job"
    while true; do
        fleet wait "$host" "$job" --timeout 600 --json > "$d/wait.json" 2>"$d/wait.err" || :
        status=$(jq -er '.status' "$d/wait.json")
        [[ $status == timeout ]] || break
    done
    [[ $status == finished ]]
}

pull() {
    local d=$1 host job
    host=$(jq -er '.host' "$d/run.json")
    job=$(jq -er '.job_id' "$d/run.json")
    fleet pull "$host" "$job" --to "$d" --json > "$d/pull.json"
    jq --slurpfile wall "$d/wall.txt" '{host, job_id, exit_code, duration_s, elapsed_s: $wall[0]}' "$d/wait.json"
}

verify() {
    local d=$1 worker=$2 dest
    jq -e --arg rev "$rev" --arg host "$worker" \
        '.ok and .host == $host and .commit == $rev and .dirty == false and .exit_code == 0
         and .job.exclusive and .job.bg and .job.isolated_cwd_key' \
        "$d/wait.json" >/dev/null
    dest=$(jq -er '.dest' "$d/pull.json")
    grep -Eq '^test result: ok\. 39 passed; 0 failed' "$dest/tests.log"
    grep '^test .* \.\.\. ok$' "$dest/tests.log" | sort > "$d/passed.txt"
    [[ $(wc -l < "$d/passed.txt") -eq 39 ]]
    cmp "$root/0/A/passed.txt" "$d/passed.txt"
    cmp "$(jq -er '.dest' "$root/0/A/pull.json")/versions.txt" "$dest/versions.txt"
    grep -q '[^[:space:]]' "$dest/cache.txt"
    cmp "$(jq -er '.dest' "$root/0/${d##*/}/pull.json")/cache.txt" "$dest/cache.txt"
}

mkdir -p fleet-out
root=$(mktemp -d fleet-out/pick.XXXXXXXX)
echo "$root"
fleet version --json > "$root/version.json"
fleet test --exclusive --need macos --target a --target b --bg --dry-run --json -- echo > "$root/hosts.json"
A=$(jq -er '.targets[0].host' "$root/hosts.json")
B=$(jq -er '.targets[1].host' "$root/hosts.json")
[[ "$A" != "$B" ]]
echo "A=$A B=$B"
for i in 0 1 2 3 4 5 6; do
    pair="$root/$i"
    mkdir "$pair" "$pair/A" "$pair/B"
    fleet status "$A" "$B" --direct --json > "$pair/snapshot.json"
    start auto --dry-run > "$pair/pick.json"
    jq -e --arg rev "$rev" '.cache and .sync.isolated and .sync.mode == "ref"
        and .sync.ref_sha == $rev and (.sync.base_hit | not)' "$pair/pick.json" >/dev/null
    jq '{host,pick_reason}' "$pair/pick.json"
    order="A B"
    if ((i % 2)); then order="B A"; fi
    for worker in $order; do
        d="$pair/$worker"
        { time execute "$d" "${!worker}" 2>"$d/errors.txt"; } 2>"$d/wall.txt"
    done
    for worker in $order; do pull "$pair/$worker"; done
    for worker in $order; do verify "$pair/$worker" "${!worker}"; done
done
