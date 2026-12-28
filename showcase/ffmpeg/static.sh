#!/bin/bash
# static.sh DIRECTORY: builds the ffmpeg of the demo, one static Linux program, from Debian 13's source
# packages and libraries. Also puts the source of everything in it into the directory. Needs Docker.
#
# The packages come from a snapshot, so that it gives the same versions later.
set -e
out=$(mkdir -p "$1" && realpath "$1")
cp "$0" "$out/build.sh"
exec docker run --rm -i -v "$out:/out" -e OWNER="$(id -u):$(id -g)" debian:13-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979 bash -s <<'EOF'
set -e
export DEBIAN_FRONTEND=noninteractive
at=http://snapshot.debian.org/archive
rm -f /etc/apt/sources.list.d/*
for s in "$at/debian/20261228T000000Z trixie" "$at/debian/20261228T000000Z trixie-updates" "$at/debian-security/20261228T000000Z trixie-security"; do
  for t in deb deb-src; do echo "$t [check-valid-until=no signed-by=/usr/share/keyrings/debian-archive-keyring.gpg] $s main"; done
done > /etc/apt/sources.list
apt() { apt-get -qq -o Acquire::Retries=5 -o APT::Sandbox::User=root "$@"; }
apt update
libraries="libx264-dev libx265-dev libvpx-dev libopus-dev libmp3lame-dev libaom-dev libvorbis-dev libogg-dev zlib1g-dev libnuma-dev"
apt install -y --no-install-recommends build-essential dpkg-dev nasm meson ninja-build pkg-config xz-utils $libraries > /dev/null

mkdir -p /build/sources /build/work
cd /build/sources
{
  dpkg-query -W -f '${source:Package}=${source:Version}\n' $libraries libc6-dev libstdc++-14-dev
  apt-cache showsrc --only-source ffmpeg dav1d | awk '/^Package:/ { p = $2 } /^Version:/ { print p "=" $2 }' | sort -V | awk -F= '{ v[$1] = $0 } END { for (p in v) print v[p] }'
} | sort -u > /out/versions.txt
apt source --download-only $(cat /out/versions.txt)
cd /build/work
for p in ffmpeg dav1d; do dpkg-source -x ../sources/${p}_*.dsc $p > /dev/null; done

lib=/usr/lib/x86_64-linux-gnu
# Debian has no static dav1d, and there is no static libgcc_s.
(cd dav1d && meson setup build --default-library=static --buildtype=release --prefix=/usr --libdir=lib/x86_64-linux-gnu -Denable_tools=false -Denable_tests=false && ninja -C build install) > /dev/null
sed -i 's/-lgcc_s//g' $lib/pkgconfig/x265.pc
cd ffmpeg
./configure --enable-gpl --disable-autodetect --disable-network --disable-doc --disable-debug --disable-ffplay --disable-ffprobe --enable-zlib \
  --enable-libx264 --enable-libx265 --enable-libvpx --enable-libaom --enable-libdav1d --enable-libopus --enable-libmp3lame --enable-libvorbis \
  --pkg-config-flags=--static --extra-ldflags='-static -no-pie' --extra-libs='-lpthread -lm -lstdc++' > /dev/null
make -j"$(nproc)" ffmpeg > /dev/null 2>&1 || make ffmpeg
xz -T0 -9 -c ffmpeg > /out/ffmpeg.xz
cp COPYING.GPLv2 COPYING.GPLv3 /out
for f in ../../sources/*.debian.tar.xz; do
  name=${f##*/}
  printf '==== %s\n\n' "${name%.debian.tar.xz}"
  tar -xOf "$f" debian/copyright
  echo
done > /out/copyright.txt
tar -cf /out/sources.tar -C /build sources
cd /out
sha256sum ffmpeg.xz sources.tar > SHA256SUMS
chown "$OWNER" ./*
cat versions.txt SHA256SUMS
EOF
