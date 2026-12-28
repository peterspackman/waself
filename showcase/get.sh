#!/bin/bash
# get.sh URL SHA256 FILE: downloads a file that must have this checksum.
for wait in 15 45 0; do
  curl -sSfL --retry 3 -o "$3" "$1" && echo "$2  $3" | sha256sum -c --quiet && exit
  echo "$1: got $(stat -c %s "$3" 2>/dev/null || echo no) bytes, $(head -c 60 "$3" 2>/dev/null | tr -cd '[:print:]')" >&2
  rm -f "$3"
  sleep $wait
done
exit 1
