#!/usr/bin/env bash
# Bounded CI campaign; longer local campaigns may override FUZZ_SECONDS.
set -euo pipefail
cd "$(dirname "$0")/.."
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target/security-fuzz}"
toolchain="${SECURITY_TOOLCHAIN:-nightly-2026-11-30}"
seconds="${FUZZ_SECONDS:-30}"
[[ "$seconds" =~ ^[1-9][0-9]*$ ]] || { echo 'FUZZ_SECONDS must be positive' >&2; exit 2; }
cargo +"$toolchain" metadata --locked --manifest-path fuzz/Cargo.toml --format-version 1 > /dev/null
lock_hash="$(shasum -a 256 fuzz/Cargo.lock)"
corpus="$(mktemp -d)"
trap 'rm -rf "$corpus"' EXIT
for target in artifact protocol toolkit permissions; do
  mkdir -p "$corpus/$target"
  cp fuzz/corpus/"$target"/* "$corpus/$target/"
  cargo +"$toolchain" fuzz run "$target" "$corpus/$target" --dev -- \
    -max_total_time="$seconds" -timeout=10 -rss_limit_mb=2048 -max_len=65536
  [[ "$(shasum -a 256 fuzz/Cargo.lock)" == "$lock_hash" ]] || { echo "Fuzz lock changed" >&2; exit 1; }
done
