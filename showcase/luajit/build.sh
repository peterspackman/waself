#!/bin/bash
# build.sh [FILE]: a page that shows what LuaJIT compiles, by default demo/luajit/index.html. Downloads LuaJIT to build/. Needs
# curl, tar, node and `cargo build --release`. ROOT: where to take the system's libraries from, instead of /.
# MORE: more options for the converter.
set -e
here=$(cd "$(dirname "$0")" && pwd)
top=$here/../..
page=$(realpath -m "${1:-$top/demo/luajit/index.html}")
version=2.1.1744318430-h280c20c_0
b=$here/build/$version
mkdir -p "$b" "$(dirname "$page")"
if [ ! -e "$b/bin/luajit" ]; then
  "$here/../get.sh" https://conda.anaconda.org/conda-forge/linux-64/luajit-$version.conda ba8559635ebee997cfb3fe3ade3131bcae487e4b6e858770c2f0dc597b700044 "$b/package"
  node "$here/unpack.mjs" "$b/package" info | tar -xf - -C "$b" info/licenses
  node "$here/unpack.mjs" "$b/package" pkg | tar -xf - -C "$b"
fi
node "$here/front.mjs" "$here" > "$b/front.html"
"$top/target/release/waself" "$b/bin/luajit" -a "$b/share/luajit-2.1=/opt/luajit" -a "$here/driver.lua=/opt/driver.lua" \
  -e "LUA_PATH=./?.lua;/opt/luajit/?.lua" -C /root --front "$b/front.html" --title "LuaJIT in the browser" \
  -q -o "$page" ${ROOT:+--root "$ROOT"} $MORE
ls -la "$page"
