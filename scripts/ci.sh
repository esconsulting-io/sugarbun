#!/usr/bin/env bash
# Contributor entry point, identical to the candidate source gate on Linux/macOS.
set -euo pipefail
exec "$(dirname "$0")/validate-candidate.sh" "$@"
