# Architecture

How a sugarbun run is put together. The short introduction is the [README](../README.md). The commands are in [getting started](getting-started.md). What sugarbun is for, and the rules it follows, are in [design](design.md). The threat model is in [security](security.md).

## Overview

- The implementation language is Rust. Rust calls JavaScriptCore through FFI. Linux uses the GLib API (`jsc/jsc.h`). macOS uses the system framework's C API. The legacy C headers are not the Linux API; WebKitGTK stopped installing them in 2023.
- The Linux binary is glibc and dynamically links the distro `libjavascriptcoregtk-6.0`. No musl build, no WebKit source build, no static GLib or ICU.
- `sugarbun run <file>` runs a source entry or a `.sugar` artifact. The extension decides. A source run bundles on the fly (from the installed `node_modules`, confined to the project root, both Node checks) and then evaluates. A `.sugar` run does not re-bundle. Grants and limits apply to the worker either way.
- Guest `fetch` is a message to the parent over an inherited socketpair. The worker does not do HTTP and does not link an HTTP client.
- Python calls the CLI. Other languages use the C ABI or the CLI.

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

Untrusted evaluation uses two processes for either file. The parent applies the cgroup or the rlimits and kills the process group on the deadline. The parent never creates a JavaScriptCore context. When the path is source, the parent runs the confined bundler first, then forks. When the path is a `.sugar` file, the parent parses it and skips the bundle. The worker only evaluates. A bug in the guest takes the worker down, and the parent reports the exit.

Bundling is not inside the guest. It needs the source tree, which is the opposite of what the worker should see. `sugarbun bundle` is that prepare step with no worker afterwards.

On Linux and macOS there is no in-process evaluation; Android is the in-process exception (see [Android](android.md)). `eval`, Python's `Context`, and C `sugarbun_eval` go through the same supervisor and worker as `run`. [Security](security.md#why-this-is-a-second-process) explains why the OS limits cannot move in-process with a Python host.

There is no daemon shared by callers. A warm process that evaluated each tool in-process would share the fate of every tool. What does exist is a warm worker: one worker process kept for one bundle, with a fresh global context per call by default (stateful mode retains one within a trusted session), which a host pools however it likes (below).

## Toolkits and warm workers

A toolkit is one module whose exported functions are tools, described with JSDoc and typed with TypeScript. The rules are in [design](design.md#toolkits-and-warm-workers).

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
  parent                               worker (same leaf or watchdog, group, minimal env, fd 3)
  Init {mode: warm}             ->
  Load {hash} + code            ->     bind to hash (refuse any other); load-time grants stay in the parent
                                <-     Loaded
  Call {export, args, grants}   ->     new JSC context by default; stateful retains it
  fetch frames, this call's grants <->
  HostCall {id, name, bin} + payload + bytes <-  sugarbun.hostCall(name, payload, bytes?)
    host's handler answers
  HostResult {id, ok, bin} + answer + bytes ->  the guest's promise settles
  StreamOpen {id, name} + payload <-   sugarbun.hostStream(name, payload)
  StreamChunk {id} + bytes      <->    ≤ 64 KiB, each spends one credit
  StreamCredit {id, n}          <->    the receiver consumed n chunks
  StreamEnd {id} / StreamAbort {id} <- the tool closed / gave up
  HostResult {id, ok}           ->     settles `result` and ends `readable`
                                <-     Result {status} + value + captured stderr
  deadline passed / crash / OOM:  SIGKILL the group, reap, worker gone
```

The pieces live in `crates/sugarbun/src/toolkit/` (the inspector, argument mapping, per-field grant replacement), `warm.rs` (`WarmWorker`: spawn, load, call, close), `worker/mod.rs` (the warm loop and `evaluate`, shared with one-shot runs), and `supervisor.rs` (`worker_command` and `FetchServer`, shared by both). `sugarbun serve` is a thin JSON-lines front end over `WarmWorker` (a stdin thread answers `host_result` lines while a call runs); the Python `Worker` drives it, and the C ABI wraps `WarmWorker` directly. The call loop waits on one channel that carries both the worker's frames and the host handler's answers, so one deadline covers fetches and host calls alike. A warm worker is spawned from a thread that waits for it to exit, because `PR_SET_PDEATHSIG` fires when the forking thread exits.

## Crates

```
crates/sugarbun-sys     Low-level platform FFI bindings; unsafe also exists in engine/process/ABI adapters.
crates/sugarbun         Engine and supervisor. No CLI parsing. Bundling, permissions, fetch proxy, toolkits, warm workers.
crates/sugarbun-cli     The sugarbun binary. Supervisor, worker, flags. stdout is the JSON return value.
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

The bindings cover the small set the engine actually calls: create a context, evaluate, convert values, set a property, install a host function, throw and catch an exception, pump jobs. They are hand-trimmed and checked in, so a normal build does not need libclang. `crates/sugarbun-sys/BINDINGS.md` describes how they were made.

| Target | FFI | Link |
| --- | --- | --- |
| macOS | System C API, `JavaScriptCore/JavaScript.h` | `JavaScriptCore.framework` from the SDK |
| glibc Linux | GLib API, `jsc/jsc.h` (`jsc_context_evaluate` and friends) | Dynamic link of the distro `libjavascriptcoregtk-6.0` (`pkg-config javascriptcoregtk-6.0`) |
| Android | JavaScriptCore C API | `libjsc.so` from jsc-android |

The Linux backend does not call `JSEvaluateScript`, which WebKitGTK treats as non-public. The macOS backend does not link GLib.

### `sugarbun`

The public API is synchronous. The main entry points are in `crates/sugarbun/src/lib.rs`: `bundle(entry)` returns a `BundleArtifact`, and `run(path, &Grants, &Limits, args_json)` returns a `RunOutput` with the JSON value. `Grants` and `Limits` are in `permissions.rs`.

`bundle` prepares a `.sugar` artifact without evaluating guest code; preparation has a separate host-side trust boundary. `run` looks at the extension. `.ts`, `.js`, `.mjs`, and `.cjs` bundle on the fly and then evaluate. `.sugar` parses the artifact and evaluates `code`. Anything else is an error.

Preparing a source file (`prepare/`):

1. Check the lockfile (`https` registry tarballs with integrity only) and that `node_modules` exists when `package.json` declares dependencies. Run no package manager.
2. Bundle with rolldown to one script and a source map. The resolve hook confines reads to the project root and rejects Node core imports. rolldown's async API runs on a current-thread runtime confined to this step.
3. Run the SWC pass for Node globals, and wrap the ESM output as a classic script. Errors produce no script and, for `bundle`, no file.
4. Return the artifact and the metadata: hash, sugarbun version, engine target, source map. `bundle` stops here. `run` continues into the worker with that script.

Running a `.sugar` file:

1. Parse the JSON. Refuse a `format` this sugarbun does not know.
2. Run the SWC pass on `code`. Reject on error. Do not re-bundle, do not install, and do not compare a hash.
3. Continue into the same worker as a source run.

Worker, either way (`worker/`):

1. Create one JavaScriptCore context on the worker thread. The context type is not `Send`.
2. Install the host functions and evaluate the prelude (`worker/prelude.js`), which builds `console`, `fetch`, `crypto`, the `sugarbun` global, and the other Web APIs on top of them. `sugarbun.env.get` sees only granted names.
3. Evaluate the bundle and call the default export with the JSON argument, if one was passed. Pump the job queue until the result settles, nothing is left to wait for, or the deadline hits.
4. Serialize the return value as JSON and send it to the parent. A value that is not JSON is an error. A guest exception is reported on stderr, with stack frames mapped through the source map, and stdout stays empty.

`crypto` is a host object on the same global, and unlike `fetch` it stays in the worker (`worker/crypto.rs`). `getRandomValues` and `randomUUID` are synchronous. `subtle` returns promises and shares the job pump.

### `sugarbun-cli`

```bash
sugarbun run <file> [--allow-net=HOST]... [--allow-env=NAME]... [--allow-read=PATH]... [--args JSON]
sugarbun bundle <entry> -o tool.sugar
sugarbun check <file>
sugarbun eval <code>
sugarbun inspect <toolkit>
sugarbun serve
sugarbun info
```

The parent re-execs the same binary as the worker with an internal `--worker` flag. It is not a public flag.

Startup sequence for `run`:

1. Parse flags. Reject bare `--allow-*` flags. Dispatch on the extension.
2. Source: lockfile check, confined bundle, both Node checks. Stop on failure. Do not fork.
3. `.sugar`: parse, refuse an unknown format, run the SWC pass on `code`.
4. Create the supervisor channel: a socketpair. The worker inherits one end as fd 3. It is not stdout or stderr.

5. Fork. The child and the parent both call `setpgid`, so the worker is in its own process group before either side proceeds. On Linux the child joins its cgroup v2 leaf (`memory.max`, `memory.swap.max=0`, `cpu.max`) under `SUGARBUN_CGROUP` before exec. It sets `RLIMIT_CORE=0` and, on Linux, `PR_SET_PDEATHSIG`, then execs the same binary as `--worker` with an environment cleared except fixed HOME=/nonexistent and the internal confinement setting. With no `SUGARBUN_CGROUP`, the parent watches the worker's memory instead and sets `RLIMIT_CPU` on one-shot runs.
6. The parent waits with the timeout and, at the same time, serves `fetch` frames. For each one it enforces the allowlist, redirects, address checks, and body caps, then performs the HTTP and writes the response. Both output pipes are drained continuously under their caps.
7. On expiry the parent sends `SIGKILL` to the process group, closes the channel, and aborts every request still in flight. SIGTERM, SIGINT, or SIGHUP to the CLI does the same, then reaps the worker and removes its leaf.
8. The parent returns the JSON value and the exit status. A partial result from a killed worker is a failure, not a result.

Before JSC initialization, disposable workers install the platform kernel policy:
Nono Landlock plus seccomp and an empty network namespace on Linux, or Nono
Seatbelt with narrowed process/IPC/network grants on macOS. Startup failure is
reported before guest execution; the embedding host is not sandboxed. See the
[security policy](security.md) for platform differences and compatibility mode.

One worker, one script. Parallel tools are parallel processes.

### `sugarbun-ffi`

The header is `crates/sugarbun-ffi/include/sugarbun.h`, generated by cbindgen and checked by a test so it cannot drift from the Rust types. It covers `sugarbun_bundle`, `sugarbun_run`, `sugarbun_engine_new(config, limits)` and `sugarbun_eval`, the toolkit functions (`sugarbun_inspect`, `sugarbun_bundle_toolkit`, `sugarbun_run_export`, ...), and the warm-worker functions (`sugarbun_worker_*`). Errors are integer codes plus `sugarbun_last_error`, buffers are freed with the matching free function, and every struct carries a version field. The ABI is unstable until 1.0; check `SUGARBUN_ABI_VERSION`.

`sugarbun_bundle` runs the lockfile check, the confined bundler, and both Node checks, and forks nothing. `sugarbun_run` takes a path, source or `.sugar`, and forks the worker; the cgroup or the rlimits land on the worker, not on the caller. `sugarbun_eval` evaluates raw source in a sandboxed worker under the engine's grants and limits.

### Python

`bindings/python` is a maturin project. Every call that evaluates spawns the CLI, which the wheel carries, so a caller does not depend on `PATH`.

| Function | What it does |
| --- | --- |
| `sugarbun.bundle(entry)` | Lockfile check, confined bundle, both checks. Returns the artifact, including a convenience hash. |
| `sugarbun.run(path, ...)` | Source or `.sugar`. Spawns the CLI. Full sandbox either way. |
| `sugarbun.Context(...).eval(code)` | One expression in a sandboxed worker, with the context's grants and caps. |
| `sugarbun.inspect(...)`, `sugarbun.Worker` | Toolkit inspection and warm workers. |
| `run_async`, `bundle_async`, `AsyncContext`, `AsyncWorker` | The asyncio forms. |

The GIL is released while a worker runs. Cancelling an asyncio task, or Ctrl-C on a blocking call, sends SIGTERM to the CLI, which kills the worker's process group. Errors map to exception classes by exit code, and a missing CLI raises `CliNotFoundError`.

Linux wheels use platform-specific linux_* tags, ship the CLI and require distro JavaScriptCore; they are not portable manylinux wheels. The sdist builds the CLI and extension but does not compile WebKit. See [installation](installation.md).

## fetch between parent and worker

The worker has no HTTP stack. `fetch` in the guest builds a request and writes it to the supervisor channel. The parent is the process that connects.

```
worker                          parent
fetch()                         read a frame
  write {id, method, url,         check host, redirect, address, size
         headers, body}           perform HTTP
  promise waits                   write {id, status, headers, body}
  job pump resolves it
```

- **Channel.** One socketpair created before the fork. The worker inherits one end as fd 3. The worker's environment is cleared then sets HOME=/nonexistent and the internal confinement mode, so the channel is a fixed inherited descriptor rather than a path passed in an environment variable.
- **Framing.** A 4-byte big-endian length, then a 4-byte big-endian header length, a JSON header, and the raw body. The parent refuses a frame over the body cap plus 64 KiB before reading it, and stops serving that worker.
- **Messages.** The worker sends `fetch` and `abort`. The parent follows redirects and rechecks each one, so the worker sees only the final response, in one frame.
- **HTTP client.** Blocking (ureq with rustls), one parent thread and one agent per request, so an abort, the deadline, or the worker exiting shuts that connection down.
- **In flight.** At most 8 requests at once, and a slot is held until the parent's thread for that request has exited, so aborting does not free a slot early. A run makes at most 1024 requests. A worker that reuses a live request id is treated as hostile. Every request thread is joined before a run returns.
- **Cancellation.** Killing the worker closes the parent's end of the channel and aborts every request it was making. A late response is discarded. The parent is not in the worker's process group.

`Context.eval` and `sugarbun_eval` use the same worker and channel, so their `fetch` goes through the parent too.

## Threads

One context, one thread: the worker's main thread evaluates and pumps jobs. A separate worker thread reads the channel and exits the process as soon as it closes, even while guest code spins. The parent's timer still kills the worker at the deadline, and the in-flight HTTP dies with that kill.

## Left out on purpose

- A Node-API binding. A Node host can spawn the CLI.
- A plugin system for host functions. The host surface is the set in [design](design.md#host-globals), plus `sugarbun.hostCall` for warm workers.
- A WebKit source build, a musl target, and a static link of GLib or ICU.
- Hash locking, artifact storage, submitter auth, signing, and a trust policy between two machines. The host does that around the `.sugar` file.
- Linking WebCore to borrow its `SubtleCrypto`.
- A VMM. sugarbun can run inside a microVM whose image installs `libjavascriptcoregtk`; it does not implement one.
- Tokio on the worker or in the public API. A current-thread runtime exists only inside the bundle step.
