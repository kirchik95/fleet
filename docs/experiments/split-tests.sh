#!/usr/bin/env bash
# Worker-side protocol for the two-Mac experiment. Run in a new Fleet copy.
set -euo pipefail
export LC_ALL=C
export CARGO_TARGET_DIR="${FLEET_WORK_DIR:?}/target"
mkdir "$CARGO_TARGET_DIR"
out=${FLEET_OUT:?}
tests=(cargo test --locked -p fleet-next-rs -p fleet-core --tests)
case "$1" in
    all) ;;
    odd) parity=1 ;;
    even) parity=0 ;;
    *) exit 2 ;;
esac
{
    rustc --version
    cargo --version
    sysctl -n machdep.cpu.brand_string hw.logicalcpu
} > "$out/versions.txt"

measure() {
    local TIMEFORMAT="$1 %3R"
    shift
    { time "$@" > "$out/$phase-$stage.log" 2>&1; } 2>> "$out/times.txt"
}

for phase in cold warm; do
    stage=build
    measure "$phase-$stage" "${tests[@]}" --no-run
    stage=list
    measure "$phase-$stage" "${tests[@]}" -- --list
    names="$out/$phase-names.txt"
    sed -n 's/: test$//p' "$out/$phase-list.log" | sort > "$names"
    test -s "$names"
    args=(--format pretty)
    if [[ $1 != all ]]; then
        args+=(--exact)
        # Keep identical names from different binaries together.
        while IFS= read -r name; do
            args+=("$name")
        done < <(uniq "$names" | awk -v p="$parity" 'NR % 2 == p')
        [[ ${#args[@]} -gt 3 ]]
    fi
    stage=test
    measure "$phase-$stage" "${tests[@]}" -- "${args[@]}"
    awk -v p="$phase" '/^test result: ok\./ { n += $4 } END { print p, n, "passed"; exit !n }' \
        "$out/$phase-test.log"
done
cat "$out/times.txt"
