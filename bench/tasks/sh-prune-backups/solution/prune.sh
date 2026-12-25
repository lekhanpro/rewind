#!/bin/bash
# Usage: prune.sh DIR KEEP
export LC_ALL=C

die() {
    printf 'prune.sh: %s\n' "$1" >&2
    exit 2
}

[ $# -eq 2 ] || die "usage: prune.sh DIR KEEP"
dir=$1 keep=$2
[[ $keep =~ ^[0-9]+$ ]] || die "KEEP must be a whole number, not '$keep'"
while [[ $keep == 0?* ]]; do keep=${keep#0}; done
[ -d "$dir" ] || die "no folder '$dir'"
[[ $dir == /* ]] || dir=./$dir

# Zero bytes are the only thing that cannot be in a name. %T@ has the time with all its digits.
mapfile -d '' -t files < <(
    find "$dir/" -mindepth 1 -maxdepth 1 -type f -name '*.bak' -printf '%T@ %f\0' | sort -z -k1,1nr -k2r
)

n=0 status=0
# More digits than bash can count with means more than there can be files.
[ ${#keep} -le 18 ] || keep=${#files[@]}
for ((i = keep; i < ${#files[@]}; i++)); do
    if rm -f -- "$dir/${files[i]#* }"; then
        n=$((n + 1))
    else
        status=1
    fi
done
echo "deleted $n"
exit $status
