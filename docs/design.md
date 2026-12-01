# Design

What sugarbun is for, what it deliberately leaves out, and the rules it follows. The [README](../README.md) is the short introduction. The commands are in [getting started](getting-started.md). [Architecture](architecture.md) is how a run is put together, and [security](security.md) is the threat model.

## Goals

- Run one TypeScript or JavaScript module, or a one-off expression, on macOS and Linux.
- Run code that a person wrote or that an agent wrote, including toolkits an embedding host loads.
- Default to no network, no environment variables, and no filesystem, and require an explicit grant for each.
- Cap memory, CPU, and runtime.
- Provide WebCrypto (`crypto.subtle`, `crypto.getRandomValues`, `crypto.randomUUID`). Do not provide Node's `crypto` module.
- Run a `.ts` or `.js` file, bundling it and its npm dependencies on the fly, or run a `.sugar` artifact that was already bundled. The sandbox is the same either way.
- A Rust core. On Linux it binds the JavaScriptCore GLib API. On macOS it binds the system framework.
- Expose that core to Python, and to other languages through a C ABI and the CLI.
- Match `deno run` on the command line only: `sugarbun run` plus `--allow-*`. No `Deno` namespace.

## Non-goals

- A general JavaScript toolchain. No package manager of our own, no test runner, no bundler you publish packages with. Bundling a tool's dependencies is part of `bundle` and of `run` on a source file. Storing, signing, and hash-locking a `.sugar` file are the host's job.
- Node compatibility. JavaScriptCore has no Node built-ins (`fs`, `Buffer`, `process`, `net`, `crypto`, and the rest). A package that needs one fails, unless an npm package of that name (`buffer`, `events`, and so on) is installed in `node_modules`, in which case it is bundled like any other dependency. sugarbun polyfills no Node module. A `node:` specifier always fails. WebCrypto is a host global, not that module.
- Writing a VMM. sugarbun can run inside a microVM whose image has `libjavascriptcoregtk` installed, but it does not implement Firecracker or gVisor.
- Windows and musl. Linux is glibc.
- Building WebKit from source, or statically linking GLib or ICU. The engine on Linux is the distro shared library.
- A daemon that keeps a JavaScript runtime warm across untrusted callers. A warm worker is bound to one bundle and runs each call in a fresh global context by default, with explicit stateful mode (see [Toolkits and warm workers](#toolkits-and-warm-workers)); pooling, queueing, and which caller gets which worker are the host's.
- Calling JavaScriptCore's watchdog timer. That timer is private SPI, so timeouts live outside the engine.

## How a run works

`sugarbun run <file>` is the sandboxed command. The file is either a source entry or a `.sugar` artifact. The extension decides which. There is no `--bundle` flag and no magic-header sniff.

```
sugarbun run <file> [--allow-*] [--args JSON]
        |
        +-- .ts .js .mjs .cjs
        |     helper: lockfile check, bundle from the installed
        |             node_modules (confined to the project root),
        |             both Node checks
        |
        +-- .sugar
        |     helper: parse bounded bytes, refuse an unknown format,
        |             SWC pass on the code field
        |
        +-- then the same worker, under the same grants and caps
              guest network is parent-mediated
              fetch() writes a request on an inherited socketpair
              parent checks the allowlist and performs the HTTP
```

A source run bundles on the fly from the `node_modules` the developer already installed next to the tool. sugarbun never installs anything. A `.sugar` run does not resolve and does not re-bundle. The worker is the same either way: one process group, a cgroup or rlimits, a process-group kill on the deadline, JSON on stdout. Bundling runs in a separately bounded preparation process because it needs the source tree. Guest network access is parent-mediated. Guest `fetch` is a message to the parent.

`sugarbun bundle <entry> -o tool.sugar` is the same prepare step without the worker. It writes the artifact.

There is no in-process execution path on Linux or macOS. Python's `Context` and the C ABI's `sugarbun_eval` run each evaluation in a sandboxed worker with the same grants and caps as `run`, so `fetch` works through the parent proxy there too. cgroups and a process-group kill cannot be applied to a library inside a Python process without also applying them to Python, so the engine never runs inside the caller.

Android is the exception, and only there. `libsugarbun.so` has no worker subprocess, so `sugarbun_eval`, `sugarbun_run`, and `sugarbun_run_export` run on the calling thread. Grants are not enforced, and `fetch` is not installed. See [Android](android.md).

## Integrating with a host

Hash locking, storage, submitter auth, signing, and the trust policy between a developer machine and a server are the host's job. sugarbun does not do them.

A host that wants those phases calls sugarbun twice, on whatever machines it chooses:

1. `sugarbun bundle tool.ts -o tool.sugar` where the source and its installed `node_modules` are. `bundle()` returns the file's bytes and a SHA-256 of them as a convenience. sugarbun does not store that hash or compare it to anything later.
2. The host stores the `.sugar` file, authenticates whoever submitted it, and locks the bytes under its own hash if it wants to.
3. `sugarbun run tool.sugar` wherever the tool should execute, with the same `--allow-*` flags and caps a source file would get.

A host that instead calls `sugarbun run tool.ts` gets an on-the-fly bundle on that machine, from the `node_modules` already installed there. A host can choose to accept only `.sugar` files; sugarbun will run a source file if it is given one.

## Design rules

**Own `sugarbun-sys`.** Both backends get hand-trimmed bindings, checked into the repo. JavaScriptCore is a mature, slow-moving library, so the bindings are not generated on every build and they do not come from `javascriptcore-rs` or `rusty_jsc`. A normal compile does not need libclang. See `crates/sugarbun-sys/BINDINGS.md`.

**Two backends, one Rust API.** macOS calls the system framework's C API (`JavaScriptCore/JavaScript.h`). Linux calls the GLib API (`jsc/jsc.h`). The engine crate sees one API. We do not bind `JSEvaluateScript` on Linux, and we do not ship GLib on macOS.

**Linux is glibc, dynamically linked.** The CLI links the distro `libjavascriptcoregtk-6.0`. No musl build, no WebKit source build, no static GLib, no static ICU. Debian 13 and Ubuntu 24.04 are the tested images.

**Wheels.** Linux wheels carry the CLI and use platform-specific `linux_*` tags. They require the external distro JavaScriptCore and are GitHub release assets, not portable manylinux wheels. See [installation](installation.md).

**Deno compatibility is the CLI shape only.** `sugarbun run` takes the same kind of grant flags as `deno run`: `--allow-net`, `--allow-env`, `--allow-read`. There is no `Deno` object. Granted environment variables arrive through `sugarbun.env.get(name)`, and only for names granted with `--allow-env`. A bare `--allow-env` grants nothing. The worker process does not inherit the caller's environment.

**The return value is the result.** A tool's default export is a function. sugarbun calls it and writes `JSON.stringify` of the return value to stdout, with no trailing newline, and nothing else. `console.log` and `console.error` go to stderr, so a log line cannot corrupt the result. `--args '<json>'` is the single argument to that function. A throw leaves stdout empty, prints the error on stderr, and exits non-zero. The return value has to be JSON. A function or a bigint is a failed run. `undefined` (a tool that returns nothing) is `null`.

**`fetch` runs in the parent.** The worker does not do HTTP and does not link an HTTP client. Guest `fetch` serializes the request and writes it on a socketpair inherited from the parent. The parent enforces `--allow-net`, rechecks every redirect, rejects private and metadata addresses, enforces the body caps and the deadline, performs the request, and sends the response back. Linux strict mode applies seccomp, an empty network namespace and Landlock; see the canonical [security matrix](security.md).

**`run` accepts a source file or a `.sugar` file.** The extension is the whole dispatch. `.ts`, `.js`, `.mjs`, and `.cjs` are source. `.sugar` is the artifact. Any other extension is an error.

**Locking, storage, signing, and trust are the host's job.** sugarbun does not hash-lock a file, store it, authenticate a submitter, sign a bundle, or compare a hash claim. See [Integrating with a host](#integrating-with-a-host).

**npm packages are ordinary, and sugarbun never installs them.** A tool ships a normal `package.json`, and usually a lockfile. The developer installs dependencies, for example with `npm ci --ignore-scripts`. sugarbun runs no package manager, so a project's `.npmrc` (`git=`, `script-shell=`), its lifecycle scripts, and its lockfile sources never execute anything on the host. If `package.json` declares dependencies and there is no `node_modules`, the bundle fails and says to install. When a `package-lock.json` or `npm-shrinkwrap.json` is present, every `resolved` source in it must be an `https` registry tarball with an `integrity` hash; `git+`, `github:`, `file:`, `link:`, and `http:` sources are refused before bundling. URL imports, `jsr:` specifiers, and `npm:` specifiers are rejected. There is no registry allowlist and no bundle cache: a host that runs the same tool repeatedly bundles once and runs the `.sugar` file.

**WebCrypto is a host global.** The worker installs `crypto.subtle`, `crypto.getRandomValues`, and `crypto.randomUUID`, implemented in Rust with RustCrypto and `getrandom`, the same code on both backends. A bare JavaScriptCore context does not have them, and WebKit's implementation lives in WebCore, which we do not link. Supported: `digest` (SHA-256/384/512), HMAC, AES-GCM (128/256), and ECDSA P-256, through `generateKey`, `importKey`, `exportKey` (raw/jwk, plus spki/pkcs8 for EC), `sign`, `verify`, `encrypt`, and `decrypt`. Anything else throws `NotSupportedError`.

**Values crossing a language boundary are JSON.** Null, bool, number, string, array, object: the same set on stdout, across the C ABI, and in Python.

## Licensing

sugarbun is MIT. Copyright 2026 esconsulting-io. The grant is the standard MIT terms in [`LICENSE`](../LICENSE). That file covers this repository. It does not relicense anything we link.

`libjavascriptcoregtk` is LGPL-2.1 and BSD. GLib is LGPL-2.1. Both stay shared libraries on the system. sugarbun does not vendor them, does not statically link them, and does not ship their object files. Replacing the distro `.so` is how a user exercises the LGPL right to swap the library. macOS links the system `JavaScriptCore.framework`, which this repo does not distribute. The vendored [web-streams-polyfill](https://github.com/MattiasBuelens/web-streams-polyfill) is MIT and keeps its own license file next to it.

## The `.sugar` file

The canonical [artifact reference](reference/artifacts.md) describes format,
canonical bytes, hashes, validation and upgrade limits. Store/sign/authorize
artifacts in the host; SugarBun does not define an artifact trust service.

## JavaScript and TypeScript

rolldown compiles a `.ts` or `.js` entry, the modules it imports, and the npm packages installed in its `node_modules`, and emits one classic script plus a source map. TypeScript types are stripped. Source maps are kept, so guest stacks and diagnostics point at the original files.

**The bundler is confined.** It runs on the host with the user's file rights, so it may read only inside one project root: the nearest `package.json` directory at or above the entry, stopping before `$HOME` and `/` (neither can be the root), or the entry's own directory when there is none below them. So `src/tool.ts` can use `../node_modules` and `../lib/`. Every resolved path is canonicalized, following symlinks and `..`, and must stay under that root. Only `.ts`, `.tsx`, `.js`, `.mjs`, `.cjs`, and `.json` files are read. Anything else is refused, including an absolute import of a host file, `../secret.txt`, a `.env` or `.pem` file, and a `node_modules` symlink that points out of the root. The error names the import, the importing file, and the resolved path. Anything under the root is readable source, so a `package.json` high in a directory tree (a monorepo root, say) widens what a tool there can import.

The bundled script is a classic script, not a native JavaScriptCore module graph. Top-level `await` works because the bundle is wrapped in an async function and the worker pumps the job queue until the result settles, nothing is left to wait for (no timer, no `fetch`), or the deadline hits.

The language surface is whatever JavaScriptCore the binary linked. On macOS that follows the OS. On Linux it follows the distro `libjavascriptcoregtk`.

### Node built-in checks

JavaScriptCore does not have `fs`, `Buffer`, `process`, `net`, or the rest of the Node built-ins. sugarbun looks for those uses while it bundles, and again on whatever script is about to enter the worker.

**Layer 1, resolve hook (only while bundling).** An import or `require` of a Node core module fails the bundle. The error names the builtin, the package, the file, and the line. `node:fs`, `fs`, and `fs/promises` are the same kind of failure, and the hook covers the full builtin list. URL imports, `jsr:`, and `npm:` are refused here too. A bare builtin name with an npm package of that name installed in `node_modules` resolves to that package and is bundled. `node:*` is never resolved. A `.sugar` file has already been bundled, so `run` does not repeat this hook.

```
src/index.ts:1  error  package "my-tool" imports node:fs
  import fs from "node:fs"
```

**Layer 2, SWC pass.** After the script exists, an SWC pass with scope resolution flags unbound `process`, `Buffer`, `require`, `__dirname`, `__filename`, `global`, and `setImmediate`. `bundle` and a source `run` run it before the artifact is written or the worker starts. A `.sugar` `run` runs it on the `code` field.

```
node_modules/some-pkg/index.js:4  error  unbound Node global "process"
  const env = process.env.NODE_ENV
```

Guarded uses are warnings, not errors, because isomorphic packages use them to ask "am I on Node?":

- A `typeof X` check, an `X?.` use, and any use in the guarded rest of that expression or statement: the right side of `&&`/`||`/`??`, and both branches of `?:`/`if`, for the same name. lodash's `typeof global == 'object' && global && global.Object === Object && global` is all warnings.
- An early exit guards the rest of its block. After `if (typeof X === "undefined") { ...; throw/return }` with no `else`, later uses of `X` in the same block (and in functions nested in it) are warnings. The test may compare `typeof X` with any type name, or be an `||` with such a test on either side. An `&&` counts only when both sides do.
- `globalThis.X`, `globalThis["X"]`, and `globalThis.X?.` read `undefined` here, so they are warnings.
- The downleveled form of `X?.` (`X == null ? void 0 : X.y`, or `X === null || X === void 0 ? void 0 : ...`) is treated like `X?.`.

**Node built-ins in dependencies are warnings.** Packages built to run in several places reach for Node only on their Node code path, and they choose the path with a runtime flag that no static rule can see through. Emscripten output and Pyodide are the clearest cases. So, inside `node_modules`, an unguarded Node global and a dynamic `import()` of a Node built-in are warnings: `unbound Node global "process" in a dependency`, `package "pyodide" imports node:fs dynamically`. If that code runs, the global throws a `ReferenceError` and the import rejects with `node:fs is not available`. In the tool's own code, these stay errors, and so does a static `import` or `require` of a Node built-in anywhere, since those run when the module loads.

A diagnostic prints its source line trimmed to 160 characters around the reported column, so one line of minified code does not flood stderr. Warnings go to stderr and do not fail the bundle. An error fails it, no `.sugar` file is written, and the worker does not start. `sugarbun check` runs the same checks and writes nothing.

**What the two layers miss.** `require(someVariable)`, `globalThis['process']`, and `eval` are not visible statically. At runtime those names still do not exist: a bare use throws, and a computed lookup is `undefined`. There is no throwing getter on the global object for these names, because it would also make `typeof process` throw and break the guarded checks above.

### Host globals

The canonical API table, supported algorithms and migration guide are in
[JavaScript reference](reference/javascript.md).

## Toolkits and warm workers

[Toolkits](guides/toolkits.md) describe names, schemas and virtual modules.
[Workers](guides/workers.md) define lifecycle, session scope, grant replacement
and stateless/stateful modes. [Host operations](guides/host-calls.md) explain
authorization and callback deadline limits. The public Python signatures are
generated in the [Python reference](reference/python.md).

This split keeps code metadata separate from authority: a toolkit describes
what can be called, while the authenticated host decides what it may access.

## Defaults and exit codes

See the canonical [CLI reference](reference/cli.md) and [usage text](reference/cli-usage.txt).
The latter is also compiled directly into --help; tests compare defaults with
the runtime. Resource enforcement differs by platform and mode as documented
in [security](security.md).

## Known limitations

- **The watchdog memory cap can overshoot.** On macOS, and on Linux without a delegated cgroup, memory is a parent-side watchdog polling every 5 ms. An allocation burst between two polls lands before the kill.
- **`fetch` responses are not streamed.** A response crosses to the worker whole, under the body cap, so server-sent events arrive at the end.
- **A finished result does not wait for pending timers.** Once the default export settles, the worker writes the result and exits, even if a `setInterval` is still scheduled. Deno waits for the event loop to drain.
- **Host cleanup differs from guest termination.** Network connection teardown can delay return; resolver and filesystem work may retain bounded slots after cancellation. Trusted callbacks can have continuing side effects. See [security](security.md).
- **A supervisor killed with SIGKILL leaves its cgroup leaf** until the next run sweeps it. SIGTERM, SIGINT, and SIGHUP clean up.
- **rolldown drops an empty top-level `while (true) {}`**, treating it as side-effect free. Loops with a body are kept.
- **Not built:** a macOS kernel filesystem/network policy; a file write API; RSA, AES-CBC/CTR/KW, PBKDF2, HKDF, `deriveBits`/`deriveKey`, and `wrapKey`/`unwrapKey` in WebCrypto.
- **The binary is about 22 MB stripped**, because rolldown, oxc, SWC, and rustls are linked for source runs.
