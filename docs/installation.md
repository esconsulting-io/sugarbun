# Installation

This page describes this source revision, not a promise that every package is
published. The [GitHub release list](https://github.com/esconsulting-io/sugarbun/releases)
is the inventory of available archives. Do not infer PyPI availability from a
GitHub release. The original RC1 predates bundled help and stateful Python APIs
and has been withdrawn from distribution; its tag and assets are preserved for
maintainers.

## Platform and distribution matrix

The corrected packaging below is for the next release built from this revision.
It does not retroactively describe RC1: those Linux wheels carried manylinux
tags despite an external engine, and no macOS wheels were built there.

| Platform | CLI / Python | JavaScriptCore | Evidence and limits |
| --- | --- | --- | --- |
| Linux glibc x86_64 / aarch64 | Source builds; inspect each release's assets | distro `libjavascriptcoregtk-6.0` | Ubuntu 24.04 and Debian 13 build targets; external runtime required |
| macOS Apple Silicon | Source/release CLI and native macOS wheels | system framework | native CI on macOS 15; not a verified minimum OS claim |
| macOS Intel | Unsupported | — | no CI, release builds, or wheels; do not infer coverage from Apple Silicon |
| Android arm64 | Internal-only shared library; public binaries blocked by engine provenance gate | separately packaged Android JSC | see Android guide and release provenance |
| Windows / Linux musl | Unsupported | — | no compatible worker backend |

Python requires 3.9 or newer (see the package metadata). Rust crates are source
embedding components; this guide does not advertise a supported crates.io install.
Linux release wheels use `linux_*` tags and are distributed through GitHub, not as portable manylinux wheels on PyPI. The Ubuntu 24.04 build baseline is glibc 2.39; the runtime package is `libjavascriptcoregtk-6.0-1`. For binary/wheel compatibility, inspect the release notes and platform tag:
the presence of glibc alone is insufficient. Install the JSC runtime even when
the CLI is bundled in a wheel. See [release packaging](releasing.md).

## Build the CLI from source

Install Git and the Rust toolchain manager (`rustup`) using their official
installation instructions. This repository's `rust-toolchain.toml` selects the
compiler; Cargo downloads it on first use. Builds download Rust dependencies.

Ubuntu 24.04 / Debian 13 prerequisites:

```sh
sudo apt-get update
sudo apt-get install build-essential pkg-config git python3 python3-venv libjavascriptcoregtk-6.0-dev
```

macOS prerequisites (the Command Line Tools supply the compiler and SDK):

```sh
xcode-select --install
```

Then, on either platform:

```sh
git clone https://github.com/esconsulting-io/sugarbun.git
cd sugarbun
cargo build --locked --release -p sugarbun-cli
export PATH="$PWD/target/release:$PATH"
sugarbun --version
sugarbun info
```

Before the first Linux evaluation, the host must provide Linux 6.2+ with
Landlock ABI >=3 enabled, seccomp, and permitted user/network namespaces.
Ubuntu 24.04 may additionally require per-executable AppArmor authorization.
Follow the [scoped Linux deployment setup](guides/deployment.md#linux-user-namespace-policy),
which installs the binary at `/usr/local/bin/sugarbun`, authorizes only that path
and checks `info`. The strict confinement probe must report available with all
three layers active. No compatibility fallback is selected for this tutorial.
macOS strict mode additionally requires its Nono/Seatbelt policy to install.
Run `sugarbun info` and confirm it reports `seatbelt: true` before continuing.
An already-sandboxed launcher can prevent policy installation; see the
[deployment guidance](guides/deployment.md).

After that host setup:

```sh
sugarbun eval '1 + 1'
# stdout: 2
```

Clone a tag with `git clone --branch TAG ...` when reproducing a release. The
PATH setting lasts for the current shell; copy the binary to a directory on your
PATH for a permanent install. No cgroup is required for the first result:
[resource enforcement](security.md#memory-cpu-and-time) explains the fallback.
An explicitly configured but invalid `SUGARBUN_CGROUP` is an error.

## Build the Python binding

From the repository root after building the CLI:

```sh
python3 -m venv .venv
. .venv/bin/activate
python -m pip install maturin
(cd bindings/python && maturin develop --release)
export SUGARBUN_CLI="${SUGARBUN_CLI:-$PWD/target/release/sugarbun}"
python -c 'import sugarbun; print(sugarbun.Context().eval("1 + 1"))'
# 2
```

The source binding uses the CLI you just built. Keep the authorized
`/usr/local/bin/sugarbun` override when following the Ubuntu AppArmor setup;
pointing back at an unauthorized build path would fail strict startup. CLI discovery in Python is:
explicit `cli=`, then `SUGARBUN_CLI`, then a packaged `sugarbun/_bin/sugarbun`,
then PATH. A missing CLI raises `CliNotFoundError`. Match binding and CLI versions.
Use [the Python tutorial](guides/python.md) next.

## Release archives and troubleshooting

Download an archive for your architecture from the release page; verify its
checksum against that release's `SHA256SUMS` before extracting. Keep its docs and
notices. Run the extracted binary by absolute path before adding it to PATH.
Inspect that release's signing/notarization status; do not assume macOS signing.
Never bypass an OS warning just because these docs show a command.

- Missing `libjavascriptcoregtk-6.0.so`: install the distro runtime package or use a compatible distro image.
- `GLIBC_* not found`: the binary targets a newer libc; build from source on your supported distribution.
- `sugarbun: command not found`: check PATH or use the full binary path. The original RC1 wheel had no shell entry point.
- Python starts the wrong version: remove an obsolete `SUGARBUN_CLI` override or pass `cli=` explicitly.
- Sandbox setup failure: inspect `sugarbun info` and [security](security.md), including kernel feature availability.

## Python distribution installs

A source distribution builds both the extension and bundled CLI; it requires the
Rust/C/C++ prerequisites above and does not require a separate CLI after install.
Choose an actual release file, then use `python -m pip install /path/to/FILE`.
The installed console command and `python -m sugarbun` execute that bundled CLI.
Verify `python -m sugarbun --version`, `python -m sugarbun help`, and
`python -c 'import sugarbun; print(sugarbun.Context().eval("1+1"))'` from outside
the source checkout. Activate the venv before using its `sugarbun` shell command.
The original RC1 packages did not provide this new wrapper/build contract.
