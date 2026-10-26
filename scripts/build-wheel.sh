#!/usr/bin/env bash
# Build the Python wheel with the sugarbun CLI inside it, so sugarbun.run()
# does not depend on PATH. The wheel does not vendor libjavascriptcoregtk;
# on Linux the distro package is a runtime dependency.
#
#   scripts/build-wheel.sh [extra maturin args, e.g. --features context]
set -euo pipefail
cd "$(dirname "$0")/.."

cargo build --release -p sugarbun-cli
mkdir -p bindings/python/python/sugarbun/_bin
cp target/release/sugarbun bindings/python/python/sugarbun/_bin/sugarbun
trap 'rm -rf bindings/python/python/sugarbun/_bin' EXIT

cd bindings/python
maturin build --release "$@"
