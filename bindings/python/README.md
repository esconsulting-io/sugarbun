# SugarBun for Python

Run a TypeScript or JavaScript tool in a separate worker and receive JSON.
The package includes its native CLI; `sugarbun --help` and `python -m sugarbun --help` work after installation.

Linux release wheels use `linux_*` tags and require the distribution runtime package `libjavascriptcoregtk-6.0-1` (tested build baseline Ubuntu 24.04). They are downloaded from GitHub releases, not portable manylinux wheels. macOS uses the system JavaScriptCore framework. Windows and musl Linux are unsupported.

Source installation builds both the CLI and Python extension: install the Rust toolchain from `rust-toolchain.toml`, a C/C++ compiler and Python. On Linux install `pkg-config libjavascriptcoregtk-6.0-dev` first. Then `python -m pip install ./sugarbun-VERSION.tar.gz`. Build isolation downloads the pinned Python build backend and Cargo downloads locked Rust dependencies. No source checkout or separate CLI install is needed afterward.

```python
import sugarbun
print(sugarbun.Context().eval("1 + 1"))
```

Permissions, process limits and supported APIs vary by platform. Read the version-matched manual with `sugarbun help` where available. Packaged Markdown and license texts are in `sugarbun/_distribution/`. The project is experimental and pre-1.0.

[Source and documentation](https://github.com/esconsulting-io/sugarbun) · [Issues](https://github.com/esconsulting-io/sugarbun/issues)
