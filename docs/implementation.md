# Implementation status

This page tracks the first working version against the plan. The plan itself is [decisions](decisions.md), [architecture](architecture.md), and [security](security.md). Where this page and the plan disagree, the plan is the intent and this page says what the code does today.

Luke answered every call this page used to list as open (2026-10-26). Those answers are now built. They are recorded under [Luke's answers](#lukes-answers), each with what the code does.

## Platforms

| Target | State |
| --- | --- |
| `x86_64-unknown-linux-gnu`, Ubuntu 24.04, `libjavascriptcoregtk-6.0` 2.52.6 | Built, tested, benchmarked. |
| Debian 13 (the pin) | A CI job builds the CLI and runs the engine unit tests in a `debian:trixie` container. Not run by hand. |
| `aarch64-apple-darwin` | The Rust test suite passes on GitHub's `macos-14` Apple Silicon runner. Nobody has run it by hand. There are no macOS benchmarks, and the Python tests have not run there. `scripts/check-macos.sh` type-checks it from Linux. |
| `x86_64-apple-darwin`, `aarch64-unknown-linux-gnu` | Not attempted. |
| `aarch64-linux-android`, `x86_64-linux-android` | `libsugarbun.so` cross-compiles against jsc-android 2026004.0.1. No CLI. In-process C ABI. See [android](android.md). |

## What works

- `sugarbun-sys`: hand-trimmed, checked-in bindings. GLib `jsc/jsc.h` on Linux, linked dynamically through `pkg-config javascriptcoregtk-6.0`. The JavaScriptCore C API on macOS and on Android (`libjsc.so`). No bindgen at build time, no libclang. See `crates/sugarbun-sys/BINDINGS.md`.
- `sugarbun::engine`: one safe API over both backends (context, eval, values, JSON, `Uint8Array`, host functions, exceptions). Not `Send`. Only the worker uses it to run guest code.
- `sugarbun run` on `.ts`, `.js`, `.mjs`, `.cjs`, and `.sugar`; `sugarbun bundle`; `sugarbun check`; `sugarbun eval`.
- The stdout/stderr contract: stdout is exactly `JSON.stringify` of the return value, with no trailing newline. `console.*` goes to stderr. A throw, a non-JSON value, or a promise that never settles means empty stdout and a non-zero exit. Guest stacks are mapped back to the original files through the source map.
- Grants: `--allow-net=HOST[:PORT]`, `--allow-env=NAME`, `--allow-read=PATH`, and `--ca-cert=PEM`. Lists can be comma-separated or repeated, and flags go before or after the file. Default deny. A bare flag is a usage error.
- The parent/worker split. The parent re-execs the same binary as `--worker` with an empty environment, its own process group, and the channel on fd 3.
  - On Linux the worker joins a cgroup v2 leaf (`memory.max`, `memory.swap.max=0`, `cpu.max`) before exec. On the deadline the parent sends `SIGKILL` to the group. Runs fail closed when `SUGARBUN_CGROUP` is set but unusable; when it is unset (since 2026-10-28) the parent's memory watchdog and `RLIMIT_CPU` apply instead.
  - The worker exits as soon as its channel closes, on both platforms.
  - SIGTERM, SIGINT, or SIGHUP to the CLI kills the worker's group, reaps it, and removes its leaf.
- `fetch` over the socketpair. The parent enforces:
  - `https` only, and exact host and port (a bare host is port 443). An IP literal passes only when it is listed exactly.
  - A re-check on every redirect (5 max).
  - Refusal of loopback, private, link-local, CGNAT, and metadata addresses, for listed IP literals too, unless `--allow-private-net` is set. `--allow-private-host=NAME` (`Grants::private_hosts`, Python and `serve` `allow_private_hosts`, C `private_hosts`) lifts the refusal for those granted names only, per request, so every redirect hop is judged by its own host. Its resolver only hands vetted addresses to the connector, so a DNS answer cannot swap one in later.
  - Bodies capped at 1 MiB each way by default (`--max-body-mb=N`, 1 to 1024; `Limits::max_body_mb`, C `max_body_mb`, Python `max_body_mb`), methods GET/POST/PUT/PATCH/DELETE only, at most 8 requests in flight, and the run deadline.
  - Trust in the Mozilla roots plus any `--ca-cert` files. No cookie jar. Proxy env vars are ignored.
  - Each request has its own HTTP agent, so an `AbortSignal` abort, the deadline, or the worker exiting shuts that connection down in the parent.
- `sugarbun.env.get`, `sugarbun.readText`, `sugarbun.readBytes`. Reads are canonicalized and checked against the granted prefix, so symlink and `..` escapes fail.
- WebCrypto in Rust (RustCrypto + `getrandom`): `getRandomValues` (65536-byte cap), `randomUUID`, and `subtle` with `digest` (SHA-256/384/512), HMAC, AES-GCM (128/256), and ECDSA P-256. It covers `generateKey`, `importKey`, `exportKey` (raw/jwk, plus spki/pkcs8 for EC), `sign`, `verify`, `encrypt`, and `decrypt`. Anything else throws `NotSupportedError`.
- Host globals:
  - `console`, `fetch`, `Headers`, `Request`, `Response`, `AbortController`, `AbortSignal` (`abort`, `timeout`, `any`).
  - Timers: `setTimeout`, `clearTimeout`, `setInterval`, `clearInterval`, bounded by the run deadline.
  - `queueMicrotask`, `atob`, `btoa`, `structuredClone`.
  - `TextEncoder`, `TextDecoder` (including `{ stream: true }`), `URL`, `URLSearchParams`, `DOMException`, `crypto`, `CryptoKey`, `SubtleCrypto`, `sugarbun`.
    - `TextDecoder` decodes UTF-8, UTF-16LE, UTF-16BE, and windows-1252, under every WHATWG label for them (`latin1`, `ascii`, and `iso-8859-1` are windows-1252 in the Encoding spec). Any other label is a `RangeError`. Emscripten and Pyodide decode Python strings as `utf-16le` and `latin1`.
  - `performance.now()` and `performance.timeOrigin`. `now()` is a monotonic host clock, in milliseconds since the context was made, at 100 µs resolution. There are no marks, measures, or entries.
  - `WebAssembly.compile`, `instantiate`, `compileStreaming`, and `instantiateStreaming` are the prelude's. JavaScriptCore delivers an asynchronous compile's result through its run loop, which the worker does not run, so the engine's own promises never settled. The prelude's versions compile with the synchronous `WebAssembly.Module` and `Instance` constructors and return promises. The streaming forms take a `Response` or a promise of one, reject on a non-ok status, and do not check the content type. A worker runs one tool, so there is no other work for a background compile to overlap with.
  - `import.meta` is an object with a null prototype and `url: "sugarbun:bundle"`. A classic script cannot contain `import.meta`, so the wrap step rewrites each one to a binding of the same length, which keeps source map columns right on long minified lines. The whole bundle shares one object, because it is one script.
  - Web Streams: `ReadableStream`, `WritableStream`, `TransformStream`, their readers, writers, and controllers, and `ByteLengthQueuingStrategy` / `CountQueuingStrategy`, from [web-streams-polyfill](https://github.com/MattiasBuelens/web-streams-polyfill) 4.3.0 (MIT), vendored unmodified as `crates/sugarbun/src/worker/web-streams-polyfill.js`. The prelude evaluates it the first time one of these globals is read, so a tool that never touches streams does not parse it. `TextEncoderStream` and `TextDecoderStream` are sugarbun's, built on its `TransformStream`.
  - `Blob`, `File`, and `FormData`. `fetch` sends a `Blob` with its type and a `FormData` as `multipart/form-data` with a random boundary. `Response`/`Request` have `blob()` and `formData()` (multipart and urlencoded).
- Bodies. `Response.body` and `Request.body` are `ReadableStream`s, for fetched responses and for ones the guest builds. A buffered body is one chunk, then close. A guest can construct a `Response` or `Request` from a `ReadableStream`. A body is single-use: reading it through `.body`, `text()`, `json()`, `arrayBuffer()`, `bytes()`, `blob()`, or `formData()` sets `bodyUsed`, a second read throws `TypeError`, and `text()` on a locked stream throws. `clone()` tees a stream body. A `null` body, a GET/HEAD request, and a 204/205/304 response have `body === null`. A `ReadableStream` request body is read to the end in the worker, under the body cap, and sent as one frame. The proxy protocol did not change. True chunked streaming is not built: a response arrives whole, so `streamText` sees every event at once.
- The npm path. sugarbun runs no package manager. rolldown bundles from the `node_modules` the developer installed at the project root. A lockfile, when present, must list only `https` registry tarballs with an `integrity` hash. A `package.json` that declares dependencies without a `node_modules` fails and says to install.
- Bundler confinement. The project root is the nearest `package.json` directory at or above the entry, stopping before `$HOME` and `/` (neither can be the root), or the entry's own directory when there is none below them. Every resolved path is canonicalized and must stay under it, and only `.ts`/`.tsx`/`.js`/`.mjs`/`.cjs`/`.json` are read. This is checked in the resolve hook (the error names the import, the importer, and the resolved path) and again for every file the bundler loads.
- Output caps: `--max-stdout-bytes` and `--max-stderr-bytes` (1 MiB each), in the CLI, the library's capture mode, the C ABI, and Python sync and async. Both pipes are drained continuously.
- Both Node built-in layers:
  - Layer 1 is a rolldown resolve hook. It refuses every `node:*` specifier, URL imports, `jsr:`, `npm:`, and bare builtin names with no package of that name installed. Each error names the package, the file, the line, and the import. An installed package named after a builtin (`events`, `buffer`, ...) is bundled.
    - A dynamic `import()` of a Node built-in in a dependency is a warning; see [Node built-ins in dependencies](#node-built-ins-in-dependencies).
  - Layer 2 is an SWC pass with scope resolution. It flags unbound `process`, `Buffer`, `require`, `__dirname`, `__filename`, `global`, and `setImmediate`.
    - A `typeof` check, an `x?.` use, and any use in the guarded rest of that expression or statement are warnings. The guarded rest is the right side of `&&`/`||`/`??`, and both branches of `?:`/`if`, for the same name.
    - An early exit guards the rest of its block. After `if (typeof X === "undefined") { ...; throw/return }` with no `else`, later uses of `X` in the same block (and in functions nested in it) are warnings. The test may be `typeof X === "undefined"`, `typeof X !== "object"` (or any other type name), or an `||` with one of those on either side (`settingValue != null || typeof process === "undefined"`). An `&&` counts only when both sides do. This is the shape of `loadApiKey` and `loadOptionalSetting` in `@ai-sdk/provider-utils`.
    - `globalThis.X`, `globalThis["X"]`, and `globalThis.X?.` are warnings: they read `undefined` here, not a ReferenceError.
    - The downleveled `X?.`, `X == null ? void 0 : X.y` (or `X === null || X === void 0 ? void 0 : ...`), is treated like `X?.`, a warning. tsup emits it for `process?.env.NODE_ENV` in `ai`'s `wrapGatewayError`.
    - An unguarded use in a dependency is a warning; see [Node built-ins in dependencies](#node-built-ins-in-dependencies).
    - Any other unguarded use is an error.
    - A `.sugar` run repeats layer 2 on `code`.
  - A diagnostic prints its source line trimmed. A line over 160 characters is cut to 160 around the reported column, with `…` where text was left out. One line of minified code can be a whole package: before this, `sugarbun check` on a tool that imports Pyodide wrote 50 MB of warnings.
- `.sugar` format 1. The bytes are canonical JSON, with a SHA-256 returned by `bundle` and never checked by `run`. An unknown format is refused. The shape of `code` (an async wrapper around the bundle) is internal.
- The C ABI (`crates/sugarbun-ffi`, header `include/sugarbun.h` generated by cbindgen and checked by a test, ABI version 5):
  - `sugarbun_run` and `sugarbun_bundle`.
  - `sugarbun_engine_new(config, limits)` and `sugarbun_eval`, which runs each eval in a sandboxed worker.
  - `sugarbun_limits.max_body_mb` (0 means the 1 MiB default). It is the last field of the struct, after the output caps that made version 2, so the ABI version was 3. Version 4 (2026-10-27) adds the toolkit and warm-worker functions and `sugarbun_artifact.tools_json`. Version 5 adds `sugarbun_config.private_hosts`/`private_host_count`, the per-host private-network grant, after `ca_cert_count`.
  - The free functions, `sugarbun_last_error`, and a version field on every struct.
- Python (`bindings/python`, PyO3 + maturin):
  - `run`, `bundle`, `Context.eval`, and `Context.run`, plus `run_async`, `bundle_async`, and `AsyncContext`. Every call spawns the CLI. The GIL is released while it runs.
  - Cancelling an asyncio task, or Ctrl-C on a blocking call, sends SIGTERM to the CLI, which kills the worker's group.
  - `max_body_mb=` on every entry point, passed as `--max-body-mb`.
  - Errors map to exception classes by exit code. A missing CLI raises `CliNotFoundError`. `ca_certs=[...]` adds trust roots.
  - `scripts/build-wheel.sh` puts the CLI inside the wheel.
- Benchmarks: `bench/run.sh`, with results in `bench/RESULTS.md`.

## Open-question defaults this code takes

Each of these is the default (or now the decision) from [Open questions](decisions.md#open-questions).

| Question | What the code does |
| --- | --- |
| 3 soname | Links `javascriptcoregtk-6.0`. |
| 6 promises / TLA | Decided. The bundle is wrapped in an async function, and the job pump runs until the result settles or no timer and no `fetch` is left. No native module loader. |
| 7 syntax / source maps | Types are stripped by rolldown (oxc). Source maps are kept and used for guest stacks and diagnostics. JSX is not blocked if a `.jsx`/`.tsx` file is imported. |
| 9 flag names | Deno names. Flags go before or after the file. Bare flags grant nothing (they error). |
| 10 domain allowlist | Decided. Host and port (a bare host is 443), exact IP literals, private ranges blocked without `--allow-private-net`, and `--ca-cert` adds to the Mozilla roots. |
| 13 file access | As written. |
| 14 caps | 128 MiB, 1 CPU, 30 s, overridable. `SUGARBUN_CGROUP` for a delegated cgroup; without one, a memory watchdog and `RLIMIT_CPU` (2026-10-28). |
| 15 second process | Yes: the same binary, an internal `--worker` flag, and a process-group `SIGKILL`. |
| 16 macOS caps | `RLIMIT_CPU` (timeout + 1 s) and the process-group kill. **Not `RLIMIT_AS`**: macOS rejects it with `EINVAL`, so memory is a 5 ms parent-side watchdog (see Known issues). |
| 17 network | The guest has no socket API and the worker code path does no HTTP. No seccomp or network namespace. |
| 19 OS file sandbox | Path checks only. |
| 20–23 process model | A library plus the CLI. No daemon. One context, one script, one process. Guest code always runs in a worker (question 21, decided). Since 2026-10-27 a warm worker (`sugarbun serve`, `Worker`, `sugarbun_worker_*`) runs many calls of one bundle, each in a fresh global context; see [decisions](decisions.md#toolkits-and-warm-workers). |
| 24 Python | Decided. PyO3 + maturin. No in-process eval. The wheel carries the CLI. |
| 25 C ABI | cbindgen. ABI version 5 (1 added the CA fields and `sugarbun_engine_new(config, limits)`; 2 added `max_stdout_bytes`/`max_stderr_bytes` to `sugarbun_limits`; 3 added `max_body_mb`; 4 the toolkit and warm-worker functions; 5 `sugarbun_config.private_hosts`). Unstable until 1.0. |
| 26, 27 | No napi binding, no second language. |
| 28 values | JSON only, across the CLI, the C ABI, and Python. |
| 29 GIL | Decided. Released while any worker runs. Async API on asyncio. No pool or concurrency cap. |
| 30 Tokio | None on the worker or in the public API. A current-thread runtime exists only inside the bundle step. |
| 31 cancel | Decided. Kill the worker group: SIGTERM to the CLI, an asyncio task cancel, or Ctrl-C. No `cancel()` handle. |
| 33 toolchain | Edition 2024, Rust 1.99.1 pinned in `rust-toolchain.toml`. |
| 34 names | As proposed. The binary crate is `sugarbun-cli`, and its binary is `sugarbun`. |
| 37 bundler | rolldown 1.2.15 through its Rust API (`Bundler::with_plugins` + `generate`), with `block_on` confined to the bundle step. SWC runs layer 2 and the ESM-to-classic-script wrap. |
| 40 polyfills | Decided: no Node polyfills. `Buffer` comes from the `buffer` npm package when a tool needs it. Web Streams are a Web API the engine lacks, like `URL`, so they are a host global; the code is web-streams-polyfill, vendored. |
| 41 cache | Decided: none in v1. Every source `run` does a fresh bundle from the installed `node_modules`. |
| 42 errors vs warnings | Decided. Guarded uses (including the guarded rest of the expression) warn, and unguarded uses fail. |
| 43 overrides | None. |
| 44 check | Shipped. |
| 49 format | Only format 1 is accepted. A different version or engine target is logged. |
| 50 WebCrypto | As written (algorithms above). |
| 51 framing | One socketpair. A 4-byte BE length, then a 4-byte BE header length, a JSON header, and the raw body. Worker messages are `fetch` and `abort`. The parent refuses a frame over the body cap + 64 KiB before reading it, then stops serving that worker. Unchanged by streams: every body is still one frame. |
| 52 HTTP client | Blocking (ureq 3 + rustls), one parent thread and one agent per request. |

## Luke's answers

The numbers are the ones this page used before the answers came in.

| # | Call | Answer | What the code does |
| --- | --- | --- | --- |
| 1 | Exit codes | Accepted | 0 ok, 1 guest, 2 usage, 3 install/bundle/check, 4 limit, 5 sandbox setup. The worker also uses 70 (internal) and 71 (its parent went away). A cancelled CLI exits 128 + the signal number. |
| 2 | No trailing newline | Accepted | stdout is exactly `JSON.stringify` of the value. |
| 3, 4 | Ports and IP literals | Changed | A bare host means port 443, and `host:port` grants that port. An IP literal is allowed when listed exactly, in the grant and the URL. Private, loopback, link-local, CGNAT, and metadata addresses stay blocked without `--allow-private-net`, or `--allow-private-host=NAME` for that granted name only. |
| 5 | Header ownership | Accepted | The parent drops guest-set `Host`, `Content-Length`, `Transfer-Encoding`, `Connection`, `Upgrade`, `TE`, `Trailer`, `Expect`, and `Proxy-*`. It drops `Authorization` and `Cookie` on a cross-host redirect. 303 (and 301/302 after POST) become GET. |
| 6 | Trust roots | Changed | The webpki Mozilla roots by default. `--ca-cert=PATH` (repeatable; Python `ca_certs`, C `ca_cert_paths`) adds PEM certificates to them. `SSL_CERT_FILE` is no longer read. |
| 7 | `--allow-private-net` | Accepted | |
| 8 | Bare `--allow-read` refused | Accepted | A prefix that does not exist is a usage error. |
| 9 | `PermissionDenied` / `NotFound` | Accepted | |
| 10 | Flag values | Accepted | `--timeout-s` fractional, `--memory-mb` ≥ 16, `--cpu` a whole number. |
| 11, 22 | `eval` and in-process eval | Changed | `sugarbun eval`, Python `Context` / `AsyncContext`, and C `sugarbun_eval` all run in a sandboxed worker with the same grants and caps, so `fetch` works through the parent. There is no in-process execution path, and the old in-process `fetch` error is gone. Each eval is a fresh worker; nothing carries over. |
| 12 | `bundle -o` | Accepted | |
| 13 | npm install scripts | Superseded by the security review (C2) | sugarbun no longer runs npm at all, and `SUGARBUN_NPM` is gone. It bundles from the developer's `node_modules` and refuses non-registry lockfile sources. |
| 14 | CJS default export | Accepted | `module.exports`. |
| 15 | Rolldown `browser` platform | Accepted | |
| 16 | Builtin-named npm packages | Changed | Allowed when installed in `node_modules`, then resolved and inlined like any dependency. No manifest. `node:*` and uninstalled builtin names stay refused. |
| 17 | Throwing getter on `globalThis.process` | Decided: none | Guarded uses warn (Q42, below). `globalThis['process']` is `undefined`. |
| 18 | Extra globals | Changed | Added timers bounded by the deadline, `atob`/`btoa`, `structuredClone`, `queueMicrotask`, and `AbortController`/`AbortSignal`. The signal really cancels an in-flight `fetch`: the parent shuts that connection down. |
| 19 | Default export call | Accepted | No `--args` means no argument. The result is awaited. |
| 20 | Hardening | Accepted | `RLIMIT_CORE=0`, `PR_SET_PDEATHSIG` on Linux, the worker joining its leaf between fork and exec, and stale leaves swept. |
| 21 | Cgroup layout | Accepted | |
| 23 | GIL | Changed | Released while waiting on the worker. Added `run_async`, `bundle_async`, and `AsyncContext` (`await ctx.eval(...)`, `await ctx.run(...)`). No pool, queue, or concurrency cap. |
| 24 | Cancel | Changed | Cancelling the asyncio task sends SIGTERM to the CLI, which kills the worker's process group, reaps it, and removes its leaf. SIGKILL follows after 5 s. No `cancel()` handle. |
| 25 | FFI details | Accepted | Extended with `ca_cert_paths`/`ca_cert_count` and `sugarbun_engine_new(config, limits)`, then `max_stdout_bytes`/`max_stderr_bytes` (version 2) and `max_body_mb` (version 3), the toolkit and warm-worker functions (version 4), and `private_hosts`/`private_host_count` (version 5). ABI version 5. |
| 26 | `.sugar` wrapper | Internal | The async wrapper and its `globalThis.__sugarbun_entry` stay internal. They are not part of the format contract, and no format surface was added. |
| 27 | macOS orphan | Changed | The worker exits as soon as its fd 3 channel to the parent closes, on both platforms. The 5 ms memory watchdog's overshoot is documented as a known limitation. |
| 28 | Python API shape | Accepted, extended | `run(path, *, allow_net, allow_env, allow_read, allow_private_net, allow_private_hosts, ca_certs, args, timeout_s, memory_mb, cpu, cli)` returns `RunResult(value, json, stderr)`. `Context` / `AsyncContext` take the same options. `bundle` returns `Artifact(...)`. |
| Q40 | `Buffer` polyfill | Dropped | Tools install the `buffer` npm package. |
| Q41 | Bundle cache | Dropped for v1 | There was no cache code to remove. Documented. |
| Q42 | Guarded globals | Changed | A guarded use, and the guarded rest of the expression (`typeof global == 'object' && global && ...`), is a warning. An unguarded use is an error. The lodash-es known issue is fixed. |

## Security review of PR #2

A security review of this PR (commit `6e2074b`) found two critical and two high issues, each with a working exploit. Luke had all four fixed on this branch. Each fix has a test that reproduces the original exploit.

| # | Finding | Fix | Tests |
| --- | --- | --- | --- |
| C1 | The bundler inlined any host file a tool imported (absolute, `../`, `.json`, `.txt`, symlinks), bypassing `--allow-read` | Root = the nearest `package.json` directory at or above the entry, stopping before `$HOME` and `/`; else the entry's directory. Every resolved path is canonicalized and must stay under it. Source extensions only. Checked at resolve and at load. | `tests/confinement.rs` |
| C2 | `npm ci --ignore-scripts` still ran host binaries via the project's `.npmrc` and lockfile | sugarbun runs no package manager. Bundles from the installed `node_modules`. The lockfile may only list `https` registry tarballs with an `integrity` hash. | `tests/npm.rs` |
| M2 | The package root walked up to `$HOME` or `/` | The walk stops before `$HOME` and `/`, which are never the root | `tests/confinement.rs` |
| H1 | Fetch-and-abort churn grew parent threads without bound (~2000 against a cap of 8) | Slot held until the parent thread exits. 5 s DNS and connect+TLS timeouts. 1024 requests per run. Duplicate ids are hostile. Threads joined before `run` returns. | `tests/fetch_churn.rs`, `sugarbun-ffi/tests/threads.rs` |
| H2 | Guest stdout and stderr were buffered in the host without a cap (1.1 GiB of stderr, 2.3 GiB host RSS in 5 s) | Caps on stdout (over = exit 4) and stderr (head, marker, tail), with pipes drained continuously. In the CLI, capture mode, the C ABI (ABI 2), and Python sync and async. | `tests/output_caps.rs`, `abi.rs`, Python tests |

The review's medium and low items are not fixed in this PR, apart from M2 (covered by C1) and the duplicate-id part of M1 (covered by H1). Still open:
- **M1:** a worker that stops reading its socket still makes request threads block on the write, but only up to 8 of them, and only until the deadline.
- **M3:** the cgroup sweep across PID namespaces, and PID reuse.
- **M4:** the macOS watchdog fails open on a `proc_pid_rusage` error.
- **M5:** the file-read existence oracle, TOCTOU, and `/proc`.
- **M6:** Python passes eval code and `--args` on argv.
- **M7:** cancelling during prepare. With no npm, this is now only the bundle step.
- **L1 to L12.**

## Node built-ins in dependencies

**For Luke to review.** Packages built to run in several places reach for Node on their Node code path and nowhere else. They decide which path to take with a runtime flag, which no static rule can see through. Emscripten output and Pyodide are the clearest case: `pyodide.asm.mjs` names `process` and `setImmediate`, and `pyodide.mjs` has seven `await import("node:fs")`-style imports and a bare `__dirname`, all behind `IN_NODE` or `ENVIRONMENT_IS_NODE`. Failing the bundle on them blocks the package outright, though none of that code runs in sugarbun. So, in code the bundle places under a `node_modules` directory:

- **Layer 2.** An unguarded `process`, `Buffer`, `require`, `global`, `__dirname`, `__filename`, or `setImmediate` is a **warning**: `unbound Node global "process" in a dependency`. If that code runs, it throws a `ReferenceError`, the same as before. The source map decides what is a dependency; without one (a hand-made `.sugar`), nothing is, and these stay errors.
- **Layer 1.** A dynamic `import()` of a Node built-in (`node:fs`, or a bare `fs` with no package of that name installed) is a **warning**: `package "pyodide" imports node:fs dynamically`. The import resolves to a module that throws `Error: node:fs is not available in sugarbun` when it is evaluated, so that `import()` rejects if it ever runs. In a toolkit, the toolkit import policy still refuses it.
- In the tool's own code (anything outside `node_modules`), all of these stay **errors**. So do a static `import` or a `require` of a Node built-in anywhere, since those run when the module loads.

This started with `Buffer` alone, for the AI SDK: `@ai-sdk/gateway`'s `maybeEncodeFileParts` calls `Buffer.from(...)` with no guard, on a path that runs only for the Vercel AI Gateway provider with file parts. The same reasoning covers the other names, so the rule no longer singles out `Buffer`.

[decisions.md](decisions.md) still says, under layers 1 and 2 and question 42, that an unguarded use and every `node:*` import are errors. This section is the exception the code makes, as the `Buffer` one was.

## Calls in the AI SDK change for Luke to confirm

- **Node built-ins in dependencies are warnings** (above). This began as bare `Buffer` only.
- **The downleveled `X == null ? void 0 : X...` counts as `X?.`.** Both forms throw a `ReferenceError` if `X` is undeclared, and `X?.` was already a warning, so the compiled form gets the same treatment.
- **A vendored polyfill for Web Streams**, loaded lazily. Question 40 was about Node polyfills. Streams are a Web API, like `URL`.
- **`--max-body-mb` is 1 to 1024 MiB, a whole number.** The memory cap still applies, and a body sits in worker memory more than once while it is copied. The C ABI went to version 3, on top of the output caps' version 2.
- **A stream request body is buffered in the worker** and refused once it passes the cap. A `duplex` option is accepted and ignored.

## Calls in the bundled WebAssembly change for Luke to confirm

These came out of running Pyodide ([examples/pyodide/](../examples/pyodide/README.md)) as an ordinary bundled package.

- **Node built-ins in dependencies are warnings**, layer 1 dynamic imports included ([above](#node-built-ins-in-dependencies)).
- **The asynchronous WebAssembly functions are the prelude's**, built on the synchronous constructors. The alternative is to run JavaScriptCore's run loop in the worker's job pump. That is backend-specific, and the pump cannot tell when a background compile is still pending, so it could not tell "waiting" from "never settles".
- **`TextDecoder` gained UTF-16 and windows-1252.** Nothing else from the Encoding spec.
- **`performance` has `now()` and `timeOrigin` only.** 100 µs resolution, like browsers.
- **`import.meta` is defined**, with `url` set to `sugarbun:bundle`. There is no `import.meta.resolve`.
- **sugarbun does not present itself as a web worker.** Pyodide needs `self`, `WorkerGlobalScope`, and `location` to choose its fetch-based loader. Defining those globally would change how every package detects its runtime, so the example sets them in its own `worker-shim.ts`.

## Stubbed or not built

- seccomp, a network namespace, Landlock, and `sandbox-exec` (still open in questions 17 and 19).
- Chunked streaming across the proxy. Bodies are `ReadableStream`s in the guest, but each one crosses the socketpair whole, under the cap.
- `EventTarget` and `Event` as globals.
- RSA, AES-CBC/CTR/KW, PBKDF2, HKDF, `deriveBits`/`deriveKey`, and `wrapKey`/`unwrapKey` in WebCrypto.
- Out of scope by request: hash locking, signing, verifying, and storage.

## Known issues and limitations

- **The macOS memory cap can overshoot.** It is a parent-side watchdog that polls the worker's physical footprint every 5 ms (`proc_pid_rusage`) and kills its group above `--memory-mb`. An allocation burst between two polls lands before the kill. Linux uses the cgroup `memory.max`, which has no such gap.
- **Rolldown drops an empty top-level `while (true) {}`.** It treats the loop as side-effect free, so a script made only of that loop never spins. Loops with a body are kept. This is the bundler's behaviour, not sugarbun's.
- **A debug build of rolldown can panic while splitting a graph that was asked to stay one script.** The assertion is in `code_splitting.rs`: a module is included, but reachable from no entry. zod's `v4/locales/ar.js` hits it when a namespace import is kept alive by direct `eval`, which is the shape of `@cursor/sdk/bundled`. That build also imports Node modules, so the check was going to fail anyway. sugarbun catches the panic and reports the Node-import errors the resolve hook already collected. With no earlier error, the diagnostic names the module. Release builds do not assert; they fail the Node-import check or the one-script check.
- **A supervisor killed with SIGKILL leaves its cgroup leaf** until the next run sweeps it. SIGTERM, SIGINT, and SIGHUP clean up properly, and that is what Python cancellation sends first.
- **`fetch` responses are not streamed.** `Response.body` yields the whole buffered body as one chunk once the parent has read it all. An SSE stream (`streamText`) therefore delivers everything at the end, and a long generation needs `--max-body-mb` above the default.
- **A finished result does not wait for pending timers.** Once the default export settles, the worker writes the result and exits, even if a `setInterval` is still scheduled. That differs from Deno, which waits for the event loop to drain.
- **A run can return up to about 5 s late if a fetch is mid-connect when it ends.** A TCP connect or TLS handshake cannot be interrupted, and `run` joins every fetch thread before it returns. A DNS lookup that timed out keeps its slot until `getaddrinfo` returns, which is bounded by the system resolver's timeout.
- **Everything under the project root is bundleable source.** A `package.json` high in a tree (a monorepo root, or one left in a parent directory) makes every `.ts`/`.js`/`.json` below it importable by a tool there. `$HOME` and `/` are never the root.
- **The binary is 22 MB stripped.** rolldown, oxc, SWC, and rustls are all linked, because a source `run` needs the bundler.
- **`memory.peak` is lower than the worker's RSS.** The cgroup does not charge shared library pages that were already in the page cache, while RSS counts them. Both numbers are in `bench/RESULTS.md`.
