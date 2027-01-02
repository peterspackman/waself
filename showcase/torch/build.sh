#!/bin/bash
# build.sh [DIRECTORY]: a page that runs PyTorch, by default in demo/torch. Needs a web server.
#
# Installs the official PyTorch for CPUs and a Python to build/, with uv. Needs curl, node, xz and `cargo build
# --release`. ROOT: where to take the system's libraries from.
#
# `used` has the functions that the programs need, which are translated ahead of time. RECORD=1 makes it
# again, which takes as long as the rest: when PyTorch, the programs or what the translator finds changed.
set -eo pipefail
here=$(cd "$(dirname "$0")" && pwd)
top=$here/../..
out=$(realpath -m "${1:-$top/demo/torch}")
c=$top/target/release/waself
b=$here/build
home=$b/root/usr/torch
mkdir -p "$b"
rm -rf "$b/root" "$b/page" "$b/page.html"
mkdir -p "$home/bin" "$b/root"
for d in lib lib64 usr/lib usr/lib64 etc; do
  if [ -e "${ROOT:-}/$d" ]; then mkdir -p "$b/root/$(dirname $d)"; cp -a "${ROOT:-}/$d" "$b/root/$(dirname $d)/"; fi
done
say() { echo "$(date +%T) $*"; }

say "PyTorch"
export UV_PYTHON_INSTALL_DIR=$b/python UV_CACHE_DIR=$b/cache UV_PYTHON_PREFERENCE=only-managed
if ! command -v uv > /dev/null; then
  "$here/../get.sh" https://github.com/astral-sh/uv/releases/download/0.8.6/uv-x86_64-unknown-linux-gnu.tar.gz 5429c9b96cab65198c2e5bfe83e933329aa16303a0369d5beedc71785a4a2f36 "$b/uv.tar.gz"
  tar -xzf "$b/uv.tar.gz" -C "$b" --strip-components=1
  PATH=$PATH:$b
fi
env=$b/python/cpython-3.12.11-linux-x86_64-gnu
python=$env/bin/python3.12
if ! cmp -s "$here/requirements.txt" "$env/installed"; then
  rm -rf "$b/python"
  uv python install -q --no-bin 3.12.11
  uv pip install -q --python "$python" --break-system-packages --torch-backend cpu --require-hashes -r "$here/requirements.txt"
  # With names that are right in the page, and without times.
  sed -i "s|$env|/usr/torch|g" "$env"/lib/python3.12/_sysconfigdata*.py
  "$python" -m compileall -q -f -j 0 -s "$env" -p /usr/torch --invalidation-mode unchecked-hash "$env/lib/python3.12" > /dev/null || true
  cp "$here/requirements.txt" "$env/installed"
fi

# For the GPT examples. Shakespeare is in the public domain.
text=$b/shakespeare.txt
[ -e "$text" ] || "$here/../get.sh" https://raw.githubusercontent.com/karpathy/char-rnn/master/data/tinyshakespeare/input.txt 86c4e6aa9db7c042ec79f339dcb96d42b0075e16b8fc2e86bf0ca57e2dc565ed "$text"
# Made by train.py, in about two minutes on a GPU.
cp "$here/shakespeare.pt" "$b/"
# Where the programs find them.
cd "$b"

say "what the programs load"
runs=("$here"/examples/*.py "$here/common.py")
python3 "$here/pack.py" "${runs[@]}" > "$b/runs"
lib=lib/python3.12
export OMP_NUM_THREADS=1
PYTHONHOME=$env "$python" -v "$here/driver.py" < "$b/runs" 2>&1 | grep -aoE "$env/[^ '\"]*\.(pyc|so)" | sort -u > "$b/modules"
cat > "$b/maps.py" <<'Y'
import atexit, sys
def maps():
    with open(sys.argv[2], 'w') as f: f.write('\n'.join(sorted({l.split()[-1] for l in open('/proc/self/maps') if '.so' in l})))
atexit.register(maps)
exec(compile(open(sys.argv[1]).read(), sys.argv[1], 'exec'))
Y
PYTHONHOME=$env "$python" "$b/maps.py" "$here/driver.py" "$b/maps" < "$b/runs" > /dev/null
{
  cat "$b/modules" "$b/maps"
  echo
  sed -nE 's#/__pycache__/([^/]*)\.cpython-312\.pyc$#/\1.py#p' "$b/modules"
  echo "$env/$lib/os.py"
  # Links to what is loaded.
  find "$env/lib" "$env/$lib/site-packages/torch/lib" -maxdepth 1 -type l | while read -r l; do if grep -qxF "$(realpath "$l")" "$b/maps"; then echo "$l"; fi; done
} | { grep "^$env/" || true; } | sed "s|^$env/||" | sort -u > "$b/names"
tar -C "$env" -cf - -T "$b/names" | tar -C "$home" -xf -
mkdir -p "$home/$lib/lib-dynload" "$home/$lib/site-packages/torch/bin"
cp -L "$python" "$home/bin/python"
cp -L "$env/$lib/site-packages/torch/bin/torch_shm_manager" "$home/$lib/site-packages/torch/bin/"
cp "$here/driver.py" "$home/"

options=(/usr/torch/bin/python --lazy --root "$b/root" -a /usr/torch -a "$text=/root/shakespeare.txt" -a "$b/shakespeare.pt=/root/shakespeare.pt" -C /root -q -e PYTHONHOME=/usr/torch -e PYTHONDONTWRITEBYTECODE=1
  -e OMP_NUM_THREADS=1 -e OPENBLAS_NUM_THREADS=1 -e MALLOC_ARENA_MAX=1 -e MALLOC_PERTURB_=255 -e FREEZE=1)
node "$here/front.mjs" "$here" > "$b/front.html"
for f in freeze check; do cat "$top/web/engine.js" "$here/$f.mjs" > "$b/$f.mjs"; done
page() { rm -rf "$b/page" "$b/page.html"; "$c" "${options[@]}" --split --front "$b/front.html" --title "PyTorch in the browser" "$@" -o "$b/page.html"; }
freeze() { rm -rf "$b/out"; node --no-warnings --max-old-space-size=6000 "$b/freeze.mjs" "$b/page.html" "$b/root" "$b/out" /usr/torch/driver.py; }

# First without anything translated ahead of time, so that the programs show what they need after the
# import.
if [ -n "$RECORD" ]; then
  say "a page that translates everything when it is needed"
  page
  QUICK=1 freeze
  say "what the programs use"
  RECORD=$here/used node --no-warnings --stack-size=4000 "$b/check.mjs" "$b/out/index.html" "${runs[@]}" > "$b/said"
fi
say "the page"
page --used "$here/used"
freeze
say "the same programs in it"
node --no-warnings --stack-size=4000 "$b/check.mjs" "$b/out/index.html" "${runs[@]}" > "$b/said" 2> "$b/fetched"
cat "$b/fetched"
if grep -q "\.so" "$b/fetched"; then echo "the page lacks code that its programs use: run this with RECORD=1" >&2; fi
mkdir -p "$out"
rm -rf "$out/page" "$out"/state-* "$out/index.html"
cp -r "$b/out/." "$out/"
python3 "$here/licenses.py" "$env" "$b/names" "$out/licenses.html"
say "to see it: python3 -m http.server -d $out"
