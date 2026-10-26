#!/usr/bin/env bash
# Build the Python wheel with the sugarbun CLI inside it, so sugarbun.run()
# does not depend on PATH. The wheel does not vendor libjavascriptcoregtk;
# on Linux the distro package is a runtime dependency.
#
#   scripts/build-wheel.sh [extra maturin args, e.g. --features context]
set -euo pipefail
cd "$(dirname "$0")/.."

BIN_DIR="$PWD/bindings/python/python/sugarbun/_bin"
cargo build --release -p sugarbun-cli
mkdir -p "$BIN_DIR"
cp target/release/sugarbun "$BIN_DIR/sugarbun"
trap 'rm -rf "$BIN_DIR"' EXIT

cd bindings/python
maturin build --release "$@"
