#!/usr/bin/env bash
# Builds bench/fib40.rs in every configuration in `configs`, times 5 runs of
# each with bash's `time`, and counts the instructions in _fe_fib in each.
#
# Usage: bench/run.sh   (from anywhere; needs as and ld, like ferrite)

set -euo pipefail
cd "$(dirname "$0")/.."

cargo build --quiet
ferrite=target/debug/ferrite
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

expected_status=203
configs=(-O0 -O1 -O2 "-O2 --no-regalloc")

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

for config in "${configs[@]}"; do
    name=${config// /}                         # a file name without spaces
    read -ra options <<< "$config"             # the options, split at spaces
    "$ferrite" bench/fib40.rs "${options[@]}" -o "$work/fib$name"
    "$ferrite" bench/fib40.rs "${options[@]}" -S -o "$work/fib$name.s"
    echo "== $config"
    for run in 1 2 3 4 5; do
        status=0
        TIMEFORMAT="run $run: %3R s"
        time { "$work/fib$name" || status=$?; }
        if (( status != expected_status )); then
            echo "error: exit status $status, expected $expected_status" >&2
            exit 1
        fi
    done
done

echo "== instructions in _fe_fib"
for config in "${configs[@]}"; do
    echo "$config: $(count_instructions "$work/fib${config// /}.s")"
done
