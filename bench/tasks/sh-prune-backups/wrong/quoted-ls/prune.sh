#!/bin/bash
# Usage: prune.sh DIR KEEP
if [ $# -ne 2 ] || ! [[ $2 =~ ^[0-9]+$ ]] || ! [ -d "$1" ]; then
    echo "usage: prune.sh DIR KEEP" >&2
    exit 2
fi
cd -- "$1" || exit 2
n=0
status=0
while IFS= read -r f; do
    [ -f "$f" ] || continue
    if rm -f -- "$f"; then n=$((n + 1)); else status=1; fi
done < <(ls -tA -- | grep '\.bak$' | tail -n +$((10#$2 + 1)))
echo "deleted $n"
exit $status
