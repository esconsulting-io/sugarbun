# Architecture

Planning notes for the sugarbun Rust core. Decisions and proposals match the [README](../README.md). Open questions stay there so this file does not grow a second list.

## What is decided

- The implementation language is Rust. The engine is not written as a C program.
- Rust calls JavaScriptCore through FFI. Linux uses the GLib API (`jsc/jsc.h`). macOS uses the system framework's C API. The legacy C headers are not the Linux API. WebKitGTK stopped installing them in 2023.
- The first binary is a macOS CLI. The Linux binary is glibc and dynamically links the distro `libjavascriptcoregtk`. No musl build, no WebKit source build, no static GLib or ICU.
- A microVM guest comes after those two CLIs. The image installs `libjavascriptcoregtk`. sugarbun does not implement the VMM.
- `sugarbun-sys` is ours. Hand-trimmed, checked-in bindings for both backends. JavaScriptCore moves slowly enough that those files are not regenerated on every build.
- npm packages are supported. The supervisor bundles them from a lockfile, outside the sandbox. The guest never installs or resolves. JavaScriptCore has no Node built-ins, so a package that needs one fails unless we polyfill it.
- The guest default is no network, no environment, no filesystem, with explicit grants, plus memory, CPU, and runtime caps.
- Python has to be able to call the API. Other languages follow from a C ABI and from the CLI.
- Deno compatibility is the CLI shape only: `sugarbun run` and `--allow-*`. There is no `Deno` namespace. Granted environment names are read with `sugarbun.env.get`.
- A tool's default export is a function. Its return value is JSON on stdout. `console.log` and `console.error` go to stderr.
- npm is a normal install. `package.json` plus a lockfile, the standard package manager, outside the sandbox, then resolve from `node_modules`. No URL imports, no `jsr:`, no `npm:` specifiers, no curated set.

## Proposal: two roles, one binary

Untrusted evaluation runs in a child process. The parent is the supervisor. The child is the worker. Both are the `sugarbun` binary.

```
caller (shell, Python, another language)
        |
        |  argv, including --allow-* and optional --args
        v
supervisor
  - npm install from package.json and the lockfile, outside the sandbox
  - bundle from node_modules
  - forks the worker into a new process group
  - on Linux, places the worker in a child cgroup
  - waits, and on deadline sends SIGKILL to the process group
        |
        v
worker
  - empty process environment
  - JavaScriptCore context on one thread
  - calls the default export
  - host functions: fetch, sugarbun.env.get, read
  - pumps the job queue until idle or the deadline
  - JSON return value on stdout, console on stderr
```

The supervisor does not create a JavaScriptCore context. A bug in the guest takes the worker down. The parent reports the exit.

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

pub struct RunRequest {
    pub entry: PathBuf,
    pub grants: Grants,
    pub limits: Limits,
    pub args_json: Option<String>,
}

pub struct RunOutput {
    pub value_json: String,
    pub stderr: Vec<u8>,
}

pub fn run(request: &RunRequest) -> Result<RunOutput, RunError>;
```

`run` here is the in-process engine. The CLI supervisor is what adds the cgroup and the kill. Naming in the real crate can make that split obvious (`engine::eval` versus `supervisor::spawn`) so a Python binding cannot call the wrong one by accident.

Responsibilities of the engine:

1. On the supervisor, before the worker exists: run a normal npm install from `package.json` and the lockfile, then bundle from `node_modules` to one script and a source map. This step is outside the sandbox. The worker never installs or resolves.
2. Create one JavaScriptCore context on the worker thread. The context type is not `Send`.
3. Install `console` (wired to stderr), `fetch`, and the `sugarbun` global, closed over the grants. `sugarbun.env.get` sees only `--allow-env` names.
4. Evaluate. If the bundle needs top-level `await`, evaluate an async wrapper and pump jobs until idle.
5. Call the default export with the JSON argument, if one was passed. Serialize the return value as JSON. That string is stdout. A value that is not JSON is an error.
6. Turn a guest exception into `Err`. Do not abort the process for a JavaScript exception. The supervisor abort is only for the timeout and for a hard limit. Stdout stays empty on that failure.

`fetch` is a host function. The engine performs the HTTP request. JavaScriptCore does not get a TCP API. The client to start with is `ureq`, so the engine does not take a Tokio dependency.

### `sugarbun-cli`

Human path:

```bash
sugarbun run <script> [--allow-net=HOST]... [--allow-env=NAME]... [--allow-read=PATH]...
sugarbun eval <code>  [the same grants]
```

Hosts use the same path. stdout is the JSON return value. stderr is logs and errors. There is no second machine protocol.

Internal path: the supervisor re-execs the same binary as the worker. `--worker` is not a public flag and is not a stable interface. Hosts talk to the supervisor only.

Startup sequence for an isolated run:

1. Parse flags. Reject bare `--allow-net` and bare `--allow-env`.
2. Outside the sandbox, run the normal install, then bundle. A failed Node-builtin check stops here.
3. Fork. The child and the parent both call `setpgid`, so the worker is in its own process group before either side proceeds. The child applies rlimits, then execs the same binary as `--worker` with a cleared environment and the bundled script.
4. The parent, on Linux, puts that pid into a new cgroup under `SUGARBUN_CGROUP` and sets `memory.max` and `cpu.max`. If that cgroup cannot be created, the parent kills the child and exits with an error.
5. The parent waits with the timeout. On expiry it sends `SIGKILL` to the process group, then waits.
6. The parent returns the child's stdout, which is the JSON return value, and the exit status. stderr is passed through as logs. A partial stdout from a killed child is a failure, not a result.

One worker, one script. Parallel tools are parallel processes.

### `sugarbun-ffi`

A C header for trusted in-process embedding. Sketch, not a frozen ABI:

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

/* Returns 0 on success. Guest failures are errors, not process aborts. */
int sugarbun_eval(sugarbun_engine *engine, const char *source_utf8,
                  char **json_out, char **error_out);
void sugarbun_string_free(char *s);
```

cbindgen generates the header from the Rust types so the two cannot drift quietly. `version` starts at 0. Sandbox limits are absent on purpose: this struct cannot express a cgroup, because the caller would be putting their own process in it.

### Python

`bindings/python` is a maturin project. Two entry points:

| Function | Process | Limits |
| --- | --- | --- |
| `sugarbun.run(...)` | Spawns the packaged CLI | Full supervisor |
| `sugarbun.Context.eval(...)` | Inside CPython, behind a feature | Guest grants only. Memory and CPU are the host's |

`run` builds the JSON request, starts the CLI, and decodes the JSON result. It releases the GIL while the child runs. The wheel carries the CLI binary so a caller does not depend on `PATH`.

On Linux the wheel is manylinux. It ships the CLI and does not vendor `libjavascriptcoregtk`. The runtime dependency on that distro library is documented. On macOS the wheel ships a CLI linked to the system framework. The sdist does not compile WebKit. `pip install` is not a WebKit build.

`Context` links `sugarbun` and therefore JavaScriptCore into the Python process. It is off unless the feature is selected, so the default wheel stays a driver around the CLI.

## Bundling

npm packages are in. The supervisor bundles. The worker only evaluates.

1. The tool is a normal package: `package.json` and a lockfile. The supervisor runs a normal install with the standard package manager. No URL imports, no `jsr:`, no `npm:` specifiers.
2. The supervisor resolves bare specifiers from that `node_modules`. A resolve hook rejects Node core modules.
3. The bundler emits one classic script plus a source map.
4. An SWC visitor walks that script for unbound Node globals.
5. Errors stop here. The worker does not start.
6. The worker receives the script. It has no `node_modules` and no resolver.

### Node built-in check

Two layers, both outside the sandbox. The bundler provides the first. SWC provides the second, including when the bundler is rolldown. The visitor does not depend on which bundler won question 37.

**Resolve hook.** Any `import` or `require` of a Node core module fails. The diagnostic names the builtin, the package, and the file. The list is the whole Node builtin set, not a handful of examples: `fs`, `fs/promises`, `node:fs`, `path`, `net`, `http`, `crypto`, `child_process`, `os`, `stream`, `util`, `buffer`, and the rest, with and without the `node:` prefix. A module on the polyfill list resolves to that polyfill instead.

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

`sugarbun check` is the same two layers without a worker (question 44).

The library is still open (question 37). `rolldown` 1.2.15 exposes `Bundler::new` and async `generate` in Rust. `rspack_binding_api` says it is not a public Rust API, so rspack is a Node CLI from our side. `swc_bundler` 57.0.0 is a Rust crate and the fallback. The leading candidate is rolldown, with any async runtime confined to this step on the supervisor.

JavaScriptCore's own module loader is a host hook we do not implement. The bundle replaces it.

Top-level `await` and `fetch` need a job queue. The worker thread evaluates, then drains microtasks and host promises until the queue is empty or the supervisor's deadline arrives. There is no `setTimeout` in the first cut, so the queue going idle is a real condition.

## Proposal: threads

One context, one thread, the worker's main thread. Host `fetch` blocks that thread. The supervisor's timer is on the parent, so a stuck request still dies at the deadline. The engine type that owns the context is not shared across threads.

## What this layout leaves out on purpose

- A Node-API crate. The CLI is the interop if a Node host appears.
- A plugin system for host functions. The host surface is the small set in the README.
- A WebKit source build, a musl target, and a static link of GLib or ICU. Linux uses the distro shared library.
- Install or module resolution inside the guest. That work is over before the worker starts.
- A microVM or a VMM. The later guest image installs `libjavascriptcoregtk` and runs the glibc binary.
- Tokio, or any async runtime, in the first cut.
