#!/usr/bin/env bash
# Reproduce the benchmark results.
#
#   bench/run.sh            # criterion + CLI harness, writes bench/results/<date>.json
#   QUICK=1 bench/run.sh    # fewer iterations, for a smoke test
#
# Needs: the Rust toolchain, libjavascriptcoregtk-6.0-dev, python3, openssl,
# sudo once (for the delegated cgroup), and optionally deno on PATH or at
# ~/.deno/bin/deno for the comparison.
set -euo pipefail
cd "$(dirname "$0")/.."

PORT="${PORT:-8443}"
CERTS="${CERTS:-$(mktemp -d)}"
DENO_BIN="${DENO_BIN:-$(command -v deno || echo "$HOME/.deno/bin/deno")}"
OUT="bench/results/$(date -u +%Y-%m-%d)-$(uname -m).json"
ITER=30
HEAVY=10
if [[ -n "${QUICK:-}" ]]; then ITER=5; HEAVY=3; fi

cargo build --release -p sugarbun-cli
cargo build --release -p sugarbun --example run_stats

python3 bench/https_server.py --cert "$CERTS" --port "$PORT" &
SERVER=$!
trap 'kill $SERVER 2>/dev/null || true' EXIT
for _ in $(seq 50); do
  [[ -f "$CERTS/ca.pem" ]] && curl -s --cacert "$CERTS/ca.pem" "https://localhost:$PORT/json" >/dev/null && break
  sleep 0.1
done

export SUGARBUN_CLI="$PWD/target/release/sugarbun"
scripts/setup-cgroup.sh -- bash -c "
  set -e
  cargo bench -p sugarbun --bench engine -- --noplot
  python3 bench/cli_bench.py --sugarbun target/release/sugarbun --run-stats target/release/examples/run_stats \
    --deno '$DENO_BIN' --port $PORT --ca '$CERTS/ca.pem' --iterations $ITER --heavy-iterations $HEAVY --out '$OUT'
  python3 bench/report.py '$OUT' target/criterion > bench/RESULTS.md
"
echo "wrote $OUT and bench/RESULTS.md"
