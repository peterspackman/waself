#!/bin/bash
# root.sh: unpacks the Ubuntu 24.04 packages that the demos use into build/root, without needing root.
# Lists their files in build/files: package, version, source, source version, path. Needs apt.
set -e
cd "$(dirname "$0")"
rm -rf build/root build/apt build/files
mkdir -p build/root build/apt/lists/partial build/apt/cache/archives/partial
cd build
: > apt/status
for s in noble noble-updates noble-security; do
  echo "deb [signed-by=/usr/share/keyrings/ubuntu-archive-keyring.gpg] http://archive.ubuntu.com/ubuntu $s main"
done > apt/sources.list
# Instead of the system's settings, whose hooks may need root.
cat > apt/apt.conf <<.
Dir::Etc::main "/dev/null";
Dir::Etc::parts "/dev/null";
Dir::Etc::sourcelist "$PWD/apt/sources.list";
Dir::Etc::sourceparts "/dev/null";
Dir::State "$PWD/apt";
Dir::State::status "$PWD/apt/status";
Dir::Cache "$PWD/apt/cache";
APT::Architecture "amd64";
APT::Architectures "amd64";
Acquire::Languages "none";
Acquire::Retries "3";
Debug::NoLocking "1";
.
export APT_CONFIG=$PWD/apt/apt.conf
apt-get -qq update
# The programs in the pages, and the libraries that convert.html offers to other programs.
apt-get -qq install -y -d --no-install-recommends base-files bash bc ca-certificates coreutils dash debianutils \
  diffutils file findutils gawk grep gzip less libc-bin nano ncurses-base ncurses-bin procps sed tar xz-utils \
  libacl1 libattr1 libblkid1 libbz2-1.0 libcap2 libcrypt1 libexpat1 libffi8 libgcc-s1 libgmp10 libgpm2 \
  liblz4-1 liblzma5 libmagic1t64 libmount1 libmpc3 libmpfr6 libncursesw6 libpcre2-8-0 libproc2-0 \
  libreadline8t64 libselinux1 libsmartcols1 libsqlite3-0 libssl3t64 libstdc++6 libtinfo6 libuuid1 \
  libzstd1 zlib1g > /dev/null
debs=apt/cache/archives
for d in $debs/base-files_*.deb $(ls $debs/*.deb | grep -v /base-files_); do
  dpkg-deb -x "$d" root
  about=$(dpkg-deb -W --showformat='${Package}\t${Version}\t${source:Package}\t${source:Version}' "$d")
  dpkg-deb --fsys-tarfile "$d" | tar -t | sed -n "s|^\.\(/.*[^/]\)$|$about\t\1|p" >> files
done
# What the packages' install scripts would do.
ln -sf gawk root/usr/bin/awk
ln -sf which.debianutils root/usr/bin/which
mkdir -p root/etc/ssl/certs
cat root/usr/share/ca-certificates/mozilla/*.crt > root/etc/ssl/certs/ca-certificates.crt
