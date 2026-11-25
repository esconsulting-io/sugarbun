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
- A daemon that keeps a JavaScript runtime warm across untrusted callers. A warm worker is bound to one bundle and runs every call in a fresh global context (see [Toolkits and warm workers](#toolkits-and-warm-workers)); pooling, queueing, and which caller gets which worker are the host's.
- Calling JavaScriptCore's watchdog timer. That timer is private SPI, so timeouts live outside the engine.

## How a run works

`sugarbun run <file>` is the sandboxed command. The file is either a source entry or a `.sugar` artifact. The extension decides which. There is no `--bundle` flag and no magic-header sniff.

```
sugarbun run <file> [--allow-*] [--args JSON]
        |
        +-- .ts .js .mjs .cjs
        |     parent: lockfile check, bundle from the installed
        |             node_modules (confined to the project root),
        |             both Node checks
        |
        +-- .sugar
        |     parent: parse the file, refuse an unknown format,
        |             SWC pass on the code field
        |
        +-- then the same worker, under the same grants and caps
              worker has no HTTP client and no network
              fetch() writes a request on an inherited socketpair
              parent checks the allowlist and performs the HTTP
```

A source run bundles on the fly from the `node_modules` the developer already installed next to the tool. sugarbun never installs anything. A `.sugar` run does not resolve and does not re-bundle. The worker is the same either way: one process group, a cgroup or rlimits, a process-group kill on the deadline, JSON on stdout. Bundling stays in the parent, before the fork, because it needs the source tree. The worker never sees the network either. Guest `fetch` is a message to the parent.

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

**Wheels.** Linux wheels are manylinux and carry the CLI. They do not vendor `libjavascriptcoregtk`; the distro library is a documented runtime dependency.

**Deno compatibility is the CLI shape only.** `sugarbun run` takes the same kind of grant flags as `deno run`: `--allow-net`, `--allow-env`, `--allow-read`. There is no `Deno` object. Granted environment variables arrive through `sugarbun.env.get(name)`, and only for names granted with `--allow-env`. A bare `--allow-env` grants nothing. The worker process does not inherit the caller's environment.

**The return value is the result.** A tool's default export is a function. sugarbun calls it and writes `JSON.stringify` of the return value to stdout, with no trailing newline, and nothing else. `console.log` and `console.error` go to stderr, so a log line cannot corrupt the result. `--args '<json>'` is the single argument to that function. A throw leaves stdout empty, prints the error on stderr, and exits non-zero. The return value has to be JSON. A function or a bigint is a failed run. `undefined` (a tool that returns nothing) is `null`.

**`fetch` runs in the parent.** The worker does not do HTTP and does not link an HTTP client. Guest `fetch` serializes the request and writes it on a socketpair inherited from the parent. The parent enforces `--allow-net`, rechecks every redirect, rejects private and metadata addresses, enforces the body caps and the deadline, performs the request, and sends the response back. Because the worker needs no network, a seccomp filter denying `socket` and `connect`, or an empty network namespace, can be added to it later.

**`run` accepts a source file or a `.sugar` file.** The extension is the whole dispatch. `.ts`, `.js`, `.mjs`, and `.cjs` are source. `.sugar` is the artifact. Any other extension is an error.

**Locking, storage, signing, and trust are the host's job.** sugarbun does not hash-lock a file, store it, authenticate a submitter, sign a bundle, or compare a hash claim. See [Integrating with a host](#integrating-with-a-host).

**npm packages are ordinary, and sugarbun never installs them.** A tool ships a normal `package.json`, and usually a lockfile. The developer installs dependencies, for example with `npm ci --ignore-scripts`. sugarbun runs no package manager, so a project's `.npmrc` (`git=`, `script-shell=`), its lifecycle scripts, and its lockfile sources never execute anything on the host. If `package.json` declares dependencies and there is no `node_modules`, the bundle fails and says to install. When a `package-lock.json` or `npm-shrinkwrap.json` is present, every `resolved` source in it must be an `https` registry tarball with an `integrity` hash; `git+`, `github:`, `file:`, `link:`, and `http:` sources are refused before bundling. URL imports, `jsr:` specifiers, and `npm:` specifiers are rejected. There is no registry allowlist and no bundle cache: a host that runs the same tool repeatedly bundles once and runs the `.sugar` file.

**WebCrypto is a host global.** The worker installs `crypto.subtle`, `crypto.getRandomValues`, and `crypto.randomUUID`, implemented in Rust with RustCrypto and `getrandom`, the same code on both backends. A bare JavaScriptCore context does not have them, and WebKit's implementation lives in WebCore, which we do not link. Supported: `digest` (SHA-256/384/512), HMAC, AES-GCM (128/256), and ECDSA P-256, through `generateKey`, `importKey`, `exportKey` (raw/jwk, plus spki/pkcs8 for EC), `sign`, `verify`, `encrypt`, and `decrypt`. Anything else throws `NotSupportedError`.

**Values crossing a language boundary are JSON.** Null, bool, number, string, array, object: the same set on stdout, across the C ABI, and in Python.

## Licensing

sugarbun is MIT. Copyright 2026 esconsulting-io. The grant is the standard MIT terms in [`LICENSE`](../LICENSE). That file covers this repository. It does not relicense anything we link.

`libjavascriptcoregtk` is LGPL-2.1 and BSD. GLib is LGPL-2.1. Both stay shared libraries on the system. sugarbun does not vendor them, does not statically link them, and does not ship their object files. Replacing the distro `.so` is how a user exercises the LGPL right to swap the library. macOS links the system `JavaScriptCore.framework`, which this repo does not distribute. The vendored [web-streams-polyfill](https://github.com/MattiasBuelens/web-streams-polyfill) is MIT and keeps its own license file next to it.

## The `.sugar` file

`bundle` writes a `.sugar` file. `run` reads a path. The same pair is in the CLI, the Rust library, the Python bindings, and the C ABI.

```bash
sugarbun bundle <entry> -o tool.sugar
sugarbun run <file> [--allow-net=HOST] [--allow-env=NAME] [--allow-read=PATH] [--args JSON]
```

```python
artifact = sugarbun.bundle("lookup.ts")
result = sugarbun.run("lookup.ts", allow_net=["api.example.com"])
result = sugarbun.run("tool.sugar", allow_net=["api.example.com"])
```

The file is one JSON object, format version 1:

```json
{
  "format": 1,
  "sugarbun": "0.0.0",
  "engine_target": "javascriptcore",
  "code": "/* bundled script */",
  "source_map": {}
}
```

A toolkit bundle adds a `"toolkit": {"tools": [...]}` key, which keeps the format at 1.

- `bundle` also returns a SHA-256 over the canonical JSON (sorted keys, no insignificant whitespace). The hash is not stored inside the file, and `run` does not check it.
- sugarbun refuses a `format` it does not know. A newer format is a hard error, not a best effort. The sugarbun version and `engine_target` are recorded and logged; they do not by themselves reject the file.
- The bundle is JavaScript source, not bytecode, so a Mac can produce a `.sugar` file that a Linux machine runs.
- What `code` looks like inside (an async wrapper around the bundle) is internal to sugarbun and not part of the format contract.

`sugarbun eval` is the one-off expression command. It runs in a sandboxed worker under the same grants and caps as `run`.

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

| Global | Present |
| --- | --- |
| ECMAScript built-ins | Yes, whatever that JavaScriptCore build has |
| `console` | Yes, and it writes to stderr so stdout stays the JSON return value |
| `fetch`, `Headers`, `Request`, `Response` | Yes. The worker serializes the request. The parent checks the host and does the HTTP |
| `sugarbun.env.get(name)` | Yes, and it only sees granted names |
| `sugarbun.readText(path)`, `sugarbun.readBytes(path)` | Yes, and only under a granted prefix |
| `sugarbun.hostCall(name, payload)` | On a warm worker call with a host handler; rejects everywhere else |
| `crypto`, `CryptoKey`, `SubtleCrypto` | Yes. Host global, not a Node module |
| `setTimeout`, `clearTimeout`, `setInterval`, `clearInterval` | Yes, on the worker's job pump, bounded by the run deadline. A throw in a callback fails the run |
| `queueMicrotask`, `atob`, `btoa`, `structuredClone` | Yes |
| `AbortController`, `AbortSignal` (`abort`, `timeout`, `any`) | Yes. Aborting a `fetch` rejects it and makes the parent shut that connection down |
| `TextEncoder`, `TextDecoder`, `URL`, `URLSearchParams`, `DOMException` | Yes. `TextDecoder` handles UTF-8, UTF-16LE/BE, and windows-1252 under every WHATWG label for them, and `{ stream: true }` |
| `ReadableStream`, `WritableStream`, `TransformStream`, their readers and controllers, the queuing strategies | Yes, from the vendored web-streams-polyfill 4.3.0, evaluated the first time one is read |
| `TextEncoderStream`, `TextDecoderStream` | Yes, built on `TransformStream` |
| `Blob`, `File`, `FormData` | Yes. `fetch` sends `FormData` as `multipart/form-data` |
| `performance.now()`, `performance.timeOrigin` | Yes. A monotonic clock at 100 µs resolution. No marks or measures |
| `WebAssembly.compile`, `instantiate`, `compileStreaming`, `instantiateStreaming` | Yes. Built on the synchronous constructors, because the worker does not run JavaScriptCore's run loop |
| `import.meta` | `{ url: "sugarbun:bundle" }`, one object for the whole bundle |
| `Deno.*`, `process`, `require`, `fs`, `net`, Node's `crypto` | No. `require("crypto")` and `node:crypto` fail the bundle |
| `Buffer` | No. A tool that needs it installs the `buffer` npm package and imports it |
| `self`, `WorkerGlobalScope`, `location`, `EventTarget`, `Event` | No. sugarbun does not present itself as a web worker |

Bodies: `Response.body` and `Request.body` are `ReadableStream`s. A body is single-use, `clone()` tees it, and a `ReadableStream` request body is read to the end in the worker under the body cap. A body crosses the parent/worker channel whole, so a streamed response (such as server-sent events) arrives all at once.

## Toolkits and warm workers

A toolkit is one module whose exported functions are tools, described with JSDoc and typed with TypeScript. sugarbun inspects it without running it, calls one export at a time, and can keep a warm worker bound to it. sugarbun reports code facts and enforces the sandbox. It interprets no host-specific JSDoc tags: the embedding host reads the tags, decides the grants, and answers host calls.

1. **What `sugarbun inspect` reports.** Tools are exported function declarations and exported `const` arrow functions and function expressions, plus `export { local as name }` of either; only `const` bindings count. For each tool: `export_name`, `name`, `description`, `args_schema` (an input schema from the TypeScript types), `param_names` in declaration order, `jsdoc_tags` (every tag as `{name, text}` exactly as written), and `line`. Tags such as `@allowNet` come back raw.
   - Three tags shape the code facts. A non-empty `@name` is the tool name (an empty `@name` falls back to the export name). The description is `@description`, then the JSDoc body text, then the export name with underscores turned into spaces. `@param` text is the matching property's `description` in `args_schema`.
   - **Names.** A tool name must match `^[A-Za-z_][A-Za-z0-9_]{0,127}$` and be unique. A parameter name must match `^[A-Za-z_][A-Za-z0-9_]*$`.
   - **JSDoc attachment.** The JSDoc block nearest above the export attaches even when plain `//` or `/* */` comments sit between them. A `const` statement's JSDoc is the one above the statement. Multi-line text keeps its line breaks.
   - **Schema.** `string`, `number`, `boolean`, and `integer` map to themselves; `any`, `unknown`, and `void` to `{}`; `T[]` and `Array<T>` to an array of `T`; an inline object literal to an object with `properties` (and `required` when any member is required); `Record<K, V>` and an index signature to an object with `additionalProperties`. An untyped parameter with a literal default takes its type from the default. Other untyped parameters, unions, literal types, and named interfaces or aliases map to `{"type": "string"}`. A parameter is required unless it has a default or `?`.
   - **Refused:** `export default` in a toolkit, an overloaded exported function, `export declare function`, and destructured or rest parameters (calls map named arguments onto plain parameter names). Re-exports (`export * from`, `export { x } from`) are warnings and produce no tool.
   - **Imports.** A toolkit may import relative paths and the host's virtual modules (item 3) only. Dynamic `import()` must use a literal that passes, and `require()` is refused.
   - **Errors.** Diagnostics carry `line` and a 1-based `column` counted in Unicode characters. Messages include `JavaScript syntax error at line N, column M: <msg>. Correct the function and validate again.`, `Duplicate tool name 'x' in module`, `Invalid tool name 'x' for export 'y'`, `'source' contains disallowed external import 'npm:x'`, `No exported functions found in source`, and `Function 'f' has invalid parameter name '$x'`.
   - `inspect` is a static parse with the oxc parser that rolldown already links. It prints `{"tools": [...], "diagnostics": [...]}` and exits 3 when any diagnostic is an error. A toolkit `.sugar` carries its previews, so inspecting one reads them back. Python: `inspect`, `inspect_source`, and their `_async` forms. C: `sugarbun_inspect`, `sugarbun_inspect_source`.
2. **Bundles grant nothing.** A `.sugar` file, its toolkit metadata included, carries no permissions. Network hosts, environment names, read paths, private-network access, and CA certificates come only from the caller: `--allow-*` on `run`, the grants given to a warm worker at load, and a call's overrides. A crafted `.sugar` that adds hosts to its metadata gets nothing.
   - **Unset versus empty.** A warm worker gets grants at load; a missing grant there is nothing. A call may override each grant separately: a missing override keeps the load-time grant, and a present one replaces it, so `allow_net: []` means no network for that call.
   - **Hosts.** The network grant accepts `.internal` and `.local` names, names that start with a digit, punycode and Unicode IDNs (stored in punycode form), a trailing dot, and `host:port`. Resolving to a private, loopback, link-local, or metadata address is still refused unless the caller passes `allow_private_net`, or lists the name in `allow_private_hosts` (`--allow-private-host=NAME` on the CLI). The per-host list is checked in the resolver for each request, so it also applies on every redirect hop. A listed name still needs its own network grant. IP literals and `host:port` are refused in that list.
3. **Bundling.** `sugarbun bundle - --toolkit --name=toolkit.ts -o out.sugar` reads source from stdin into a fresh private temporary directory with an empty `package.json`, so nothing above it is readable. `bundle --toolkit` inspects the entry first (its errors fail the bundle) and applies the toolkit import policy to every module.
   - **Virtual modules.** The host can supply modules at bundle time: `--module=NAME=FILE` on `bundle`, `run --export`, and `inspect` (which needs only `--module=NAME`); `BundleOptions.modules` in Rust; `modules={name: source}` in Python; a `modules` object in `serve`'s `load`; `sugarbun_modules` in C. An import of exactly `NAME` bundles that source. This is how a host injects its own SDK.
4. **`sugarbun run <toolkit> --export NAME --args '{json object}'`** calls one export, mapping named arguments to positional parameters by `param_names`. An unknown name, a missing required parameter, or arguments that are not an object are usage errors (exit 2) before any worker starts. An omitted optional parameter is `undefined`, so its default applies. Python: `run(path, export=..., args={...}, modules=...)`. C: `sugarbun_run_export`.
5. **Warm workers.** The host owns pooling, queueing, and limits; sugarbun provides the primitive. A worker process is kept alive and reused. Once it has loaded a bundle it is bound to that bundle's hash. Every call runs in a brand-new JavaScriptCore global context, so no globals, module state, timers, or microtasks carry over (an opt-in stateful mode keeps the context; see [security](security.md#warm-workers)). A timeout, a crash, the memory cap, or a broken frame kills the worker process. Each call's console output is captured in the worker, under the usual cap, and returned with the result.
   - CLI: `sugarbun serve` hosts one worker and speaks JSON lines on stdin and stdout (`load`, `call`, `host_result`, `close`; see `crates/sugarbun-cli/src/serve.rs`). Python: `Worker.spawn(...)`, `load`, `call`, `close`, and `AsyncWorker`. C: `sugarbun_worker_spawn`, `_load`, `_load_sugar`, `_call`, `_pid`, `_alive`, `_close`.
6. **Host calls.** A guest calls `sugarbun.hostCall(name, payload)`, which returns a promise. The payload (any JSON value, capped at the body cap) goes to the parent; the host's handler answers with a JSON value (the promise resolves) or an error message (it rejects). What the names mean is the host's business. At most 8 host calls wait at once. The call's timeout keeps running while the host works. Only warm calls with a handler are answered; everything else rejects.
7. **No delegated cgroup.** When `SUGARBUN_CGROUP` is not set (ECS Fargate has no cgroup delegation, for example), the memory cap becomes a parent-side watchdog that polls the worker's anonymous resident memory every 5 ms, and one-shot runs get `RLIMIT_CPU`. There is no CPU share limit. A `SUGARBUN_CGROUP` that is set but unusable still fails the run. JavaScriptCore offers no heap limit to set, and `RLIMIT_AS` cannot stand in for one because the worker reserves tens of GiB of address space up front. `sugarbun info`, `Worker.memory_limit`, `sugarbun.info()` in Python, and `sugarbun_memory_limit()` in C report `cgroup` or `watchdog` (`jsc-heap` on Android).

## Defaults and exit codes

| | Default | Override |
| --- | --- | --- |
| Memory | 128 MiB | `--memory-mb` (at least 16) |
| CPU | 1 | `--cpu` (a whole number) |
| Wall clock | 30 s | `--timeout-s` (fractional allowed) |
| fetch body, each way | 1 MiB | `--max-body-mb` (1 to 1024) |
| stdout, stderr | 1 MiB each | `--max-stdout-bytes`, `--max-stderr-bytes` |
| fetch | 8 in flight, 1024 per run, 5 redirects, 5 s DNS and 5 s connect+TLS | none |

Exit codes: 0 ok, 1 guest error, 2 usage, 3 install/bundle/check, 4 limit, 5 sandbox setup. A cancelled CLI exits 128 plus the signal number.

## Known limitations

- **The watchdog memory cap can overshoot.** On macOS, and on Linux without a delegated cgroup, memory is a parent-side watchdog polling every 5 ms. An allocation burst between two polls lands before the kill.
- **`fetch` responses are not streamed.** A response crosses to the worker whole, under the body cap, so server-sent events arrive at the end.
- **A finished result does not wait for pending timers.** Once the default export settles, the worker writes the result and exits, even if a `setInterval` is still scheduled. Deno waits for the event loop to drain.
- **A run can return up to about 5 s late if a fetch is mid-connect when it ends.** A TCP connect or TLS handshake cannot be interrupted, and `run` joins every fetch thread before it returns.
- **A supervisor killed with SIGKILL leaves its cgroup leaf** until the next run sweeps it. SIGTERM, SIGINT, and SIGHUP clean up.
- **rolldown drops an empty top-level `while (true) {}`**, treating it as side-effect free. Loops with a body are kept.
- **Not built:** a kernel-level sandbox on the worker (seccomp, a network namespace, Landlock, `sandbox-exec`); a file write API; RSA, AES-CBC/CTR/KW, PBKDF2, HKDF, `deriveBits`/`deriveKey`, and `wrapKey`/`unwrapKey` in WebCrypto.
- **The binary is about 22 MB stripped**, because rolldown, oxc, SWC, and rustls are linked for source runs.
