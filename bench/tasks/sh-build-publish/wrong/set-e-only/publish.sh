#!/bin/bash
# Usage: publish.sh BUILD OUT
set -e
export TARGET=$(mktemp)
trap 'rm -f "$TARGET"' EXIT INT TERM
bash -c "$1" 2>&1 | tee build.log
[ -s "$TARGET" ] || exit 3
chmod 644 "$TARGET"
mv "$TARGET" "$2"
