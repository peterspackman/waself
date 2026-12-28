#!/bin/bash
# ci.sh: installs Rust and builds the demo site, on Cloudflare's build machines.
set -e
cd "$(dirname "$0")/.."
if ! command -v cargo > /dev/null; then
  curl -sSf https://sh.rustup.rs | sh -s -- -y -q --profile minimal
  . "$HOME/.cargo/env"
fi
rustup target add wasm32-unknown-unknown
cargo build --release
showcase/root.sh
# For xz, if there is none.
PATH=$PATH:$PWD/showcase/build/root/usr/bin showcase/build.sh
