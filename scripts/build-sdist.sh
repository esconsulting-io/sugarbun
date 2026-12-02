#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
python3 -m build --sdist --outdir "${1:-$ROOT/dist}" "$ROOT/bindings/python"
