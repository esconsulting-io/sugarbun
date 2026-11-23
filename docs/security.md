# Security

Planning notes for the sugarbun sandbox. The grants below are the model Luke described. The enforcement mechanics are a **proposal**, and the matching questions live in [decisions](decisions.md#open-questions). The short introduction is the [README](../README.md). The planned commands are in [getting-started](getting-started.md).

## Threat model

The guest is untrusted. That includes a script a person typed, a script an agent wrote, and an AgentFlow tool pulled in from a user.

The host is trusted. The shell user, the Python process, and whatever launches `sugarbun` are allowed to see the guest, its source, and its output. sugarbun does not authenticate the host and does not try to hide the guest from it.

What the sandbox is for:

- The guest does not open network connections. `fetch` is a message to the parent, and the parent connects only to a host and port the host listed. The worker itself has no HTTP client.
- The guest does not read environment variables except names the host listed.
- The guest does not read or list files except under prefixes the host listed with `--allow-read`, and does not create, write, or remove files except under directories listed with `--allow-write`. That includes bundling: the bundler reads only source files under the tool's project root.
- The guest cannot exhaust the host through output or fetch: its stdout and stderr are capped, and the parent's fetch threads are bounded.
- A guest that loops, allocates, or hangs dies inside a memory cap, a CPU cap, and a wall-clock cap, and the host survives.

What the sandbox is not for:

- A hostile host. If the caller is malicious, the game is already over.
- Supply-chain compromise of sugarbun, SWC, the crypto crates, or the JavaScriptCore we link. On Linux that is the pinned build. On macOS that is the system framework.
- CPU speculation bugs, and other hardware attacks that need a kernel boundary. A microVM is the later milestone for that, after the macOS CLI and the glibc Linux CLI exist. sugarbun does not implement Firecracker or gVisor.
- A malicious package the developer installed into `node_modules`. sugarbun installs nothing and runs no package manager, so the tool's project cannot make it run anything on the host. The package's code is bundled and runs inside the worker, under the tool's grants. sugarbun does not review the registry.

## Grants

| Resource | Default | How the guest gets it | Host surface |
| --- | --- | --- | --- |
| Network | Denied | `--allow-net=<host>` | `fetch` |
| Environment | Denied | `--allow-env=<NAME>` | `sugarbun.env.get` |
| File read | Denied | `--allow-read=<prefix>` | `sugarbun.readTextFile`, `readFile`, `readDir`, `walk`, `stat` (and `readText`, `readBytes`) |
| File write | Denied | `--allow-write=<dir>` | `sugarbun.writeTextFile`, `writeFile`, `mkdir`, `remove` |
| Memory | Capped | `--memory-mb` | Enforced outside JS |
| CPU | Capped | `--cpu` | Enforced outside JS |
| Wall clock | Capped | `--timeout-s` | Enforced outside JS |

A missing flag is a deny, not a prompt. Bare `--allow-net` or bare `--allow-env` grants nothing. Names and hosts are explicit.

Recommended starting cap for an agent tool: 128 MiB, one CPU, 30 seconds. Those numbers are a default to change, not a measurement.

## Proposal: network

`fetch` in the guest serializes a request and writes it to a pipe or socketpair inherited from the parent. The worker does not resolve DNS, does not connect, and does not link an HTTP client. There is no socket, HTTP client, or DNS API anywhere else on the guest global object.

The parent is the process that connects. For each request, including each redirect:

1. Parse the URL. Require `https`.
2. Compare the host and the port to the allowlist. Exact match. No wildcards. A bare host in `--allow-net` means port 443; `host:port` grants that port. An IP literal matches only when that exact address is listed.
3. Resolve and connect only if the address is not loopback, link-local, a private range, CGNAT, or a cloud metadata address. The same rule applies to a listed IP literal. `--allow-private-host=NAME` (`allow_private_hosts`) relaxes it for those granted names only, checked again for each redirect hop's own host; every other granted host stays public-only. `--allow-private-net` relaxes it for every host in the call, for a lab. The connection goes only to an address that passed, so a second DNS answer cannot swap in a private one.
4. Cap redirects (five), and cap the request body and the response body (1 MiB each by default; `--max-body-mb` raises both, up to 1024). Refuse an oversize frame before reading it.
5. Stop when the run's deadline hits, even if the peer is slow, or when the guest aborts the request (`AbortSignal`). The parent shuts the connection down; it does not leave the request running. Closing the channel aborts every request. The killed worker is not around to read a late response.

Trust roots are the Mozilla set built into the binary. `--ca-cert=PATH` (repeatable) adds PEM certificates to that set for a private CA. It never replaces it. Proxy environment variables are ignored, so a proxy cannot route around the address checks.

No cookies are stored. The script may set request headers. The message layout, the in-flight cap, and what happens on kill are the proposal in the architecture note (questions 51 and 52).

The parent treats that channel as hostile. A worker can ask for anything. The checks above are what say no. A bug in them is a bug in the parent, which is the process that has the network.

This is an application allowlist. It holds on the parent. The worker no longer needs a network of its own, which is what makes two later walls possible: a seccomp filter that denies `socket` and `connect`, and an empty network namespace. Neither is decided. Landlock for files is in the same state (question 19). The later microVM milestone is still the kernel boundary beyond those. The guest image there installs `libjavascriptcoregtk` and runs the glibc binary. The CLIs do not wait on it.

sugarbun never runs npm or any other package manager. The PR #2 security review (C2) showed that `npm ci --ignore-scripts` still runs host binaries the tool's own project chooses, through its `.npmrc` (`git=`, `script-shell=`) and lockfile sources. So the developer installs dependencies, and sugarbun only reads the `node_modules` that is already at the project root. If `package.json` declares dependencies and `node_modules` is missing, the bundle fails and says to install. A `package-lock.json` or `npm-shrinkwrap.json`, when present, must list only `https` registry tarballs with an `integrity` hash: `git+`, `github:`, `file:`, `link:`, and `http:` sources are refused before bundling. A `.sugar` run does not resolve anything. sugarbun does not keep a registry allowlist. The guest still cannot `fetch` a registry unless that host was granted. The SWC pass on a `.sugar` file does not use the network.

## WebCrypto

`crypto.subtle`, `crypto.getRandomValues`, and `crypto.randomUUID` are host functions on the worker. Unlike `fetch`, they do not leave the process. They are not a grant. A tool can hash, encrypt, and draw random bytes with no `--allow-*` flag. It still cannot open a socket, read a file, or see the environment through this API.

`getRandomValues` uses the operating system's CSPRNG. It is not `Math.random`, and it is not a seed the guest can set. `randomUUID` is formatted from those bytes. `subtle` work dies when the worker does. It does not outlive the deadline and it does not run in the parent.

Node's `crypto` module is still missing. `node:crypto` fails at bundle time, and so does `require("crypto")` unless an npm package named `crypto` is installed. A bug in the host implementation is a bug in the worker, bounded by the same caps as the rest of the guest. It is not a second sandbox.

## Proposal: environment

The worker process is started with an empty environment. Granted names are not copied into the process environment. The guest reads them through `sugarbun.env.get`, and that function only returns names passed to `--allow-env`. There is no `Deno.env` and no `process.env`. A name that was not granted reads as missing.

The same holds for `eval`, Python's `Context`, and C `sugarbun_eval`: they run in a worker too.

## Proposal: files

The read calls (`readTextFile`, `readFile`, `readDir`, `walk`, `stat`, and the first-cut `readText` and `readBytes`) canonicalize the path and require the result to sit under a granted prefix. A symlink that hops out of the prefix fails. `..` fails the same way, because canonicalization happens first. Listings report a symlink's name and never follow it; reading through it is checked against its target.

The write calls (`writeTextFile`, `writeFile`, `mkdir`, `remove`) check against `--allow-write` directories, which must exist when the run starts. The target may not exist yet, so the check folds `..` lexically, resolves the deepest existing component through every symlink, appends the missing components, and requires the result under a granted directory. The host then operates on that resolved path, never on the guest's string, and opens files with `O_NOFOLLOW`, so a symlink swapped in after the check is refused rather than followed. A dangling symlink is refused. `remove` acts on a symlink itself, not its target, and the link must sit in a granted directory. A granted directory itself cannot be removed. A write grant does not grant reading. There is no disk quota: a write grant can fill the filesystem it points at until the run's deadline. The checks are path checks in the worker, as for reads; a kernel policy (Landlock) is still the follow-up below.

There is no write, delete, or directory listing function in the first cut.

Bundling a source file reads files in the parent, with the user's rights, so the bundler is confined too (the PR #2 security review, C1 and M2). The project root is the nearest `package.json` directory at or above the entry, stopping before `$HOME` and `/` (neither can be the root), or the entry's own directory when there is none below them. Before the review it walked up to any `package.json`, including one in `$HOME` or `/tmp` (M2). Every path the bundler resolves is canonicalized (following symlinks and `..`) and must stay under the root. Only `.ts`, `.tsx`, `.js`, `.mjs`, `.cjs`, and `.json` are read. An absolute import of a host file, `../secret.txt`, a `.env`, `.pem`, or `.txt` file, or a `node_modules` symlink pointing out of the root fails the bundle, before anything reaches the guest. The error names the import, the importing file, and the resolved path, and never the file's contents. The check runs in a resolve hook and again on every file the bundler loads. Without it, an import inlined a host file into the bundle, and `--allow-read` meant nothing.

The worker process itself still has whatever filesystem rights the OS user has. The guarantee is "guest JavaScript has no API for it," plus careful path checks on the API we do expose. A bug in those checks is a sandbox bug. Landlock (Linux) and `sandbox-exec` (macOS) on the worker are the follow-up, and they are worth doing once the worker process exists, because they wrap the worker without wrapping the Python host. They are not decided. `fetch` moving to the parent means that follow-up does not also have to let the worker connect.

## Proposal: memory, CPU, and time

The JavaScriptCore watchdog timer is private SPI. The plan does not call it. Timeouts are applied from outside the engine.

### Linux worker

- The parent creates a cgroup v2 child under `SUGARBUN_CGROUP` and puts the worker pid in it.
- `memory.max` is the memory cap. The kernel kills the worker if the guest (or the engine) blows past it. That includes native allocations, not only the JavaScript heap.
- `cpu.max` is the CPU cap.
- The parent's timer sends `SIGKILL` to the worker's process group.

`SUGARBUN_CGROUP` has to be a directory the supervisor is allowed to create children in (a delegated cgroup). When it is set but missing or not writable, runs fail. **Since 2026-10-28 (Luke):** when it is not set at all (ECS Fargate has no cgroup delegation), runs do not fail; the memory cap is the parent's watchdog, which polls the worker's anonymous resident memory every 5 ms and kills its process group past the cap, and one-shot runs get `RLIMIT_CPU`. That cap is coarser than a cgroup (an allocation burst can overshoot between polls) and there is no CPU share limit. JavaScriptCore offers no heap cap, and `RLIMIT_AS` cannot stand in for one because the engine reserves tens of GiB of address space up front. `sugarbun info` reports `cgroup` or `watchdog`. A Python service that wants real caps sets this up once for the workers, and does not put its own pid in that leaf.

### Android shared library

There is no second process. `sugarbun_eval`, `sugarbun_run`, and `sugarbun_run_export` run JavaScriptCore on the calling thread, inside the host. A tight loop or a hard abort takes the host with it. Grants are not enforced, and `fetch`, `sugarbun.readText`, and `sugarbun.hostCall` are not installed. The selected memory mechanism is JavaScriptCore's `gcMaxHeapSize` (reported as `jsc-heap`). This `libjsc` does not export that symbol, and on jsc-android 2026004.0.1 the option is recorded and not enforced. The wall clock is `JSContextGroupSetExecutionTimeLimit`. That is a weaker boundary than the Linux worker. [Android](android.md) has the details. Linux and macOS are unchanged.

### macOS worker

No cgroups. The parent sets `setrlimit` for CPU time and uses the same process-group `SIGKILL` for wall clock. macOS rejects `RLIMIT_AS` (`EINVAL`), because a process already maps far more address space than any useful cap. So memory is a watchdog in the parent instead: it polls the worker's physical footprint every 5 ms and sends `SIGKILL` to the process group when it passes `--memory-mb`. **Known limitation:** an allocation burst between two polls can overshoot the cap before the kill lands. The macOS CLI ships with that coarser cap anyway. It is a real target. The hard cgroup cap is the glibc Linux binary.

### Both platforms

The worker exits as soon as its fd 3 channel to the parent closes, from a thread of its own, even while guest code spins. A supervisor that is killed outright (a cancelled caller, a `SIGKILL`) therefore never leaves a worker running. On Linux `PR_SET_PDEATHSIG` is a second way out. The CLI turns SIGTERM, SIGINT, and SIGHUP into a `SIGKILL` of the worker's group, then reaps it and removes its cgroup leaf.

### Why this is a second process

The parent must outlive the guest and must be a different process from the guest. Otherwise:

- A cgroup `memory.max` on the evaluating process is a cap on the host.
- `kill` of that process group is a kill of the host.
- A watchdog thread inside the guest process can be stalled by the same deadlock it is supposed to stop, and it cannot reliably kill its own stuck native call without help from outside.

So `sugarbun run` forks. The parent never enters JavaScriptCore. The child's process group contains the worker and nothing else.

## Embedding into Python

There is no in-process path. Every call that evaluates guest code runs it in a worker process, with the grants and caps the caller passed.

| Call | Where JS runs | Memory and CPU cap | Timeout | Host dies if the guest goes feral |
| --- | --- | --- | --- | --- |
| `sugarbun.run(path)` / `run_async` on a source file or a `.sugar` file | Worker process | cgroup or rlimit on the worker | Process-group kill | No |
| `sugarbun.Context.eval(...)` / `AsyncContext.eval(...)` | Worker process | cgroup or rlimit on the worker | Process-group kill | No |
| C ABI `sugarbun_run` | Worker process | cgroup or rlimit on the worker | Process-group kill | No |
| C ABI `sugarbun_eval` | Worker process | cgroup or rlimit on the worker | Process-group kill | No |
| `sugarbun.run(path, export=...)` / C `sugarbun_run_export` | Worker process | cgroup or rlimit on the worker | Process-group kill | No |
| `sugarbun.Worker.call` / `AsyncWorker.call` / C `sugarbun_worker_call` / `sugarbun serve` | A warm worker process, a fresh global context per call | cgroup on the worker for its whole life (macOS: memory watchdog, no `RLIMIT_CPU`) | Process-group kill of the worker, per call | No |

Preparing a source file (the lockfile check, the confined bundle, both checks) happens in the parent before the fork and is not the guest. `bundle` is not in this table: it does not evaluate the guest. Python calls spawn the CLI shipped in the wheel; the C ABI forks the CLI binary as the worker.

Practical consequences for a Python or C caller:

- Do not put the caller's pid in a worker cgroup leaf. Run it in a sibling inside the delegated tree (`scripts/setup-cgroup.sh` makes `<root>/host` for that).
- The GIL is released while a worker runs. sugarbun adds no pool, queue, or concurrency cap. The embedder (AgentFlow) owns concurrency policy, and each concurrent call is one more worker under its own caps.
- Cancelling an asyncio task, or Ctrl-C on a blocking call, sends SIGTERM to the CLI, which kills the worker's process group and cleans up. `fetch` works in `Context.eval` the same way as in `run`: through the parent, under the same allowlist.

## Warm workers

A warm worker (`sugarbun serve`, `Worker`, `sugarbun_worker_*`) is the same worker process with the same cgroup leaf or rlimits, process group, empty environment, and socketpair, kept for many calls of one bundle. What changes, and what holds:

- **Isolation between calls is a fresh global context, not a fresh process.** Each call creates a new JavaScriptCore context (on Linux, `jsc_context_new` also makes a new virtual machine), installs the host functions and the prelude, evaluates the bundle, and calls one export. Globals, module state, timers, and pending microtasks are gone when the call returns. The test suite checks that. What a fresh context does not undo is a guest that escapes JavaScriptCore into the worker process: that guest can affect the later calls of the same worker. That is why a worker is bound to one bundle by hash once it has loaded one, and why which caller shares a worker is the host's decision. Callers such as AgentFlow can keep one worker per tenant and toolkit.
- **Grants come only from the caller.** A bundle, its toolkit metadata included, grants nothing; a crafted `.sugar` that lists hosts in its metadata gets none of them. The worker gets grants at load, and each call may replace any of them (a missing override keeps the load-time grant; `allow_net: []` means none); environment values are read when the call starts. Every fetch thread of a call is stopped and joined before the call returns, and request ids keep increasing across calls, so a late answer to an earlier call's request can never settle a request of a later one.
- **Failures kill the process.** A call past its deadline, an OOM kill, a crash, a frame over the cap or malformed, a reused fetch id, or an internal error kills the worker's process group and reaps it; the next call fails with "the worker is gone". A guest exception, a non-JSON result, or a result over the stdout cap fails only that call.
- **Host calls.** `sugarbun.hostCall(name, payload)` is a frame to the parent, answered only by the embedder's handler for that call. SugarBun gives the names no meaning and holds no credentials. Payloads and answers are JSON, capped at the body cap; at most 8 wait at once; the call's deadline covers them, and an answer after it is dropped.
- **Output.** The guest's console output is captured inside the worker per call (head and tail, capped by `max_stderr_bytes`) and returned with the result frame. Neither it nor the result goes to the worker's stdout, and `sugarbun serve` writes only protocol lines on its stdout.
- **Lifetime.** The worker exits as soon as its channel closes, and on Linux `PR_SET_PDEATHSIG` is armed from a thread that lives as long as the worker, so the worker dies with the process that owns it even when the thread that called `spawn` has exited.

## Residual risk, stated plainly

- A bug in the parent's `fetch` checks is a connection the host did not grant. The channel from the worker is untrusted input. The OS sandbox follow-up (seccomp, an empty network namespace, Landlock, `sandbox-exec`) is how we shrink what a worker bug can still do. None of those are decided. A bug in the path canonicalizer is a breakout, up to the worker's OS rights.
- The worker may still read or write files that the OS user can reach if there is a bug in our path checks, because there is no kernel file policy yet.
- On Linux the worker loads the distro `libjavascriptcoregtk`. A bug there is a base-image bump. On macOS the worker uses the system framework, and the OS update is the bump.
- The parent treats stdout as the JSON return value. `console.log` is on stderr and is not parsed as the result. A killed child may leave a partial write. The parent treats a partial or missing JSON value as a failure.
- Denial of service against the parent (a huge `--args` value or a huge `.sugar` file) is a host-side limit. Cap the argument and the artifact. The worker is the same either way.
- The guest's output is capped in the host (the PR #2 security review, H2). Both pipes are read continuously, so the worker never stalls on a full pipe. Stdout is the result: anything over `--max-stdout-bytes` (1 MiB by default) kills the worker and fails the run with exit 4. Stderr keeps at most `--max-stderr-bytes` (1 MiB by default): the first half, a `[sugarbun: N bytes of stderr truncated]` marker, and the last half, so the guest's final error survives. The same caps apply in the CLI, the library's capture mode, the C ABI (`max_stdout_bytes`, `max_stderr_bytes`), and Python sync and async (`max_stdout_bytes`, `max_stderr_bytes`), which also caps its own reads.
- The parent's fetch threads are bounded (the PR #2 security review, H1). At most 8 are in flight, and a slot is held until its thread has exited, so fetch-and-abort churn cannot grow them. DNS and connect plus TLS each have a hard 5 s timeout. A run makes at most 1024 requests. Every request thread is joined before `run` returns, so none outlives a run in an embedding host. The exception is a DNS lookup that has timed out: `getaddrinfo` cannot be interrupted, so its helper thread holds the slot until it returns, and that bounds the wait.

## Packages and the sandbox

`bundle`, and `run` of a source file, read the installed `node_modules` in the parent, confined to the project root. They install nothing. That tree does not enter the worker. The worker receives one script. A `.sugar` run never sees the tree. sugarbun does not store the file, recompute a hash to compare with a claim, or decide whether the submitter was allowed to send it. A host that wants a lock keeps the bytes itself.

There is no cache of build products in v1 (question 41). A content hash on the artifact is a convenience for the host. sugarbun does not treat it as a lock.

A package that runs code at import time runs later, inside the worker, under the same grants as the tool. Bundling does not give it network, environment, or files. Those grants are the ones on `run`, and they are the same for a source file and a `.sugar` file.

Node built-ins are rejected before that. The resolve hook and the SWC visitor fail a bundle on `fs`, `node:fs`, a bare `process`, and the other names in the architecture note. A `.sugar` run repeats the SWC visitor on `code`. A package that needed a forbidden builtin to load does not enter the worker. A package named after a builtin (`events`, `buffer`, ...) that is installed in `node_modules` is ordinary code, bundled and run under the same grants as the tool. A guarded check (`typeof process !== 'undefined' && process.env...`) is a warning; the guarded code finds no `process` at runtime.

The check is static. `require(expr)`, `globalThis['process']`, and `eval` can hide a use. Those names are still missing at runtime: a bare use throws, and a computed lookup is `undefined`, instead of behaving like Node. The sandbox does not grow an `fs` to make the miss softer. The resolve hook runs only while bundling. The SWC pass is the part a `.sugar` file can still run, because it does not need the package tree.

## Outer wall, later

The macOS CLI and the glibc Linux CLI come first. After both exist, the microVM guest is an image with `libjavascriptcoregtk` installed, running that same binary. Debian 13 is the image this plan pins, so the soname matches. sugarbun's own caps still apply inside that guest, so a tool dies at 30 seconds even when the microVM would have let it run all day.

Nothing in the first cut builds a VMM, a guest image, or a kernel. The permission model does not change when the binary moves into a microVM. The microVM adds the kernel boundary the process sandbox does not have.
