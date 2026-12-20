#!/usr/bin/env bash
# Native wheel, bundled CLI, full notices and target-specific SBOM.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"
# Keep the old --out/--compatibility interface for the release workflow.
OUT="$ROOT/dist"
while [[ $# -gt 0 ]]; do
  case "$1" in
    --out|-o|--compatibility)
      if [[ $# -lt 2 || -z "$2" || "$2" == -* ]]; then
        printf 'Missing value for %s\n' "$1" >&2
        exit 2
      fi
      ;;
  esac
  case "$1" in
    --out|-o) OUT="$2"; shift 2 ;;
    --compatibility) [[ "$2" == linux ]] || { echo 'External JSC wheels support only --compatibility linux' >&2; exit 2; }; shift 2 ;;
    *) echo "Unsupported wheel option: $1 (maturin arguments are fixed by the backend; use --out/-o and --compatibility linux)" >&2; exit 2 ;;
  esac
done
python3 -m build --wheel --outdir "$OUT" "$ROOT/bindings/python"
