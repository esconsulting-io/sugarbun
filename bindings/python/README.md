# SugarBun for Python

SugarBun runs JavaScript/TypeScript functions in a separate worker process on
Linux and macOS and returns JSON to Python. It uses JavaScriptCore, not Node.js
or Deno. Network, file and environment APIs start denied; the host grants them
explicitly. TypeScript is stripped, not type-checked.

```python
import sugarbun
assert sugarbun.Context().eval("1 + 1") == 2
```

Python 3.9+ is required. Source installations build the CLI and extension and
need the repository-pinned Rust toolchain plus a C/C++ compiler. Linux also
needs pkg-config and libjavascriptcoregtk-6.0-dev to build, and the distro
libjavascriptcoregtk-6.0 runtime to run. Linux wheels attached to GitHub releases
use linux platform tags and are not portable manylinux wheels. Check the exact
release's glibc/architecture baseline. macOS uses the system JavaScriptCore.
Windows and musl are unsupported.

The package's CLI entry point and `python -m sugarbun` launch its bundled CLI.
Python CLI discovery is explicit cli=, SUGARBUN_CLI, bundled binary, then PATH.
Use matching CLI and binding versions. `sugarbun help python` and
`sugarbun help security` are version-matched offline guides. Packaged Markdown
lives under sugarbun/_distribution/_docs.

Source and release inventory: [GitHub](https://github.com/esconsulting-io/sugarbun).
Read [installation](https://github.com/esconsulting-io/sugarbun/blob/main/docs/installation.md),
[Python API](https://github.com/esconsulting-io/sugarbun/blob/main/docs/reference/python.md),
and [security](https://github.com/esconsulting-io/sugarbun/blob/main/docs/security.md)
for current-main guidance; installed help is authoritative for a release.
Bugs: [issues](https://github.com/esconsulting-io/sugarbun/issues).
Vulnerabilities: [security policy](https://github.com/esconsulting-io/sugarbun/blob/main/SECURITY.md).
This project is prerelease, without a promised long-term support window.
SugarBun is MIT; dependencies retain their licenses and packaged notices.
