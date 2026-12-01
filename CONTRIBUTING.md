# Contributing

Report bugs and propose changes through
[GitHub issues](https://github.com/esconsulting-io/sugarbun/issues). Include the
version/commit, OS/architecture, redacted `sugarbun info`, and a minimal
reproducer. Follow [SECURITY.md](SECURITY.md) for vulnerabilities. Project
maintainers review pull requests and releases through the repository; no
response SLA, named enforcement contact or adopted code of conduct is implied.
For larger changes, discuss the approach in an issue before implementation.

## Setup

Follow [installation](docs/installation.md) for Git, rustup, pinned Rust, C/C++
compiler, SDK/pkg-config and JavaScriptCore prerequisites. Node/npm are needed
by Rust integration tests that install example dependencies. Python 3.9+, venv,
maturin and pytest are needed for bindings. Install uv to run the Python agent
example suites; optional ziglang provides a Linux-to-macOS type-check only.
Native macOS validation still requires a Mac.

```sh
cargo fmt --all --check
cargo test -p sugarbun --lib
python3 scripts/check-docs.py
```

That is a focused development loop, not the full release suite. API/security
changes need relevant regression tests, docs and cross-platform evidence.

## Full local checks

Linux (delegated cgroup v2 is required by integration tests that assert caps):

```sh
cargo build --locked
scripts/setup-cgroup.sh -- cargo test --locked
scripts/ci.sh
```

`scripts/ci.sh` wraps the portable candidate validation on Linux and macOS and
requires Python, npm, uv and Rust. It runs formatting, lint, rustdoc, Rust/CLI/C,
Python and offline example checks; dependency installation still uses the network.

The cgroup helper uses sudo once and runs the host in a sibling of worker leaves.
Runtime hello-world can use a watchdog without cgroups; the integration suite
has stricter prerequisites. Linux strict confinement also needs the kernel
features in [security](docs/security.md). Do not silently opt out in release tests.

Native macOS:

```sh
cargo build --locked
cargo test --locked
cargo clippy --workspace --all-targets -- -D warnings
```

Python on either platform:

```sh
python3 -m venv .venv
. .venv/bin/activate
python -m pip install maturin pytest build
(cd bindings/python && maturin develop)
export SUGARBUN_CLI="$PWD/target/debug/sugarbun"
python -m pytest bindings/python/tests
python scripts/check-docs.py --cli "$SUGARBUN_CLI" --python
scripts/build-wheel.sh
```

On Linux prefix Python tests with `scripts/setup-cgroup.sh --` when checking
cgroup enforcement. Activating the venv makes maturin/build available to shell
scripts too. See [release runbook](docs/releasing.md) for artifact gates.

Rust integration tests invoke npm for AI SDK, page-to-Markdown and Pyodide
examples. `npm ci --ignore-scripts` still needs registry access. uv sync downloads
Python dependencies. `SKIP_NETWORK_TESTS=1` skips designated live endpoint/model
tests, not package downloads or local HTTPS fixtures. No paid model key is
required for the deterministic suite. Live examples are opt-in; never put keys
in fixtures or logs. Treat a reported skipped suite as incomplete evidence.

## Repository map and changes

- crates/sugarbun: preparation, policy, supervisor, worker and JavaScript APIs.
- crates/sugarbun-sys: platform JavaScriptCore bindings.
- crates/sugarbun-cli: commands, serve transport and bundled help.
- crates/sugarbun-ffi: generated C ABI and ownership tests.
- bindings/python: synchronous/async wrappers and packaging.
- docs, examples, scripts: user guides, fixtures and release tooling.

[Architecture](docs/architecture.md) identifies trust and unsafe/FFI boundaries.
Keep PRs focused; explain the failing behavior, change, compatibility and tests.
Update canonical docs and run `python3 scripts/check-docs.py`. After changing
Python public signatures, run `python3 scripts/generate-python-reference.py`
and commit the reference. After changing C ABI declarations, regenerate with
`UPDATE_HEADER=1 cargo test -p sugarbun-ffi header` and check the ABI version.

Contributions are reviewed under the repository's [MIT license](LICENSE);
contributors must have rights to submit their work. No CLA is added here.
Roadmap discussions belong in issues; proposed work is not a delivery promise.
Current release priorities are verified isolation, installable artifacts and
reproducible checks. See [releasing](docs/releasing.md) for owner-only actions.

Dependency, native sanitizer and fuzz maintenance commands are documented in
[security checks](scripts/security/README.md). They complement ordinary tests;
external JavaScriptCore inventory is separate from registry advisory scans.
