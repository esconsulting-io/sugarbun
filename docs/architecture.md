# Architecture

Planning notes for the sugarbun Rust core. The short introduction is the [README](../README.md). The planned commands are in [getting-started](getting-started.md). Settled calls and the open questions live in [decisions](decisions.md). The threat model is in [security](security.md). This file does not keep a second copy of the question list.

## What is decided

- The implementation language is Rust. The engine is not written as a C program.
- Rust calls JavaScriptCore through FFI. Linux uses the GLib API (`jsc/jsc.h`). macOS uses the system framework's C API. The legacy C headers are not the Linux API. WebKitGTK stopped installing them in 2023.
- The first binary is a macOS CLI. The Linux binary is glibc and dynamically links the distro `libjavascriptcoregtk`. No musl build, no WebKit source build, no static GLib or ICU.
- A microVM guest comes after those two CLIs. The image installs `libjavascriptcoregtk`. sugarbun does not implement the VMM.
- `sugarbun-sys` is ours. Hand-trimmed, checked-in bindings for both backends. JavaScriptCore moves slowly enough that those files are not regenerated on every build.
- `sugarbun run <file>` runs a source entry or a `.sugar` artifact. The extension decides. A source run bundles on the fly (from the installed `node_modules`, confined to the project root, both Node checks) and then evaluates. sugarbun never runs npm. A `.sugar` run does not re-bundle. Grants and limits apply to the worker either way.
- Guest `fetch` is a message to the parent over an inherited pipe or socketpair. The worker does not do HTTP and does not link an HTTP client. The parent enforces the allowlist, redirects, private and metadata addresses, body caps, and the deadline, then performs the request. The worker has no need for network access. A later seccomp filter or an empty network namespace is enabled by that, and neither is decided.
- The `.sugar` file is JSON format 1: `format`, `sugarbun`, `engine_target`, `code`, `source_map`. `bundle` may return a SHA-256 of those bytes. `run` does not check it. An unknown `format` is refused.
- Hash locking, storage, submitter auth, signing, and trust between two machines belong to the host. sugarbun does not do them.
- JavaScriptCore has no Node built-ins. A package that needs one fails while bundling, unless an npm package of that name is installed (sugarbun polyfills nothing). A `.sugar` run still applies the SWC pass to the `code` field before the worker starts.
- The guest default is no network, no environment, no filesystem, with explicit grants, plus memory, CPU, and runtime caps.
- Python has to be able to call the API. Other languages follow from a C ABI and from the CLI.
- Deno compatibility is the CLI shape only: `sugarbun run` and `--allow-*`. There is no `Deno` namespace. Granted environment names are read with `sugarbun.env.get`.
- A tool's default export is a function. Its return value is JSON on stdout. `console.log` and `console.error` go to stderr.
- sugarbun installs nothing. The developer installs dependencies, and sugarbun bundles from the `node_modules` at the project root. A lockfile, when present, may only list `https` registry tarballs with an `integrity` hash. No URL imports, no `jsr:`, no `npm:` specifiers, no curated set. sugarbun has no registry allowlist.
- sugarbun itself is MIT, copyright 2026 esconsulting-io. `libjavascriptcoregtk` (LGPL-2.1 and BSD) and GLib (LGPL-2.1) stay dynamic shared libraries. This repo does not vendor them. macOS uses the system framework, which this repo does not distribute.
- The guest gets WebCrypto: `crypto.subtle`, `crypto.getRandomValues`, `crypto.randomUUID`. Node's `crypto` module is still rejected. A bare JavaScriptCore context does not provide the API. WebCore is where WebKit implements it, and we do not link WebCore.
- This plan has no performance numbers. Benchmarks come from sugarbun itself, once it runs: cold start, a `.ts` run against a `.sugar` run, per-run process and cgroup overhead, `fetch`, and memory, each compared with Deno.

## Run

```
sugarbun run <file>
  .ts .js .mjs .cjs          .sugar
  lockfile check             parse JSON
  resolve hook + SWC pass    refuse an unknown format
  one script                 SWC pass on code
        \                    /
         fork the worker
         worker: evaluate, no HTTP client
         parent: fetch frames, allowlist, HTTP
         same grants, same caps
```

Untrusted evaluation uses two processes for either file. The parent applies the cgroup or the rlimits and kills the process group on the deadline. The parent does not create a JavaScriptCore context. When the path is source, the parent runs the confined bundler first, then forks. When the path is a `.sugar` file, the parent parses it and skips the bundle. The worker only evaluates. Guest `fetch` writes a request on a channel inherited from the parent. The parent does the HTTP. A bug in the guest takes the worker down. The parent reports the exit.

Bundling is not inside the guest. It needs the source tree. That is the opposite of the worker. `sugarbun bundle` is that prepare step with no worker afterwards. After the fork, the network stays with the parent. The worker does not keep a way to open a connection.

There is no in-process evaluation. `eval`, Python's `Context`, and C `sugarbun_eval` go through the same supervisor and worker as `run`. [Security](security.md) explains why the OS limits cannot move in-process with a Python host.

There is no daemon in this layout. A warm process that evaluated each tool in-process would share the fate of every tool. A daemon that spawned a worker per tool would be the CLI with extra steps. What does exist is a warm worker: one worker process kept for one bundle, with a fresh global context per call, which a host pools however it likes (below).

## Toolkits and warm workers

A toolkit is one module whose exported functions are tools, in AgentFlow's JSDoc format. Luke's decisions of 2026-10-27 are in [decisions](decisions.md#toolkits-and-warm-workers).

```
sugarbun inspect tools.ts [--module=NAME]     oxc parse, nothing runs
  -> {"tools": [{export_name, name, description, args_schema, param_names,
                 jsdoc_tags: [{name, text}], line}...],
      "diagnostics": [{severity, message, line, column}...]}
     code facts only: tags such as @allowNet come back raw

sugarbun bundle tools.ts --toolkit [--module=NAME=FILE] -o tools.sugar   (or: bundle - --toolkit < source)
  inspect first, errors fail the bundle
  resolve hook: only ./ ../ and the --module names; a --module import loads its source
  wrap: the script returns every named export, not just default
  .sugar gains "toolkit": {"tools": [...]}, which describes and grants nothing

sugarbun run tools.sugar --export get_forecast --allow-net=api.open-meteo.com --args '{...}'
  parent: named args -> positional, by param_names; grants = the flags, nothing else
  worker: prelude calls mod[export](...args)

sugarbun serve        one warm worker
  parent                               worker (same leaf or watchdog, group, empty env, fd 3)
  Init {mode: warm}             ->
  Load {hash} + code            ->     bind to hash (refuse any other); load-time grants stay in the parent
                                <-     Loaded
  Call {export, args, grants}   ->     new JSC context, prelude, bundle, call
  fetch frames, this call's grants <->
  HostCall {id, name} + payload <-     sugarbun.hostCall(name, payload)
    embedder's handler answers
  HostResult {id, ok} + answer  ->     the guest's promise settles
                                <-     Result {status} + value + captured stderr
  deadline passed / crash / OOM:  SIGKILL the group, reap, worker gone
```

The pieces live in `crates/sugarbun/src/toolkit/` (the inspector, argument mapping, the net-grant intersection), `warm.rs` (`WarmWorker`: spawn, load, call, close), `worker/mod.rs` (the warm loop and `evaluate`, shared with one-shot runs), and `supervisor.rs` (`worker_command` and `FetchServer`, shared by both). `sugarbun serve` is a thin JSON-lines front end over `WarmWorker` (a stdin thread answers `host_result` lines while a call runs); the Python `Worker` drives it, and the C ABI wraps `WarmWorker` directly. The call loop waits on one channel that carries both the worker's frames and the host handler's answers, so one deadline covers fetches and host calls alike. A warm worker is spawned from a thread that waits for it to exit, because `PR_SET_PDEATHSIG` fires when the forking thread exits.

A host such as AgentFlow may store the `.sugar` file, hash it, and decide who may submit it. sugarbun returns a content hash from `bundle` and then runs the path it was given. It does not lock or compare that hash. The integration note is in [decisions](decisions.md).

## Proposal: crates

```
crates/sugarbun-sys     FFI only. Unsafe lives here.
crates/sugarbun         Safe Rust engine. No CLI parsing. Toolkit inspection, warm workers.
crates/sugarbun-cli     Binary. Supervisor, worker, flags. stdout is the JSON return value.
crates/sugarbun-ffi     C ABI over the engine. cbindgen header.
bindings/python         PyO3 + maturin over the CLI: run, eval, bundle, inspect, Worker, and asyncio forms.
```

Dependency direction:

```
sugarbun-cli  -->  sugarbun  -->  sugarbun-sys
sugarbun-ffi  -->  sugarbun
bindings/python  -->  sugarbun-cli (ships the binary)
```

`sugarbun-ffi` and the Python binding are wrappers. They do not reimplement bundling, permissions, or `fetch`.

### `sugarbun-sys`

The allowlist is the small set the engine actually calls: create a context, evaluate, convert values, set a property, install a host function, throw and catch an exception, pump jobs. Bindgen generates it, we trim it, and the result is checked in. Two backends, one Rust trait in front. The engine crate never mentions which FFI it is on.

| Target | FFI | Link |
| --- | --- | --- |
| macOS CLI | System C API, `JavaScriptCore/JavaScript.h` | `JavaScriptCore.framework` from the SDK |
| glibc Linux | GLib API, `jsc/jsc.h` (`jsc_context_evaluate` and friends) | Dynamic link of the distro `libjavascriptcoregtk`, pinned by a base image such as Debian 13 |

The Linux backend does not call `JSEvaluateScript`. That C API is what WebKitGTK treats as non-public. The macOS backend does not link GLib. Apple's framework does not ship that API.

The bindings are hand-trimmed and checked in. `javascriptcore-rs` and `rusty_jsc` are not dependencies. A normal build does not need libclang. The Linux link still needs the shared library from the image. We do not compile WebKit.

### `sugarbun`

The safe API is synchronous. Sketch:

```rust
pub struct Grants {
    pub net_hosts: Vec<String>,
    pub env_names: Vec<String>,
    pub read_prefixes: Vec<PathBuf>,
    pub write_prefixes: Vec<PathBuf>,
}

pub struct Limits {
    pub memory_mb: u64,
    pub cpus: u32,
    pub timeout: Duration,
    pub max_body_mb: u64, // each fetch request and response body
}

pub struct RunOutput {
    pub value_json: String,
    pub stderr: Vec<u8>,
}
```

`bundle` prepares a `.sugar` artifact and does not sandbox anything. `run` is the execute entry. It takes a path. The extension picks source or artifact, and the worker is what adds the cgroup and the kill. The same grants and limits apply in both cases.

```rust
pub struct BundleArtifact {
    pub format: u32,
    pub sugarbun_version: String,
    pub engine_target: String,
    pub hash: String,
    pub code: String,
    pub source_map: Option<String>,
}

pub fn bundle(entry: &Path) -> Result<BundleArtifact>;
pub fn run(
    path: &Path,
    grants: &Grants,
    limits: &Limits,
    args_json: Option<&str>,
) -> Result<RunOutput>;
```

`run` looks at the extension. `.ts`, `.js`, `.mjs`, and `.cjs` bundle on the fly and then evaluate. `.sugar` parses the artifact and evaluates `code`. Anything else is an error. There is no content sniff. `hash` on the artifact is SHA-256 of the canonical JSON, returned for the caller. `run` does not read it.

Preparing a source file:

1. Check the lockfile (https registry tarballs with integrity only) and that `node_modules` exists when `package.json` declares dependencies. Run no package manager.
2. Bundle from `node_modules` to one script and a source map. The resolve hook rejects Node core imports.
3. Run the SWC visitor. Errors produce no script and, for `bundle`, no file.
4. Return the artifact and the metadata: hash, sugarbun version, engine target, source map. `bundle` stops here. `run` continues into the worker with that script.

Running a `.sugar` file:

1. Parse the JSON. Refuse a `format` this sugarbun does not know.
2. Run the SWC visitor on `code`. Reject on error. Do not re-bundle, do not install, and do not compare a hash.
3. Continue into the same worker as a source run.

Worker, either way:

1. Create one JavaScriptCore context on the worker thread. The context type is not `Send`.
2. Install `console` (wired to stderr), `fetch`, `crypto`, and the `sugarbun` global. `sugarbun.env.get` sees only `--allow-env` names. `crypto` is the Web Crypto global, not Node's module. `fetch` on this global only writes a request to the parent and waits for a response frame. It does not connect.
3. Evaluate. If the script needs top-level `await`, evaluate an async wrapper and pump jobs until idle.
4. Call the default export with the JSON argument, if one was passed. Serialize the return value as JSON. That string is stdout. A value that is not JSON is an error.
5. Turn a guest exception into `Err`. Stdout stays empty on that failure. The parent abort is only for the timeout and for a hard limit.

`fetch` in the worker is a host function that serializes the request. The parent performs the HTTP. JavaScriptCore does not get a TCP API, and the worker does not link an HTTP client. The parent's client is question 52. The worker stays off Tokio either way.

`crypto` is a host object on the same global, and unlike `fetch` it stays in the worker. `getRandomValues` and `randomUUID` are synchronous. `subtle` returns promises and shares the job pump. The bytes come from the OS CSPRNG. The leading proposal is RustCrypto plus `getrandom` (question 50), the same code on both backends. `require("crypto")` and `node:crypto` never resolve to this object.

### `sugarbun-cli`

Human path:

```bash
sugarbun bundle <entry> -o tool.sugar
sugarbun run <file> [--allow-net=HOST]... [--allow-env=NAME]... [--allow-read=PATH]... [--args JSON]
sugarbun eval <code>   # one-off expression, not a file and not a .sugar
```

`<file>` is a source entry or a `.sugar` artifact. stdout is the JSON return value. stderr is logs and errors. The grants and the caps do not depend on which kind of file it was.

Internal path: the parent re-execs the same binary as the worker. `--worker` is not a public flag.

Startup sequence for `run`:

1. Parse flags. Reject bare `--allow-net` and bare `--allow-env`. Dispatch on the extension.
2. Source: lockfile check, confined bundle, both Node checks. Stop on failure. Do not fork.
3. `.sugar`: parse, refuse an unknown format, run the SWC pass on `code`. Do not install. Do not compare a hash.
4. Create the supervisor channel. **Proposal:** a socketpair. One end will belong to the parent. The other is inherited across the fork and is not stdout or stderr.
5. Fork. The child and the parent both call `setpgid`, so the worker is in its own process group before either side proceeds. The child applies rlimits, then execs the same binary as `--worker` with a cleared environment, the inherited channel, and the script.
6. The parent, on Linux, puts that pid into a new cgroup under `SUGARBUN_CGROUP` and sets `memory.max` and `cpu.max`. If that cgroup cannot be created, the parent kills the child and exits with an error. With no `SUGARBUN_CGROUP` at all, the parent watches the worker's memory instead and sets `RLIMIT_CPU` on one-shot runs (`sugarbun info` says which).
7. The parent waits with the timeout and, at the same time, reads `fetch` frames. For each one it enforces the allowlist, redirects, address checks, and body caps, then performs the HTTP and writes the response. The framing is question 51. The HTTP client is question 52.
8. On expiry the parent sends `SIGKILL` to the process group, closes the channel, and aborts every request still in flight. It then waits.
9. The parent returns the child's stdout, which is the JSON return value, and the exit status. stderr is passed through as logs. A partial stdout from a killed child is a failure, not a result.

One worker, one script. Parallel tools are parallel processes.

### `sugarbun-ffi`

A C header for `bundle`, `run`, and `eval`. The real header is `crates/sugarbun-ffi/include/sugarbun.h` (ABI version 6). Original sketch:

```c
typedef struct sugarbun_engine sugarbun_engine;

typedef struct sugarbun_config {
    uint32_t version;
    const char *const *net_hosts;
    size_t net_host_count;
    const char *const *env_names;
    size_t env_name_count;
    const char *const *read_prefixes;
    size_t read_prefix_count;
} sugarbun_config;

sugarbun_engine *sugarbun_engine_new(const sugarbun_config *config);
void sugarbun_engine_free(sugarbun_engine *engine);

typedef struct sugarbun_artifact sugarbun_artifact;

/* Returns 0 on success. Guest failures are errors, not process aborts. */
int sugarbun_bundle(const char *entry_path, sugarbun_artifact **out);
int sugarbun_run(const char *path,
                 const sugarbun_config *grants,
                 char **json_out, char **error_out);
int sugarbun_eval(sugarbun_engine *engine, const char *source,
                  char **json_out, char **error_out);
void sugarbun_artifact_free(sugarbun_artifact *artifact);
void sugarbun_string_free(char *s);
```

`sugarbun_bundle` runs the lockfile check, the confined bundler, and both Node checks. It does not fork a sandbox. `sugarbun_run` takes a path. A source path bundles in the caller, then forks. A `.sugar` path skips the bundle and forks. The cgroup or the rlimits land on the worker, not on the caller, for either file. The artifact struct carries the format version, sugarbun version, engine target, hash, code, and source map. The hash is informational. `sugarbun_eval` evaluates raw source in a sandboxed worker under the engine's grants and limits. It does not take a path.

cbindgen generates the header from the Rust types so the two cannot drift quietly. `version` starts at 0. `sugarbun_config` is grants only. It does not carry a cgroup, because `sugarbun_eval` runs in the caller. Limits for `sugarbun_run` are a separate argument in the real header, applied to the worker.

### Python

`bindings/python` is a maturin project. Three calls:

| Function | What it does |
| --- | --- |
| `sugarbun.bundle(entry)` | Lockfile check, confined bundle, both checks. Returns the artifact, including a convenience hash. Runs no package manager. |
| `sugarbun.run(path, ...)` | Source or `.sugar`. Spawns the CLI. Full sandbox either way. |
| `sugarbun.Context.eval(...)` | One expression in a sandboxed worker, with the context's grants and caps. `AsyncContext` and `run_async` are the asyncio forms. |

`run` releases the GIL while the child runs. The wheel carries the CLI binary so a caller does not depend on `PATH`. One wheel has both `bundle` and `run`.

On Linux the wheel is manylinux. It ships the CLI and does not vendor `libjavascriptcoregtk`. The runtime dependency on that distro library is documented. On macOS the wheel ships a CLI linked to the system framework. The sdist does not compile WebKit. `pip install` is not a WebKit build.

`Context` links `sugarbun` and therefore JavaScriptCore into the Python process. It is off unless the feature is selected, so the default wheel stays a driver around the CLI.

## Bundling

npm packages are in. The developer installs them. `bundle` and `run` of a source file bundle from that `node_modules`, read only inside the project root (the nearest `package.json` directory at or above the entry, never `$HOME` or `/`), and read only `.ts`, `.tsx`, `.js`, `.mjs`, `.cjs`, and `.json`. `run` of a `.sugar` file reads none of it.

1. The tool is a normal package: `package.json` and a lockfile, with its dependencies already installed by the developer. sugarbun never runs `npm`. No URL imports, no `jsr:`, no `npm:` specifiers.
2. Bare specifiers resolve from that `node_modules`. A resolve hook rejects Node core modules.
3. The bundler emits one classic script plus a source map. `bundle` wraps that in a `.sugar` file.
4. An SWC visitor walks that script for unbound Node globals.
5. Errors stop here. `bundle` writes no file. A source `run` does not fork.
6. A `.sugar` `run` starts at the file. It has no `node_modules` and no resolver. It runs the SWC visitor on `code`, then the worker runs the script under the same grants as a source run.

### Node built-in check

Two layers while bundling. The bundler provides the first. SWC provides the second, including when the bundler is rolldown. The visitor does not depend on which bundler won question 37. A `.sugar` run repeats only the SWC layer, on the `code` field, because that is the script about to be evaluated.

**Resolve hook.** Any `import` or `require` of a Node core module fails. The diagnostic names the builtin, the package, and the file. The list is the whole Node builtin set, not a handful of examples: `fs`, `fs/promises`, `node:fs`, `path`, `net`, `http`, `crypto`, `node:crypto`, `child_process`, `os`, `stream`, `util`, `buffer`, and the rest, with and without the `node:` prefix. A bare name with an npm package of that name installed in `node_modules` resolves to that package instead. `node:*` never does. The Web Crypto global is installed later, by the worker, and is a different object.

**SWC visitor.** Over the final bundle, flag unbound references to:

| Name | Typical shape |
| --- | --- |
| `process` | `process.env` |
| `Buffer` | `Buffer.from` |
| `require` | a `require` that survived bundling |
| `__dirname`, `__filename` | path globals from CommonJS |
| `global` | Node's `global` |
| `setImmediate` | Node's timer |

**Proposal.** `typeof process !== "undefined"` and optional chaining (`process?.version`) are warnings. They are how isomorphic packages ask "am I on Node?" A bare reference is an error. Question 42 holds that policy.

**Static limits.** These are not caught, and we do not pretend they are:

- `require(expr)` when `expr` is not a string literal
- `globalThis['process']` and other computed lookups
- `eval` and `new Function`

The runtime still has none of those globals. A bare name that slipped through throws. **Proposal:** getting `process`, `Buffer`, `require`, `__dirname`, `__filename`, `global`, or `setImmediate` off the global object fails loudly, so the computed form is not a silent `undefined`.

`sugarbun check` runs the checks without evaluating (question 44). On a source file that is both layers. On a `.sugar` file that is the SWC pass.

The library is still open (question 37). `rolldown` 1.2.15 exposes `Bundler::new` and async `generate` in Rust. `rspack_binding_api` says it is not a public Rust API, so rspack is a Node CLI from our side. `swc_bundler` 57.0.0 is a Rust crate and the fallback. The leading candidate is rolldown, with any async runtime confined to the bundle step. The sugarbun binary links the bundler. `run` of a `.sugar` file does not call it.

The `.sugar` file is one JSON object. Fields: `format`, `sugarbun`, `engine_target`, `code`, `source_map`. The content hash sits beside those bytes, on the value `bundle` returns. Question 49 is the format-version rule. sugarbun does not sign the file or lock it.

JavaScriptCore's own module loader is a host hook we do not implement. The bundle replaces it.

Top-level `await` and `fetch` need a job queue. The worker thread evaluates, then drains microtasks and host promises until the queue is empty or the supervisor's deadline arrives. A `fetch` promise is one of those jobs. It completes when the parent writes a response, or fails when the channel closes. There is no `setTimeout` in the first cut, so the queue going idle is a real condition.

## Proposal: fetch between parent and worker

The worker has no HTTP stack. `fetch` in the guest builds a request and writes it to the supervisor channel. The parent is the process that connects.

```
worker                          parent
fetch()                         read a frame
  write {id, method, url,         check host, redirect, address, size
         headers, body}           perform HTTP
  promise waits                   write {id, status, headers, body}
  job pump resolves it
```

**Proposal** for the channel and the messages. Questions 51 and 52 hold the two choices that are still open. The rest of this shape is the recommendation those questions assume.

- **Channel.** A socketpair created before the fork. The worker inherits one end. stdout is still the JSON return value. stderr is still logs. The worker's environment stays empty, so the channel is a fixed inherited descriptor rather than a path passed in an environment variable. Two pipes are the alternative if a socketpair is awkward on one of the targets.
- **Framing.** A 4-byte big-endian length, then that many bytes. The parent rejects an oversize length before it reads the body. The cap is the body limit (1 MiB by default, `--max-body-mb`) plus a small header budget. Newline-delimited JSON is the alternative, and it makes raw bodies awkward.
- **Request.** An id, the method, the URL, the headers, and the body. The id exists so more than one `fetch` can be waiting.
- **Response.** The same id, the status, the headers, and the body, or an error string. The parent follows redirects and rechecks each one, so the worker does not see the hops. One frame for the whole response fits under the body cap. Chunked streaming is the alternative, using the same id, if the cap later grows past what the parent should buffer.
- **In flight.** At most 8 requests at once. Another `fetch` fails until one of them finishes. The cap is there so a guest cannot pile unbounded work on the parent.
- **Cancellation.** Killing the worker closes the parent's end of the channel and aborts every request with that worker's ids. The parent does not wait out a slow server after the deadline. A late response is discarded. The parent is not in the worker's process group.

`Context.eval` and `sugarbun_eval` use the same worker and channel, so their `fetch` goes through the parent too. An `AbortSignal` abort sends an `Abort` frame, and the parent shuts that request's connection down.

## Proposal: threads

One context, one thread, the worker's main thread. That thread evaluates and pumps jobs. It writes a `fetch` frame and waits for the matching response. It does not open a socket. The parent's timer still kills the worker at the deadline, and the in-flight HTTP dies with that kill. The engine type that owns the context is not shared across threads.

## What this layout leaves out on purpose

- A Node-API crate. The CLI is the interop if a Node host appears.
- A plugin system for host functions. The host surface is the small set in the README.
- A WebKit source build, a musl target, and a static link of GLib or ICU. Linux uses the distro shared library.
- Hash locking, artifact storage, submitter auth, signing, and a trust policy between two machines. A host such as AgentFlow does that around the `.sugar` file.
- Linking WebCore to borrow its `SubtleCrypto`. The host implements WebCrypto. Node's `crypto` module is not part of that.
- A microVM or a VMM. The later guest image installs `libjavascriptcoregtk` and runs the glibc binary.
- Tokio on the worker. If the bundler needs a small runtime to `block_on` one future, that runtime stays inside the bundle step and is not used when `run` is given a `.sugar` file. The parent's HTTP client is a separate question, and the default there is a blocking client.
