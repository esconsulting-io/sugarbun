#!/usr/bin/env bash
# Native kernel tests, with watchdog memory mode so no cgroup delegation is
# needed. Run in a disposable Linux VM/container, not in a constrained host
# process. Strict failures are failures, never skips.
set -euo pipefail
cd "$(dirname "$0")/.."
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"
export SUGARBUN_CONFINEMENT=strict
unset SUGARBUN_CGROUP
cargo run --locked -p sugarbun --example native_confinement
cargo test --locked -p sugarbun-cli --test linux_confinement -- --test-threads=1
