#!/bin/bash
# ci.sh: builds the demo site on a bare Ubuntu 24.04 with node, as on Cloudflare's build machines.
set -e
cd "$(dirname "$0")/.."
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
# The programs in the pages, and the libraries that convert.html offers to other programs.
apt-get install -qq -y --no-install-recommends build-essential ca-certificates curl bzip2 xz-utils \
  bc file gawk less nano procps libexpat1 libffi8 libgmp10 libgpm2 libmagic1t64 libmpc3 libmpfr6 \
  libncursesw6 libreadline8t64 libsqlite3-0 libssl3t64 libstdc++6 > /dev/null
if ! command -v cargo > /dev/null; then
  curl -sSf https://sh.rustup.rs | sh -s -- -y -q --profile minimal
  . "$HOME/.cargo/env"
fi
rustup target add wasm32-unknown-unknown
cargo build --release
showcase/build.sh
