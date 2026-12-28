#!/bin/bash
# build.sh [conda.html]: a page with bash and micromamba, which needs a web server. Downloads micromamba to build/. Needs curl and
# `cargo build --release`. ROOT: where to take the system's programs from, instead of /. MORE: more options
# for the converter.
set -e
here=$(cd "$(dirname "$0")" && pwd)
top=$here/../..
page=$(realpath -m "${1:-$top/demo/conda.html}")
version=2.10.0-1
mkdir -p "$here/build/$version" "$(dirname "$page")"
cd "$here/build/$version"
if [ ! -e bin/micromamba ]; then
  "$here/../get.sh" https://conda.anaconda.org/conda-forge/linux-64/micromamba-$version.tar.bz2 ac4e93e4e20c41525042e7c789efc6a3a615a954dfed52afebe83ddafe4199ad package
  tar -xjf package bin/micromamba
fi

args=(bash -a "$PWD/bin/micromamba=/usr/bin/micromamba")
for p in sh ls cat head tail less grep sed awk sort uniq wc tr cut find xargs mkdir rmdir rm cp mv ln \
  touch chmod basename dirname readlink realpath env uname date sleep ps kill du df tar gzip which file clear tput nano seq tee diff; do
  [ -x "$ROOT/usr/bin/$p" ] && args+=(-p /usr/bin/$p)
done
# conda packages bring everything but libc. PyPI wheels expect libstdc++ as well.
lib=/usr/lib/x86_64-linux-gnu
for l in util.so.1 rt.so.1 dl.so.2 pthread.so.0 resolv.so.2 anl.so.1 m.so.6 mvec.so.1 nsl.so.1 \
  nss_dns.so.2 nss_files.so.2 BrokenLocale.so.1 stdc++.so.6 gcc_s.so.1; do
  [ -e "$ROOT$lib/lib$l" ] && args+=(-p $lib/lib$l)
done
# Use the index of current packages, as the whole one is too large. micromamba needs 1.5 GB for a
# moment, so it gets a machine of its own. One malloc arena, since threads take turns.
mkdir -p "${page%.html}"
rm -f "${page%.html}"/*-????????
"$top/target/release/waself" "${args[@]}" -a /usr/lib/locale/C.utf8 \
  -a /etc/ssl/certs/ca-certificates.crt -a "$here/condarc=/root/.condarc" -a "$here/pip.conf=/etc/pip.conf" -a "$here/bashrc=/root/.bashrc" \
  -e MAMBA_ROOT_PREFIX=/opt/conda -e MALLOC_ARENA_MAX=1 -e WASELF_APART=micromamba -e LANG=C.UTF-8 -C /root \
  --fetch /repodata.json=/current_repodata.json --keep conda --title "conda in a web page" --lazy --split -q -o "$page" ${ROOT:+--root "$ROOT"} $MORE
ls -la "$page"
