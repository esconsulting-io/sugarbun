# sugarbun

sugarbun is a secure JavaScript executor. JavaScriptCore runs the code. You hand it one TypeScript or JavaScript module, on macOS or Linux, and it runs that module and returns the output.

It exists to run external code, written by a person or by an agent, fast and locked down. Use the binary on its own. The first binary is a macOS CLI. The Linux binary is glibc and dynamically links the distro `libjavascriptcoregtk`. A microVM such as Firecracker or gVisor can come after those two exist. The guest image installs that same package. sugarbun does not implement the microVM.

The first host this is being planned for is AgentFlow. People and agents write tools in TypeScript or JavaScript, and those tools have to run in a sandbox. sugarbun is that sandbox executor, and it is also something you can call yourself.

The CLI is shaped as a drop-in replacement for `deno run`. Bun is the inspiration for a small, fast executor. Deno is the inspiration for the security model, and we are moving off Deno, so this is the part worth keeping: no network unless you allow it, no environment variables unless you allow them, no filesystem unless you allow it, and hard caps on memory, CPU, and runtime.

On macOS the CLI uses the system JavaScriptCore framework. On Linux the binary is glibc and links the distro `libjavascriptcoregtk`, spoken to through the GLib API (`jsc/jsc.h`). The legacy JavaScriptCore C headers are not the Linux plan. WebKitGTK stopped installing them in 2023. We do not build WebKit, and we do not statically link GLib or ICU.

The core is Rust. This is not a C program. Rust talks to JavaScriptCore through FFI: the GLib API on Linux, and the system framework's C API on macOS, because that is still the public API on a Mac. The rest of the engine lives in Rust: bundling, permissions, the host `fetch`, and the limits. Reaching that API from Python, and then from other languages, is a goal on equal footing with the CLI.

This repository is the plan. Nothing here is implemented yet.

Decisions already made are written as decisions. Anything this plan fills in is marked **Proposal** and shows up again under [Open questions](#open-questions). A proposal is a default to argue with.

## What sugarbun is not

Unlike Bun, sugarbun is not a JavaScript or TypeScript development environment. It is a cross-platform executor for a single module or a one-off command.

It is not Node.js. Standard ECMAScript is available, to the extent the system JavaScriptCore on that machine implements it. Only a small set of host functions is added on top. `fetch` is the one Luke called out.

It is not a package manager, a test runner, a language server, or a long-running application server.

## Goals

- Run one TypeScript or JavaScript module, or a one-off command, on macOS and Linux.
- Run code that a person wrote or that an agent wrote, including AgentFlow tools.
- Default to no network, no environment variables, and no filesystem, and require an explicit grant for each.
- Cap memory, CPU, and runtime.
- Bundle the module and its npm dependencies with a Rust bundler, outside the sandbox, then evaluate one script in JavaScriptCore.
- Ship a Rust core. On Linux it binds the JavaScriptCore GLib API. On macOS it binds the system framework.
- Ship a macOS CLI first, then a glibc Linux CLI that dynamically links the distro `libjavascriptcoregtk`.
- Expose that core to Python, and make a path for other languages.
- Feel like `deno run` on the command line: `sugarbun run script.ts` plus permission flags.
- After both CLIs exist, be able to run the glibc binary in a microVM whose image has `libjavascriptcoregtk` installed. Firecracker and gVisor are later, and they are not part of the first cut.

## Non-goals

- A general JavaScript toolchain. No package manager, no test runner, no bundler-as-a-product. Bundling a tool's dependencies is part of running it. Publishing and installing packages is not.
- Node compatibility. JavaScriptCore has no Node built-ins (`fs`, `Buffer`, `process`, `net`, and the rest). A package that needs one fails unless sugarbun polyfills that name. The guest never installs packages and never resolves modules.
- Writing a VMM. A microVM guest is a later milestone. The image installs `libjavascriptcoregtk`. sugarbun does not implement Firecracker or gVisor.
- Windows. Luke scoped this to macOS and Linux.
- musl. Linux is glibc.
- Building WebKit from source, or statically linking GLib or ICU. The engine on Linux is the distro shared library.
- A daemon that keeps a JavaScript runtime warm across untrusted callers. See the process-model questions.
- Calling JavaScriptCore's watchdog timer. That timer is private SPI, so timeouts live outside the engine.

## Architecture overview

Two processes do the untrusted run. A supervisor bundles the module first, outside the sandbox, then starts a worker, applies the limits, and kills the worker's process group if time runs out. The worker evaluates the finished bundle in JavaScriptCore. It does not install, resolve, or read `node_modules`. The same binary plays both roles.

```
sugarbun run script.ts --allow-net=api.example.com
        |
        v
  supervisor (parent)
    bundle from the lockfile, outside the sandbox
    cgroup / rlimit, timer, process-group kill
        |
        v
  worker (child, own process group)
    JavaScriptCore eval of the one script
    host fetch, host env, host file reads
    no node_modules, no install, no resolve
        |
        v
  stdout / exit code back to the caller
```

Python and any other host call that supervisor for untrusted code. Loading JavaScriptCore into the host process is a separate, trusted path. cgroups and process-group kill cannot be applied to a library that lives inside a Python process without also applying them to Python. That split is a **proposal**, and it is the main sandbox question in this plan. [Architecture](docs/architecture.md) has the crate layout. [Security](docs/security.md) has the threat model and the embed rules.

## Decisions

These are settled. They are not in [Open questions](#open-questions).

**Own `sugarbun-sys`.** Both backends get hand-trimmed bindings, checked into the repo. JavaScriptCore is a mature, slow-moving library, so the bindings are not generated on every build and they do not come from `javascriptcore-rs` or `rusty_jsc`. A normal compile does not need libclang. Regenerating the files is a maintainer step when the allowlist changes or the pinned base image moves.

**Two backends, one Rust API.** macOS calls the system framework's C API (`JavaScriptCore/JavaScript.h`). Linux calls the GLib API (`jsc/jsc.h`, `jsc_context_evaluate` and the few calls around it). The engine crate sees one API. We do not bind `JSEvaluateScript` on Linux, and we do not ship GLib on macOS.

**Linux is glibc, dynamically linked.** The CLI links the distro `libjavascriptcoregtk`. No musl build. No WebKit source build. No static GLib and no static ICU. The link is pinned by the base image that builds and runs it. Debian 13 is that image. Which soname on that image is question 3.

**Wheels.** Linux wheels are manylinux. They do not vendor `libjavascriptcoregtk`. The wheel documents a runtime dependency on the distro library from the pinned image. macOS wheels link the system framework.

**Dynamic LGPL.** `libjavascriptcoregtk` and GLib are LGPL (and BSD) and stay shared libraries on the system. sugarbun does not statically incorporate them, so the binary does not take on a static-link obligation. sugarbun's own license is still unset (question 35).

**npm packages are in.** The original "relative imports only" limit is dropped. A tool may depend on packages. Resolution and install happen at bundle time, outside the sandbox, from a lockfile. They never happen inside the guest. The bundler is Rust, linked into the supervisor. Which library is question 37. The hard limit stays: JavaScriptCore is not Node, so a package that needs a Node built-in fails unless that built-in is one we polyfill.

**Node built-ins are caught before the script runs.** Two layers, both in the supervisor. A resolve hook rejects `import` / `require` of a Node core module (`fs`, `node:*`, and the rest of the builtin list) and names the importing package and file, unless sugarbun polyfills that module. An SWC visitor then walks the finished bundle and flags unbound `process`, `Buffer`, `require`, `__dirname`, `__filename`, `global`, and `setImmediate`. `typeof process !== "undefined"` and other guarded checks are a warning under the proposal in question 42, not a failed bundle. What static analysis cannot see (`require(expr)`, `globalThis['process']`, `eval`) is still absent at runtime, and that use fails loudly.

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
| `sugarbun` | The engine library. Permissions, the supervisor's bundler, host `fetch`, evaluation, structured result. |
| `sugarbun-cli` | The `sugarbun` binary. Supervisor and worker. This is the `deno run` stand-in and the sandbox boundary. |
| `sugarbun-ffi` | A small C ABI, generated with cbindgen, for in-process use from languages other than Rust. |
| `bindings/python` | PyO3 and maturin. The default Python call spawns the CLI. |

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

1. **CLI.** Any language can spawn `sugarbun run`. This is the sandboxed API. Permissions, memory, CPU, and the timeout are the supervisor's job.
2. **Python.** PyO3 and maturin. **Proposal:** `sugarbun.run(...)` spawns the CLI and is the default. An in-process `Context` exists for trusted code and is documented as sharing the caller's process.
3. **C ABI.** cbindgen emits a versioned header so other languages can embed the engine without writing Rust. **Proposal:** that ABI is the trusted in-process API. It is not a second sandbox. A language that needs the sandbox spawns the CLI, the same way Python does.

**Proposal.** No Node-API (`napi`) binding in the first cut. The guest is JavaScript. The hosts we are aiming at are Python and, after that, anything that can call a C ABI or a subprocess. A Node host that appears later can spawn the CLI.

Details and sketches: [docs/architecture.md](docs/architecture.md).

## Prerequisites

On macOS, run the CLI. The system JavaScriptCore framework is already there. Building it uses the framework headers from the SDK.

On Linux, install `libjavascriptcoregtk` from apt, yum, or whichever package manager matches the base image. Debian 13 is the image this plan pins. Building wants the development package. Running wants the shared library. The checked-in bindings mean a normal Rust build does not need libclang. The linker still needs the shared library.

The Linux CLI is glibc. It dynamically links that package and uses the GLib headers (`jsc/jsc.h`). It does not build WebKit, and it does not statically link GLib or ICU.

## Getting started

The commands and module names in this section are the usage sketch. Flags match the grants Luke described: network (`allow`), environment (`allow-env`), and file read.

### Run a module

```bash
sugarbun run hello.ts
```

```ts
console.log("hello from sugarbun");
```

With no allow flags, that script has no network, no environment variables, and no filesystem. `console.log` is host-provided and is not a security grant.

### One-off command

Luke included one-off commands, not only files:

```bash
sugarbun eval 'console.log(1 + 1)'
```

### Environment variables

Denied unless you pass `--allow-env`. Names are exact.

```bash
sugarbun run show-env.ts --allow-env=API_TOKEN
```

```ts
const token = sugarbun.env.get("API_TOKEN");
console.log(token ?? "missing");
```

`API_TOKEN` is visible. Every other variable is not. `--allow-env` with no names grants nothing.

### Read a file

Denied unless you pass `--allow-read`.

```bash
sugarbun run read-note.ts --allow-read=./notes
```

```ts
const note = sugarbun.readText("./notes/hello.txt");
console.log(note);
```

A read outside `./notes` fails. **Proposal:** there is no write API in the first cut. Luke described reading a file, not writing one.

### Fetch an allowed domain

Denied unless you pass the network allow. Luke called this `allow`; the sketch uses Deno's `--allow-net` so the flag says what it grants.

```bash
sugarbun run lookup.ts --allow-net=api.example.com
```

```ts
const response = await fetch("https://api.example.com/v1/items");
console.log(await response.text());
```

`fetch("https://other.example.com")` fails even in that run. **Proposal:** the allowlist is hostnames, `https` only, and a redirect is checked again against the same list.

### What a host gets back

The script's stdout is the output. A thrown exception is a non-zero exit and a message on stderr.

**Proposal.** Hosts that want a structured result use `sugarbun run --json`, with the request on stdin and one JSON document on stdout. `console` output moves to the `logs` field in that mode so it does not corrupt the document. `--call <export>` invokes one exported function with JSON arguments and JSON-encodes the return value. That is the AgentFlow tool shape. Plain `sugarbun run` stays a script execution.

### Python

**Proposal.** Isolated by default:

```python
import sugarbun

result = sugarbun.run(
    "lookup.ts",
    allow_net=["api.example.com"],
    allow_env=["API_TOKEN"],
    allow_read=["./notes"],
    timeout_s=30,
    memory_mb=128,
)
print(result.stdout)
```

Trusted and in-process, same OS process as the caller, no cgroup and no process-group kill:

```python
ctx = sugarbun.Context()
print(ctx.eval("1 + 1"))
```

## JavaScript and TypeScript

Before evaluation, a Rust bundler compiles the entry module, the modules it imports, and the npm packages named in its lockfile, and emits one script. That happens in the supervisor, outside the sandbox. JavaScriptCore then runs that single script and the host returns the output.

npm packages are supported. Relative imports are supported too. Bare specifiers resolve through the lockfile and the installed tree the caller already has. The guest does not see that tree.

This is still not Node.js. JavaScriptCore does not have `fs`, `Buffer`, `process`, `net`, or the rest of the Node built-ins. sugarbun looks for those uses at compile time, before the worker starts.

**Layer 1, resolve hook.** While the bundler is resolving, an import or `require` of a Node core module fails the bundle. The error names the builtin, the package, and the file. `node:fs`, `fs`, and `fs/promises` are the same kind of failure. The hook covers the full builtin list, not a sample. A module sugarbun polyfills (question 40) is resolved to that polyfill instead of failing.

```
src/index.ts:1  error  package "my-tool" imports node:fs
  import fs from "node:fs"
```

**Layer 2, SWC visitor.** After the bundle exists, an SWC pass walks it for unbound references to Node globals: `process`, `Buffer`, `require`, `__dirname`, `__filename`, `global`, `setImmediate`. This pass is SWC even if the bundler is rolldown. It sees the code that survived bundling, including a package that mentions `process` without importing it.

```
node_modules/some-pkg/index.js:4  error  unbound Node global "process"
  const env = process.env.NODE_ENV
```

**Proposal.** A guarded check does not fail the bundle. Isomorphic packages write `typeof process !== "undefined"` and sometimes `process?.version`. Those are warnings. A bare use is an error. Warnings still print the package and the file. Question 42 is whether that split is right.

**What the two layers miss.** `require(someVariable)`, `globalThis['process']`, and `eval` are not visible statically. The bundle is allowed to contain them. At runtime those names still do not exist. A bare slip-through throws. A computed lookup does not become a Node object. **Proposal:** a get of `process`, `Buffer`, `require`, `__dirname`, `__filename`, `global`, or `setImmediate` on the global object fails loudly, so the computed form is not a silent `undefined`.

The worker does not start when layer 1 or layer 2 reports an error.

**Proposal.** The bundled script is a classic script, not a native JavaScriptCore module graph. We would have to write the module loader ourselves, and the bundle exists so we don't. Top-level `await` is handled by wrapping the bundle in an async function and pumping the job queue on the worker thread until it is idle. `fetch` needs that, or promises never settle.

The language surface is whatever JavaScriptCore that binary linked. On macOS that follows the OS. On Linux it follows `libjavascriptcoregtk` in the pinned base image. They can differ by a version, and we test both. sugarbun does not add Node globals.

**Proposal** for the host globals in the first cut:

| Global | Present |
| --- | --- |
| ECMAScript built-ins | Yes, whatever that JavaScriptCore build has |
| `console.log`, `console.error` | Yes |
| `fetch` | Yes, and it throws unless the domain was allowed |
| `sugarbun.env.get(name)` | Yes, and it only sees allowed names |
| `sugarbun.readText(path)`, `sugarbun.readBytes(path)` | Yes, and only under an allowed prefix |
| `setTimeout`, `setInterval` | No |
| `Deno.*`, `process`, `require`, `fs`, `net` | No, unless a later polyfill adds one (question 40) |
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

## Open questions

Grouped so they can be answered in a pass. The default under each one is the recommendation, not a decision. Questions 1, 2, 4, and 5 are decisions now and have been taken off this list. Their numbers are not reused, so the rest still line up. Question 5 is the one that changed this round: npm packages are supported, and bundling stays outside the sandbox. The migration notes at `kindofluke/Js-deno-benchmark` (`results/MIGRATION.md`) were not readable from here (the repo returns 404), so nothing in this list was taken from that benchmark.

### JavaScriptCore and FFI

**3. Which `libjavascriptcoregtk` soname does the Debian 13 pin link?**

Debian 13 ships both. The current public GLib API is 6.0: headers in `jsc/jsc.h`, pkg-config `javascriptcoregtk-6.0`, runtime package `libjavascriptcoregtk-6.0-1` (about 33 MB installed), dev package `libjavascriptcoregtk-6.0-dev`. The 4.1 packages are still on the image.

**Default:** link `javascriptcoregtk-6.0` from the Debian 13 image. 4.1 stays unused. The base image is the version pin. We do not also pin a WebKit git tag, and we do not build that library.

### Bundling and the language surface

**6. How do promises and top-level `await` finish?**

**Default:** wrap the bundle so top-level `await` works, and pump the JavaScriptCore job queue on the worker thread until it is idle or the deadline hits. `fetch` completes on that same thread. No native JSC module loader.

**7. Which non-standard syntax, and do we keep source maps?**

**Default:** strip TypeScript types. No JSX and no experimental decorators in the first cut. Keep the bundler's source maps so a guest stack points at the original file. Agent-authored tools are painful without that.

**8. What counts as fast enough?**

Luke wants it fast. The benchmark repo that would have a Deno baseline was not accessible.

**Default:** no numeric performance budget in the first cut. A one-shot tool should feel like a CLI. Adopt a number from the migration doc when we can read it, and write it down here before optimizing.

**37. Which Rust bundler do we embed?**

The bundler has to be a library inside the supervisor, not a program the guest shells out to. Three candidates:

| Library | As of October 2026 | Embeddable? |
| --- | --- | --- |
| `rolldown` | Crate 1.2.15, published 21 Oct 2026. `Bundler::new` plus async `generate` / `write`. | Yes. This is a real Rust API. The Node binding sits on top of the same crate. `generate` is async, so the bundle step needs a small runtime even if the rest of sugarbun stays synchronous (question 30). |
| `rspack` | The Node package is the supported interface. `rspack_binding_api` says it is not a public Rust API and tells outside projects to use the Node package. | No, not as a crate. Using it means shelling out to the rspack CLI, which pulls Node into the supervisor. That fights a Rust-native bundler. |
| `swc_bundler` | Crate 57.0.0, published 6 Oct 2026. Rust API, CommonJS and ESM, tree shaking. | Yes. Closest to the original "use SWC" note. Narrower npm story than rolldown. |

**Default:** evaluate rolldown first and adopt it if a current-thread `block_on` around `generate` stays isolated to the supervisor. The chosen library has to accept a resolve hook, because that hook is how Node core imports die. Do not depend on `rspack` as a crate. Keep `swc_bundler` as the fallback if rolldown's async API or dependency weight is too much. One bundled classic script either way, plus a source map. The SWC visitor runs after either bundler. No Node CLI in the supervisor.

**38. Who runs install, and where does `node_modules` come from?**

Resolution reads a lockfile. Install is outside the sandbox. The open part is who produces the tree.

**Default:** the caller installs before `sugarbun run`. sugarbun reads the lockfile and bundles from that `node_modules`. It does not run npm, pnpm, or yarn, and it does not fetch. A missing package or a lockfile mismatch is a bundle error. A curated or vendored set is the same shape later: a directory plus a lockfile that AgentFlow lays down. It is not a second resolver.

**39. What is the registry and supply-chain rule?**

The guest has no registry access. The risk is what the host bundled.

**Default:** while sugarbun does not install, the caller's install is the policy. The lockfile is required, and the bundler refuses to resolve a package that is not in it. No git dependencies, no URL dependencies, and no `file:` packages outside the project in the first cut. If sugarbun ever installs, the allowlist is the npm registry only, integrity comes from the lockfile, and a package that fails integrity does not enter the bundle.

**40. Which Node built-ins do we polyfill?**

The resolve hook and the SWC visitor treat a polyfill as the allow. Everything else on the builtin list is an error. JavaScriptCore will not grow `fs`, `net`, `process`, `child_process`, or `require`.

**Default:** polyfill `Buffer`, because packages touch it without doing I/O. Use JavaScriptCore's own `URL`, `URLSearchParams`, `TextEncoder`, and `TextDecoder` when the engine has them, and polyfill only the ones it lacks. Do not polyfill `fs`, `net`, `process`, `child_process`, or `crypto` in the first cut. Web APIs the engine already has are not polyfills. A polyfilled module is resolved by layer 1. A polyfilled global is bound before layer 2 runs, so it is not an unbound reference.

**41. Do we cache bundles?**

The supervisor is the only place that can cache. The worker should not rebuild, and it should not trust a cache the guest can write.

**Default:** cache the emitted script and source map outside the sandbox, keyed by a hash of the lockfile, the entry path, the bundler version, the polyfill set, and the checker policy. `SUGARBUN_CACHE` overrides the directory. A miss bundles. A hit hands the script to the worker. The guest cannot read or write the cache. A cache hit still has to have passed both Node-builtin layers. We do not cache a bundle that failed the check.

**42. Which Node-builtin hits are errors, and which are warnings?**

Layer 1 is an import of a core module. Layer 2 is an unbound global. Guarded checks are the awkward case: `typeof process !== "undefined"` is how isomorphic packages detect Node, and they are fine on JavaScriptCore if the answer is "undefined".

**Default:** layer 1 is always an error, unless that module is polyfilled. Layer 2 bare identifiers and bare property use (`process.env`) are errors. `typeof` guards and optional chaining (`process?.version`) are warnings. Warnings go to stderr and do not fail the bundle. Errors fail it and the worker does not start. One run, one policy. No flag to demote errors to warnings in the first cut.

**43. Is there a per-package allowlist?**

A false positive in a dependency the caller cannot edit will want an escape hatch.

**Default:** no per-package override in the first cut. The polyfill list is the only allow. If a real package cannot be bundled without one, add a host-side override later that names the package and the builtin, and print that the override fired. The guest cannot set it. Do not build the override until a package forces it.

**44. Do we ship `sugarbun check`?**

The two layers are the same work whether or not we then evaluate.

**Default:** yes. `sugarbun check <script>` runs install-free bundling and both layers, prints errors and warnings, and does not start a worker. Exit status is non-zero on error. `sugarbun run` runs the same check and then evaluates. One implementation. `--json` includes the diagnostics in the result document.

### Host API and permissions

**9. What are the flag names?**

The dictation says to document `allow` and `allow-env`, and to show a file read and a domain fetch. Deno's names are `--allow-net`, `--allow-env`, and `--allow-read`.

**Default:** use the Deno names. `allow` in the dictation means `--allow-net`. Accept flags before or after the script so `deno run` muscle memory works. Bare `--allow-net` or bare `--allow-env`, with no list, grants nothing.

**10. How strict is the domain allowlist?**

**Default:** hostnames only, `https` only, no wildcards. Parse the URL, compare the host, and run the same check on every redirect (cap five). Reject loopback, link-local, private ranges, and cloud metadata addresses unless a separate opt-in flag is set. Cap request and response bodies at 1 MiB each. Methods: GET, POST, PUT, PATCH, DELETE. No cookies. The script can set headers itself, including `Authorization`.

**11. Is the CLI a Deno drop-in, or only Deno-shaped?**

`Deno.env` and `Deno.readTextFile` are a different product from "a small subset of functions, like fetch."

**Default:** the CLI shape is the drop-in (`sugarbun run`, the same grant flags). The `Deno` namespace is not implemented. Host functions live on a `sugarbun` global: `env.get`, `readText`, `readBytes`. `fetch` and `console` are the globals that scripts already expect.

**12. How does a result get back to the host?**

The dictation says the run returns the output. A script and a tool export are different calls.

**Default:** `sugarbun run` executes the script and treats stdout as the output. `sugarbun run --call <export> --args '<json>'` calls one function and prints a JSON return value. `--json` is the machine mode (question 22). The last expression is not an implicit return. This is not a REPL.

**13. What can file access do?**

**Default:** read only, through `sugarbun.readText` and `sugarbun.readBytes`. `--allow-read` takes path prefixes. Canonicalize, then reject anything that escapes the prefix, including through symlinks. No write, no delete, no directory listing in the first cut.

### Sandbox and limits

**14. What are the default caps, and what happens when a cgroup is unavailable?**

**Default:** 128 MiB, one CPU, 30 seconds wall clock, overridable with `--memory-mb`, `--cpu`, and `--timeout-s`. On Linux, isolated runs fail closed when no delegated cgroup is available. They do not silently run with only a timer. The env var is `SUGARBUN_CGROUP`, pointing at a cgroup v2 directory the supervisor may create children in.

**15. Is the timeout a second process?**

**Default:** yes. `sugarbun run` forks a worker (same binary, internal `--worker`). The parent sets the cgroup, `setpgid`, and rlimits, then waits. On deadline it sends `SIGKILL` to the process group. The parent does not run guest JavaScript. One binary, two processes. The JSC watchdog stays unused.

**16. What does the macOS CLI enforce, given there are no cgroups?**

**Default:** `setrlimit` for address space and CPU time, plus the process-group kill for wall clock. Document the gap. The macOS CLI is a first-class target anyway. The hard cgroup cap lives on the glibc Linux binary. A microVM is not required for either CLI.

**17. Is host `fetch` the whole network story?**

A domain allowlist inside `fetch` does nothing for a guest that can open a socket some other way.

**Default:** the guest has no socket API. `fetch` is the only network path, and the allowlist is checked there. No seccomp, no network namespace, and no firewall rule in the first cut. A kernel-level network wall is a microVM question, and the microVM comes after both CLIs (question 36).

**18. What environment does the worker inherit?**

**Default:** a cleared environment. The supervisor copies in only the `--allow-env` names. The in-process trusted engine uses the same filter and does not expose the rest of the host environ.

**19. Do we add an OS file sandbox in the first cut?**

Path checks in the host function still leave a bug in our own code as a way out, and the worker process otherwise has the OS user's permissions.

**Default:** path checks only, in the first cut. Landlock on Linux and `sandbox-exec` on macOS are the follow-up once the worker process exists. They fit the worker cleanly, because they do not have to wrap the Python host.

### Process model

**20. Library, CLI, or daemon?**

**Default:** a Rust library and a CLI. The library is the engine. The CLI is the supervisor and the thing users run. No daemon in the first cut. One run, one worker, then exit. A daemon that still has to spawn a worker per script does not buy isolation.

**21. When Python embeds sugarbun, where does the untrusted script run?**

cgroups and `kill(-pgid)` target a process. Applied to an in-process engine, they target the Python host too. A tight loop or a memory bomb in a tool would take down the host.

**Default:** untrusted code always runs in the worker process, including when the caller is Python. `sugarbun.run(...)` spawns the CLI. `sugarbun.Context` is in-process, trusted, and documented as sharing the host's fate. The C ABI has the same rule: in-process means trusted.

**22. What do hosts speak besides argv?**

**Default:** `sugarbun run --json` reads a single JSON request on stdin (entry, permissions, limits, optional `call` and `args`) and writes a single JSON result (`ok`, `value`, `stdout`, `stderr`, `logs`, `error`, timings). Humans use flags. Python and other hosts use `--json`. The exit code is still non-zero on failure.

**23. How many scripts share a process?**

**Default:** one context, one script, one worker process. JavaScriptCore contexts stay on one thread. Concurrency is more processes, which is what the cgroup and the kill already assume.

### Language bindings

**24. Python via PyO3 and maturin, and does the default wheel include in-process eval?**

Linux wheel shape is decided: manylinux, CLI included, `libjavascriptcoregtk` not vendored, runtime dependency documented. macOS wheels link the system framework. The sdist does not build WebKit.

**Default:** yes, PyO3 and maturin, under `bindings/python`. `sugarbun.run(...)` calls the CLI shipped in the wheel. In-process `Context` stays a build feature, off in the default wheel, because it would link JavaScriptCore into CPython. If the CLI is missing, `run()` fails with an error that says so.

**25. A stable C ABI via cbindgen?**

**Default:** yes. `sugarbun-ffi` exports a small C API: create a trusted engine, set permissions, eval a string, read a result buffer, free, last error. Integer error codes, caller-owned buffers, a version field on every struct. cbindgen writes the header. The ABI is unstable until 1.0 and carries its version so we can see a mismatch. This ABI is the trusted embed. Sandboxed callers still spawn the CLI.

**26. Node-API bindings?**

**Default:** no in the first cut. Revisit only if a real Node host shows up, and start that host on the CLI before writing `napi` code.

**27. Which language is second after Python?**

**Default:** none named yet. The next consumer uses the C ABI or the CLI, so we find out whether that surface is enough. No Ruby, Go, or C# binding of our own in the first cut.

**28. What values cross the language boundary?**

**Default:** JSON values only: null, bool, number, string, array, object. Functions, bigints, and host objects stay inside the guest. The same rule for the Rust return type in `--call` mode, the C ABI, and Python. Inside the guest, full ECMAScript values exist.

**29. Does in-process Python eval hold the GIL?**

**Default:** release the GIL for the duration of a trusted `eval`. JavaScriptCore is not re-entrant on that context. Isolated `run()` does not hold the GIL while the worker is alive, because it is waiting on a subprocess.

### Async

**30. Does the engine use Tokio?**

**Default:** no. The public Rust API is synchronous: one `run` call returns a result. Host HTTP uses a blocking client on the worker thread, with the run timeout as its deadline. A small job pump settles `fetch` promises. Tokio inside a library that may be loaded into a Python process fights asyncio, and the first cut does not need a runtime. `ureq` is the HTTP client to start from, so we do not pull a runtime in through `reqwest`.

**31. How does a caller cancel a run?**

**Default:** kill the worker process group. From Python, closing the handle or calling cancel does that. No cooperative cancellation signal into JavaScript in the first cut. In-process trusted eval has no kill switch that spares the host. Document that, and keep untrusted work on the worker.

### Platforms and packaging

**32. Does the first cut include Intel macOS and arm64 Linux?**

The ship order is decided: Apple Silicon macOS CLI, then `x86_64-unknown-linux-gnu` dynamically linked to `libjavascriptcoregtk`, then a microVM guest with that package installed. No musl. No Windows. No WebKit build.

**Default:** Intel macOS (`x86_64-apple-darwin`) joins the first cut if the system-framework link is the same work. `aarch64-unknown-linux-gnu` waits until a microVM or a host actually needs it. The x86_64 glibc CLI is the Linux binary.

**33. Rust edition and minimum toolchain?**

**Default:** edition 2024, and the stable toolchain current when implementation starts, pinned with `rust-toolchain.toml` at that moment.

**34. Names.**

**Default:** the binary is `sugarbun`, the Rust library crate is `sugarbun`, the Python module is `sugarbun`, the FFI crate is `sugarbun-ffi`, and the sys crate is `sugarbun-sys`.

**35. What license does sugarbun itself use?**

Dynamic linking is the settled part. `libjavascriptcoregtk` and GLib stay on the system as LGPL (and BSD) shared libraries. sugarbun does not statically incorporate them, so there is no static-link relicensing step and no need to ship object files for those libraries.

**Default:** leave sugarbun's own license unset. No `LICENSE` file until Luke picks one. Note the distro library's license next to the base-image pin, as a runtime dependency, not as code we vendor.

**36. What is the microVM guest image, once the CLIs exist?**

The order is settled. macOS CLI, then the glibc Linux CLI, then a microVM. The guest runs that glibc binary and has `libjavascriptcoregtk` installed. sugarbun does not grow a VMM. There is no static binary to use as a scratch init.

**Default:** the guest image is the same base as the pin (Debian 13) with the runtime package installed, plus the `sugarbun` binary. gVisor, if we want it, runs that same binary in an image that has the library. No VMM code in this repo. The CLI work does not wait on this. The microVM adds a kernel boundary, not a new JavaScript API.

## Docs

- [docs/architecture.md](docs/architecture.md) — Rust core, FFI, crate boundaries, bindings, startup sequence.
- [docs/security.md](docs/security.md) — threat model, grants, cgroups, and why an in-process embed is trusted only.
