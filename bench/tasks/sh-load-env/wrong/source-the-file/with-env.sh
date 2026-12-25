#!/bin/bash
# Usage: with-env.sh FILE COMMAND [ARG...]
file=$1
shift
number=0
while IFS= read -r line || [ -n "$line" ]; do
    number=$((number + 1))
    line=${line%$'\r'}
    [[ $line =~ ^[[:space:]]*(#|$) ]] && continue
    if ! [[ $line =~ ^[[:space:]]*(export )?[A-Za-z_][A-Za-z0-9_]*= ]]; then
        echo "$file, line $number: expected NAME=VALUE" >&2
        exit 2
    fi
done <"$file" || exit 2
set -a
source <(sed 's/\r$//' "$file") || exit 2
set +a
exec "$@"
