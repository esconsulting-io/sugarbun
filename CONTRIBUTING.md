# Contributing

The plan is [docs/decisions.md](docs/decisions.md). Decisions in that file are settled. Anything marked **proposal** is a default, not a decision anyone has signed. If a default is wrong, the open question is the place to say so. What the code does today, and the calls it made that the plan does not cover, are in [docs/implementation.md](docs/implementation.md).

How a run is put together is in [docs/architecture.md](docs/architecture.md). The threat model is in [docs/security.md](docs/security.md).

## Build and test (Linux)

```bash
sudo apt-get install libjavascriptcoregtk-6.0-dev   # Debian 13 / Ubuntu 24.04
cargo build                                        # rust-toolchain.toml pins the compiler
scripts/setup-cgroup.sh -- cargo test              # isolated runs need a delegated cgroup v2
scripts/ci.sh                                      # everything CI runs: fmt, clippy, tests, Python, macOS type-check
```

The tests expect `SUGARBUN_CGROUP` (without it, runs fall back to a memory watchdog, and the tests that check cgroup caps fail). `scripts/setup-cgroup.sh` creates `/sys/fs/cgroup/sugarbun` for your user (sudo once). With `--`, it runs the command from `/sys/fs/cgroup/sugarbun/host`, which is where a supervisor has to live.

The package tests do not need `npm`: sugarbun never runs a package manager, and the fixtures commit their `node_modules`.

Python bindings:

```bash
python3 -m venv .venv && .venv/bin/pip install maturin pytest
(cd bindings/python && VIRTUAL_ENV=$PWD/../../.venv ../../.venv/bin/maturin develop)
SUGARBUN_CLI=$PWD/target/debug/sugarbun scripts/setup-cgroup.sh -- .venv/bin/pytest bindings/python/tests
scripts/build-wheel.sh                             # wheel with the CLI inside
```

macOS cannot be run from the Linux VM. The `macos` CI job builds and runs the Rust tests on a real Mac (GitHub `macos-15`, Apple Silicon). `scripts/check-macos.sh` type-checks the macOS backend from Linux (it needs `pip install ziglang`).

The C header `crates/sugarbun-ffi/include/sugarbun.h` is generated. After changing the ABI, run `UPDATE_HEADER=1 cargo test -p sugarbun-ffi header`.

Benchmarks: `bench/run.sh`, see [bench/README.md](bench/README.md).

Releases: [docs/releasing.md](docs/releasing.md).
