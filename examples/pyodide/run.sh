#!/usr/bin/env bash
# Run a Python program, read from stdin, with Pyodide inside sugarbun.
#
#   examples/pyodide/run.sh < examples/pyodide/timeseries.py
#   echo 'print("hello from Python")' | examples/pyodide/run.sh
#   examples/pyodide/run.sh -- --ca-cert=/path/to/proxy-ca.pem < script.py
#
# stdout is the run's JSON: {"stdout": "<what the program printed>",
# "result": <its last expression>}. Arguments after -- go to `sugarbun run`.
#
# The CLI comes from $SUGARBUN_CLI, `sugarbun` on PATH, or target/{release,debug};
# with none of those it runs `cargo build --release`. On Linux, without
# $SUGARBUN_CGROUP, it re-runs itself inside scripts/setup-cgroup.sh (sudo once).
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(cd "$HERE/../.." && pwd)"

usage() {
  sed -n '2,13s/^# \{0,1\}//p' "${BASH_SOURCE[0]}"
  exit "${1:-0}"
}

EXTRA=()
while [[ $# -gt 0 ]]; do
  case "$1" in
    -h|--help) usage ;;
    --) shift; EXTRA=("$@"); break ;;
    *) echo "run.sh: unknown argument $1 (the program comes on stdin)" >&2; usage 2 ;;
  esac
done

if [[ -t 0 ]]; then
  echo "run.sh: pipe a Python program in on stdin" >&2
  usage 2
fi

for tool in node npm; do
  if ! command -v "$tool" >/dev/null; then
    echo "run.sh: $tool is not on PATH; install Node.js 18 or newer" >&2
    exit 1
  fi
done

if [[ -z "${SUGARBUN_CLI:-}" ]]; then
  if command -v sugarbun >/dev/null; then
    SUGARBUN_CLI="$(command -v sugarbun)"
  elif [[ -x "$REPO/target/release/sugarbun" ]]; then
    SUGARBUN_CLI="$REPO/target/release/sugarbun"
  elif [[ -x "$REPO/target/debug/sugarbun" ]]; then
    SUGARBUN_CLI="$REPO/target/debug/sugarbun"
  elif command -v cargo >/dev/null; then
    echo "run.sh: no sugarbun CLI found, building it (cargo build --release)" >&2
    (cd "$REPO" && cargo build --release)
    SUGARBUN_CLI="$REPO/target/release/sugarbun"
  else
    echo "run.sh: no sugarbun CLI. Set SUGARBUN_CLI, put sugarbun on PATH, or install Rust" >&2
    echo "        and run 'cargo build --release' in $REPO" >&2
    exit 1
  fi
fi
if [[ ! -x "$SUGARBUN_CLI" ]]; then
  echo "run.sh: SUGARBUN_CLI=$SUGARBUN_CLI is not an executable" >&2
  exit 1
fi
export SUGARBUN_CLI

if [[ "$(uname -s)" == Linux && -z "${SUGARBUN_CGROUP:-}" ]]; then
  # stdin is inherited, so the program still arrives.
  exec "$REPO/scripts/setup-cgroup.sh" -- "${BASH_SOURCE[0]}" -- ${EXTRA[@]+"${EXTRA[@]}"}
fi

# Read the program before anything else can touch stdin.
args="$(node -e '
  let code = "";
  process.stdin.setEncoding("utf8");
  process.stdin.on("data", (d) => (code += d));
  process.stdin.on("end", () => console.log(JSON.stringify({ code })));
')"

cd "$HERE"
if [[ ! -d node_modules/pyodide ]]; then
  echo "run.sh: npm ci --ignore-scripts" >&2
  npm ci --ignore-scripts --no-audit --no-fund --loglevel=error >&2
fi

# The interpreter's .wasm is 9.6 MB, so the default 1 MiB body cap is too
# small; 32 MiB leaves room for packages bigger than pandas. timeseries.py
# peaks between 320 and 384 MiB.
"$SUGARBUN_CLI" run pyodide.ts \
  --allow-net=cdn.jsdelivr.net \
  --max-body-mb=32 \
  --memory-mb=512 \
  --timeout-s=120 \
  --args="$args" \
  ${EXTRA[@]+"${EXTRA[@]}"}
