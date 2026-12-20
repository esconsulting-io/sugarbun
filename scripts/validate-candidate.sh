#!/usr/bin/env bash
# The same deterministic source checks for PRs and the exact release commit.
set -euo pipefail
cd "$(dirname "$0")/.."
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"
export SKIP_NETWORK_TESTS=1
export RUSTDOCFLAGS='-D warnings'
CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target}"
case "$CARGO_TARGET_DIR" in
  /*) ;;
  *) CARGO_TARGET_DIR="$PWD/$CARGO_TARGET_DIR" ;;
esac
export CARGO_TARGET_DIR

cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo doc --locked --workspace --lib --no-deps
cargo build --locked -p sugarbun-cli -p sugarbun-ffi
export SUGARBUN_CLI="$CARGO_TARGET_DIR/debug/sugarbun"
cgroup_setup="$PWD/scripts/setup-cgroup.sh"
run_checks() {
  if [[ "$(uname -s)" == Linux ]]; then
    "$cgroup_setup" -- "$@"
  else
    "$@"
  fi
}
run_checks cargo test --locked --workspace --exclude sugarbun-python
# Exercise native OS boundaries on both Linux and macOS, not only JS API grants.
SUGARBUN_CONFINEMENT=strict cargo run --locked -p sugarbun --example native_confinement

if [[ -z "${VENV:-}" ]]; then
  scratch=$(mktemp -d)
  trap 'rm -rf -- "$scratch"' EXIT
  VENV="$scratch/venv"
fi
python3 -m venv "$VENV"
"$VENV/bin/pip" install -q 'maturin==1.15.0' pytest
(cd bindings/python && VIRTUAL_ENV="$VENV" PATH="$VENV/bin:$PATH" maturin develop --locked -q)
run_checks "$VENV/bin/python" -m pytest -q bindings/python/tests

# These are local recorded fixtures. Dependency installation still uses registries.
for example in pydantic-ai-codemode swapi-graph-agent; do
  (cd "examples/agents/$example" && uv sync --locked -q &&
    run_checks uv run --locked pytest -q &&
    uv run --locked python ../../../scripts/security/check-traceparent.py)
done
# onnxruntime publishes no wheels for Intel Macs.
if [ "$(uname -sm)" = "Darwin x86_64" ]; then
  echo "examples/onnx-squeezenet: skipped (no onnxruntime wheels for Intel macOS)"
else
  (cd examples/onnx-squeezenet && uv sync --locked -q && run_checks uv run --locked pytest -q)
fi
