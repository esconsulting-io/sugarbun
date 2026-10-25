# Architecture

Planning notes for the sugarbun Rust core. Decisions and proposals match the [README](../README.md). Open questions stay there so this file does not grow a second list.

## What is decided

- The implementation language is Rust. The engine is not written as a C program.
- Rust calls JavaScriptCore through FFI. Linux uses the GLib API (`jsc/jsc.h`). macOS uses the system framework's C API. The legacy C headers are not the Linux API. WebKitGTK stopped installing them in 2023.
- The first binary is a macOS CLI. The default Linux binary is musl and statically links a JavaScriptCore we build.
- A microVM guest comes after those two CLIs. sugarbun does not implement the VMM.
- SWC bundles the guest module before JavaScriptCore sees it.
- The guest default is no network, no environment, no filesystem, with explicit grants, plus memory, CPU, and runtime caps.
- Python has to be able to call the API. Other languages follow from a C ABI and from the CLI.
- The CLI is the `deno run` shape: run one module or a one-off command.

## Proposal: two roles, one binary

Untrusted evaluation runs in a child process. The parent is the supervisor. The child is the worker. Both are the `sugarbun` binary.

```
caller (shell, Python, another language)
        |
        |  argv, or --json on stdin
        v
supervisor
  - reads grants and limits
  - forks the worker into a new process group
  - on Linux, places the worker in a child cgroup
  - waits, and on deadline sends SIGKILL to the process group
        |
        v
worker
  - cleared environment, plus the allowed names
  - SWC bundle of the entry module
  - JavaScriptCore context on one thread
  - host functions: fetch, env, read
  - pumps the job queue until idle or the deadline
  - writes stdout, or one JSON result
```

The supervisor does not create a JavaScriptCore context. A bug in the guest takes the worker down. The parent reports the exit.

In-process evaluation skips the supervisor. The engine library runs inside the caller. That path is for trusted code. [Security](security.md) explains why the OS limits cannot move in-process with a Python host.

There is no daemon in this layout. A warm process that evaluated each tool in-process would share the fate of every tool. A daemon that spawned a worker per tool would be the CLI with extra steps.

## Proposal: crates

```
crates/sugarbun-sys     FFI only. Unsafe lives here.
crates/sugarbun         Safe Rust engine. No CLI parsing.
crates/sugarbun-cli     Binary. Supervisor, worker, human flags, --json.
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
| musl Linux | GLib API, `jsc/jsc.h` (`jsc_context_evaluate` and friends) | Static link of a JSCOnly build with `ENABLE_JSC_GLIB_API=ON`, plus GLib and ICU |

The Linux backend does not call `JSEvaluateScript`. That C API is what WebKitGTK treats as non-public, and this plan treats it as going away. The macOS backend does not link GLib. Apple's framework does not ship that API, and the macOS CLI is supposed to run against the framework that is already on the machine.

`javascriptcore-rs` is a useful map of the GLib calls and a poor dependency: it expects a distro pkg-config library and glib-rs, which is the opposite of a static musl binary, and it would drag GLib onto macOS. `rusty_jsc` maps the legacy C headers. Neither crate is on the dependency list.

**Proposal.** The musl release build fetches a pinned WebKit tarball and configures JSCOnly with the GLib API enabled. The tree is not a git submodule and not a fork. A musl-only patch, if the build forces one, lives as a short series next to the pin. The checked-in bindings mean a macOS compile does not download WebKit.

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
    pub call: Option<String>,
    pub args_json: Option<String>,
}

pub struct RunOutput {
    pub value_json: Option<String>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub logs: Vec<u8>,
}

pub fn run(request: &RunRequest) -> Result<RunOutput, RunError>;
```

`run` here is the in-process engine. The CLI supervisor is what adds the cgroup and the kill. Naming in the real crate can make that split obvious (`engine::eval` versus `supervisor::spawn`) so a Python binding cannot call the wrong one by accident.

Responsibilities of the engine:

1. Resolve the entry file and its relative imports.
2. Bundle with `swc_core` to one script, with a source map.
3. Create one JavaScriptCore context on the calling thread. The context type is not `Send`.
4. Install `console`, `fetch`, and the `sugarbun` global, closed over the grants.
5. Evaluate. If the bundle needs top-level `await`, evaluate an async wrapper and pump jobs until idle.
6. If `call` is set, invoke that export with the JSON args and serialize the return value back to JSON.
7. Turn a guest exception into `Err`. Do not abort the process for a JavaScript exception. The supervisor abort is only for the timeout and for a hard limit.

`fetch` is a host function. The engine performs the HTTP request. JavaScriptCore does not get a TCP API. The client to start with is `ureq`, so the engine does not take a Tokio dependency.

### `sugarbun-cli`

Human path:

```bash
sugarbun run <script> [--allow-net=HOST]... [--allow-env=NAME]... [--allow-read=PATH]...
sugarbun eval <code>  [the same grants]
```

Machine path: `sugarbun run --json`, one JSON object in, one JSON object out.

Internal path: the supervisor re-execs the same binary as the worker. `--worker` is not a public flag and is not a stable interface. Hosts talk to the supervisor only.

Startup sequence for an isolated run:

1. Parse flags or the JSON request. Reject bare `--allow-net` and bare `--allow-env`.
2. Fork. The child and the parent both call `setpgid`, so the worker is in its own process group before either side proceeds. The child applies rlimits, then execs the same binary as `--worker`.
3. The parent, on Linux, puts that pid into a new cgroup under `SUGARBUN_CGROUP` and sets `memory.max` and `cpu.max`. If that cgroup cannot be created, the parent kills the child and exits with an error.
4. The parent waits with the timeout. On expiry it sends `SIGKILL` to the process group, then waits.
5. The parent returns the child's stdout and exit status. In `--json` mode the child wrote the result document and the parent passes it through.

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

On Linux the wheel ships the prebuilt static musl CLI. That binary runs on musl and on glibc and does not need a distro WebKit package. On macOS the wheel ships a CLI linked to the system framework. The sdist does not compile WebKit. Building JavaScriptCore is the sugarbun release pipeline. `pip install` is not a WebKit build.

`Context` links `sugarbun` and therefore JavaScriptCore into the Python process. It is off unless the feature is selected, so the default wheel stays a driver around the CLI.

## Proposal: bundling

SWC runs inside the worker, in-process. The entry file's relative `import` graph is the whole world. TypeScript types are stripped. The emit is one classic script plus a source map.

JavaScriptCore's own module loader is a host hook. We would be writing a second resolver next to SWC. The bundle replaces that hook.

Top-level `await` and `fetch` need a job queue. The worker thread evaluates, then drains microtasks and host promises until the queue is empty or the supervisor's deadline arrives. There is no `setTimeout` in the first cut, so the queue going idle is a real condition, not "idle until the next timer."

## Proposal: threads

One context, one thread, the worker's main thread. Host `fetch` blocks that thread. The supervisor's timer is on the parent, so a stuck request still dies at the deadline. The engine type that owns the context is not shared across threads.

## What this layout leaves out on purpose

- A Node-API crate. The CLI is the interop if a Node host appears.
- A plugin system for host functions. The host surface is the small set in the README.
- A committed copy of the WebKit tree, and a glibc build that links the distro `libjavascriptcoregtk`.
- A microVM or a VMM. The musl binary is what a later guest image runs.
- Tokio, or any async runtime, in the first cut.
