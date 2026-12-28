#!/bin/bash
# build.sh [DIRECTORY]: a page that converts videos with ffmpeg, by default in demo/ffmpeg. Needs a web
# server.
#
# FFMPEG=FILE: a static ffmpeg to use, otherwise the one that static.sh made is downloaded to build/. Needs curl, xz, node and `cargo
# build --release`.
set -e
here=$(cd "$(dirname "$0")" && pwd)
top=$here/../..
out=$(realpath -m "${1:-$top/demo/ffmpeg}")
c=$top/target/release/waself
b=$here/build
mkdir -p "$b/clips" "$b/ran" "$b/plain" "$out"
ffmpeg=${FFMPEG:-$b/ffmpeg-7.1.6}
if [ ! -e "$ffmpeg" ]; then
  # GPL: whoever distributes the program has to offer its source, which is in the same place.
  "$here/../get.sh" https://github.com/peterspackman/waself/releases/download/ffmpeg-7.1.6/ffmpeg.xz 156612d5bd2e338ed79e39c76f7cb401c11fde2c24ed7264ec48ce9397ed472a "$b/ffmpeg.xz"
  xz -dc "$b/ffmpeg.xz" > "$b/ffmpeg.new"
  chmod +x "$b/ffmpeg.new"
  mv "$b/ffmpeg.new" "$b/ffmpeg-7.1.6"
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
