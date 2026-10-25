# Security

Planning notes for the sugarbun sandbox. The grants below are the model Luke described. The enforcement mechanics are a **proposal**, and the matching questions live in the [README](../README.md#open-questions).

## Threat model

The guest is untrusted. That includes a script a person typed, a script an agent wrote, and an AgentFlow tool pulled in from a user.

The host is trusted. The shell user, the Python process, and whatever launches `sugarbun` are allowed to see the guest, its source, and its output. sugarbun does not authenticate the host and does not try to hide the guest from it.

What the sandbox is for:

- The guest does not open network connections except `fetch` to a hostname the host listed.
- The guest does not read environment variables except names the host listed.
- The guest does not read files except under prefixes the host listed, and does not write files.
- A guest that loops, allocates, or hangs dies inside a memory cap, a CPU cap, and a wall-clock cap, and the host survives.

What the sandbox is not for:

- A hostile host. If the caller is malicious, the game is already over.
- Supply-chain compromise of sugarbun, SWC, or the JavaScriptCore we link. On Linux that is the pinned build. On macOS that is the system framework.
- CPU speculation bugs, and other hardware attacks that need a kernel boundary. A microVM is the later milestone for that, after the macOS CLI and the glibc Linux CLI exist. sugarbun does not implement Firecracker or gVisor.
- A malicious package that the host chose to install. The sandbox still contains the bundle. It does not review the registry.
- Hiding one trusted in-process eval from another inside the same process. They share an address space.

## Grants

| Resource | Default | How the guest gets it | Host surface |
| --- | --- | --- | --- |
| Network | Denied | `--allow-net=<host>` | `fetch` |
| Environment | Denied | `--allow-env=<NAME>` | `sugarbun.env.get` |
| File read | Denied | `--allow-read=<prefix>` | `sugarbun.readText`, `sugarbun.readBytes` |
| File write | Denied | No flag in the first cut | No function |
| Memory | Capped | `--memory-mb` | Enforced outside JS |
| CPU | Capped | `--cpu` | Enforced outside JS |
| Wall clock | Capped | `--timeout-s` | Enforced outside JS |

A missing flag is a deny, not a prompt. Bare `--allow-net` or bare `--allow-env` grants nothing. Names and hosts are explicit.

Recommended starting cap for an agent tool: 128 MiB, one CPU, 30 seconds. Those numbers are a default to change, not a measurement.

## Proposal: network

`fetch` is implemented in Rust on the worker. The JavaScript global calls back into the host. There is no socket, HTTP client, or DNS API anywhere else on the guest global object.

For each request, including each redirect:

1. Parse the URL. Require `https`.
2. Compare the hostname to the allowlist. Exact match. No wildcards in the first cut.
3. Resolve and connect only if the address is not loopback, link-local, a private range, or a cloud metadata address. An opt-in flag can relax that for a lab.
4. Cap redirects (five), and cap the request body and the response body (1 MiB each).
5. Stop when the run's deadline hits, even if the peer is slow.

No cookies are stored. The script may set request headers.

This is an application allowlist. It holds only because the guest has no second way onto the network. A kernel-level block (network namespace, seccomp, a firewall) is out of the first cut. The later microVM milestone is the place to get that guarantee. The guest image there installs `libjavascriptcoregtk` and runs the glibc binary. The CLIs do not wait on it.

npm install and the registry are not this allowlist. They happen in the supervisor, before the worker exists, and only by reading a tree the caller already installed. The guest cannot `fetch` the registry unless the host put that host on `--allow-net`. Bundling itself does not use `fetch`.

## Proposal: environment

The worker process is started with an empty environment. Granted names are not copied into the process environment. The guest reads them through `sugarbun.env.get`, and that function only returns names passed to `--allow-env`. There is no `Deno.env` and no `process.env`. A name that was not granted reads as missing.

The trusted in-process engine applies the same filter in the `sugarbun.env` binding. It does not install the host's `environ` as a JavaScript object.

## Proposal: files

`sugarbun.readText` and `sugarbun.readBytes` canonicalize the path and require the result to sit under a granted prefix. A symlink that hops out of the prefix fails. `..` fails the same way, because canonicalization happens first.

There is no write, delete, or directory listing function in the first cut.

The worker process itself still has whatever filesystem rights the OS user has. The guarantee is "guest JavaScript has no API for it," plus careful path checks on the API we do expose. A bug in those checks is a sandbox bug. Landlock (Linux) and `sandbox-exec` (macOS) on the worker are the follow-up, and they are worth doing once the worker process exists, because they wrap the worker without wrapping the Python host.

## Proposal: memory, CPU, and time

The JavaScriptCore watchdog timer is private SPI. The plan does not call it. Timeouts are applied from outside the engine.

### Linux worker

- The parent creates a cgroup v2 child under `SUGARBUN_CGROUP` and puts the worker pid in it.
- `memory.max` is the memory cap. The kernel kills the worker if the guest (or the engine) blows past it. That includes native allocations, not only the JavaScript heap.
- `cpu.max` is the CPU cap.
- The parent's timer sends `SIGKILL` to the worker's process group.

`SUGARBUN_CGROUP` has to be a directory the supervisor is allowed to create children in (a delegated cgroup). Isolated runs fail if it is missing or not writable. They do not fall back to an unlimited process. A Python service that wants real caps sets this up once for the workers, and does not put its own pid in that leaf.

### macOS worker

No cgroups. The parent sets `setrlimit` for address space and CPU time, and uses the same process-group `SIGKILL` for wall clock. Address-space rlimits are a blunt instrument (they count more than the JS heap, and they fail allocations in our own code too). The macOS CLI ships with that coarser cap anyway. It is a real target. The hard cgroup cap is the glibc Linux binary.

### Why this is a second process

The parent must outlive the guest and must be a different process from the guest. Otherwise:

- A cgroup `memory.max` on the evaluating process is a cap on the host.
- `kill` of that process group is a kill of the host.
- A watchdog thread inside the guest process can be stalled by the same deadlock it is supposed to stop, and it cannot reliably kill its own stuck native call without help from outside.

So `sugarbun run` forks. The parent never enters JavaScriptCore. The child's process group contains the worker and nothing else.

## Embedding into Python

This is the sharp edge of the bindings plan.

| Call | Where JS runs | Memory and CPU cap | Timeout | Host dies if the guest goes feral |
| --- | --- | --- | --- | --- |
| `sugarbun.run(...)` | Worker process | cgroup or rlimit on the worker | Process-group kill | No |
| `sugarbun.Context.eval(...)` | The Python process | None that spare Python | None that spare Python | Yes |
| C ABI `sugarbun_eval` | The caller process | Same as `Context` | Same as `Context` | Yes |

`Context` and the C ABI exist so a trusted tool, a test, or a same-trust extension can evaluate JavaScript without a process hop. They are the wrong API for AgentFlow tools and for any other guest we do not trust. The Python default is `run`, which spawns the CLI shipped in the wheel.

Practical consequences for an in-process caller:

- Do not put the Python pid in the sugarbun cgroup.
- Do not point the process-group kill at the interpreter.
- Expect a runaway script to pin a core and to allocate until the host is in trouble.
- There is no cancellation that saves the host. Cancellation of `run` is `SIGKILL` on the worker. Cancellation of `Context.eval` is not a feature in the first cut.

The worker's grants still apply in-process: `fetch`, env, and file reads honor the same allowlists. What you lose in-process is the hard stop, not the permission checks. Both matter. The hard stop is the one that cannot be faked inside the host address space.

## Residual risk, stated plainly

- A bug in the `fetch` allowlist or the path canonicalizer is a breakout, up to the worker's OS rights. The OS sandbox follow-up (Landlock, `sandbox-exec`) is how we shrink that.
- The worker may still read files that the OS user can read if there is a bug in our code, because the first cut does not add a kernel file policy.
- On Linux the worker loads the distro `libjavascriptcoregtk`. A bug there is a base-image bump. On macOS the worker uses the system framework, and the OS update is the bump.
- The parent treats stdout as the JSON return value. `console.log` is on stderr and is not parsed as the result. A killed child may leave a partial write. The parent treats a partial or missing JSON value as a failure.
- Denial of service against the supervisor itself (a huge `--args` value, or a huge package install) is a host-side limit. Cap the argument at a megabyte. The install runs outside the worker, and a runaway install is the supervisor's problem to bound.

## Packages and the sandbox

The supervisor runs the package install and reads `node_modules` as the host. That is not a guest file grant, and it is not a curated or vendored tree. Once the script is emitted, the worker does not need those paths. The install can talk to the registry. The guest cannot, unless the tool's own `fetch` was granted that host.

A package that runs code at import time runs later, inside the worker, under the same grants as the tool. Bundling does not give it network, environment, or files.

Node built-ins are rejected before that. The resolve hook and the SWC visitor fail the bundle on `fs`, `node:fs`, a bare `process`, and the other names in the architecture note. A package that needed them to load does not enter the worker.

The check is static. `require(expr)`, `globalThis['process']`, and `eval` can hide a use. Those names are still missing at runtime, and the use fails loudly instead of behaving like Node. The sandbox does not grow an `fs` to make the miss softer.

The cache of finished bundles, if we keep one (question 41), lives outside the sandbox. The guest cannot write it.

## Outer wall, later

The macOS CLI and the glibc Linux CLI come first. After both exist, the microVM guest is an image with `libjavascriptcoregtk` installed, running that same binary. Debian 13 is the image this plan pins, so the soname matches. sugarbun's own caps still apply inside that guest, so a tool dies at 30 seconds even when the microVM would have let it run all day.

Nothing in the first cut builds a VMM, a guest image, or a kernel. The permission model does not change when the binary moves into a microVM. The microVM adds the kernel boundary the process sandbox does not have.
