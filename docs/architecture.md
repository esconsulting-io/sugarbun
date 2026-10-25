# Architecture

Planning notes for the sugarbun Rust core. Decisions and proposals match the [README](../README.md). Open questions stay there so this file does not grow a second list.

## What is decided

- The implementation language is Rust. The engine is not written as a C program.
- Rust calls JavaScriptCore through FFI. Linux uses the GLib API (`jsc/jsc.h`). macOS uses the system framework's C API. The legacy C headers are not the Linux API. WebKitGTK stopped installing them in 2023.
- The first binary is a macOS CLI. The Linux binary is glibc and dynamically links the distro `libjavascriptcoregtk`. No musl build, no WebKit source build, no static GLib or ICU.
- A microVM guest comes after those two CLIs. The image installs `libjavascriptcoregtk`. sugarbun does not implement the VMM.
- `sugarbun-sys` is ours. Hand-trimmed, checked-in bindings for both backends. JavaScriptCore moves slowly enough that those files are not regenerated on every build.
- Bundle and execute are different machines. The client runs `npm ci`, bundles, and checks. The AgentFlow server hashes and locks the artifact. Execute runs only that artifact. The server never touches npm or `node_modules`.
- The server does not re-bundle. It recomputes the hash and re-runs the SWC Node-globals pass, then evaluates.
- JavaScriptCore has no Node built-ins. A package that needs one fails on the client unless we polyfill it. The server's SWC pass is the second look.
- The guest default is no network, no environment, no filesystem, with explicit grants, plus memory, CPU, and runtime caps.
- Python has to be able to call the API. Other languages follow from a C ABI and from the CLI.
- Deno compatibility is the CLI shape only: `sugarbun run` and `--allow-*`. There is no `Deno` namespace. Granted environment names are read with `sugarbun.env.get`.
- A tool's default export is a function. Its return value is JSON on stdout. `console.log` and `console.error` go to stderr.
- npm install is client-side only. A normal `package.json` and lockfile, `npm ci`, then resolve from `node_modules`. No URL imports, no `jsr:`, no `npm:` specifiers, no curated set. The server has no registry.
- sugarbun itself is MIT, copyright 2026 esconsulting-io. `libjavascriptcoregtk` (LGPL-2.1 and BSD) and GLib (LGPL-2.1) stay dynamic shared libraries. This repo does not vendor them. macOS uses the system framework, which this repo does not distribute.
- The guest gets WebCrypto: `crypto.subtle`, `crypto.getRandomValues`, `crypto.randomUUID`. Node's `crypto` module is still rejected. A bare JavaScriptCore context does not provide the API. WebCore is where WebKit implements it, and we do not link WebCore.

## Two phases

```
client (developer, AgentFlow SDK)          server (AgentFlow)
bundle(entry)                              lock artifact by hash
  npm ci                                   run_bundle(artifact | hash)
  resolve hook + SWC pass                    recompute hash
  write artifact                             SWC pass again
                                             parent forks worker
                                             worker evaluates
```

Untrusted evaluation still uses two processes, and only on the server. The parent reads the artifact, checks it, forks the worker, applies the cgroup or the rlimits, and kills the process group on the deadline. The parent does not create a JavaScriptCore context and does not run npm. A bug in the guest takes the worker down. The parent reports the exit.

The client does not fork a sandbox to bundle. Bundling is a developer tool. It needs the network for `npm ci` and it needs the source tree. That is the opposite of the guest.

In-process evaluation skips the supervisor. The engine library runs inside the caller. That path is for trusted code. [Security](security.md) explains why the OS limits cannot move in-process with a Python host.

There is no daemon in this layout. A warm process that evaluated each tool in-process would share the fate of every tool. A daemon that spawned a worker per tool would be the CLI with extra steps.

## Proposal: crates

```
crates/sugarbun-sys     FFI only. Unsafe lives here.
crates/sugarbun         Safe Rust engine. No CLI parsing.
crates/sugarbun-cli     Binary. Supervisor, worker, flags. stdout is the JSON return value.
crates/sugarbun-ffi     C ABI over the engine. cbindgen header.
bindings/python         PyO3 + maturin over the CLI, plus an optional in-process Context.
```

Dependency direction:

```
sugarbun-cli  -->  sugarbun  -->  sugarbun-sys
sugarbun-ffi  -->  sugarbun
bindings/python  -->  sugarbun-cli (ships the binary)
                 \->  sugarbun      (optional, trusted in-process feature)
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
}

pub struct Limits {
    pub memory_mb: u64,
    pub cpus: u32,
    pub timeout: Duration,
}

pub struct RunOutput {
    pub value_json: String,
    pub stderr: Vec<u8>,
}
```

`bundle` is the client hook. `run_bundle` is the server hook, and it is the only execute entry. It does not take a source path. The execute parent is what adds the cgroup and the kill. Naming in the real crate should make the split obvious (`bundle::produce` versus `execute::spawn`) so a server binding cannot call `bundle` by accident.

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
pub fn run_bundle(
    artifact: &BundleArtifact,
    grants: &Grants,
    limits: &Limits,
    args_json: Option<&str>,
) -> Result<RunOutput>;
```

`run_bundle` parses an artifact and rejects anything else. A hash run is `run_bundle` on bytes the host loaded from its locked store. sugarbun does not fetch them.

Client responsibilities:

1. Run `npm ci` from `package.json` and the lockfile.
2. Bundle from `node_modules` to one script and a source map. The resolve hook rejects Node core imports.
3. Run the SWC visitor. Errors produce no artifact.
4. Return the artifact and the metadata: hash, sugarbun version, engine target, source map.

Server responsibilities:

1. Recompute the content hash. Reject a mismatch with the locked hash.
2. Run the SWC visitor again. Reject on error. Do not re-bundle.
3. Create one JavaScriptCore context on the worker thread. The context type is not `Send`.
4. Install `console` (wired to stderr), `fetch`, `crypto`, and the `sugarbun` global, closed over the grants. `sugarbun.env.get` sees only `--allow-env` names. `crypto` is the Web Crypto global, not Node's module.
5. Evaluate. If the bundle needs top-level `await`, evaluate an async wrapper and pump jobs until idle.
6. Call the default export with the JSON argument, if one was passed. Serialize the return value as JSON. That string is stdout. A value that is not JSON is an error.
7. Turn a guest exception into `Err`. Stdout stays empty on that failure. The parent abort is only for the timeout and for a hard limit.

`fetch` is a host function. The engine performs the HTTP request. JavaScriptCore does not get a TCP API. The HTTP library to start with is `ureq`, so the execute path does not take a Tokio dependency.

`crypto` is a host object on the same global. `getRandomValues` and `randomUUID` are synchronous. `subtle` returns promises and shares the job pump with `fetch`. The bytes come from the OS CSPRNG. The leading proposal is RustCrypto plus `getrandom` (question 50), the same code on both backends. `require("crypto")` and `node:crypto` never resolve to this object.

### `sugarbun-cli`

Human path:

```bash
sugarbun bundle <entry> -o <file>
sugarbun run --bundle <file> [--allow-net=HOST]... [--allow-env=NAME]... [--allow-read=PATH]... [--args JSON]
sugarbun eval <code>   # local only, not accepted by the server
```

`run` without `--bundle` is not a way to pass source. stdout is the JSON return value. stderr is logs and errors.

Internal path: the execute parent re-execs the same binary as the worker. `--worker` is not a public flag. The server talks to the parent only.

Startup sequence for an execute:

1. Parse flags. Reject bare `--allow-net` and bare `--allow-env`. Load the artifact. Reject a path that is not one.
2. Recompute the hash. Run the SWC pass. Stop on failure. Do not install or bundle.
3. Fork. The child and the parent both call `setpgid`, so the worker is in its own process group before either side proceeds. The child applies rlimits, then execs the same binary as `--worker` with a cleared environment and the bundled script.
4. The parent, on Linux, puts that pid into a new cgroup under `SUGARBUN_CGROUP` and sets `memory.max` and `cpu.max`. If that cgroup cannot be created, the parent kills the child and exits with an error.
5. The parent waits with the timeout. On expiry it sends `SIGKILL` to the process group, then waits.
6. The parent returns the child's stdout, which is the JSON return value, and the exit status. stderr is passed through as logs. A partial stdout from a killed child is a failure, not a result.

One worker, one script. Parallel tools are parallel processes.

### `sugarbun-ffi`

A C header for the two hooks, plus trusted in-process embedding. Sketch, not a frozen ABI:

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
int sugarbun_run_bundle(const sugarbun_artifact *artifact,
                        const sugarbun_config *grants,
                        char **json_out, char **error_out);
int sugarbun_eval(sugarbun_engine *engine, const char *source,
                  char **json_out, char **error_out);
void sugarbun_artifact_free(sugarbun_artifact *artifact);
void sugarbun_string_free(char *s);
```

`sugarbun_bundle` is the client hook. It runs `npm ci`, the bundler, and both Node checks. It does not fork a sandbox. `sugarbun_run_bundle` is the server hook. It forks a worker the way the CLI does, and the cgroup or the rlimits land on that worker, not on the caller. The artifact struct carries the format version, sugarbun version, engine target, hash, code, and source map. `sugarbun_eval` on raw source stays the trusted in-process escape hatch. It is not the server path.

cbindgen generates the header from the Rust types so the two cannot drift quietly. `version` starts at 0. `sugarbun_config` is grants only. It does not carry a cgroup, because `sugarbun_eval` runs in the caller. Limits for `sugarbun_run_bundle` are a separate argument in the real header, applied to the worker.

### Python

`bindings/python` is a maturin project. Three calls:

| Function | Where | What it does |
| --- | --- | --- |
| `sugarbun.bundle(entry)` | Client | `npm ci`, bundle, both checks. Returns the artifact. |
| `sugarbun.run_bundle(artifact, ...)` | Server | Spawns the CLI with `--bundle`. Full sandbox. |
| `sugarbun.Context.eval(...)` | Trusted, in-process | Guest grants only. Not the server path. |

`run_bundle` releases the GIL while the child runs. The wheel carries the CLI binary so a caller does not depend on `PATH`. A client wheel and a server wheel can be the same package. The server simply never calls `bundle`.

On Linux the wheel is manylinux. It ships the CLI and does not vendor `libjavascriptcoregtk`. The runtime dependency on that distro library is documented. On macOS the wheel ships a CLI linked to the system framework. The sdist does not compile WebKit. `pip install` is not a WebKit build.

`Context` links `sugarbun` and therefore JavaScriptCore into the Python process. It is off unless the feature is selected, so the default wheel stays a driver around the CLI.

## Bundling

npm packages are in, on the client. The server only evaluates an artifact.

1. The tool is a normal package: `package.json` and a lockfile. The client runs `npm ci`. No URL imports, no `jsr:`, no `npm:` specifiers.
2. The client resolves bare specifiers from that `node_modules`. A resolve hook rejects Node core modules.
3. The bundler emits one classic script plus a source map, wrapped in the artifact.
4. An SWC visitor walks that script for unbound Node globals.
5. Errors stop here. No artifact is written.
6. The server receives the artifact. It has no `node_modules` and no resolver. It rechecks, then the worker runs the script.

### Node built-in check

Two layers on the client. The bundler provides the first. SWC provides the second, including when the bundler is rolldown. The visitor does not depend on which bundler won question 37. The server repeats only the SWC layer.

**Resolve hook.** Any `import` or `require` of a Node core module fails. The diagnostic names the builtin, the package, and the file. The list is the whole Node builtin set, not a handful of examples: `fs`, `fs/promises`, `node:fs`, `path`, `net`, `http`, `crypto`, `node:crypto`, `child_process`, `os`, `stream`, `util`, `buffer`, and the rest, with and without the `node:` prefix. A module on the polyfill list resolves to that polyfill instead. Node's `crypto` module is not on that list. The Web Crypto global is installed later, by the worker, and is a different object.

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

`sugarbun check` is the client's two layers without writing an artifact (question 44).

The library is still open (question 37). `rolldown` 1.2.15 exposes `Bundler::new` and async `generate` in Rust. `rspack_binding_api` says it is not a public Rust API, so rspack is a Node CLI from our side. `swc_bundler` 57.0.0 is a Rust crate and the fallback. The leading candidate is rolldown, with any async runtime confined to the client `bundle` call. The server binary does not need the bundler.

**Proposal.** One JSON artifact file. Fields: `format`, `sugarbun`, `engine_target`, `code`, `source_map`. The content hash sits beside those bytes. Questions 45 through 49 hold the format, the hash, re-bundling, signing, and version skew.

JavaScriptCore's own module loader is a host hook we do not implement. The bundle replaces it.

Top-level `await` and `fetch` need a job queue. The worker thread evaluates, then drains microtasks and host promises until the queue is empty or the supervisor's deadline arrives. There is no `setTimeout` in the first cut, so the queue going idle is a real condition.

## Proposal: threads

One context, one thread, the worker's main thread. Host `fetch` blocks that thread. The supervisor's timer is on the parent, so a stuck request still dies at the deadline. The engine type that owns the context is not shared across threads.

## What this layout leaves out on purpose

- A Node-API crate. The CLI is the interop if a Node host appears.
- A plugin system for host functions. The host surface is the small set in the README.
- A WebKit source build, a musl target, and a static link of GLib or ICU. Linux uses the distro shared library.
- Install, module resolution, or a registry client on the server. That work finished on the client, before the artifact existed.
- Linking WebCore to borrow its `SubtleCrypto`. The host implements WebCrypto. Node's `crypto` module is not part of that.
- A microVM or a VMM. The later guest image installs `libjavascriptcoregtk` and runs the glibc binary.
- Tokio on the execute path. If the client bundler needs a small runtime to `block_on` one future, that runtime stays inside `bundle` and is not linked into the server.
