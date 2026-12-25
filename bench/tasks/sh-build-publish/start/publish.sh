#!/bin/bash
# Usage: publish.sh BUILD OUT
export TARGET=/tmp/build-output
bash -c "$1" 2>&1 | tee -a build.log
if [ $? -ne 0 ]; then
    exit 1
fi
cat $TARGET > $2
chmod 644 $2
