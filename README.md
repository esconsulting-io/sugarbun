# sugarbun

sugarbun is a secure JavaScript executor. JavaScriptCore runs the code. You hand it one TypeScript or JavaScript module, on macOS or Linux, and it runs that module and returns the output.

It exists to run external code, written by a person or by an agent, fast and locked down. Use the binary on its own. The first binary is a macOS CLI. The Linux binary defaults to musl. A microVM such as Firecracker or gVisor can come after those two exist, with the musl binary as the guest. sugarbun does not implement the microVM.

The first host this is being planned for is AgentFlow. People and agents write tools in TypeScript or JavaScript, and those tools have to run in a sandbox. sugarbun is that sandbox executor, and it is also something you can call yourself.

The CLI is shaped as a drop-in replacement for `deno run`. Bun is the inspiration for a small, fast executor. Deno is the inspiration for the security model, and we are moving off Deno, so this is the part worth keeping: no network unless you allow it, no environment variables unless you allow them, no filesystem unless you allow it, and hard caps on memory, CPU, and runtime.

On macOS the CLI uses the system JavaScriptCore framework. On Linux the default binary is musl and carries its own JavaScriptCore, spoken to through the GLib API. The legacy JavaScriptCore C headers are not the Linux plan. WebKitGTK stopped installing them in 2023, and the public surface that remains is GLib (`jsc/jsc.h`).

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
- Bundle the module with SWC, then evaluate one script in JavaScriptCore.
- Ship a Rust core. On Linux it binds the JavaScriptCore GLib API. On macOS it binds the system framework.
- Ship a macOS CLI first, then a musl Linux CLI as the default Linux build.
- Expose that core to Python, and make a path for other languages.
- Feel like `deno run` on the command line: `sugarbun run script.ts` plus permission flags.
- After the macOS CLI and the musl binary exist, be able to drop that musl binary into a microVM. Firecracker and gVisor are later, and they are not part of the first cut.

## Non-goals

- A general JavaScript toolchain. No npm, no test runner, no bundler-as-a-product.
- Node compatibility. No `node_modules`, no bare imports, no Node standard library.
- Writing a VMM. A microVM guest is a later milestone that runs the musl binary. sugarbun does not implement Firecracker or gVisor.
- Windows. Luke scoped this to macOS and Linux.
- A glibc build that dynamically links the distro `libjavascriptcoregtk`. musl is the Linux default, and that `.so` is a glibc library.
- A daemon that keeps a JavaScript runtime warm across untrusted callers. See the process-model questions.
- Calling JavaScriptCore's watchdog timer. That timer is private SPI, so timeouts live outside the engine.

## Architecture overview

Two processes do the untrusted run. A supervisor starts a worker, applies the limits, and kills the worker's process group if time runs out. The worker bundles the module with SWC and evaluates it in JavaScriptCore. The same binary plays both roles.

```
sugarbun run script.ts --allow-net=api.example.com
        |
        v
  supervisor (parent)
    cgroup / rlimit, timer, process-group kill
        |
        v
  worker (child, own process group)
    SWC bundle -> one script
    JavaScriptCore eval
    host fetch, host env, host file reads
        |
        v
  stdout / exit code back to the caller
```

Python and any other host call that supervisor for untrusted code. Loading JavaScriptCore into the host process is a separate, trusted path. cgroups and process-group kill cannot be applied to a library that lives inside a Python process without also applying them to Python. That split is a **proposal**, and it is the main sandbox question in this plan. [Architecture](docs/architecture.md) has the crate layout. [Security](docs/security.md) has the threat model and the embed rules.

## Order of work

1. **macOS CLI.** System JavaScriptCore. This is the first binary.
2. **musl Linux CLI.** The default Linux artifact. It links a JavaScriptCore we build, through the GLib API, and it does not need a distro WebKit package.
3. **MicroVM, after those.** The musl binary is what you put in Firecracker or gVisor. Not before the CLI exists, and not a VMM we write.

## Targets

| Target | Engine | When |
| --- | --- | --- |
| macOS CLI | System `JavaScriptCore.framework`, C API | First |
| `x86_64-unknown-linux-musl` | JSC built with the GLib API, static | Default Linux build |
| MicroVM guest | The same musl binary | After the two CLIs |

## Components

| Piece | Role |
| --- | --- |
| `sugarbun-sys` | FFI. GLib API on Linux, system framework C API on macOS. Unsafe stays here. |
| `sugarbun` | The engine library. Permissions, SWC bundling, host `fetch`, evaluation, structured result. |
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

No Node binding directory in the first cut. The WebKit tree is not committed. The musl build fetches a pinned tarball.

## Language bindings

Three ways out of the Rust core. They do not all have the same security properties.

1. **CLI.** Any language can spawn `sugarbun run`. This is the sandboxed API. Permissions, memory, CPU, and the timeout are the supervisor's job.
2. **Python.** PyO3 and maturin. **Proposal:** `sugarbun.run(...)` spawns the CLI and is the default. An in-process `Context` exists for trusted code and is documented as sharing the caller's process.
3. **C ABI.** cbindgen emits a versioned header so other languages can embed the engine without writing Rust. **Proposal:** that ABI is the trusted in-process API. It is not a second sandbox. A language that needs the sandbox spawns the CLI, the same way Python does.

**Proposal.** No Node-API (`napi`) binding in the first cut. The guest is JavaScript. The hosts we are aiming at are Python and, after that, anything that can call a C ABI or a subprocess. A Node host that appears later can spawn the CLI.

Details and sketches: [docs/architecture.md](docs/architecture.md).

## Prerequisites

On macOS, run the CLI. The system JavaScriptCore framework is already there. Building it uses the framework headers from the SDK.

On Linux, the default binary is a static musl build. Running it does not mean installing `libjavascriptcoregtk` from apt or yum. That package is glibc, and the legacy C headers it used to ship are not the API we bind.

**Proposal.** The musl build compiles upstream WebKit as JSCOnly with `ENABLE_JSC_GLIB_API` (that switch landed in August 2025) and statically links JavaScriptCore, GLib, and ICU into the CLI. The WebKit version is pinned. The tree is downloaded at build time, not committed.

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

Before evaluation, SWC compiles the entry module and the modules it imports, and bundles them into one script. A project laid out with normal ES module imports should work. JavaScriptCore then runs that single script and the host returns the output.

**Proposal.** "Normal ES module imports" in the first cut means relative imports from the entry file, TypeScript or JavaScript. Bare specifiers and `node_modules` are out, on purpose. This is not Node.js.

**Proposal.** The bundled script is a classic script, not a native JavaScriptCore module graph. We would have to write the module loader ourselves, and the bundle exists so we don't. Top-level `await` is handled by wrapping the bundle in an async function and pumping the job queue on the worker thread until it is idle. `fetch` needs that, or promises never settle.

The language surface is whatever JavaScriptCore that binary linked. On macOS that follows the OS. On Linux it follows the pinned build. They can differ by a version, and we test both. sugarbun does not add Node globals.

**Proposal** for the host globals in the first cut:

| Global | Present |
| --- | --- |
| ECMAScript built-ins | Yes, whatever that JavaScriptCore build has |
| `console.log`, `console.error` | Yes |
| `fetch` | Yes, and it throws unless the domain was allowed |
| `sugarbun.env.get(name)` | Yes, and it only sees allowed names |
| `sugarbun.readText(path)`, `sugarbun.readBytes(path)` | Yes, and only under an allowed prefix |
| `setTimeout`, `setInterval` | No |
| `Deno.*`, `process`, `require`, `fs`, `net` | No |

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

- Linux (the musl binary): cgroup v2 `memory.max` and `cpu.max` on the worker, then `SIGKILL` to the worker's process group when time runs out. cgroups are a kernel feature, so musl versus glibc does not change them.
- macOS CLI: `setrlimit` plus the same process-group kill. macOS has no cgroups, so the cap is coarser. The macOS CLI is still a real target, not a toy.
- Both: the JavaScriptCore watchdog stays unused. Private SPI.
- MicroVM: later. It wraps the musl binary. It is not required for the caps above.

If the worker is inside the Python process, none of those OS controls are safe to apply. [Security](docs/security.md) is the long version, including what is left unprotected on purpose.

## Open questions

Grouped so they can be answered in a pass. The default under each one is the recommendation, not a decision. The migration notes at `kindofluke/Js-deno-benchmark` (`results/MIGRATION.md`) were not readable from here (the repo returns 404), so nothing in this list was taken from that benchmark.

### JavaScriptCore and FFI

**1. Do we own the FFI, or take a bindings crate?**

Linux binds the GLib API (`jsc_context_evaluate` and the rest of `jsc/jsc.h`). macOS binds the system framework's C API. `javascriptcore-rs` 2.0.0 wraps the GLib API, and it also pulls glib-rs and expects a distro pkg-config library. That fights a static musl build, and it would drag GLib onto the Mac. `rusty_jsc` 0.1.0 wraps `<JavaScriptCore/JavaScript.h>`, which is the header WebKitGTK stopped installing.

**Default:** own `sugarbun-sys`, with two backends behind one Rust trait. Linux: a bindgen allowlist of `jsc/jsc.h` from the pinned JSC we build. macOS: a bindgen allowlist of the SDK's `JavaScriptCore/JavaScript.h`. Neither third-party crate is a dependency. They stay useful as maps of the two APIs.

**2. Is the legacy C API gone on both platforms?**

On Linux, yes for planning purposes. WebKitGTK stopped installing the legacy JavaScriptCore headers in February 2023 (WebKit pull 10056). The comment on that change calls the C API not public. The GLib headers are what a supported build installs. Since August 2025, a JSCOnly build can enable that same GLib API with `ENABLE_JSC_GLIB_API`, without building GTK. The symbols for the old C API can still sit inside the library. We do not bind them.

Apple's framework is a different story. Its public API is still the C API. A Mac does not ship the GLib JavaScriptCore API. Forcing GLib onto the macOS CLI would mean shipping our own JSC and GLib and ignoring the framework that is already there.

**Default:** the musl binary uses only the GLib API. The macOS CLI uses only the system framework C API. One engine API in Rust, two FFI backends. We do not look for `JSEvaluateScript` on Linux, and we do not ship GLib on macOS.

**3. Where does the musl binary get JavaScriptCore?**

musl cannot dynamically link the distro `libjavascriptcoregtk`. That shared library is glibc. The earlier lean toward the system package, about 33 MB installed, does not survive "musl is the default."

**Default:** build upstream WebKit as JSCOnly with `ENABLE_JSC_GLIB_API=ON`. Pin the version. Statically link JavaScriptCore, GLib, and ICU into the musl CLI, so the runtime dependency list is empty. Fetch a tarball at build time. Do not commit the WebKit tree, and do not fork it unless a musl build forces a patch. If a patch is required, keep it as a short in-tree series against that pin. No glibc build and no distro `.so` in the first cut. macOS keeps floating with the OS framework, so the two binaries can be on different engine versions. Test both.

**4. Where do the generated bindings live?**

**Default:** checked into `sugarbun-sys`, one file per backend. A macOS CLI build then does not need the WebKit tarball, and a normal Rust compile does not need libclang. Regenerating them is a maintainer step when the pin or the allowlist changes.

### Bundling and the language surface

**5. Is SWC in-process, and how far does resolution go?**

**Default:** `swc_core` inside the engine library. Relative TypeScript and JavaScript imports from the entry file. No bare specifiers, no `node_modules`, no npm. One bundled script handed to JavaScriptCore.

**6. How do promises and top-level `await` finish?**

**Default:** wrap the bundle so top-level `await` works, and pump the JavaScriptCore job queue on the worker thread until it is idle or the deadline hits. `fetch` completes on that same thread. No native JSC module loader.

**7. Which non-standard syntax, and do we keep source maps?**

**Default:** strip TypeScript types. No JSX and no experimental decorators in the first cut. Keep SWC source maps so a guest stack points at the original file. Agent-authored tools are painful without that.

**8. What counts as fast enough?**

Luke wants it fast. The benchmark repo that would have a Deno baseline was not accessible.

**Default:** no numeric performance budget in the first cut. A one-shot tool should feel like a CLI. Adopt a number from the migration doc when we can read it, and write it down here before optimizing.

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

**Default:** `setrlimit` for address space and CPU time, plus the process-group kill for wall clock. Document the gap. The macOS CLI is a first-class target anyway. The hard cgroup cap lives on the musl Linux binary. A microVM is not required to make either CLI real, and it is not part of this milestone.

**17. Is host `fetch` the whole network story?**

A domain allowlist inside `fetch` does nothing for a guest that can open a socket some other way.

**Default:** the guest has no socket API. `fetch` is the only network path, and the allowlist is checked there. No seccomp, no network namespace, and no firewall rule in the first cut. A kernel-level network wall is a microVM question, and the microVM comes after the macOS CLI and the musl binary (question 36).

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

**24. Python via PyO3 and maturin, and what does the wheel contain?**

**Default:** yes, PyO3 and maturin, under `bindings/python`. The wheel includes a prebuilt `sugarbun` CLI and calls that binary for `run()`. Linux wheels carry the static musl CLI, which runs on musl and on glibc hosts and does not need `libjavascriptcoregtk`. macOS wheels carry a CLI linked to the system framework. The wheel does not link JavaScriptCore into CPython for the default API. In-process `Context` is a build feature that does. The sdist does not compile WebKit. Building JSC is the sugarbun release build. If the CLI is missing, `run()` fails with an error that says so.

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

**32. Which binaries do we actually ship, and in what order?**

The macOS CLI and a musl Linux CLI are the targets. musl is the default Linux build. A microVM is possible after both exist, because a static musl binary does not need a glibc rootfs full of WebKit.

**Default:** ship in this order. First, a macOS CLI on Apple Silicon (`aarch64-apple-darwin`), linked to the system framework. Intel macOS joins if the same framework link is cheap. Second, `x86_64-unknown-linux-musl`, fully static, as the default Linux artifact. Add `aarch64-unknown-linux-musl` before any microVM image, not before the macOS CLI. No Windows build. No glibc build in the first cut. A fully static musl binary is also what a glibc server runs, so we do not need a second Linux libc to be useful there.

**33. Rust edition and minimum toolchain?**

**Default:** edition 2024, and the stable toolchain current when implementation starts, pinned with `rust-toolchain.toml` at that moment.

**34. Names.**

**Default:** the binary is `sugarbun`, the Rust library crate is `sugarbun`, the Python module is `sugarbun`, the FFI crate is `sugarbun-ffi`, and the sys crate is `sugarbun-sys`.

**35. License?**

The dictation does not name one. A static link of JavaScriptCore and GLib also means their licenses (BSD and LGPL, among others) apply to the musl binary. That is a reason to pick early, and a reason not to guess here.

**Default:** leave sugarbun's license unset. No `LICENSE` file until Luke picks one. When the pin happens, record the WebKit and GLib license obligations next to the version pin.

**36. What is the microVM milestone, once the CLIs exist?**

The original note still stands: the executor should be able to live in Firecracker or gVisor. This round puts that after the macOS CLI and the musl default. sugarbun does not grow a VMM.

**Default:** milestone 3 is a documented guest that runs the static musl binary. A small root with that binary as init is enough for Firecracker. gVisor, if we want it, is the same binary inside a different outer wall. No VMM code in this repo. The CLI work does not wait on this. Caps, `fetch`, and the permission flags already exist on the bare binary. The microVM adds a kernel boundary, not a new JavaScript API.

## Docs

- [docs/architecture.md](docs/architecture.md) — Rust core, FFI, crate boundaries, bindings, startup sequence.
- [docs/security.md](docs/security.md) — threat model, grants, cgroups, and why an in-process embed is trusted only.
