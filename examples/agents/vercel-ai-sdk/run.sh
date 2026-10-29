#!/usr/bin/env bash
# Install the locked npm packages and run the Vercel AI SDK example against
# OpenRouter, end to end.
#
#   export OPENROUTER_API_KEY=...        # OPENROUTER_API_TOKEN works too
#   examples/agents/vercel-ai-sdk/run.sh                          # mode "text"
#   examples/agents/vercel-ai-sdk/run.sh --mode object
#   examples/agents/vercel-ai-sdk/run.sh --mode stream "Name three rivers."
#   examples/agents/vercel-ai-sdk/run.sh --mode all               # text, object, stream
#   examples/agents/vercel-ai-sdk/run.sh --model google/gemini-2.5-flash
#
# The CLI comes from $SUGARBUN_CLI, `sugarbun` on PATH, or target/{release,debug};
# with none of those it runs `cargo build --release`. On Linux, without
# $SUGARBUN_CGROUP, it re-runs itself inside scripts/setup-cgroup.sh (sudo once).
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(cd "$HERE/../../.." && pwd)"

usage() {
  sed -n '2,10s/^# \{0,1\}//p' "${BASH_SOURCE[0]}"
  exit "${1:-0}"
}

MODE=text
MODEL="${VERCEL_AI_SDK_MODEL:-}"
PROMPT=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --mode) MODE="${2:?--mode needs a value}"; shift 2 ;;
    --model) MODEL="${2:?--model needs a value}"; shift 2 ;;
    -h|--help) usage ;;
    --) shift; PROMPT="$*"; break ;;
    -*) echo "run.sh: unknown flag $1" >&2; usage 2 ;;
    *) PROMPT="$*"; break ;;
  esac
done
case "$MODE" in
  text|object|stream|all) ;;
  *) echo "run.sh: --mode must be text, object, stream, or all (got $MODE)" >&2; exit 2 ;;
esac

OPENROUTER_API_TOKEN="${OPENROUTER_API_TOKEN:-${OPENROUTER_API_KEY:-}}"
if [[ -z "$OPENROUTER_API_TOKEN" ]]; then
  echo "run.sh: set OPENROUTER_API_KEY (or OPENROUTER_API_TOKEN) to your OpenRouter key" >&2
  echo "        get one at https://openrouter.ai/keys" >&2
  exit 1
fi
export OPENROUTER_API_TOKEN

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
  args=(--mode "$MODE")
  [[ -n "$MODEL" ]] && args+=(--model "$MODEL")
  [[ -n "$PROMPT" ]] && args+=(-- "$PROMPT")
  exec "$REPO/scripts/setup-cgroup.sh" -- "${BASH_SOURCE[0]}" "${args[@]}"
fi

cd "$HERE"
echo "run.sh: npm ci --ignore-scripts" >&2
npm ci --ignore-scripts --no-audit --no-fund --loglevel=error >&2

if [[ "$MODE" == all ]]; then
  modes=(text object stream)
else
  modes=("$MODE")
fi
for mode in "${modes[@]}"; do
  json="$(node -e '
    const [mode, prompt, model] = process.argv.slice(1);
    const a = { mode };
    if (prompt) a.prompt = prompt;
    if (model) a.model = model;
    console.log(JSON.stringify(a));
  ' "$mode" "$PROMPT" "$MODEL")"
  echo "run.sh: sugarbun run vercel-ai-sdk.ts --args='$json'" >&2
  "$SUGARBUN_CLI" run \
    --allow-net=openrouter.ai \
    --allow-env=OPENROUTER_API_TOKEN \
    --timeout-s=60 \
    vercel-ai-sdk.ts \
    --args="$json"
done
