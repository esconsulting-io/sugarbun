# Contributing

Thanks for helping. Bug reports, fixes, and focused features are welcome.

- **Bugs.** Open an issue with the sugarbun commit or version, your platform, and the smallest tool or command that reproduces it.
- **Security problems.** Do not open a public issue. See [Reporting a vulnerability](docs/security.md#reporting-a-vulnerability).
- **Changes.** For anything beyond a small fix, open an issue first so we can agree on the approach. Keep pull requests focused, add a test that fails without the change, and run `scripts/ci.sh` before you push.
- **Design.** [docs/design.md](docs/design.md) has the goals, the non-goals, and the rules sugarbun follows. A change that crosses one of them (Node polyfills, a package manager, in-process evaluation) needs a discussion first.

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
