#!/usr/bin/env bash
# Everything CI runs on Linux, in order. Needs sudo once for the cgroup.
#
#   scripts/ci.sh
set -euo pipefail
cd "$(dirname "$0")/.."

cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo build
scripts/setup-cgroup.sh -- cargo test

VENV="${VENV:-$(mktemp -d)/venv}"
python3 -m venv "$VENV"
"$VENV/bin/pip" install -q maturin pytest
(cd bindings/python && VIRTUAL_ENV="$VENV" PATH="$VENV/bin:$PATH" maturin develop -q)
SUGARBUN_CLI="$PWD/target/debug/sugarbun" scripts/setup-cgroup.sh -- "$VENV/bin/pytest" -q bindings/python/tests

if "$VENV/bin/pip" install -q ziglang 2>/dev/null; then
  PYTHON="$VENV/bin/python" scripts/check-macos.sh
else
  echo "skipping the macOS type-check (ziglang not installable)"
fi
