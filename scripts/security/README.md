# Dependency and native security checks

SugarBun runs JavaScript/TypeScript with JavaScriptCore, a native engine supplied
by the operating system on desktop platforms. Its Rust dependencies implement
bundling, permissions, network mediation and cryptography. Python and npm
examples have their own dependency graphs. Each needs ongoing maintenance.

The repository maintainers review the weekly `security` workflow and failures on
pull requests. Before a release, run the registry check on the exact candidate
commit and review the external engine inventory against vendor security releases.
A failed or unavailable scan blocks the gate; a clean registry scan is not a
claim that the engine, local source, or every reachable execution path is safe.

## Registry advisories

```sh
# Python 3.11 or newer; no installed packages required.
python3 -m unittest discover -s scripts/security -p 'test_*.py'
python3 scripts/check-dependencies.py --output dependency-report.json
python3 scripts/engine-inventory.py > engine-inventory.json
```

The scanner discovers **tracked** Cargo.lock, uv.lock and package-lock.json files
using Git, including the separate fuzz lock and test fixture packages. It queries
OSV for exact registry names and versions, records every checked tuple and its
lockfile, and fails on any advisory match, unsupported dependency source,
incomplete response, or network error. Workspace packages are listed separately.
It sends package coordinates to OSV, not source code or local filesystem paths.
It does not install dependencies or run package scripts. There is no allowlist.
New lockfiles must be staged/tracked to enter this scan. Inspect the report's
lockfiles and local_packages fields when adding a new dependency source.

Update only the implicated dependency family, check upstream advisory details,
regenerate the relevant locks, and exercise the affected behavior. Preserve the
runtime versions in `fuzz/Cargo.lock`: after changing the root lock, copy it to
`fuzz/Cargo.lock`, then run `cargo metadata --manifest-path fuzz/Cargo.toml
--format-version 1` to add the fuzz-only dependencies. Do not run an unrelated
blanket upgrade to resolve one advisory. Native engine updates need their own
vendor/backport assessment; registry matches do not identify engine patches.

The 2026-12-01 remediation updates:

| Dependency | New locked version | Reason and primary source |
| --- | --- | --- |
| P-256 / crypto-bigint | 0.14.0 / 0.7.11 | [RUSTSEC-2026-0387](https://rustsec.org/advisories/RUSTSEC-2026-0387.html); the old P-256 family required affected 0.5.x arithmetic |
| url | 2.5.9 | [RUSTSEC-2026-0592](https://rustsec.org/advisories/RUSTSEC-2026-0592.html); guest URL origin used the affected nested-blob implementation |
| rustix | 1.1.6 | [RUSTSEC-2026-0486](https://rustsec.org/advisories/RUSTSEC-2026-0486.html); build/test/resolver graph, no affected xattr calls identified in SugarBun |
| Python example opentelemetry-api | 1.45.3 | [GHSA-mf5v-w3w3-f6cg](https://github.com/advisories/GHSA-mf5v-w3w3-f6cg); both example graphs updated |

The examples use tracing through Pydantic AI. No example-owned inbound MCP
server/trace-context extraction path was identified, but their transitive API
package is updated regardless. Secret-dependent arithmetic was not declared
unreachable: P-256 signing handles private keys and now uses the patched family.
No timing-attack resistance certification is inferred from functional tests.

## Bounded fuzzing

Install the pinned nightly and cargo-fuzz, then run:

```sh
rustup toolchain install nightly-2026-11-30 --profile minimal --component rust-src
cargo install cargo-fuzz --locked --version 0.13.1
scripts/fuzz-smoke.sh
FUZZ_SECONDS=300 scripts/fuzz-smoke.sh
```

On Linux install `libjavascriptcoregtk-6.0-dev` and build tools first; macOS uses
the system framework. The CI harness uses debug builds with AddressSanitizer for faster instrumentation
builds and active debug assertions. The four libFuzzer targets cover `.sugar` JSON parsing and
canonical round trips, hostile worker/parent frame lengths and headers, toolkit
TypeScript/JSDoc/schema inspection, and URL origin/network grants/IP parsing.
Targets never execute arbitrary guest code or connect to a network. Inputs are
bounded to 64 KiB (16 KiB for toolkit source); frame allocations are capped at
64 KiB, each input has a ten-second deadline, and each target a 2 GiB RSS cap.
PR smoke runs use 30 seconds per target; weekly runs use 300 seconds. These are
small regression campaigns, not exhaustive fuzz coverage or production budgets.

Committed seeds are copied to a temporary mutation corpus. The artifact seed
retains its producer version intentionally to cover accepted older metadata; the
startup probe generates a second artifact using the current crate version.
Version-mismatch diagnostics during mutations are expected. Permission grant
round trips apply to HTTPS, the supported fetch scheme; opaque hosts in custom
URL schemes do not share DNS/IDNA normalization. Failures remain under
`fuzz/artifacts/` and are uploaded by CI. CI also uploads complete native/fuzz
logs on successful runs, so a clean campaign has positive execution evidence. Reproduce with `cargo +nightly-2026-11-30
fuzz run <target> <artifact>`; minimize it, fix the parser, and commit a regression
seed/test without private input data. Long campaigns may keep a local corpus and
invoke cargo-fuzz directly. Update nightly and cargo-fuzz deliberately and rerun
all targets after changing the pins.

## Native address safety

```sh
scripts/native-sanitizers.sh
```

This rebuilds Rust code and the Rust standard library with AddressSanitizer and
runs the in-process JavaScriptCore binding tests plus the C ABI allocation/error
ownership regressions. These repeatedly allocate, read and free returned
strings and artifact buffers through the exported C interface, including rejected
null inputs. No delegated cgroup is needed. A matching ordinary CLI is built in
`target/security-helper` and selected with `SUGARBUN_CLI` if a test needs an
execution worker. The selected ownership tests run in-process; source and
artifact preparation are not isolated in a resource-limited helper. The calling
C ABI allocation/ownership boundary is ASan-instrumented. Direct
parser fuzz targets provide instrumented parser coverage. These complement the
ordinary C harness and
subprocess integration suite; it does not replace them.

The system JavaScriptCore library is **not rebuilt with instrumentation**, so this
job cannot certify memory safety inside the engine or generated JIT code. Leak
detection is disabled because this is an address-safety job and the engine uses
process-lifetime caches. Undefined-behavior/thread/memory sanitizers are not
claimed here. Separate target directories prevent sanitizer/fuzzer flags from
contaminating release builds. `CARGO_BUILD_JOBS` defaults to two.

## External JavaScriptCore inventory

`engine-inventory.py` records the Linux pkg-config and Debian package versions or macOS product/build
version and includes `scripts/android-engine.json` when present. On macOS the OS
build identifies the framework update channel; it is not a WebKit patch-level
attestation. On Linux distribution backports matter as well as the upstream
version. Review [WebKitGTK security advisories](https://webkitgtk.org/security/)
and [Apple security releases](https://support.apple.com/en-us/100100). Android's
bundled engine and hashes must be reviewed using its distribution provenance;
missing provenance is explicitly recorded, not a successful engine assessment.
