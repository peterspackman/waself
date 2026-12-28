#!/bin/bash
# build.sh: writes the demo site to demo/. Needs `cargo build --release`, and Ubuntu or Debian; the other
# scripts download the programs.
set -e
cd "$(dirname "$0")/.."
mkdir -p demo
[ -e showcase/build/files ] || showcase/root.sh
export ROOT=$PWD/showcase/build/root
lists=$(mktemp -d)
trap 'rm -r "$lists"' EXIT
target/release/waself page bash less bc --root "$ROOT" -q --list "$lists/convert" -o demo/convert.html & a=$!
showcase/ffmpeg/build.sh > /dev/null & b=$!
MORE="--list $lists/conda" showcase/conda/build.sh > /dev/null & c=$!
wait $a; wait $b; wait $c
readme=$(dirname "$(realpath "${FFMPEG:-showcase/ffmpeg/build/ffmpeg}")")/readme.txt
cp showcase/index.html showcase/_headers demo/
showcase/sources.sh "$lists"/*
cp "$readme" demo/licenses/ffmpeg.txt
ls -l demo
