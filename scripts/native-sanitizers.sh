#!/usr/bin/env bash
# AddressSanitizer over Rust/native boundary tests; prebuilt JSC is not instrumented.
set -euo pipefail
cd "$(dirname "$0")/.."
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"
# Preparation has production resource limits incompatible with ASan shadow memory.
# Build a matching ordinary helper; only the calling native boundary is instrumented.
helper_target="$PWD/target/security-helper"
CARGO_TARGET_DIR="$helper_target" RUSTFLAGS="" cargo build --locked -p sugarbun-cli
export SUGARBUN_CLI="$helper_target/debug/sugarbun"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target/security-asan}"
toolchain="${SECURITY_TOOLCHAIN:-nightly-2026-11-30}"
target="$(rustc +"$toolchain" -vV | sed -n 's/^host: //p')"
export RUSTFLAGS="-Zsanitizer=address -Cdebuginfo=1"
# JSC uses process-lifetime caches. This job checks address safety, not leaks.
export ASAN_OPTIONS="detect_leaks=0:abort_on_error=1"
cargo +"$toolchain" test --locked -Zbuild-std --target "$target" -p sugarbun --lib engine:: -- --test-threads=1
cargo +"$toolchain" test --locked -Zbuild-std --target "$target" -p sugarbun-ffi --test native_boundary -- --test-threads=1
