# sugarbun

sugarbun is a secure JavaScript executor. JavaScriptCore runs the code. You hand it one TypeScript or JavaScript module, on macOS or Linux, and it runs that module and returns the output.

It exists to run external code, written by a person or by an agent, fast and locked down. Use the binary on its own. The first binary is a macOS CLI. The Linux binary is glibc and dynamically links the distro `libjavascriptcoregtk`. A microVM such as Firecracker or gVisor can come after those two exist. The guest image installs that same package. sugarbun does not implement the microVM.

The first host this is being planned for is AgentFlow. People and agents write tools in TypeScript or JavaScript, and those tools have to run in a sandbox. sugarbun is that sandbox executor, and it is also something you can call yourself.

The CLI is shaped like `deno run`: `sugarbun run` and the `--allow-*` flags. That is the whole Deno compatibility. There is no `Deno` namespace. Bun is the inspiration for a small, fast executor. Deno is the inspiration for the security model, and we are moving off Deno, so this is the part worth keeping: no network unless you allow it, no environment variables unless you allow them, no filesystem unless you allow it, and hard caps on memory, CPU, and runtime.

On macOS the CLI uses the system JavaScriptCore framework. On Linux the binary is glibc and links the distro `libjavascriptcoregtk`, spoken to through the GLib API (`jsc/jsc.h`). The legacy JavaScriptCore C headers are not the Linux plan. WebKitGTK stopped installing them in 2023. We do not build WebKit, and we do not statically link GLib or ICU.

The core is Rust. This is not a C program. Rust talks to JavaScriptCore through FFI: the GLib API on Linux, and the system framework's C API on macOS, because that is still the public API on a Mac. The rest of the engine lives in Rust: bundling, permissions, the host `fetch`, and the limits. `fetch` is the parent's HTTP call. The worker only forwards it. Reaching that API from Python, and then from other languages, is a goal on equal footing with the CLI.

This repository is the plan. Nothing here is implemented yet.

Decisions already made are written as decisions. Anything this plan fills in is marked **Proposal** and shows up again under [Open questions](#open-questions). A proposal is a default to argue with.

## What sugarbun is not

Unlike Bun, sugarbun is not a JavaScript or TypeScript development environment. It is a cross-platform executor for a single module or a one-off command.

It is not Node.js. Standard ECMAScript is available, to the extent the system JavaScriptCore on that machine implements it. Only a small set of host functions is added on top. `fetch` is one. WebCrypto is the other: `crypto.subtle`, `crypto.getRandomValues`, and `crypto.randomUUID`. Node's `crypto` module is not.

It is not a package manager, a test runner, a language server, or a long-running application server.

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
- Node compatibility. JavaScriptCore has no Node built-ins (`fs`, `Buffer`, `process`, `net`, `crypto`, and the rest). A package that needs one fails unless sugarbun polyfills that name. Node's `crypto` module is not polyfilled. WebCrypto is a host global, not that module. The guest never installs packages and never resolves modules.
- Writing a VMM. A microVM guest is a later milestone. The image installs `libjavascriptcoregtk`. sugarbun does not implement Firecracker or gVisor.
- Windows. Luke scoped this to macOS and Linux.
- musl. Linux is glibc.
- Building WebKit from source, or statically linking GLib or ICU. The engine on Linux is the distro shared library.
- A daemon that keeps a JavaScript runtime warm across untrusted callers. See the process-model questions.
- Calling JavaScriptCore's watchdog timer. That timer is private SPI, so timeouts live outside the engine.

## Architecture overview

`sugarbun run <file>` is the sandboxed command. The file is either a source entry or a `.sugar` artifact. The extension decides which. There is no `--bundle` flag and no magic-header sniff.

```
sugarbun run <file> [--allow-*] [--args JSON]
        |
        +-- .ts .js .mjs .cjs
        |     parent: npm ci, bundle, both Node checks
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

A source run bundles on the fly from the local `package.json` and lockfile. A `.sugar` run does not install, does not resolve, and does not re-bundle. The worker is the same either way: one process group, cgroups or rlimits, process-group kill on the deadline, JSON on stdout. The install for a source file stays in the parent, before the fork, because `npm ci` needs the network and the source tree. The guest never sees that. The worker never sees the network either. Guest `fetch` is a message to the parent.

`sugarbun bundle <entry> -o tool.sugar` is the same prepare step without the worker. It writes the artifact.

Python and any other host call `run` for untrusted code, and that call is the supervisor. Loading JavaScriptCore into the host process is a separate, trusted path. cgroups and process-group kill cannot be applied to a library that lives inside a Python process without also applying them to Python. That embed split is a **proposal**, and it is the main sandbox question in this plan. [Architecture](docs/architecture.md) has the crate layout. [Security](docs/security.md) has the threat model and the embed rules.

## Integrating with a host like AgentFlow

Hash locking, storage, submitter auth, signing, and the trust policy between a developer machine and a server are the host's job. sugarbun does not do them.

A host that wants those phases calls sugarbun twice, on whatever machines it chooses:

1. `sugarbun bundle tool.ts -o tool.sugar` where the source and the lockfile are. `bundle()` returns the file's bytes and a SHA-256 of them as a convenience. sugarbun does not store that hash or compare it to anything later.
2. The host stores the `.sugar` file, authenticates whoever submitted it, and locks the bytes under its own hash if it wants to.
3. `sugarbun run tool.sugar` wherever the tool should execute, with the same `--allow-*` flags and caps a source file would get.

A host that instead calls `sugarbun run tool.ts` gets an on-the-fly bundle on that machine, including `npm ci`. AgentFlow can choose to pass only `.sugar` files. That choice is AgentFlow's. sugarbun will run the source file if it is given one.

## Decisions

These are settled. They are not in [Open questions](#open-questions).

**Own `sugarbun-sys`.** Both backends get hand-trimmed bindings, checked into the repo. JavaScriptCore is a mature, slow-moving library, so the bindings are not generated on every build and they do not come from `javascriptcore-rs` or `rusty_jsc`. A normal compile does not need libclang. Regenerating the files is a maintainer step when the allowlist changes or the pinned base image moves.

**Two backends, one Rust API.** macOS calls the system framework's C API (`JavaScriptCore/JavaScript.h`). Linux calls the GLib API (`jsc/jsc.h`, `jsc_context_evaluate` and the few calls around it). The engine crate sees one API. We do not bind `JSEvaluateScript` on Linux, and we do not ship GLib on macOS.

**Linux is glibc, dynamically linked.** The CLI links the distro `libjavascriptcoregtk`. No musl build. No WebKit source build. No static GLib and no static ICU. The link is pinned by the base image that builds and runs it. Debian 13 is that image. Which soname on that image is question 3.

**Wheels.** Linux wheels are manylinux. They do not vendor `libjavascriptcoregtk`. The wheel documents a runtime dependency on the distro library from the pinned image. macOS wheels link the system framework.

**sugarbun is MIT.** Copyright 2026 esconsulting-io. The grant is the standard MIT terms in [`LICENSE`](LICENSE). That file covers this repository. It does not relicense anything we link.

**Dynamic LGPL, alongside MIT.** `libjavascriptcoregtk` is LGPL-2.1 and BSD. GLib is LGPL-2.1. Both stay shared libraries on the system. sugarbun does not vendor them, does not statically link them, and does not ship their object files, so there is no relink kit to publish and no step that turns sugarbun into LGPL. The Linux wheel documents the distro package as a runtime dependency. Replacing that `.so` is how a user exercises the LGPL right to swap the library. The library's copyright notices and source ship with the distro package, not in this repo. macOS links the system `JavaScriptCore.framework`, which this repo does not distribute. MIT does not change Apple's terms for that framework, and it does not change the LGPL and BSD terms of the Linux libraries.

**Deno compatibility is the CLI shape only.** `sugarbun run` takes the same kind of grant flags as `deno run`: `--allow-net`, `--allow-env`, `--allow-read`. There is no `Deno` object. Environment variables still have to reach the script. They arrive through the host API, `sugarbun.env.get(name)`, and only the names granted with `--allow-env`. A bare `--allow-env` grants nothing. The worker process does not inherit the caller's environment.

**The return value is the result.** A tool's default export is a function. sugarbun calls it and writes `JSON.stringify` of the return value to stdout, and nothing else. `console.log` and `console.error` go to stderr, so a log line cannot corrupt the result. There is no second mode where stdout is the script's console output, no `--call` flag, and no `--json` envelope wrapping the value. `--args '<json>'` is the single argument to that function when the host has one. A throw leaves stdout empty, prints the error on stderr, and exits non-zero. The return value has to be JSON. A function, a bigint, or `undefined` is a failed run, not a second encoding.

**`fetch` runs in the parent.** The worker does not do HTTP and does not link an HTTP client. Guest `fetch` serializes the request and writes it on a pipe or socketpair inherited from the parent. That channel is not stdout. The parent enforces `--allow-net`, rechecks every redirect, rejects private and metadata addresses, enforces the body caps and the deadline, performs the request, and sends the response back. The worker needs no network access. That split is what makes a later seccomp filter denying `socket` and `connect`, and an empty network namespace, possible on the worker. Neither is decided. The message layout is a proposal (questions 51 and 52).

**`run` accepts a source file or a `.sugar` file.** The extension is the whole dispatch. `.ts`, `.js`, `.mjs`, and `.cjs` are source. `.sugar` is the artifact. sugarbun does not sniff a magic header, so a renamed file is whatever its extension says, and any other extension is an error. A source `run` bundles on the fly: `npm ci` from the local `package.json` and lockfile, both Node checks, then the worker. A `.sugar` `run` parses the file and does not install or re-bundle. Grants, memory, CPU, and the timeout apply to that worker in both cases. There is no `--bundle` flag.

**The artifact is a `.sugar` file.** `sugarbun bundle <entry> -o tool.sugar` writes one JSON file, format version 1, with `format`, `sugarbun`, `engine_target`, `code`, and `source_map`. Not a directory of loose files. `bundle()` also returns a SHA-256 of the canonical file bytes. That hash is metadata for the caller. It is not a field inside the file, and `run` does not check it. sugarbun refuses a `format` it does not know (question 49).

**Locking, storage, signing, and trust are the host's job.** sugarbun does not hash-lock a file, store it, authenticate a submitter, sign a bundle, or compare a hash claim. A host such as AgentFlow does that around `bundle` and `run`. See [Integrating with a host like AgentFlow](#integrating-with-a-host-like-agentflow).

**npm packages are ordinary.** A tool ships a normal `package.json` and a lockfile. `sugarbun bundle`, and `sugarbun run` of a source entry, run a normal `npm ci` next to that file and resolve from that `node_modules`. `sugarbun run` of a `.sugar` does not. Nothing curated, nothing vendored, no private installer. URL imports, `jsr:` specifiers, and `npm:` specifiers are rejected. sugarbun does not keep a registry allowlist. The bundler is Rust, linked into the binary because a source `run` needs it. Which library is question 37. The hard limit stays: JavaScriptCore is not Node, so a package that needs a Node built-in fails unless that built-in is one we polyfill.

**Node built-ins are caught before the script runs.** Two layers, whenever sugarbun is bundling. A resolve hook rejects `import` / `require` of a Node core module (`fs`, `node:crypto`, `node:*`, and the rest of the builtin list) and names the importing package and file, unless sugarbun polyfills that module. Node's `crypto` module is not one we polyfill. An SWC visitor then walks the finished script and flags unbound `process`, `Buffer`, `require`, `__dirname`, `__filename`, `global`, and `setImmediate`. `bundle` and a source `run` do both layers. A `.sugar` `run` has no package tree, so it skips the resolve hook and runs the SWC visitor on the `code` field before the worker starts. That is sugarbun checking the script it is about to evaluate. It is not a judgment about who wrote the file. `typeof process !== "undefined"` and other guarded checks are a warning under the proposal in question 42, not a failed bundle. What static analysis cannot see (`require(expr)`, `globalThis['process']`, `eval`) is still absent at runtime, and that use fails loudly.

**WebCrypto is a host global.** The worker installs `crypto.subtle`, `crypto.getRandomValues`, and `crypto.randomUUID` on both backends. A bare JavaScriptCore context does not have them. WebKit's implementation lives in WebCore, which we do not link. The global name `crypto` is this API. It is not Node's module, and layer 2 does not treat it as a Node global. Which Rust crates implement it is question 50.

**No performance numbers in this README.** There is no budget and no baseline copied in from anywhere else. When sugarbun exists, the measurements come from running it. [Benchmarks](#benchmarks) is the list. Question 8 is closed.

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
| `sugarbun-ffi` | A small C ABI, generated with cbindgen. `sugarbun_bundle` and `sugarbun_run` match the CLI. `sugarbun_eval` is the trusted in-process path. |
| `bindings/python` | PyO3 and maturin. `bundle` and `run`. `run` spawns the CLI. |

**Proposal.** Those crate names and the split above. The Rust core, the GLib-on-Linux / framework-on-macOS FFI split, and a Python-reachable API are decisions. The crate boundaries are a layout proposal.

## Repo layout

**Proposal.** A Cargo workspace, bindings kept next to it, docs where they are now:

```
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
```

No Node binding directory in the first cut. No WebKit tree. Linux builds link the image's `libjavascriptcoregtk`.

## Language bindings

Three ways out of the Rust core. They do not all have the same security properties.

1. **CLI.** `sugarbun bundle <entry> -o tool.sugar` writes an artifact. `sugarbun run <file>` is the sandboxed API, for a `.ts` or `.js` entry or for a `.sugar` file. Permissions, memory, CPU, and the timeout belong to that process, whichever file it was given.
2. **Python.** PyO3 and maturin. **Proposal:** `sugarbun.bundle(...)` returns the artifact. `sugarbun.run(path, ...)` spawns the CLI and accepts either kind of path. An in-process `Context` exists for trusted code and is documented as sharing the caller's process.
3. **C ABI.** cbindgen emits a versioned header so other languages can call the engine without writing Rust. **Proposal:** `sugarbun_bundle` and `sugarbun_run` match the CLI. `sugarbun_run` takes a path and forks a worker. `sugarbun_eval` is the trusted in-process escape hatch and is not a second sandbox.

**Proposal.** No Node-API (`napi`) binding in the first cut. The guest is JavaScript. The hosts we are aiming at are Python and, after that, anything that can call a C ABI or a subprocess. A Node host that appears later can spawn the CLI.

Details and sketches: [docs/architecture.md](docs/architecture.md).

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

sugarbun refuses a `format` value it does not know. The sugarbun version and `engine_target` are recorded. They do not by themselves reject the file. Question 49 is the compatibility rule.

`sugarbun eval` stays a local shortcut for a one-off expression. It is not a way to pass a file, and it is not a `.sugar` file.

## Getting started

The commands and module names in this section are the usage sketch. Flags match the grants Luke described: network (`allow`), environment (`allow-env`), and file read.

### Run a source file, or a `.sugar` file

`run` takes the entry directly. The same flags work for the artifact `bundle` writes.

```bash
sugarbun run hello.ts
sugarbun bundle hello.ts -o hello.sugar
sugarbun run hello.sugar
```

```ts
export default function () {
  return "hello from sugarbun";
}
```

stdout is the JSON string `"hello from sugarbun"`. With no allow flags, that function has no network, no environment variables, and no filesystem.

### One-off command

Luke included one-off commands, not only files:

```bash
sugarbun eval '1 + 1'
```

stdout is `2`. `console.log` inside an eval still goes to stderr. The value of the expression is the result, same as a function's return value.

### Environment variables

Denied unless you pass `--allow-env`. Names are exact.

```bash
sugarbun run show-env.ts --allow-env=API_TOKEN
```

`sugarbun run show-env.sugar --allow-env=API_TOKEN` is the same grant on an artifact.

```ts
export default function () {
  console.log("reading the token");
  return sugarbun.env.get("API_TOKEN");
}
```

stdout is the JSON string of the token, or `null` if it was not granted. stderr gets `reading the token`. There is no `Deno.env`. `API_TOKEN` is the only name `sugarbun.env.get` can see. `--allow-env` with no names grants nothing.

### Read a file

Denied unless you pass `--allow-read`.

```bash
sugarbun run read-note.ts --allow-read=./notes
```

```ts
export default function () {
  return sugarbun.readText("./notes/hello.txt");
}
```

A read outside `./notes` fails. **Proposal:** there is no write API in the first cut. Luke described reading a file, not writing one.

### Fetch an allowed domain

Denied unless you pass the network allow. Luke called this `allow`; the sketch uses Deno's `--allow-net` so the flag says what it grants.

```bash
sugarbun run lookup.ts --allow-net=api.example.com
```

```ts
export default async function () {
  const response = await fetch("https://api.example.com/v1/items");
  return await response.text();
}
```

`fetch("https://other.example.com")` fails even in that run. The worker only forwards the call. The parent is what rejects the host. **Proposal:** the allowlist is hostnames, `https` only, and a redirect is checked again against the same list. Question 10 is the full rule.

### What a host gets back

stdout is the function's return value, JSON, and nothing else. stderr is `console.log`, `console.error`, and sugarbun's own errors. A thrown exception is a non-zero exit, a message on stderr, and an empty stdout. Hosts and humans use that same contract. There is no `--call` and no wrapper document.

### Python

**Proposal.** Isolated by default:

```python
import sugarbun

artifact = sugarbun.bundle("lookup.ts")
# artifact.hash, artifact.sugarbun_version, artifact.engine_target, artifact.source_map
# Serialize the artifact to lookup.sugar, or use the CLI's -o.
# artifact.hash is for the caller. sugarbun does not lock it.

result = sugarbun.run(
    "lookup.ts",  # or "lookup.sugar". Same grants, same caps.
    allow_net=["api.example.com"],
    allow_env=["API_TOKEN"],
    allow_read=["./notes"],
    timeout_s=30,
    memory_mb=128,
)
print(result.value)  # parsed JSON from stdout. logs came back on stderr.
```

`run` of a source path bundles on the fly, then sandboxes the script. `run` of a `.sugar` path skips the install and sandboxes the script. A host that wants a locked store keeps the file itself and passes the path.

Trusted and in-process, same OS process as the caller, no cgroup and no process-group kill:

```python
ctx = sugarbun.Context()
print(ctx.eval("1 + 1"))
```

## JavaScript and TypeScript

A Rust bundler compiles a `.ts` or `.js` entry, the modules it imports, and the npm packages named in its lockfile, and emits one script. `sugarbun bundle` writes that script into a `.sugar` file. `sugarbun run` of a source file does that work and then evaluates. `sugarbun run` of a `.sugar` file evaluates the `code` field. JavaScriptCore runs that script in the worker. Bare specifiers are already gone by then. A `.sugar` run does not open the lockfile or `node_modules`.

This is still not Node.js. JavaScriptCore does not have `fs`, `Buffer`, `process`, `net`, or the rest of the Node built-ins. sugarbun looks for those uses while it bundles, and again with the SWC pass on whatever script is about to enter the worker.

**Layer 1, resolve hook. Only while bundling.** While the bundler is resolving, an import or `require` of a Node core module fails the bundle. The error names the builtin, the package, and the file. `node:fs`, `fs`, and `fs/promises` are the same kind of failure. The hook covers the full builtin list, not a sample. A module sugarbun polyfills (question 40) is resolved to that polyfill instead of failing. A `.sugar` file has already been bundled, so `run` does not repeat this hook.

```
src/index.ts:1  error  package "my-tool" imports node:fs
  import fs from "node:fs"
```

**Layer 2, SWC visitor.** After the script exists, an SWC pass walks it for unbound references to Node globals: `process`, `Buffer`, `require`, `__dirname`, `__filename`, `global`, `setImmediate`. This pass is SWC even if the bundler is rolldown. `bundle` and a source `run` run it before the artifact is written or the worker starts. A `.sugar` `run` runs it on the `code` field. It needs no `node_modules`.

```
node_modules/some-pkg/index.js:4  error  unbound Node global "process"
  const env = process.env.NODE_ENV
```

**Proposal.** A guarded check does not fail the bundle. Isomorphic packages write `typeof process !== "undefined"` and sometimes `process?.version`. Those are warnings. A bare use is an error. Warnings still print the package and the file. Question 42 is whether that split is right.

**What the two layers miss.** `require(someVariable)`, `globalThis['process']`, and `eval` are not visible statically. The bundle is allowed to contain them. At runtime those names still do not exist. A bare slip-through throws. A computed lookup does not become a Node object. **Proposal:** a get of `process`, `Buffer`, `require`, `__dirname`, `__filename`, `global`, or `setImmediate` on the global object fails loudly, so the computed form is not a silent `undefined`.

Either layer failing during a bundle means no `.sugar` file is written, and a source `run` does not start the worker. The SWC pass failing on a `.sugar` file means that `run` does not start the worker either.

**Proposal.** The bundled script is a classic script, not a native JavaScriptCore module graph. We would have to write the module loader ourselves, and the bundle exists so we don't. Top-level `await` is handled by wrapping the bundle in an async function and pumping the job queue on the worker thread until it is idle. A `fetch` promise settles when the parent writes a response, not when the worker finishes an HTTP call.

The language surface is whatever JavaScriptCore that binary linked. On macOS that follows the OS. On Linux it follows `libjavascriptcoregtk` in the pinned base image. They can differ by a version, and we test both. sugarbun does not add Node globals.

**Proposal** for the host globals in the first cut:

| Global | Present |
| --- | --- |
| ECMAScript built-ins | Yes, whatever that JavaScriptCore build has |
| `console.log`, `console.error` | Yes, and both write to stderr so stdout stays the JSON return value |
| `fetch` | Yes. The worker serializes it. The parent allows the host and does the HTTP |
| `sugarbun.env.get(name)` | Yes, and it only sees allowed names |
| `sugarbun.readText(path)`, `sugarbun.readBytes(path)` | Yes, and only under an allowed prefix |
| `crypto.subtle`, `crypto.getRandomValues`, `crypto.randomUUID` | Yes. Host global, not a Node module. Implementation is question 50 |
| `setTimeout`, `setInterval` | No |
| `Deno.*`, `process`, `require`, `fs`, `net`, Node's `crypto` | No. `require("crypto")` and `node:crypto` fail the bundle |
| `Buffer` | No in the engine. The likely first polyfill, still an open question |

## Security model

The guest is untrusted. The host process that launches sugarbun is trusted. sugarbun does not authenticate callers.

| Resource | Default | Grant |
| --- | --- | --- |
| Network | Off | `--allow-net=<host>[,<host>...]` |
| Environment | Off | `--allow-env=<NAME>[,<NAME>...]` |
| Filesystem read | Off | `--allow-read=<path>[,<path>...]` |
| Filesystem write | Off | No grant in the first cut |
| Memory, CPU, wall clock | Capped | Flags to raise the cap, with a default |

**Proposal** for the default cap on an agent tool: 128 MiB, one CPU, 30 seconds. Overridable per run.

**Proposal** for how the caps are enforced:

- Linux (the glibc binary): cgroup v2 `memory.max` and `cpu.max` on the worker, then `SIGKILL` to the worker's process group when time runs out.
- macOS CLI: `setrlimit` plus the same process-group kill. macOS has no cgroups, so the cap is coarser. The macOS CLI is still a real target, not a toy.
- Both: the JavaScriptCore watchdog stays unused. Private SPI.
- MicroVM: later. The guest image installs `libjavascriptcoregtk` and runs the same glibc binary. It is not required for the caps above.

If the worker is inside the Python process, none of those OS controls are safe to apply. [Security](docs/security.md) is the long version, including what is left unprotected on purpose.

## Benchmarks

This section is the plan for measurements. It is not the measurements. sugarbun is not built yet, and this README does not set a performance budget.

The numbers, when they exist, come from running sugarbun itself. They are not copied from another writeup. Each one is the same case under `deno run`, so the comparison Luke asked for is Deno.

- **Cold start.** Process start through a trivial `run` that returns.
- **`.ts` versus `.sugar`.** The same tool, once as a source file and once as an already bundled artifact, so the on-the-fly bundle shows up.
- **Per-run process and cgroup overhead.** The parent, the worker, and the Linux cgroup setup, beside a run that does almost no JavaScript.
- **`fetch`.** One granted request. The parent does the allowlist check and the HTTP. The worker only waits for the response frame.
- **Memory.** The worker's footprint for a small script, under the cap.

Results land next to this plan after the CLI can run them. Until then, no figures.

## Open questions

Grouped so they can be answered in a pass. The default under each one is the recommendation, not a decision. Questions 1, 2, 4, 5, 8, 11, 12, 18, 22, 35, 38, 39, 45, 46, 47, and 48 are decisions now and have been taken off this list. Their numbers are not reused, so the rest still line up. Question 8 is benchmarks: no numbers in this README, and the set above is what we will measure from sugarbun once it runs. Question 35 was the license. sugarbun is MIT. Question 39 was a registry allowlist. sugarbun does not keep one. `npm ci` runs when a source file is bundled, and a `.sugar` run does not install. Question 45 is the `.sugar` file. Question 46 is a SHA-256 returned as metadata and not checked. Question 47 is that a `.sugar` run does not re-bundle. Question 48 is signing, storage, and submitter auth, which belong to the host. The migration notes at `kindofluke/Js-deno-benchmark` (`results/MIGRATION.md`) were not readable from here (the repo returns 404), so nothing in this list was taken from that benchmark.

### JavaScriptCore and FFI

**3. Which `libjavascriptcoregtk` soname does the Debian 13 pin link?**

Debian 13 ships both. The current public GLib API is 6.0: headers in `jsc/jsc.h`, pkg-config `javascriptcoregtk-6.0`, runtime package `libjavascriptcoregtk-6.0-1` (about 33 MB installed), dev package `libjavascriptcoregtk-6.0-dev`. The 4.1 packages are still on the image.

**Default:** link `javascriptcoregtk-6.0` from the Debian 13 image. 4.1 stays unused. The base image is the version pin. We do not also pin a WebKit git tag, and we do not build that library.

### Bundling and the language surface

**6. How do promises and top-level `await` finish?**

**Default:** wrap the bundle so top-level `await` works, and pump the JavaScriptCore job queue on the worker thread until it is idle or the deadline hits. A `fetch` promise settles when a response arrives from the parent on the inherited channel. The worker thread does not perform HTTP. No native JSC module loader.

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

The resolve hook and the SWC visitor treat a polyfill as the allow. Everything else on the builtin list is an error. JavaScriptCore will not grow `fs`, `net`, `process`, `child_process`, or `require`.

**Default:** polyfill `Buffer`, because packages touch it without doing I/O. Use JavaScriptCore's own `URL`, `URLSearchParams`, `TextEncoder`, and `TextDecoder` when the engine has them, and polyfill only the ones it lacks. Do not polyfill `fs`, `net`, `process`, `child_process`, or Node's `crypto` module. WebCrypto is not this list. It is a host global (question 50), and `require("crypto")` still fails. Web APIs the engine already has are not polyfills. A polyfilled module is resolved by layer 1. A polyfilled global is bound before layer 2 runs, so it is not an unbound reference.

**50. Who implements WebCrypto?**

The API is decided: `crypto.subtle`, `crypto.getRandomValues`, and `crypto.randomUUID`. Node's `crypto` module stays absent. A bare context from `JavaScriptCore.framework` or from `jsc_context_evaluate` does not install `crypto`. WebKit's `SubtleCrypto` is WebCore (`Source/WebCore/crypto/`), and the GLib JSC API has no Crypto type. Linking WebCore would mean linking the web engine, which this plan does not do. `ring` is the other Rust option, and it omits algorithms SubtleCrypto specifies, including AES-CBC, AES-KW, and RSA-OAEP.

**Default:** the worker installs the global and implements it in Rust, with RustCrypto for the operations and `getrandom` for bytes. Same code on macOS and Linux. `getRandomValues` reads the OS CSPRNG and keeps the spec's 65536-byte cap. `randomUUID` is a version-4 UUID from those bytes. `subtle` returns promises and uses the same job pump as `fetch`, and it dies with the worker's deadline. It grants no network, no files, and no environment. First-cut algorithms: SHA-256, SHA-384, SHA-512, HMAC, AES-GCM, and ECDSA P-256. Anything else throws a clear unsupported error. A wider set waits until a tool needs it. This does not bump the `.sugar` format. sugarbun either implements the operation or rejects it at runtime.

**41. Does sugarbun cache bundle artifacts?**

The machine that bundles the same lockfile twice is the case that can skip work. `run` of a `.sugar` file has nothing to rebuild.

**Default:** the machine that runs `bundle`, or `run` on a source file, may reuse an artifact when the lockfile, entry path, bundler version, polyfill set, and checker policy are unchanged. `SUGARBUN_CACHE` overrides that directory. A hit still has to be an artifact that passed both Node-builtin layers. `run` of a `.sugar` file does not read this cache. sugarbun does not treat a cache hit as a lock.

**42. Which Node-builtin hits are errors, and which are warnings?**

Layer 1 is an import of a core module. Layer 2 is an unbound global. Guarded checks are the awkward case: `typeof process !== "undefined"` is how isomorphic packages detect Node, and they are fine on JavaScriptCore if the answer is "undefined".

**Default:** layer 1 is always an error, unless that module is polyfilled. Layer 2 bare identifiers and bare property use (`process.env`) are errors. `typeof` guards and optional chaining (`process?.version`) are warnings. Warnings go to stderr and do not fail the bundle. Errors fail it and the worker does not start. One run, one policy. No flag to demote errors to warnings in the first cut.

**43. Is there a per-package allowlist?**

A false positive in a dependency the caller cannot edit will want an escape hatch.

**Default:** no per-package override in the first cut. The polyfill list is the only allow. If a real package cannot be bundled without one, add a host-side override later that names the package and the builtin, and print that the override fired. The guest cannot set it. Do not build the override until a package forces it.

**44. Do we ship `sugarbun check`?**

The two layers are the same work whether or not we then evaluate.

**Default:** yes. `sugarbun check <file>` on a source entry runs the same install and both layers, prints errors and warnings on stderr, and writes no `.sugar` file. On a `.sugar` file it runs the SWC pass on the `code` field and does not install. Exit status is non-zero on error. `sugarbun bundle` and `sugarbun run` of a source file run the full check. `sugarbun run` of a `.sugar` file runs the SWC pass and then evaluates. Diagnostics stay on stderr. They are not mixed into the JSON on stdout.

**49. What if two copies of sugarbun disagree about a `.sugar` file?**

The artifact records a format version, a sugarbun version, and an engine target. The bundle is JavaScript source, not JavaScriptCore bytecode, so a Mac can produce a `.sugar` file a Linux machine runs.

**Default:** sugarbun executes a `.sugar` file only when `format` is a version it knows. A newer format is a hard error, not a best effort. The sugarbun version and `engine_target` are recorded and logged. They do not by themselves reject the file. `engine_target` stays `javascriptcore` until a second engine exists. Polyfill and checker changes bump `format` when they would make one copy's SWC pass disagree with another's. WebCrypto is installed at execute time, so a difference in supported algorithms does not bump `format`.

### Host API and permissions

**9. What are the flag names?**

The dictation says to document `allow` and `allow-env`, and to show a file read and a domain fetch. Deno's names are `--allow-net`, `--allow-env`, and `--allow-read`.

**Default:** use the Deno names. `allow` in the dictation means `--allow-net`. Accept flags before or after the file so `deno run` muscle memory works. Bare `--allow-net` or bare `--allow-env`, with no list, grants nothing. The file may be a source entry or a `.sugar` artifact. The flags mean the same thing either way.

**10. How strict is the domain allowlist?**

The parent enforces this. The worker forwards the method, the URL, the headers, and the body, and does not resolve or connect.

**Default:** hostnames only, `https` only, no wildcards. Parse the URL, compare the host, and run the same check on every redirect (cap five). Reject loopback, link-local, private ranges, and cloud metadata addresses unless a separate opt-in flag is set. Cap request and response bodies at 1 MiB each. Methods: GET, POST, PUT, PATCH, DELETE. No cookies. The script can set headers itself, including `Authorization`. A frame bigger than the cap is rejected before the parent reads the rest of it (question 51).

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

**Default:** a Rust library and a CLI. The library is the engine. The CLI is the supervisor and the thing users run. No daemon in the first cut. One run, one worker, then exit. A daemon that still has to spawn a worker per script does not buy isolation.

**21. When Python embeds sugarbun, where does the untrusted script run?**

cgroups and `kill(-pgid)` target a process. Applied to an in-process engine, they target the Python host too. A tight loop or a memory bomb in a tool would take down the host.

**Default:** untrusted code always runs in the worker process, including when the caller is Python. `sugarbun.run(path)` spawns the CLI, whether `path` is source or a `.sugar` file. `sugarbun.Context` is in-process, trusted, and documented as sharing the host's fate. `sugarbun_eval` has the same rule: in-process means trusted. `sugarbun_run` forks.

**23. How many scripts share a process?**

**Default:** one context, one script, one worker process. JavaScriptCore contexts stay on one thread. Concurrency is more processes, which is what the cgroup and the kill already assume.

### Language bindings

**24. Python via PyO3 and maturin, and does the default wheel include in-process eval?**

Linux wheel shape is decided: manylinux, CLI included, `libjavascriptcoregtk` not vendored, runtime dependency documented. macOS wheels link the system framework. The sdist does not build WebKit.

**Default:** yes, PyO3 and maturin, under `bindings/python`. `sugarbun.bundle(...)` returns the artifact. `sugarbun.run(path)` calls the CLI shipped in the wheel and accepts a source path or a `.sugar` path. In-process `Context` stays a build feature, off in the default wheel, because it would link JavaScriptCore into CPython. If the CLI is missing, `run()` fails with an error that says so.

**25. A stable C ABI via cbindgen?**

**Default:** yes. `sugarbun-ffi` exports a small C API: `sugarbun_bundle`, `sugarbun_run`, and `sugarbun_eval`, plus free and last-error. Integer error codes, caller-owned buffers, a version field on every struct. cbindgen writes the header. The ABI is unstable until 1.0 and carries its version so we can see a mismatch. `sugarbun_run` takes a path, source or `.sugar`, and forks a worker. `sugarbun_eval` is the trusted in-process embed.

**26. Node-API bindings?**

**Default:** no in the first cut. Revisit only if a real Node host shows up, and start that host on the CLI before writing `napi` code.

**27. Which language is second after Python?**

**Default:** none named yet. The next consumer uses the C ABI or the CLI, so we find out whether that surface is enough. No Ruby, Go, or C# binding of our own in the first cut.

**28. What values cross the language boundary?**

**Default:** JSON values only: null, bool, number, string, array, object. That is the set a tool function may return on stdout. Functions, bigints, `undefined`, and host objects stay inside the guest and fail the run if returned. The same set crosses the C ABI and Python. Inside the guest, full ECMAScript values exist.

**29. Does in-process Python eval hold the GIL?**

**Default:** release the GIL for the duration of a trusted `eval`. JavaScriptCore is not re-entrant on that context. Isolated `run()` does not hold the GIL while the worker is alive, because it is waiting on a subprocess. `bundle()`, and the prepare step inside `run()` of a source file, do not hold it across `npm ci` either.

### Async

**30. Does the engine use Tokio?**

The worker does not perform HTTP. Whether the parent's client is blocking or async is question 52.

**Default:** no Tokio on the worker, and none on the public `run` signature. The worker job pump settles a `fetch` promise when a response frame arrives. The bundle step (`bundle`, or `run` of a source file) may `block_on` one bundler future (question 37). `run` of a `.sugar` file does not start that runtime. Tokio inside a library that may be loaded into a Python process fights asyncio.

**51. How are `fetch` messages framed?**

The channel is decided. It is a pipe or socketpair the worker inherits, not a connection the worker opens. stdout stays the JSON return value, and stderr stays the logs, so `fetch` does not ride either of those. The byte layout is not decided.

**Default:** one inherited socketpair. Each message is a 4-byte big-endian length and then a body. The parent refuses a length above the body cap plus a small budget for the headers, and it refuses before reading the rest. A request carries an id, a method, a URL, headers, and a body. A response carries the same id, a status, headers, and a body, or an error. The parent follows redirects, so the worker sees the final response. Up to 8 requests may be in flight. A further `fetch` fails until one finishes. Two pipes, or newline-delimited JSON, are the alternatives. One response frame is enough while the body cap is 1 MiB. Chunked streaming is the alternative if that cap grows.

When the parent kills the worker, it closes its end of the channel and aborts every request it was making for that id. A response that shows up after the kill is discarded. The parent is not in the worker's process group, so the `SIGKILL` does not hit the parent.

**52. Is the parent's HTTP client blocking or async?**

**Default:** blocking, on a parent thread that is not the thread waiting for the child to exit. One slow request then cannot stop the parent from reading the next frame or from reaching the deadline. The worker does not link that client. An async client on the parent is the alternative if one thread should multiplex the in-flight cap. That alternative is what would pull Tokio into the supervisor. It is not the default.

**31. How does a caller cancel a run?**

**Default:** kill the worker process group. From Python, closing the `run` handle or calling cancel does that. The parent also closes the `fetch` channel and aborts the requests it was making (question 51). No cooperative cancellation signal into JavaScript in the first cut. In-process trusted eval has no kill switch that spares the host. Document that, and keep untrusted work on the worker. Stopping `bundle`, or the prepare step of a source `run`, is stopping that process. It is not a guest kill.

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

## Docs

- [LICENSE](LICENSE) — MIT for this repository. Copyright 2026 esconsulting-io. The system JavaScriptCore and GLib libraries stay under their own LGPL and BSD terms, dynamically linked.
- [docs/architecture.md](docs/architecture.md) — Rust core, FFI, crate boundaries, bindings, startup sequence.
- [docs/security.md](docs/security.md) — threat model, grants, cgroups, and why an in-process embed is trusted only.
