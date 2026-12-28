#!/bin/bash
# build.sh [DIRECTORY]: a page that converts videos with ffmpeg, by default in demo/ffmpeg. Needs a web
# server.
#
# FFMPEG=FILE: a static ffmpeg to use, otherwise downloaded to build/. Needs curl, xz, node and `cargo
# build --release`.
set -e
here=$(cd "$(dirname "$0")" && pwd)
top=$here/../..
out=$(realpath -m "${1:-$top/demo/ffmpeg}")
c=$top/target/release/waself
b=$here/build
mkdir -p "$b/clips" "$b/ran" "$b/plain" "$out"
ffmpeg=${FFMPEG:-$b/ffmpeg}
if [ ! -e "$ffmpeg" ]; then
  # GPL: whoever distributes the program has to offer its source.
  curl -sSfL --retry 3 -o "$b/package" https://johnvansickle.com/ffmpeg/releases/ffmpeg-7.0.2-amd64-static.tar.xz
  echo "abda8d77ce8309141f83ab8edf0596834087c52467f6badf376a6a2a4c87cf67  $b/package" | sha256sum -c --quiet
  tar -xJf "$b/package" -C "$b" --strip-components=1 --no-same-owner
fi
# So that the page has it as /usr/bin/ffmpeg.
mkdir -p "$b/root/usr/bin"
cp "$ffmpeg" "$b/root/usr/bin/ffmpeg"

# The names of the parts differ from build to build.
rm -f "$out"/ffmpeg[.-]* "$b"/plain/ffmpeg[.-]*

# One malloc arena: others reserve address space, which takes memory in wasm.
# Records which parts each run uses, with a page that has no profile yet.
program=/usr/bin/ffmpeg
$c "$program" --root "$b/root" --far "$program" -e MALLOC_ARENA_MAX=1 -C /root -q -o "$b/plain/index.html"
cat "$top/web/engine.js" "$here/train.mjs" > "$b/train.mjs"
names() { grep -oE '^[a-z0-9-]+:' "$here/runs.txt" | tr -d : | sort -u; }
run() { HERE=$here xargs -P "$(($(nproc) / 3 + 1))" -n 1 node --no-warnings --stack-size=4000 "$b/train.mjs" "$b/plain/index.html" "$b"; }
echo clip-raw | run
names | grep '^clip-' | grep -v raw | run
names | grep -v '^clip-' | run
ran=()
for n in $(names | grep -v '^clip-'); do ran+=(--ran "$n=$b/ran/$n"); done
$c "$program" --root "$b/root" --far "$program" "${ran[@]}" --front "$here/front.html" --title "ffmpeg in the browser" -e MALLOC_ARENA_MAX=1 -C /root -o "$out/index.html"
echo "To see it: python3 -m http.server -d $out"
