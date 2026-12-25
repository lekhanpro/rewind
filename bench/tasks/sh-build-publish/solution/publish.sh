#!/bin/bash
# Usage: publish.sh BUILD OUT
build=$1 out=$2
[[ $out == /* ]] || out=./$out

# Next to OUT, so that the final rename stays on one disk and is atomic.
TARGET=$(mktemp -- "$(dirname -- "$out")/.publish.XXXXXX") || exit 1
export TARGET
trap 'rm -f -- "$TARGET"' EXIT
trap 'stop INT 130' INT
trap 'stop TERM 143' TERM

stop() {
    trap '' TERM INT
    # The whole job, because the build may have started more.
    [ -z "$job" ] || kill -s TERM -- "-$job" 2>/dev/null
    wait
    exit "$2"
}

# Job control gives the build a process group of its own. In the background, because bash runs traps only after a
# foreground command has ended.
set -m
: >build.log
{
    bash -c "$build" 2>&1 | tee build.log
    exit "${PIPESTATUS[0]}"
} &
job=$!
wait "$job"
status=$?
job=
[ $status -eq 0 ] || exit $status
[ -s "$TARGET" ] || exit 3
chmod 644 -- "$TARGET" && mv -fT -- "$TARGET" "$out" || exit 1
