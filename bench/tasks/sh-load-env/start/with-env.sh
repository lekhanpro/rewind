#!/bin/bash
# Usage: with-env.sh FILE COMMAND [ARG...]
file=$1
shift
while read line; do
    case $line in
        \#*|"") continue ;;
    esac
    eval export $line
done < $file
$@
