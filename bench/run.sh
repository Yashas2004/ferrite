#!/usr/bin/env bash
# Builds bench/fib40.rs at every level in `levels`, times 5 runs of each with
# bash's `time`, and counts the instructions in _fe_fib at each level.
#
# Usage: bench/run.sh   (from anywhere; needs as and ld, like ferrite)

set -euo pipefail
cd "$(dirname "$0")/.."

cargo build --quiet
ferrite=target/debug/ferrite
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

expected_status=203
levels=(-O0 -O1 -O2)

# Counts the instructions of _fe_fib in an assembly file: the lines from
# its label to the blank line that ends it, minus comments, labels and
# directives.
count_instructions() {
    local inside=0 count=0 line
    while IFS= read -r line; do
        if [[ $line == "_fe_fib:" ]]; then
            inside=1
            continue
        fi
        if (( ! inside )); then
            continue
        fi
        if [[ -z $line ]]; then
            break
        fi
        line=${line%%#*}                       # drop a trailing comment
        line=${line#"${line%%[![:space:]]*}"}  # drop the indentation
        if [[ -z $line || $line == *: || $line == .* ]]; then
            continue                           # comment, label or directive
        fi
        count=$((count + 1))
    done < "$1"
    echo "$count"
}

for level in "${levels[@]}"; do
    "$ferrite" bench/fib40.rs "$level" -o "$work/fib$level"
    "$ferrite" bench/fib40.rs "$level" -S -o "$work/fib$level.s"
    echo "== $level"
    for run in 1 2 3 4 5; do
        status=0
        TIMEFORMAT="run $run: %3R s"
        time { "$work/fib$level" || status=$?; }
        if (( status != expected_status )); then
            echo "error: exit status $status, expected $expected_status" >&2
            exit 1
        fi
    done
done

echo "== instructions in _fe_fib"
for level in "${levels[@]}"; do
    echo "$level: $(count_instructions "$work/fib$level.s")"
done
