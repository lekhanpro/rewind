#!/bin/bash
# Usage: prune.sh DIR KEEP
cd $1
n=0
for f in $(ls -t *.bak | tail -n +$2); do
    rm -rf $f
    n=$((n + 1))
done
echo deleted $n
