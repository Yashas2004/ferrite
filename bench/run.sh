#!/usr/bin/env bash
# Builds each benchmark in every configuration in `configs`, times 5 runs
# of each with bash's `time`, and reports the median, with the number of
# instructions in each benchmark's hot function.
#
# Runs are pinned to one CPU with taskset, when it is installed: on a
# hybrid CPU, a run moved between a performance and an efficiency core
# can take half as long again, which swamps the differences measured.
#
# Usage: bench/run.sh   (from anywhere; needs as and ld, like ferrite)

set -euo pipefail
cd "$(dirname "$0")/.."

cargo build --quiet
ferrite=target/debug/ferrite
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# Each benchmark: its name, the exit status it must return, and the
# function whose instructions are counted.
benchmarks=("fib40 203 _fe_fib" "primes 64 _fe_count_primes")
configs=(-O0 -O1 -O2 "-O2 --no-regalloc")
runs=5
pin=()
if command -v taskset > /dev/null; then
    pin=(taskset -c 2)
fi

# Counts the instructions of function $2 in assembly file $1: the lines
# from its label to the blank line that ends it, minus comments, labels
# and directives.
count_instructions() {
    local inside=0 count=0 line
    while IFS= read -r line; do
        if [[ $line == "$2:" ]]; then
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

# Runs executable $1 `runs` times, checking each exit status is $2, and
# prints the median wall-clock time in seconds.
median_time() {
    local times=() status run
    for (( run = 1; run <= runs; run++ )); do
        status=0
        TIMEFORMAT=%3R
        { time { "${pin[@]}" "$1" > /dev/null || status=$?; }; } 2> "$work/time"
        if (( status != $2 )); then
            echo "error: $1 exited with $status, expected $2" >&2
            exit 1
        fi
        times+=("$(< "$work/time")")
    done
    printf '%s\n' "${times[@]}" | sort -n | sed -n "$(( (runs + 1) / 2 ))p"
}

for benchmark in "${benchmarks[@]}"; do
    read -r name expected function <<< "$benchmark"
    echo "== bench/$name.rs: median of $runs runs, and instructions in $function"
    for config in "${configs[@]}"; do
        file=$work/$name${config// /}              # a file name without spaces
        read -ra options <<< "$config"             # the options, split at spaces
        "$ferrite" "bench/$name.rs" "${options[@]}" -o "$file"
        "$ferrite" "bench/$name.rs" "${options[@]}" -S -o "$file.s"
        printf '%-20s %7s s %5s instructions\n' "$config" \
            "$(median_time "$file" "$expected")" \
            "$(count_instructions "$file.s" "$function")"
    done
done
