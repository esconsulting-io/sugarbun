# Decisions and open questions

The long form of the sugarbun plan. The [README](../README.md) is the short page for people coming from Deno. The planned commands are in [getting-started.md](getting-started.md). [Architecture](architecture.md) is how a run is put together. [Security](security.md) is the threat model.

Decisions below are settled. Anything marked **Proposal** is a default to argue with, and it shows up again under [Open questions](#open-questions). The first implementation and the calls it had to make are tracked in [implementation.md](implementation.md).

## Goals

- Run one TypeScript or JavaScript module, or a one-off command, on macOS and Linux.
- Run code that a person wrote or that an agent wrote, including AgentFlow tools.
- Default to no network, no environment variables, and no filesystem, and require an explicit grant for each.
- Cap memory, CPU, and runtime.
- Provide WebCrypto (`crypto.subtle`, `crypto.getRandomValues`, `crypto.randomUUID`). Do not provide Node's `crypto` module.
- Run a `.ts` or `.js` file, bundling it and its npm dependencies on the fly, or run a `.sugar` artifact that was already bundled. The sandbox is the same either way.
- Ship a Rust core. On Linux it binds the JavaScriptCore GLib API. On macOS it binds the system framework.
- Ship a macOS CLI first, then a glibc Linux CLI that dynamically links the distro `libjavascriptcoregtk`.
- Expose that core to Python, and make a path for other languages.
- Match `deno run` on the command line only: `sugarbun run` plus `--allow-*`. No `Deno` namespace.
- After both CLIs exist, be able to run the glibc binary in a microVM whose image has `libjavascriptcoregtk` installed. Firecracker and gVisor are later, and they are not part of the first cut.

## Non-goals

- A general JavaScript toolchain. No package manager of our own, no test runner, no bundler you publish packages with. Bundling a tool's dependencies is part of `bundle` and of `run` on a source file. Publishing packages is not sugarbun's job. Storing, signing, and hash-locking a `.sugar` file are not either. That is the host's job.
- Node compatibility. JavaScriptCore has no Node built-ins (`fs`, `Buffer`, `process`, `net`, `crypto`, and the rest). A package that needs one fails, unless an npm package of that name (`buffer`, `events`, and so on) is installed in `node_modules`, in which case it is bundled like any other dependency. sugarbun polyfills nothing. A `node:` specifier always fails. WebCrypto is a host global, not that module. The guest never installs packages and never resolves modules.
- Writing a VMM. A microVM guest is a later milestone. The image installs `libjavascriptcoregtk`. sugarbun does not implement Firecracker or gVisor.
- Windows. Luke scoped this to macOS and Linux.
- musl. Linux is glibc.
- Building WebKit from source, or statically linking GLib or ICU. The engine on Linux is the distro shared library.
- A daemon that keeps a JavaScript runtime warm across untrusted callers. A warm worker is bound to one bundle and runs every call in a fresh global context (see [Toolkits and warm workers](#toolkits-and-warm-workers)); pooling, queueing, and which caller gets which worker are the host's. See the process-model questions.
- Calling JavaScriptCore's watchdog timer. That timer is private SPI, so timeouts live outside the engine.

## Architecture overview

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
              fetch() writes a request on an inherited pipe or socketpair
              parent checks the allowlist and performs the HTTP
```

A source run bundles on the fly from the `node_modules` the developer already installed next to the tool. sugarbun never installs anything. A `.sugar` run does not resolve and does not re-bundle. The worker is the same either way: one process group, cgroups or rlimits, process-group kill on the deadline, JSON on stdout. Bundling a source file stays in the parent, before the fork, because it needs the source tree. The guest never sees that. The worker never sees the network either. Guest `fetch` is a message to the parent.

`sugarbun bundle <entry> -o tool.sugar` is the same prepare step without the worker. It writes the artifact.

Python and any other host call `run` or `eval`, and that call is the supervisor. **Decided:** there is no in-process execution path. Python's `Context` and the C ABI's `sugarbun_eval` run each evaluation in a sandboxed worker with the same grants and caps as `run`, so `fetch` works through the parent proxy there too. cgroups and process-group kill cannot be applied to a library inside a Python process without also applying them to Python, so the engine never runs inside the caller. [Architecture](architecture.md) has the crate layout. [Security](security.md) has the threat model and the embed rules.

## Integrating with a host like AgentFlow

Hash locking, storage, submitter auth, signing, and the trust policy between a developer machine and a server are the host's job. sugarbun does not do them.

A host that wants those phases calls sugarbun twice, on whatever machines it chooses:

1. `sugarbun bundle tool.ts -o tool.sugar` where the source and its installed `node_modules` are. `bundle()` returns the file's bytes and a SHA-256 of them as a convenience. sugarbun does not store that hash or compare it to anything later.
2. The host stores the `.sugar` file, authenticates whoever submitted it, and locks the bytes under its own hash if it wants to.
3. `sugarbun run tool.sugar` wherever the tool should execute, with the same `--allow-*` flags and caps a source file would get.

A host that instead calls `sugarbun run tool.ts` gets an on-the-fly bundle on that machine, from the `node_modules` already installed there. sugarbun does not install it. AgentFlow can choose to pass only `.sugar` files. That choice is AgentFlow's. sugarbun will run the source file if it is given one.

## Decisions

These are settled. They are not in [Open questions](#open-questions).

**Own `sugarbun-sys`.** Both backends get hand-trimmed bindings, checked into the repo. JavaScriptCore is a mature, slow-moving library, so the bindings are not generated on every build and they do not come from `javascriptcore-rs` or `rusty_jsc`. A normal compile does not need libclang. Regenerating the files is a maintainer step when the allowlist changes or the pinned base image moves.

**Two backends, one Rust API.** macOS calls the system framework's C API (`JavaScriptCore/JavaScript.h`). Linux calls the GLib API (`jsc/jsc.h`, `jsc_context_evaluate` and the few calls around it). The engine crate sees one API. We do not bind `JSEvaluateScript` on Linux, and we do not ship GLib on macOS.

**Linux is glibc, dynamically linked.** The CLI links the distro `libjavascriptcoregtk`. No musl build. No WebKit source build. No static GLib and no static ICU. The link is pinned by the base image that builds and runs it. Debian 13 is that image. Which soname on that image is question 3.

**Wheels.** Linux wheels are manylinux. They do not vendor `libjavascriptcoregtk`. The wheel documents a runtime dependency on the distro library from the pinned image. macOS wheels link the system framework.

**sugarbun is MIT.** Copyright 2026 esconsulting-io. The grant is the standard MIT terms in [`LICENSE`](../LICENSE). That file covers this repository. It does not relicense anything we link.

**Dynamic LGPL, alongside MIT.** `libjavascriptcoregtk` is LGPL-2.1 and BSD. GLib is LGPL-2.1. Both stay shared libraries on the system. sugarbun does not vendor them, does not statically link them, and does not ship their object files, so there is no relink kit to publish and no step that turns sugarbun into LGPL. The Linux wheel documents the distro package as a runtime dependency. Replacing that `.so` is how a user exercises the LGPL right to swap the library. The library's copyright notices and source ship with the distro package, not in this repo. macOS links the system `JavaScriptCore.framework`, which this repo does not distribute. MIT does not change Apple's terms for that framework, and it does not change the LGPL and BSD terms of the Linux libraries.

**Deno compatibility is the CLI shape only.** `sugarbun run` takes the same kind of grant flags as `deno run`: `--allow-net`, `--allow-env`, `--allow-read`. There is no `Deno` object. Environment variables still have to reach the script. They arrive through the host API, `sugarbun.env.get(name)`, and only the names granted with `--allow-env`. A bare `--allow-env` grants nothing. The worker process does not inherit the caller's environment.

**The return value is the result.** A tool's default export is a function. sugarbun calls it and writes `JSON.stringify` of the return value to stdout, and nothing else. `console.log` and `console.error` go to stderr, so a log line cannot corrupt the result. There is no second mode where stdout is the script's console output, no `--call` flag, and no `--json` envelope wrapping the value. `--args '<json>'` is the single argument to that function when the host has one. A throw leaves stdout empty, prints the error on stderr, and exits non-zero. The return value has to be JSON. A function, a bigint, or `undefined` is a failed run, not a second encoding.

**`fetch` runs in the parent.** The worker does not do HTTP and does not link an HTTP client. Guest `fetch` serializes the request and writes it on a pipe or socketpair inherited from the parent. That channel is not stdout. The parent enforces `--allow-net`, rechecks every redirect, rejects private and metadata addresses, enforces the body caps and the deadline, performs the request, and sends the response back. The worker needs no network access. That split is what makes a later seccomp filter denying `socket` and `connect`, and an empty network namespace, possible on the worker. Neither is decided. The message layout is a proposal (questions 51 and 52).

**`run` accepts a source file or a `.sugar` file.** The extension is the whole dispatch. `.ts`, `.js`, `.mjs`, and `.cjs` are source. `.sugar` is the artifact. sugarbun does not sniff a magic header, so a renamed file is whatever its extension says, and any other extension is an error. A source `run` bundles on the fly: from the installed `node_modules` at the project root (sugarbun installs nothing), both Node checks, then the worker. A `.sugar` `run` parses the file and does not install or re-bundle. Grants, memory, CPU, and the timeout apply to that worker in both cases. There is no `--bundle` flag.

**The artifact is a `.sugar` file.** `sugarbun bundle <entry> -o tool.sugar` writes one JSON file, format version 1, with `format`, `sugarbun`, `engine_target`, `code`, and `source_map`. Not a directory of loose files. `bundle()` also returns a SHA-256 of the canonical file bytes. That hash is metadata for the caller. It is not a field inside the file, and `run` does not check it. sugarbun refuses a `format` it does not know (question 49).

**Locking, storage, signing, and trust are the host's job.** sugarbun does not hash-lock a file, store it, authenticate a submitter, sign a bundle, or compare a hash claim. A host such as AgentFlow does that around `bundle` and `run`. See [Integrating with a host like AgentFlow](#integrating-with-a-host-like-agentflow).

**npm packages are ordinary, and sugarbun never installs them.** A tool ships a normal `package.json`, and usually a lockfile. The developer installs dependencies themselves, for example with `npm ci --ignore-scripts`. `sugarbun bundle` and `sugarbun run` of a source entry only read the `node_modules` at the project root. **Decided (Luke, after the PR #2 security review, C2):** sugarbun runs no package manager, so a project's `.npmrc` (`git=`, `script-shell=`), its lifecycle scripts, and its lockfile sources never execute anything on the host. There is no `SUGARBUN_NPM`. If `package.json` declares dependencies and there is no `node_modules`, the bundle fails and says to install. When a `package-lock.json` or `npm-shrinkwrap.json` is present, every `resolved` source in it must be an `https` registry tarball with an `integrity` hash. `git+`, `github:`, `file:`, `link:`, and `http:` sources are refused before bundling. `sugarbun run` of a `.sugar` reads none of this. Nothing curated, nothing vendored, no private installer. URL imports, `jsr:` specifiers, and `npm:` specifiers are rejected. sugarbun does not keep a registry allowlist. The bundler is Rust, linked into the binary because a source `run` needs it. Which library is question 37. The hard limit stays: JavaScriptCore is not Node, so a package that needs a Node built-in fails. The exception is a bare builtin name (`events`, `buffer`, `util`, `url`, `punycode`, `assert`, `string_decoder`, `process`, ...) when an npm package of that name is installed: it is resolved and inlined at bundle time like any other dependency. There is no manifest of such packages. `node:*` specifiers, and builtin names with no installed package, are always refused.

**Node built-ins are caught before the script runs.** Two layers, whenever sugarbun is bundling. A resolve hook rejects `import` / `require` of a Node core module (`fs`, `node:crypto`, `node:*`, and the rest of the builtin list) and names the importing package and file, unless the specifier is a bare name with an npm package of that name installed. sugarbun polyfills nothing. `node:*` is always refused. An SWC visitor then walks the finished script and flags unbound `process`, `Buffer`, `require`, `__dirname`, `__filename`, `global`, and `setImmediate`. `bundle` and a source `run` do both layers. A `.sugar` `run` has no package tree, so it skips the resolve hook and runs the SWC visitor on the `code` field before the worker starts. That is sugarbun checking the script it is about to evaluate. It is not a judgment about who wrote the file. `typeof process !== "undefined"` and other guarded checks, and the guarded rest of that expression, are warnings, not a failed bundle (question 42, decided). What static analysis cannot see (`require(expr)`, `globalThis['process']`, `eval`) is still absent at runtime: a bare use throws a `ReferenceError`, and a computed lookup is `undefined`.

**WebCrypto is a host global.** The worker installs `crypto.subtle`, `crypto.getRandomValues`, and `crypto.randomUUID` on both backends. A bare JavaScriptCore context does not have them. WebKit's implementation lives in WebCore, which we do not link. The global name `crypto` is this API. It is not Node's module, and layer 2 does not treat it as a Node global. Which Rust crates implement it is question 50.

**No performance numbers yet.** There is no budget and no baseline copied in from anywhere else. When sugarbun exists, the measurements come from running it. [Benchmarks](#benchmarks) is the list. Question 8 is closed.

## Toolkits and warm workers

**Decided (Luke, 2026-10-27).** SugarBun can replace AgentFlow's Deno sandbox for toolkits: one module whose exported functions are tools, inspected without running it, called one export at a time, optionally on a warm worker. These are Luke's decisions as given; the implementation notes after each are how this repository applies them.

1. **Format: AgentFlow's, exactly.** Tools are exported functions. Name: the `@name` tag, else the export name; it must match `^[A-Za-z_][A-Za-z0-9_]{0,127}$`, and duplicates are rejected. Description: the `@description` tag, else the JSDoc body text, else the export name with underscores turned into spaces. Other tags: `@param` descriptions, `@tags`, `@category` / `@group`, `@icon`, `@timelineSource`, `@requireApproval true`, `@allowNet` (a JSON array or a comma list; at most 10 public DNS hostnames, no IPs, no localhost, no wildcards), and `@integrationDependencies.<id> required|optional`. `@sourceType` is rejected. `args_schema` comes from the TypeScript parameter types: `string`, `number`, `boolean`, and `integer` map to themselves; `any`, `unknown`, and `void` to `{}`; `T[]` to an array; an inline object literal to an object with `required`; `Record<string, T>` to an object with `additionalProperties`; untyped parameters, unions, and named interfaces to `{"type": "string"}`. A parameter is required unless it has a default or `?`. `param_names` keeps declaration order. Zero tools is the error `No exported functions found in source`. Imports in toolkit mode are only `./`, `../`, and `@agentflow/sandbox` (AgentFlow's `import_policy.py`).
   - **Also discovered (Luke):** `export const name = (...) => ...` and `export const name = function (...) {...}` are tools, in addition to `export function` declarations, under the same JSDoc and type rules. The JSDoc block is the one directly above the `const` statement; the tool's name is the binding name unless `@name` says otherwise. `async` arrows and functions count too. Only `const` bindings are discovered (not `let` or `var`), a `const` whose value is not a function is not a tool, and in `export const a = 1, b = () => 2` only `b` is. `export { localName as name }` of a top-level function declaration or `const` function is a tool too, with the JSDoc above the local declaration.
   - Implementation choices the brief did not spell out: `Array<T>` maps like `T[]`; an index signature in an object literal becomes `additionalProperties`; `@tags` splits on commas, or on whitespace when there is no comma; a bare `@requireApproval` means true; destructured and rest parameters are errors (a tool's parameters must be plain names, since calls map named arguments onto them); `@allowNet` also refuses ports, schemes, paths, single-label names, and the `.local`, `.internal`, `.lan`, `.localhost`, and `home.arpa` suffixes. Re-exports (`export * from`, `export { x } from`) are warnings, not tools. Dynamic `import()` must use a literal that passes the policy, and `require()` is refused.
2. **`sugarbun inspect <module.ts|.js|.sugar>`** is a static parse with the oxc parser that rolldown already links (the same 0.155 crates; nothing executes). It prints `{"tools": [ToolPreview...], "diagnostics": [{severity, message, line, column}...]}` and exits 3 when any diagnostic is an error. A `ToolPreview` is `export_name`, `name`, `description`, `args_schema`, `param_names`, `integration_dependencies` (`[{integration_id, mode}]`), `network_allowlist`, `tags`, `category`, `icon`, `timeline_source`, `require_approval`, and `line`. A toolkit `.sugar` carries its previews, so inspecting one reads them back. Python: `inspect`, `inspect_source`, and their `_async` forms. C: `sugarbun_inspect`, `sugarbun_inspect_source`.
3. **The server bundles source.** AgentFlow keeps accepting raw source, so bundling a single-file toolkit from a string must work with no `node_modules`: `sugarbun bundle - --toolkit --name=toolkit.ts -o out.sugar` reads stdin. The source goes into a fresh private temporary directory with an empty `package.json` (so that directory is the project root and nothing above it is readable), and the directory is removed afterwards. `bundle --toolkit` inspects the entry first (its errors fail the bundle), applies the toolkit import policy in the resolve hook to every module, and records the tools in the `.sugar` file under `"toolkit": {"tools": [...]}`. That key is additive; the format stays 1, and a file without it is an ordinary tool. Python: `bundle(entry, toolkit=True)`, `bundle_source(source)`. C: `sugarbun_bundle_toolkit`, `sugarbun_bundle_source`.
4. **`sugarbun run <toolkit> --export NAME --args '{json object}'`** calls one export, mapping named arguments to positional parameters by `param_names`. An unknown name, a missing required parameter, or arguments that are not an object are usage errors (exit 2) before any worker starts; an omitted optional parameter is `undefined`, so its default applies. The tool's `@allowNet` is that call's network grant (port 443). With `--allow-net` too, the grant is the intersection. A tool without `@allowNet` gets no network, whatever the CLI grants. `--allow-env` and `--allow-read` apply as usual. Python: `run(path, export=..., args={...})`. C: `sugarbun_run_export`.
5. **Warm workers.** AgentFlow owns pooling, queuing, and limits; SugarBun provides the primitive. A worker process is kept alive and reused, and once it has loaded a bundle it is bound to that bundle's hash: loading the same hash again is a no-op, any other hash is refused, by the supervisor and by the worker. Every call runs in a brand-new JavaScriptCore global context, so no globals, module state, timers, or microtasks carry over. A timeout or a crash (and the memory cap, and a broken frame) kills the worker process, unlike AgentFlow's Deno sandbox today. The worker still exits when its channel closes. `console.*` never touches the protocol: each call's stderr is captured in the worker, under the usual cap, and returned with the result; the result has the usual stdout cap. SugarBun has no notion of who the caller is: a worker is simply bound to one bundle. Callers such as AgentFlow can keep one worker per tenant and toolkit.
   - CLI: `sugarbun serve [--memory-mb --cpu --max-stdout-bytes --max-stderr-bytes --max-body-mb]` hosts one worker and speaks JSON lines on stdin and stdout (`load`, `call`, `close`; see `crates/sugarbun-cli/src/serve.rs`). Grants and the timeout come with each call. Python: `Worker.spawn(...)`, `worker.load(bundle)`, `worker.call(export, args, allow_net=..., timeout_s=...)`, `worker.close()`, and `AsyncWorker` with the same methods awaited. C: `sugarbun_worker_spawn`, `_load`, `_load_sugar`, `_call`, `_pid`, `_alive`, `_close`; the ABI version is 4.
   - One call at a time per worker. A call's grants are its own (env values are read when the call starts). On Linux the worker stays in its cgroup leaf for its whole life, so the memory cap covers the process, not one call. On macOS a warm worker gets no `RLIMIT_CPU` (that limit is cumulative over the process's life); the per-call deadline and the memory watchdog still apply.
   - Measured per call on the 4 vCPU Linux VM, release build, the example weather toolkit's pure tool, 100 calls ([bench/warm_latency.py](../bench/warm_latency.py)): a cold `sugarbun run --export` is 17.4 ms median (p90 32.9 ms); a warm call is 4.3 ms median round trip (p90 4.7 ms), 4.1 ms of it inside the supervisor; spawning `serve` and loading the bundle once is 9.9 ms. Most of a warm call is creating the fresh JavaScriptCore context and evaluating the prelude and the bundle in it.

Open questions from this round:

- **`@agentflow/sandbox`.** The import policy allows it, but SugarBun does not provide that module. A toolkit that imports it bundles only if a package of that name is installed in the project's `node_modules`; from a string it fails to resolve. What should it contain on SugarBun, and should SugarBun inline it?
- **Net grants for a tool without `@allowNet`.** This implementation gives it no network even when the caller grants hosts. A worker caller cannot remove a tool's `@allowNet` hosts except by narrowing them to a host the tool does not list. Is that the rule AgentFlow wants?
- **Unknown named arguments** are refused here. AgentFlow may prefer to drop them.
- **`Array<T>`, destructured parameters, and `export { f as g }`.** Kept as described above; each could differ from AgentFlow's parser on edge cases we could not compare against, since the AgentFlow repository was not readable from this environment.
- **Per-call cost.** 4 ms is mostly JavaScriptCore context setup and the prelude. Caching bytecode, or a lighter prelude for toolkits, would be the next step if that matters.

## Order of work

1. **macOS CLI.** System JavaScriptCore, C API. This is the first binary.
2. **glibc Linux CLI.** Dynamic link to the distro `libjavascriptcoregtk`, GLib API. Built and pinned on a base image such as Debian 13.
3. **MicroVM, after those.** A guest image with that same package installed, running the glibc binary. Not before the CLIs exist, and not a VMM we write.

## Targets

| Target | Engine | When |
| --- | --- | --- |
| macOS CLI (`aarch64-apple-darwin`) | System `JavaScriptCore.framework`, C API | First |
| `x86_64-unknown-linux-gnu` | Dynamic `libjavascriptcoregtk`, GLib API | The Linux build |
| `aarch64-unknown-linux-gnu` | Same package, same API | Before a microVM image that needs it |
| MicroVM guest | The glibc binary, package installed in the image | After the CLIs |

## Components

| Piece | Role |
| --- | --- |
| `sugarbun-sys` | FFI. GLib API on Linux, system framework C API on macOS. Unsafe stays here. |
| `sugarbun` | The library. `bundle` writes a `.sugar` artifact. `run` accepts a source path or a `.sugar` path. Permissions, host `fetch`, evaluation. |
| `sugarbun-cli` | The `sugarbun` binary. Supervisor and worker. This is the `deno run` stand-in and the sandbox boundary. |
| `sugarbun-ffi` | A small C ABI, generated with cbindgen. `sugarbun_bundle` and `sugarbun_run` match the CLI. `sugarbun_eval` evaluates one expression in a sandboxed worker. |
| `bindings/python` | PyO3 and maturin. `bundle`, `run`, `Context.eval`, and their async forms. Every call spawns the CLI. |

**Proposal.** Those crate names and the split above. The Rust core, the GLib-on-Linux / framework-on-macOS FFI split, and a Python-reachable API are decisions. The crate boundaries are a layout proposal.

## Repo layout

**Proposal.** A Cargo workspace, bindings kept next to it, docs where they are now:

```
CONTRIBUTING.md             how to react to the plan
Cargo.toml                  workspace
crates/
  sugarbun-sys/             JavaScriptCore FFI
  sugarbun/                 engine library
  sugarbun-cli/             sugarbun binary
  sugarbun-ffi/             C ABI and cbindgen
bindings/
  python/                   PyO3 + maturin (pyproject lives here when we build it)
docs/
  architecture.md
  security.md
  decisions.md
  getting-started.md
```

No Node binding directory in the first cut. No WebKit tree. Linux builds link the image's `libjavascriptcoregtk`.

## Language bindings

Three ways out of the Rust core. All of them evaluate guest code in a sandboxed worker. None of them runs it in the caller's process.

1. **CLI.** `sugarbun bundle <entry> -o tool.sugar` writes an artifact. `sugarbun run <file>` is the sandboxed API, for a `.ts` or `.js` entry or for a `.sugar` file. Permissions, memory, CPU, and the timeout belong to that process, whichever file it was given.
2. **Python.** PyO3 and maturin. `sugarbun.bundle(...)` returns the artifact. `sugarbun.run(path, ...)` spawns the CLI and accepts either kind of path. `sugarbun.Context(...).eval(code)` runs one expression in a sandboxed worker with the context's grants and caps; nothing carries over between calls. `run_async`, `bundle_async`, and `AsyncContext` are the asyncio forms. The GIL is released while a worker runs. sugarbun adds no pool, queue, or concurrency cap; the embedder (AgentFlow) owns concurrency policy. Cancelling an asyncio task kills that worker's process group.
3. **C ABI.** cbindgen emits a versioned header so other languages can call the engine without writing Rust. `sugarbun_bundle` and `sugarbun_run` match the CLI. `sugarbun_run` takes a path and forks a worker. `sugarbun_eval` evaluates one expression in a sandboxed worker under the engine's grants and limits.

**Proposal.** No Node-API (`napi`) binding in the first cut. The guest is JavaScript. The hosts we are aiming at are Python and, after that, anything that can call a C ABI or a subprocess. A Node host that appears later can spawn the CLI.

Details and sketches: [architecture.md](architecture.md).

## Prerequisites

On macOS, run the CLI. The system JavaScriptCore framework is already there. Building it uses the framework headers from the SDK.

On Linux, install `libjavascriptcoregtk` from apt, yum, or whichever package manager matches the base image. Debian 13 is the image this plan pins. Building wants the development package. Running wants the shared library. The checked-in bindings mean a normal Rust build does not need libclang. The linker still needs the shared library.

The Linux CLI is glibc. It dynamically links that package and uses the GLib headers (`jsc/jsc.h`). It does not build WebKit, and it does not statically link GLib or ICU.

## Bundle API

`bundle` writes a `.sugar` file. `run` reads a path. The same pair is in the CLI, the Rust library, the Python bindings, and the C ABI. `run` takes a source path or a `.sugar` path, and the sandbox does not change with the extension.

```bash
sugarbun bundle <entry> -o tool.sugar
sugarbun run <file> [--allow-net=HOST] [--allow-env=NAME] [--allow-read=PATH] [--args JSON]
```

```rust
let artifact = sugarbun::bundle(Path::new("lookup.ts"))?;
// artifact.hash, artifact.sugarbun_version, artifact.engine_target, artifact.source_map
// hash is a convenience. run does not look at it.
let output = sugarbun::run(Path::new("lookup.ts"), &grants, &limits, args_json)?;
let output = sugarbun::run(Path::new("tool.sugar"), &grants, &limits, args_json)?;
```

```python
artifact = sugarbun.bundle("lookup.ts")
result = sugarbun.run("lookup.ts", allow_net=["api.example.com"])
result = sugarbun.run("tool.sugar", allow_net=["api.example.com"])
```

`bundle` returns the artifact and its metadata: content hash, sugarbun version, engine target, and source map. The caller writes the bytes to `tool.sugar` if the CLI's `-o` is not what it used. The hash is SHA-256 over the canonical JSON (sorted keys, no insignificant whitespace). It is not stored inside those bytes, and nothing in sugarbun rejects a file because a hash disagreed.

The `.sugar` file is that JSON, format version 1:

```json
{
  "format": 1,
  "sugarbun": "0.0.0",
  "engine_target": "javascriptcore",
  "code": "/* bundled script */",
  "source_map": {}
}
```

sugarbun refuses a `format` value it does not know. The sugarbun version and `engine_target` are recorded. They do not by themselves reject the file. Question 49 is the compatibility rule. What `code` looks like inside (today, an async wrapper around the bundle) is internal to sugarbun and not part of the format contract. Only sugarbun writes and reads it.

`sugarbun eval` is the one-off expression command. It runs in a sandboxed worker under the same grants and caps as `run`. It is not a way to pass a file, and it is not a `.sugar` file.

## Getting started

The walkthrough is [getting-started.md](getting-started.md). That page has the examples: JSON on stdout, permissions, env, files, fetch, WebCrypto, npm, `check`, `.sugar`, limits, Python, `eval`, and the Deno translation table. The [README](../README.md) points there. This section does not keep a second copy of the examples.

A few notes that belong next to the decisions:

- One-off commands are in, not only files. Luke included them. `sugarbun eval` is that command. The value of the expression is the result, same as a function's return value. `console.log` inside an eval still goes to stderr.
- Luke called the network grant `allow`. The flag is Deno's `--allow-net`, so the name says what it grants. The same flags apply to a source file and to a `.sugar` file. `--allow-env` with no names grants nothing.
- **Proposal:** there is no write API in the first cut. Luke described reading a file, not writing one. A read outside the granted prefix fails.
- stdout is the function's return value, JSON, and nothing else. stderr is `console.log`, `console.error`, and sugarbun's own errors. A thrown exception is a non-zero exit, a message on stderr, and an empty stdout. Hosts and humans use that same contract. There is no `--call` and no wrapper document.
- Python `run` and `Context.eval` are always isolated. They spawn the CLI. `bundle()` returns the artifact, including a content hash for the caller. sugarbun does not lock that hash. There is no in-process evaluation. The examples are in [getting-started.md](getting-started.md). The embed rules are in [security](security.md).

## JavaScript and TypeScript

A Rust bundler compiles a `.ts` or `.js` entry, the modules it imports, and the npm packages installed in its `node_modules`, and emits one script.

**Decided (C1 and M2 of the PR #2 security review): the bundler is confined.** It runs on the host with the user's file rights, so it may read only inside one project root: the nearest `package.json` directory at or above the entry, stopping before `$HOME` and `/` (neither can be the root), or the entry's own directory when there is none below them. So `src/tool.ts` can use `../node_modules` and `../lib/`. **Changed (Luke, 2026-10-27):** the root was first the entry's own directory; the walk to the nearest `package.json` is back, but it now stops before `$HOME` and `/` (M2). Every resolved path is canonicalized, following symlinks and `..`, and must stay under that root. Only `.ts`, `.tsx`, `.js`, `.mjs`, `.cjs`, and `.json` files are read. Anything else is refused, including an absolute import of a host file, `../secret.txt`, a `.env` or `.pem` file, and a `node_modules` symlink that points out of the root. The error names the import, the importing file, and the resolved path, like a layer 1 error. Anything under the root is readable source, so a `package.json` high in a directory tree (a monorepo, say) widens what a tool there can import. `sugarbun bundle` writes that script into a `.sugar` file. `sugarbun run` of a source file does that work and then evaluates. `sugarbun run` of a `.sugar` file evaluates the `code` field. JavaScriptCore runs that script in the worker. Bare specifiers are already gone by then. A `.sugar` run does not open the lockfile or `node_modules`.

This is still not Node.js. JavaScriptCore does not have `fs`, `Buffer`, `process`, `net`, or the rest of the Node built-ins. sugarbun looks for those uses while it bundles, and again with the SWC pass on whatever script is about to enter the worker.

**Layer 1, resolve hook. Only while bundling.** While the bundler is resolving, an import or `require` of a Node core module fails the bundle. The error names the builtin, the package, and the file. `node:fs`, `fs`, and `fs/promises` are the same kind of failure. The hook covers the full builtin list, not a sample. A bare builtin name with an npm package of that name installed in `node_modules` is resolved to that package and bundled. `node:*` is never resolved. A `.sugar` file has already been bundled, so `run` does not repeat this hook.

```
src/index.ts:1  error  package "my-tool" imports node:fs
  import fs from "node:fs"
```

**Layer 2, SWC visitor.** After the script exists, an SWC pass walks it for unbound references to Node globals: `process`, `Buffer`, `require`, `__dirname`, `__filename`, `global`, `setImmediate`. This pass is SWC even if the bundler is rolldown. `bundle` and a source `run` run it before the artifact is written or the worker starts. A `.sugar` `run` runs it on the `code` field. It needs no `node_modules`.

```
node_modules/some-pkg/index.js:4  error  unbound Node global "process"
  const env = process.env.NODE_ENV
```

**Decided (question 42).** A guarded check does not fail the bundle. Isomorphic packages write `typeof process !== "undefined"` and sometimes `process?.version`. Those are warnings. So is a use in the guarded rest of the expression or statement: the right side of `&&`, `||`, or `??` after a `typeof X` test, and both branches of a `?:` or an `if` whose test has `typeof X`, for the same `X`. lodash's `typeof global == 'object' && global && global.Object === Object && global` is all warnings. An unguarded use is an error. Warnings still print the package and the file.

**What the two layers miss.** `require(someVariable)`, `globalThis['process']`, and `eval` are not visible statically. The bundle is allowed to contain them. At runtime those names still do not exist. A bare slip-through throws. A computed lookup does not become a Node object: `globalThis['process']` is `undefined`. **Decided:** there is no throwing getter on the global object for these names, because it would also make `typeof process` throw and break the guarded checks above.

Either layer failing during a bundle means no `.sugar` file is written, and a source `run` does not start the worker. The SWC pass failing on a `.sugar` file means that `run` does not start the worker either.

**Proposal.** The bundled script is a classic script, not a native JavaScriptCore module graph. We would have to write the module loader ourselves, and the bundle exists so we don't. Top-level `await` is handled by wrapping the bundle in an async function and pumping the job queue on the worker thread until the result settles or nothing is left to wait for (no pending timer and no pending `fetch`). The wrapper is internal to sugarbun. It is not part of the `.sugar` format contract. A `fetch` promise settles when the parent writes a response, not when the worker finishes an HTTP call.

The language surface is whatever JavaScriptCore that binary linked. On macOS that follows the OS. On Linux it follows `libjavascriptcoregtk` in the pinned base image. They can differ by a version, and we test both. sugarbun does not add Node globals.

The host globals:

| Global | Present |
| --- | --- |
| ECMAScript built-ins | Yes, whatever that JavaScriptCore build has |
| `console.log`, `console.error` | Yes, and both write to stderr so stdout stays the JSON return value |
| `fetch` | Yes. The worker serializes it. The parent allows the host and does the HTTP |
| `sugarbun.env.get(name)` | Yes, and it only sees allowed names |
| `sugarbun.readText(path)`, `sugarbun.readBytes(path)` | Yes, and only under an allowed prefix |
| `crypto.subtle`, `crypto.getRandomValues`, `crypto.randomUUID` | Yes. Host global, not a Node module. Implementation is question 50 |
| `setTimeout`, `clearTimeout`, `setInterval`, `clearInterval` | Yes, on the worker's job pump, bounded by the run deadline. A throw in a callback fails the run. A finished result does not wait for pending timers |
| `queueMicrotask`, `atob`, `btoa`, `structuredClone` | Yes |
| `AbortController`, `AbortSignal` | Yes. Aborting a `fetch` rejects it and makes the parent stop that HTTP request |
| `Headers`, `Request`, `Response`, `TextEncoder`, `TextDecoder`, `URL`, `URLSearchParams`, `DOMException` | Yes, because the bare engine has none of them |
| `ReadableStream`, `WritableStream`, `TransformStream`, `TextEncoderStream`, `TextDecoderStream` | Yes. Web Streams from the vendored web-streams-polyfill, loaded on first use. `Response.body` and `Request.body` are streams, but a body crosses the proxy whole |
| `Blob`, `File`, `FormData` | Yes. `fetch` sends `FormData` as `multipart/form-data` |
| `Deno.*`, `process`, `require`, `fs`, `net`, Node's `crypto` | No. `require("crypto")` and `node:crypto` fail the bundle |
| `Buffer` | No. A tool that needs it installs the `buffer` npm package and imports it (question 40, decided: no polyfill) |

## Security model

The guest is untrusted. The host process that launches sugarbun is trusted. sugarbun does not authenticate callers.

| Resource | Default | Grant |
| --- | --- | --- |
| Network | Off | `--allow-net=<host>[:<port>][,...]` (a bare host is port 443; `--ca-cert=<pem>` adds trust roots) |
| Environment | Off | `--allow-env=<NAME>[,<NAME>...]` |
| Filesystem read | Off | `--allow-read=<path>[,<path>...]` |
| Filesystem write | Off | No grant in the first cut |
| Memory, CPU, wall clock | Capped | Flags to raise the cap, with a default |
| Result and log size | Capped | `--max-stdout-bytes` (a larger result fails with exit 4) and `--max-stderr-bytes` (the middle is dropped, with a marker); 1 MiB each |
| Parent fetch threads | Capped | No grant: 8 in flight (a slot is held until the parent's thread exits, even after an abort), 1024 per run, 5 s for DNS and for connect plus TLS |

**Proposal** for the default cap on an agent tool: 128 MiB, one CPU, 30 seconds. Overridable per run.

**Proposal** for how the caps are enforced:

- Linux (the glibc binary): cgroup v2 `memory.max` and `cpu.max` on the worker, then `SIGKILL` to the worker's process group when time runs out.
- macOS CLI: `setrlimit` for CPU time plus the same process-group kill. Memory is a parent-side watchdog, because macOS rejects `RLIMIT_AS`: it polls the worker's physical footprint every 5 ms and kills the process group over the cap, so a fast allocation can overshoot between polls. macOS has no cgroups, so the cap is coarser. The macOS CLI is still a real target, not a toy.
- Both: the worker exits as soon as its fd 3 channel to the parent closes, so a killed supervisor never leaves a worker running.
- Both: the JavaScriptCore watchdog stays unused. Private SPI.
- MicroVM: later. The guest image installs `libjavascriptcoregtk` and runs the same glibc binary. It is not required for the caps above.

The worker is never inside the Python process, because none of those OS controls would be safe to apply there. [Security](security.md) is the long version, including what is left unprotected on purpose.

## Benchmarks

This section is the plan for measurements. The measurements are in `bench/RESULTS.md`. This plan does not set a performance budget.

The numbers, when they exist, come from running sugarbun itself. They are not copied from another writeup. Each one is the same case under `deno run`, so the comparison Luke asked for is Deno.

- **Cold start.** Process start through a trivial `run` that returns.
- **`.ts` versus `.sugar`.** The same tool, once as a source file and once as an already bundled artifact, so the on-the-fly bundle shows up.
- **Per-run process and cgroup overhead.** The parent, the worker, and the Linux cgroup setup, beside a run that does almost no JavaScript.
- **`fetch`.** One granted request. The parent does the allowlist check and the HTTP. The worker only waits for the response frame.
- **Memory.** The worker's footprint for a small script, under the cap.

Measured results are in [bench/RESULTS.md](../bench/RESULTS.md), and `bench/run.sh` reproduces them.

## Open questions

Grouped so they can be answered in a pass. The default under each one is the recommendation, not a decision. Questions 1, 2, 4, 5, 8, 11, 12, 18, 22, 35, 38, 39, 45, 46, 47, and 48 are decisions now and have been taken off this list. Luke answered questions 6, 10, 21, 24, 29, 31, 40, 41, and 42 on 2026-10-26; they stay below, marked **Decided**, so the numbering holds. The calls the first implementation made beyond this list, and Luke's answers to them, are in [implementation.md](implementation.md). Their numbers are not reused, so the rest still line up. Question 8 is benchmarks: no numbers in this plan, and the set above is what we will measure from sugarbun once it runs. Question 35 was the license. sugarbun is MIT. Question 39 was a registry allowlist. sugarbun does not keep one. sugarbun never runs `npm`; a source file is bundled from the `node_modules` the developer installed, and a `.sugar` run reads none of it. Question 45 is the `.sugar` file. Question 46 is a SHA-256 returned as metadata and not checked. Question 47 is that a `.sugar` run does not re-bundle. Question 48 is signing, storage, and submitter auth, which belong to the host. The migration notes at `kindofluke/Js-deno-benchmark` (`results/MIGRATION.md`) were not readable from here (the repo returns 404), so nothing in this list was taken from that benchmark.

### JavaScriptCore and FFI

**3. Which `libjavascriptcoregtk` soname does the Debian 13 pin link?**

Debian 13 ships both. The current public GLib API is 6.0: headers in `jsc/jsc.h`, pkg-config `javascriptcoregtk-6.0`, runtime package `libjavascriptcoregtk-6.0-1` (about 33 MB installed), dev package `libjavascriptcoregtk-6.0-dev`. The 4.1 packages are still on the image.

**Default:** link `javascriptcoregtk-6.0` from the Debian 13 image. 4.1 stays unused. The base image is the version pin. We do not also pin a WebKit git tag, and we do not build that library.

### Bundling and the language surface

**6. How do promises and top-level `await` finish?**

**Decided:** wrap the bundle so top-level `await` works, and pump the JavaScriptCore job queue on the worker thread until the result settles, nothing is left to wait for (no timer, no `fetch`), or the deadline hits. Timers (`setTimeout`, `setInterval`) run on that pump. A `fetch` promise settles when a response arrives from the parent on the inherited channel. The worker thread does not perform HTTP. No native JSC module loader. The async wrapper is internal, not part of the `.sugar` format.

**7. Which non-standard syntax, and do we keep source maps?**

**Default:** strip TypeScript types. No JSX and no experimental decorators in the first cut. Keep the bundler's source maps so a guest stack points at the original file. Agent-authored tools are painful without that.

**37. Which Rust bundler do we embed?**

The bundler is a library inside `bundle`, and inside `run` when the path is a source file. It is not a program the guest shells out to. Three candidates:

| Library | As of October 2026 | Embeddable? |
| --- | --- | --- |
| `rolldown` | Crate 1.2.15, published 21 Oct 2026. `Bundler::new` plus async `generate` / `write`. | Yes. This is a real Rust API. The Node binding sits on top of the same crate. `generate` is async, so the bundle step needs a small runtime even if the rest of sugarbun stays synchronous (question 30). |
| `rspack` | The Node package is the supported interface. `rspack_binding_api` says it is not a public Rust API and tells outside projects to use the Node package. | No, not as a crate. Using it means shelling out to the rspack CLI, which pulls Node onto the client. That fights a Rust-native bundler. |
| `swc_bundler` | Crate 57.0.0, published 6 Oct 2026. Rust API, CommonJS and ESM, tree shaking. | Yes. Closest to the original "use SWC" note. Narrower npm story than rolldown. |

**Default:** evaluate rolldown first and adopt it if a current-thread `block_on` around `generate` stays inside the bundle step. The chosen library has to accept a resolve hook, because that hook is how Node core imports die while bundling. Do not depend on `rspack` as a crate. Keep `swc_bundler` as the fallback if rolldown's async API or dependency weight is too much. One bundled classic script either way, plus a source map. The SWC visitor runs after either bundler. No Node CLI. The sugarbun binary links the bundler, because `run` of a source file needs it. `run` of a `.sugar` file does not call it.

**40. Which Node built-ins do we polyfill?**

The resolve hook allows a bare builtin name only when a package of that name is installed. Everything else on the builtin list is an error. JavaScriptCore will not grow `fs`, `net`, `process`, `child_process`, or `require`.

**Decided:** none. The `Buffer` polyfill is dropped. A tool that needs `Buffer` installs the `buffer` npm package and imports it; bare builtin names are allowed when a package of that name is installed (see the npm decision above). The Web APIs the engine lacks (`URL`, `URLSearchParams`, `TextEncoder`, `TextDecoder`, and the others in the host globals table) are host globals, not Node polyfills. WebCrypto is not this list either. It is a host global (question 50), and `require("crypto")` still fails unless a `crypto` npm package is installed.

**50. Who implements WebCrypto?**

The API is decided: `crypto.subtle`, `crypto.getRandomValues`, and `crypto.randomUUID`. Node's `crypto` module stays absent. A bare context from `JavaScriptCore.framework` or from `jsc_context_evaluate` does not install `crypto`. WebKit's `SubtleCrypto` is WebCore (`Source/WebCore/crypto/`), and the GLib JSC API has no Crypto type. Linking WebCore would mean linking the web engine, which this plan does not do. `ring` is the other Rust option, and it omits algorithms SubtleCrypto specifies, including AES-CBC, AES-KW, and RSA-OAEP.

**Default:** the worker installs the global and implements it in Rust, with RustCrypto for the operations and `getrandom` for bytes. Same code on macOS and Linux. `getRandomValues` reads the OS CSPRNG and keeps the spec's 65536-byte cap. `randomUUID` is a version-4 UUID from those bytes. `subtle` returns promises and uses the same job pump as `fetch`, and it dies with the worker's deadline. It grants no network, no files, and no environment. First-cut algorithms: SHA-256, SHA-384, SHA-512, HMAC, AES-GCM, and ECDSA P-256. Anything else throws a clear unsupported error. A wider set waits until a tool needs it. This does not bump the `.sugar` format. sugarbun either implements the operation or rejects it at runtime.

**41. Does sugarbun cache bundle artifacts?**

The machine that bundles the same lockfile twice is the case that can skip work. `run` of a `.sugar` file has nothing to rebuild.

**Decided:** no cache in v1. Every `bundle`, and every `run` of a source file, does a fresh bundle from the installed `node_modules`. There is no `SUGARBUN_CACHE`. A host that runs the same tool repeatedly bundles once and runs the `.sugar` file.

**42. Which Node-builtin hits are errors, and which are warnings?**

Layer 1 is an import of a core module. Layer 2 is an unbound global. Guarded checks are the awkward case: `typeof process !== "undefined"` is how isomorphic packages detect Node, and they are fine on JavaScriptCore if the answer is "undefined".

**Decided:** layer 1 is an error, unless the specifier is a bare name with a package of that name installed; `node:*` is always an error. In layer 2, `typeof` guards, optional chaining (`process?.version`), and uses in the guarded rest of the expression or statement are warnings. That covers the right side of `&&`, `||`, and `??` after a `typeof X` test, and both branches of a `?:` or an `if` whose test contains `typeof X`. So `typeof global == 'object' && global && ...` passes with warnings. An unguarded use (`process.env.X` on its own) is an error. There is no throwing getter on `globalThis.process`. Warnings go to stderr and do not fail the bundle. Errors fail it and the worker does not start. One run, one policy. No flag to demote errors to warnings.

**43. Is there a per-package allowlist?**

A false positive in a dependency the caller cannot edit will want an escape hatch.

**Default:** no per-package override in the first cut. An installed package of a builtin's name is the only allow. If a real package cannot be bundled without one, add a host-side override later that names the package and the builtin, and print that the override fired. The guest cannot set it. Do not build the override until a package forces it.

**44. Do we ship `sugarbun check`?**

The two layers are the same work whether or not we then evaluate.

**Default:** yes. `sugarbun check <file>` on a source entry runs the same install and both layers, prints errors and warnings on stderr, and writes no `.sugar` file. On a `.sugar` file it runs the SWC pass on the `code` field and does not install. Exit status is non-zero on error. `sugarbun bundle` and `sugarbun run` of a source file run the full check. `sugarbun run` of a `.sugar` file runs the SWC pass and then evaluates. Diagnostics stay on stderr. They are not mixed into the JSON on stdout.

**49. What if two copies of sugarbun disagree about a `.sugar` file?**

The artifact records a format version, a sugarbun version, and an engine target. The bundle is JavaScript source, not JavaScriptCore bytecode, so a Mac can produce a `.sugar` file a Linux machine runs.

**Default:** sugarbun executes a `.sugar` file only when `format` is a version it knows. A newer format is a hard error, not a best effort. The sugarbun version and `engine_target` are recorded and logged. They do not by themselves reject the file. `engine_target` stays `javascriptcore` until a second engine exists. Checker changes bump `format` when they would make one copy's SWC pass disagree with another's. WebCrypto is installed at execute time, so a difference in supported algorithms does not bump `format`.

### Host API and permissions

**9. What are the flag names?**

The dictation says to document `allow` and `allow-env`, and to show a file read and a domain fetch. Deno's names are `--allow-net`, `--allow-env`, and `--allow-read`.

**Default:** use the Deno names. `allow` in the dictation means `--allow-net`. Accept flags before or after the file so `deno run` muscle memory works. Bare `--allow-net` or bare `--allow-env`, with no list, grants nothing. The file may be a source entry or a `.sugar` artifact. The flags mean the same thing either way.

**10. How strict is the domain allowlist?**

The parent enforces this. The worker forwards the method, the URL, the headers, and the body, and does not resolve or connect.

**Decided:** `https` only, no wildcards. An entry is a host and a port: a bare `host` means port 443, and `host:port` grants that port. An IP literal (`93.184.215.14`, `[2606:4700::1111]:8443`) is allowed when that exact address is listed, in the grant and in the URL. Parse the URL, compare the host and the port, and run the same check on every redirect (cap five). Reject loopback, link-local, private, CGNAT, and cloud metadata addresses, both as IP literals and as resolved addresses, unless `--allow-private-net` is set. Trust roots are the built-in Mozilla set; `--ca-cert=PATH` (repeatable; `ca_certs` in Python, `ca_cert_paths` in the C ABI) adds PEM certificates to it. Cap request and response bodies at 1 MiB each by default (`--max-body-mb` raises both). Methods: GET, POST, PUT, PATCH, DELETE. No cookies. The script can set headers itself, including `Authorization`. A frame bigger than the cap is rejected before the parent reads the rest of it (question 51).

**13. What can file access do?**

**Default:** read only, through `sugarbun.readText` and `sugarbun.readBytes`. `--allow-read` takes path prefixes. Canonicalize, then reject anything that escapes the prefix, including through symlinks. No write, no delete, no directory listing in the first cut.

### Sandbox and limits

**14. What are the default caps, and what happens when a cgroup is unavailable?**

**Default:** 128 MiB, one CPU, 30 seconds wall clock, overridable with `--memory-mb`, `--cpu`, and `--timeout-s`. On Linux, isolated runs fail closed when no delegated cgroup is available. They do not silently run with only a timer. The env var is `SUGARBUN_CGROUP`, pointing at a cgroup v2 directory the supervisor may create children in.

**15. Is the timeout a second process?**

**Default:** yes. `sugarbun run` forks a worker (same binary, internal `--worker`). The parent sets the cgroup, `setpgid`, and rlimits, then waits. On deadline it sends `SIGKILL` to the process group and drops any `fetch` the parent was performing for that worker. The parent does not run guest JavaScript. The parent does perform HTTP. One binary, two processes. The JSC watchdog stays unused.

**16. What does the macOS CLI enforce, given there are no cgroups?**

**Default:** `setrlimit` for address space and CPU time, plus the process-group kill for wall clock. Document the gap. The macOS CLI is a first-class target anyway. The hard cgroup cap lives on the glibc Linux binary. A microVM is not required for either CLI.

**17. Is host `fetch` the whole network story?**

The HTTP call itself is no longer in the worker. A guest that can open a socket some other way still walks around the allowlist.

**Default:** the guest has no socket API, and the worker does not link an HTTP client. `fetch` is a message to the parent, and the parent is the only place a run connects. That is what this cut ships. A seccomp filter that denies `socket` and `connect`, and an empty network namespace for the worker, are possible because the worker no longer needs the network. They are not decided. Landlock is the same kind of follow-up for files (question 19). A microVM remains the later kernel boundary (question 36). This question stays open until someone chooses whether the first cut grows that filter.

**19. Do we add an OS file sandbox in the first cut?**

Path checks in the host function still leave a bug in our own code as a way out, and the worker process otherwise has the OS user's permissions.

**Default:** path checks only, in the first cut. Landlock on Linux and `sandbox-exec` on macOS are the follow-up once the worker process exists. They fit the worker cleanly, because they do not have to wrap the Python host. Moving `fetch` into the parent means a file policy on the worker does not also have to allow the worker to connect. That policy is still not decided. Neither is seccomp (question 17).

### Process model

**20. Library, CLI, or daemon?**

**Default:** a Rust library and a CLI. The library is the engine. The CLI is the supervisor and the thing users run. No daemon in the first cut. One run, one worker, then exit. A daemon that still has to spawn a worker per script does not buy isolation. **Since 2026-10-27 (Luke):** `sugarbun serve` and the `Worker` APIs keep one worker process warm for one bundle; see [Toolkits and warm workers](#toolkits-and-warm-workers). That is a primitive the host pools, not a daemon shared by callers.

**21. When Python embeds sugarbun, where does the untrusted script run?**

cgroups and `kill(-pgid)` target a process. Applied to an in-process engine, they target the Python host too. A tight loop or a memory bomb in a tool would take down the host.

**Decided:** guest code always runs in a worker process, including when the caller is Python. There is no in-process execution path. `sugarbun.run(path)` spawns the CLI, whether `path` is source or a `.sugar` file. `sugarbun.Context.eval` and C `sugarbun_eval` also run in a sandboxed worker with the same grants and caps, so `fetch` works through the parent proxy. `sugarbun_run` forks.

**23. How many scripts share a process?**

**Default:** one context, one script, one worker process. JavaScriptCore contexts stay on one thread. Concurrency is more processes, which is what the cgroup and the kill already assume. **Since 2026-10-27 (Luke):** a warm worker runs many calls of one bundle, one at a time, each in a brand-new global context.

### Language bindings

**24. Python via PyO3 and maturin, and does the default wheel include in-process eval?**

Linux wheel shape is decided: manylinux, CLI included, `libjavascriptcoregtk` not vendored, runtime dependency documented. macOS wheels link the system framework. The sdist does not build WebKit.

**Decided:** PyO3 and maturin, under `bindings/python`. `sugarbun.bundle(...)` returns the artifact. `sugarbun.run(path)` calls the CLI shipped in the wheel and accepts a source path or a `.sugar` path. There is no in-process eval in any wheel: `Context.eval` spawns a worker too. `run_async`, `bundle_async`, and `AsyncContext` are the asyncio API. If the CLI is missing, the call fails with an error that says so.

**25. A stable C ABI via cbindgen?**

**Default:** yes. `sugarbun-ffi` exports a small C API: `sugarbun_bundle`, `sugarbun_run`, and `sugarbun_eval`, plus free and last-error. Integer error codes, caller-owned buffers, a version field on every struct. cbindgen writes the header. The ABI is unstable until 1.0 and carries its version so we can see a mismatch. `sugarbun_run` takes a path, source or `.sugar`, and forks a worker. `sugarbun_eval` evaluates one expression in a sandboxed worker (decided with question 21). Version 4 (2026-10-27) adds `sugarbun_inspect`, `sugarbun_inspect_source`, `sugarbun_bundle_toolkit`, `sugarbun_bundle_source`, `sugarbun_run_export`, the `sugarbun_worker_*` functions, and `tools_json` at the end of `sugarbun_artifact`. The ABI version is 4.

**26. Node-API bindings?**

**Default:** no in the first cut. Revisit only if a real Node host shows up, and start that host on the CLI before writing `napi` code.

**27. Which language is second after Python?**

**Default:** none named yet. The next consumer uses the C ABI or the CLI, so we find out whether that surface is enough. No Ruby, Go, or C# binding of our own in the first cut.

**28. What values cross the language boundary?**

**Default:** JSON values only: null, bool, number, string, array, object. That is the set a tool function may return on stdout. Functions, bigints, `undefined`, and host objects stay inside the guest and fail the run if returned. The same set crosses the C ABI and Python. Inside the guest, full ECMAScript values exist.

**29. Does Python hold the GIL while a tool runs?**

**Decided:** no. Every call waits on a worker subprocess with the GIL released, and the async API waits on the event loop. sugarbun adds no pool, queue, or concurrency cap; callers fan out with threads or `asyncio.gather`, and the embedder owns concurrency policy. `bundle()`, and the prepare step inside `run()` of a source file, do not hold it while bundling either.

### Async

**30. Does the engine use Tokio?**

The worker does not perform HTTP. Whether the parent's client is blocking or async is question 52.

**Default:** no Tokio on the worker, and none on the public `run` signature. The worker job pump settles a `fetch` promise when a response frame arrives. The bundle step (`bundle`, or `run` of a source file) may `block_on` one bundler future (question 37). `run` of a `.sugar` file does not start that runtime. Tokio inside a library that may be loaded into a Python process fights asyncio.

**51. How are `fetch` messages framed?**

The channel is decided. It is a pipe or socketpair the worker inherits, not a connection the worker opens. stdout stays the JSON return value, and stderr stays the logs, so `fetch` does not ride either of those. The byte layout is not decided.

**Default:** one inherited socketpair. Each message is a 4-byte big-endian length and then a body. The parent refuses a length above the body cap plus a small budget for the headers, and it refuses before reading the rest. A request carries an id, a method, a URL, headers, and a body. A response carries the same id, a status, headers, and a body, or an error. The parent follows redirects, so the worker sees the final response. Up to 8 requests may be in flight. A further `fetch` fails until one finishes. **Decided (H1 of the PR #2 security review):** a slot is held until the parent's thread for that request has exited, so aborting a request does not free its slot early. The parent sends an `aborted` frame when that thread ends, and only then does the worker release its slot too. DNS and connect plus TLS have hard 5 s timeouts. A run makes at most 1024 requests. A worker that reuses a live request id is treated as hostile. Every request thread is joined before a run returns, so none outlives it in an embedding host. Two pipes, or newline-delimited JSON, are the alternatives. One response frame is enough while the body cap is 1 MiB. Chunked streaming is the alternative if that cap grows.

When the parent kills the worker, it closes its end of the channel and aborts every request it was making for that id. A response that shows up after the kill is discarded. The parent is not in the worker's process group, so the `SIGKILL` does not hit the parent.

**52. Is the parent's HTTP client blocking or async?**

**Default:** blocking, on a parent thread that is not the thread waiting for the child to exit. One slow request then cannot stop the parent from reading the next frame or from reaching the deadline. The worker does not link that client. An async client on the parent is the alternative if one thread should multiplex the in-flight cap. That alternative is what would pull Tokio into the supervisor. It is not the default.

**31. How does a caller cancel a run?**

**Decided:** kill the worker process group. From Python, cancelling the asyncio task (or Ctrl-C on a blocking call) does that: the CLI gets SIGTERM, sends SIGKILL to the worker's group, reaps it, and removes its cgroup leaf. There is no separate `cancel()` handle. The parent also closes the `fetch` channel and aborts the requests it was making (question 51). If the supervisor itself is killed, the worker exits as soon as its channel closes. No cooperative cancellation signal into JavaScript. Stopping `bundle`, or the prepare step of a source `run`, is stopping that process. It is not a guest kill.

### Platforms and packaging

**32. Does the first cut include Intel macOS and arm64 Linux?**

The ship order is decided: Apple Silicon macOS CLI, then `x86_64-unknown-linux-gnu` dynamically linked to `libjavascriptcoregtk`, then a microVM guest with that package installed. No musl. No Windows. No WebKit build.

**Default:** Intel macOS (`x86_64-apple-darwin`) joins the first cut if the system-framework link is the same work. `aarch64-unknown-linux-gnu` waits until a microVM or a host actually needs it. The x86_64 glibc CLI is the Linux binary.

**33. Rust edition and minimum toolchain?**

**Default:** edition 2024, and the stable toolchain current when implementation starts, pinned with `rust-toolchain.toml` at that moment.

**34. Names.**

**Default:** the binary is `sugarbun`, the Rust library crate is `sugarbun`, the Python module is `sugarbun`, the FFI crate is `sugarbun-ffi`, and the sys crate is `sugarbun-sys`.

**36. What is the microVM guest image, once the CLIs exist?**

The order is settled. macOS CLI, then the glibc Linux CLI, then a microVM. The guest runs that glibc binary and has `libjavascriptcoregtk` installed. sugarbun does not grow a VMM. There is no static binary to use as a scratch init.

**Default:** the guest image is the same base as the pin (Debian 13) with the runtime package installed, plus the `sugarbun` binary. gVisor, if we want it, runs that same binary in an image that has the library. No VMM code in this repo. The CLI work does not wait on this. The microVM adds a kernel boundary, not a new JavaScript API.

