# SugarBun

<picture>
  <source media="(max-width: 600px)" srcset="docs/assets/brand/hero-mobile-dark.png">
  <img src="docs/assets/brand/hero-dark.png" alt="SugarBun by ES Consulting. A function in. JSON out. Run JavaScript and TypeScript with explicit access grants." width="1200">
</picture>

**Run JavaScript and TypeScript tools from your application. Pass JSON in, get
JSON back, and decide what each tool can access.**

SugarBun is a Rust host around JavaScriptCore, the JavaScript engine used by
WebKit. On Linux and macOS it runs your function in a separate worker process,
keeps logs separate from results, and exposes network, environment and file APIs
through explicit grants. Use it from the command line, Python, Rust or C.
SugarBun is built by [ES Consulting](https://github.com/esconsulting-io).

**Status:** experimental prerelease. These docs describe the RC2 source
candidate. Follow the source setup below to try it; the
[release list](https://github.com/esconsulting-io/sugarbun/releases) is the
inventory of available downloads. The older RC1 release has been withdrawn
from distribution and predates the changes shown here. Check the
[changelog](CHANGELOG.md) and your installed `sugarbun --version` when using
a release. Platform security boundaries differ—see [security](#security-and-limits).

[Quickstart](#quickstart) · [Python](#use-it-from-python) ·
[Toolkits](#turn-functions-into-tools) · [Permissions](#grant-only-the-access-a-tool-needs) ·
[Workers](#reuse-a-worker-when-it-makes-sense) · [Documentation](#documentation-that-travels-with-the-binary)

## Why SugarBun?

Applications often need to run a small piece of code: an agent's tool, a data
transformation, a user-defined calculation, or a reusable automation step.
SugarBun gives that code a function-shaped interface while the host keeps
control of permissions, execution limits and lifecycle.

- **A predictable result contract.** A default export receives one JSON value
  and returns JSON. Promises are awaited; `console` output goes to stderr.
- **Access chosen by the host.** Network destinations, environment names and
  readable paths start with no grants. A tool or its metadata cannot grant
  itself access.
- **Tools you can inspect.** Named exports become callable toolkit functions.
  Inspect their parameter schemas and diagnostics without executing them.
- **One-shot or reusable execution.** Start a fresh worker for a run, reuse a
  worker for repeated calls, or explicitly retain JavaScript state within a
  trusted session.
- **An embeddable interface.** Python offers sync and asyncio APIs; Rust and C
  interfaces support applications that need lower-level integration.
- **Preparation you can keep.** Bundle source into a `.sugar` artifact and run
  it again without repeating source bundling.

SugarBun has a focused runtime surface. It does not provide a web server,
package manager, browser DOM, or a complete Node.js, Bun or Deno environment.
Its permission flags may look familiar to Deno users, but existing programs
must use the [APIs SugarBun actually provides](docs/reference/javascript.md).

## Quickstart

The first example runs offline: no API key, npm dependency or network grant.
To build the current source, install Git and [rustup](https://rustup.rs/);
the repository selects its Rust compiler through `rust-toolchain.toml`.

On Ubuntu 24.04 or Debian 13, install the native prerequisites:

```sh
sudo apt-get update
sudo apt-get install build-essential pkg-config git python3 python3-venv libjavascriptcoregtk-6.0-dev
```

On macOS, install the Command Line Tools with `xcode-select --install`.
Then build on either platform:

```sh
git clone https://github.com/esconsulting-io/sugarbun.git
cd sugarbun
cargo build --locked --release -p sugarbun-cli
export PATH="$PWD/target/release:$PATH"
sugarbun --version
sugarbun info
```

**Before running on Linux:** strict mode requires Landlock ABI 3 or newer,
seccomp, and permitted user/network namespaces (normally Linux 6.2+).
Ubuntu may also require the
[per-executable AppArmor setup](docs/guides/deployment.md#linux-user-namespace-policy).
Follow that setup and confirm `sugarbun info` reports strict confinement
available with all three layers active. An unsupported host fails closed.
macOS strict uses a Nono Seatbelt profile; `info` must report `seatbelt: true`.
The platform policies differ as described [below](#security-and-limits).

Save this as `hello.ts`:

```ts
export default function (args: { name: string }) {
  console.log("running hello");
  return { greeting: `Hello, ${args.name}!` };
}
```

```sh
sugarbun run hello.ts --args '{"name":"Ada"}'
# stdout: {"greeting":"Hello, Ada!"}
# stderr: running hello

sugarbun eval '1 + 1'
# stdout: 2
```

The returned value is the result; logs do not corrupt its JSON. A thrown error
or non-JSON result fails the run. TypeScript annotations are stripped rather
than type-checked. For release archives, Python package installation and
troubleshooting, see [installation](docs/installation.md).

## Use it from Python

Install the [Python binding and matching CLI](docs/installation.md#build-the-python-binding)
(Python 3.9+), then use the same `hello.ts`:

```python
import sugarbun

result = sugarbun.run("hello.ts", args={"name": "Ada"}, timeout_s=5)
print(result.value)   # {'greeting': 'Hello, Ada!'}
print(result.stderr)  # running hello

ctx = sugarbun.Context(timeout_s=5)
assert ctx.eval("[1, 2, 3].map(n => n * 2)") == [2, 4, 6]
```

`run` returns a `RunResult` containing the decoded value, JSON text and captured
stderr. `Context.eval` returns the decoded value directly. Guest errors, limits
and sandbox failures have distinct exception types under `SugarbunError`;
a missing CLI raises `CliNotFoundError` separately.

The asyncio API uses the same execution model:

```python
import asyncio
import sugarbun

async def main():
    result = await sugarbun.run_async("hello.ts", args={"name": "Ada"})
    assert result.value == {"greeting": "Hello, Ada!"}

asyncio.run(main())
```

Cancellation terminates the CLI/worker. Your application owns concurrency and
admission limits; SugarBun does not create an automatic worker pool. The
[Python guide](docs/guides/python.md) and [API reference](docs/reference/python.md)
cover errors, artifacts and complete sync/async signatures.

## Turn functions into tools

A toolkit exposes named functions instead of one default export. Save `math.ts`:

```ts
/** Add two numbers. */
export function add(a: number, b: number): number {
  return a + b;
}
```

```sh
sugarbun inspect math.ts
# JSON describing tools, parameter schemas and diagnostics; no tool is executed

sugarbun run math.ts --export add --args '{"a":2,"b":3}'
# stdout: 5

sugarbun bundle math.ts --toolkit -o math.sugar
sugarbun run math.sugar --export add --args '{"a":2,"b":3}'
# stdout: 5
```

Named arguments are keyed by parameter name. Inspection is useful when exposing
tools to an agent or presenting a form, but its schemas come from syntax, not
the TypeScript compiler: unsupported types, including aliases and unions, fall
back to a string schema. Inspect and validate the result before relying on it.

A `.sugar` file contains JavaScript source and metadata, not machine code or
permissions. The host supplies grants on each execution and is responsible for
artifact provenance. See [toolkits](docs/guides/toolkits.md),
[artifact format](docs/reference/artifacts.md) and [npm compatibility](docs/guides/npm.md).

## Grant only the access a tool needs

Grants start empty. For example, a tool sees an environment variable only when
the host explicitly exposes it:

```sh
SUGARBUN_DEMO=hello sugarbun eval 'sugarbun.env.get("SUGARBUN_DEMO")' --allow-env=SUGARBUN_DEMO
# stdout: "hello"
```

| Capability | Example grant | Scope |
| --- | --- | --- |
| HTTPS requests | `--allow-net=api.example.com` | Exact hostname on port 443; use `HOST:PORT` for another port |
| Environment values | `--allow-env=APP_REGION` | Only named values, through `sugarbun.env.get` |
| File reads | `--allow-read=/absolute/data` | Bounded regular-file reads beneath the granted path; no list API |
| File writes | `--allow-write=/absolute/out` | Create, overwrite, append, insert lines, mkdir, remove and rename beneath the granted directory (or on one granted file), performed by the parent |

Destinations are checked again on redirects; private and metadata addresses are
blocked unless explicitly allowed. File reads require supported local
filesystems. Allowing a host does not make its API read-only or prevent a tool
from sending data to it. The [permission guide](docs/guides/permissions.md)
explains exact matching, private-address exceptions and per-call overrides.

For privileged application work, use `sugarbun.hostCall(name, payload)` with a
host-side handler. Keep credentials in your application and expose a narrow
operation—for example, the authenticated customer's order status. The handler
must validate the operation, payload and session; callback code remains trusted
host code with its own deadlines and side effects. Follow the complete
[authorized host-operation example](docs/guides/host-calls.md). Host calls can
also carry bytes, such as a `Float32Array` tensor, and `sugarbun.hostStream`
moves larger data in chunks; the [SqueezeNet example](examples/onnx-squeezenet/README.md)
runs ONNX inference in the host this way.

## Reuse a worker when it makes sense

A warm worker keeps a process alive for repeated calls of one bundle:

```python
import sugarbun

with sugarbun.Worker.spawn() as worker:
    worker.load_source("export function twice(n: number) { return n * 2; }")
    assert worker.call("twice", {"n": 4}).value == 8
    assert worker.call("twice", {"n": 9}).value == 18
```

By default, each call creates a fresh JavaScript context. Opt into
`Worker.spawn(stateful=True)` to preserve module globals and `globalThis`, such
as initialized libraries or session state. Calls are serialized within a worker;
the context manager closes and reaps it.

A fresh JavaScript context does not reset the whole process. Use a worker for
one trusted session and bundle; close and respawn across untrusted callers.
Removing a grant cannot erase previously delivered data or cancel already
admitted work. Timeout, crash or protocol failure requires a new worker.
The [worker guide](docs/guides/workers.md) covers stateful behavior, async workers,
grant replacement and recovery. See [benchmarks](bench/README.md) for reproducible
cold/warm measurements and their hardware/revision limits.

## How execution fits together

<picture>
  <source media="(max-width: 600px)" srcset="docs/assets/diagrams/overview-mobile.png">
  <img src="docs/assets/diagrams/overview.png" alt="Python, CLI, or C calls SugarBun. SugarBun prepares JS/TS source; JavaScriptCore runs the function in a separate worker; JSON returns and logs stay on stderr. The parent brokers granted network access and file reads. Linux and macOS strict use different kernel policies; compatibility mode opts out." width="1200">
</picture>

1. **Prepare.** The calling process bundles source or validates an artifact
   before the worker starts; worker limits do not apply to this step.
2. **Run.** The supervisor starts a JavaScriptCore worker, applies the platform's
   restrictions and invokes the selected function.
3. **Broker access.** The parent validates network and file requests against
   grants. Application host callbacks execute in the trusted host.
4. **Return or terminate.** JSON results and stderr are collected separately;
   execution failures and deadlines are handled outside the JavaScript engine.

The [architecture guide](docs/architecture.md) explains these boundaries. For
native integrations, see the [C ABI and ownership example](docs/reference/c-abi.md)
and [Rust embedding design](docs/design.md).

## Security and limits

Process isolation, API permissions, resource limits and kernel restrictions
are separate layers. They provide different protection on each platform:

| Platform / mode | Execution boundary | Kernel restrictions |
| --- | --- | --- |
| Linux strict (default) | Separate worker process | seccomp syscall filter, empty network namespace and Landlock filesystem restrictions; startup fails if unavailable |
| Linux/macOS compatibility (explicit opt-in) | Separate worker process | Worker kernel restrictions are disabled; API grants remain checked |
| macOS strict (default) | Separate worker process | Nono Seatbelt filesystem/network/process/IPC restrictions; startup fails if unavailable |
| Android library | In-process, internal research only | No worker confinement or enforced grants; public binaries are blocked pending engine provenance |

Linux and macOS strict restrict native worker operations as well as guest APIs.
Nono supplies Landlock on Linux and Seatbelt on macOS; Linux also keeps its
seccomp filter and empty network namespace. Both retain specific runtime
operations and read-only resources, rather than claiming identical policies. The [security model](docs/security.md) gives the complete
policy and limitations; no sandbox guarantees protection against every engine,
kernel or host-policy bug.

Runs have configurable memory, wall-time, output and request-body limits:

```sh
sugarbun run hello.ts --args '{"name":"Ada"}' --timeout-s=5 --memory-mb=128
```

Linux uses delegated cgroup v2 when configured, otherwise a memory watchdog;
macOS uses a watchdog. A watchdog can overshoot between polls. Preparation runs
in the calling process, outside worker limits, so a guest timeout is not an
end-to-end request deadline.
Callbacks and external side effects need application-level controls. Read
[deployment guidance](docs/guides/deployment.md) before accepting hostile inputs.

## Runtime and platform compatibility

SugarBun provides ECMAScript through JavaScriptCore plus `fetch`, timers, URL and
text APIs, streams, selected WebCrypto operations, WebAssembly and its own
permission-aware APIs. HTTPS responses are buffered before reaching the guest;
this is not incremental network streaming. Node built-ins, `process`, `require`,
the DOM and the `Deno` namespace are unavailable. Installed npm packages must
work within this [runtime API surface](docs/reference/javascript.md).

Linux glibc x86_64/aarch64 and macOS have source build paths. Linux depends on
the distro's JavaScriptCoreGTK 6.0 runtime; macOS uses the system framework.
Windows and Linux musl are unsupported. Available release architectures and
wheel compatibility must be checked against the
[platform/distribution matrix](docs/installation.md#platform-and-distribution-matrix)
and actual release assets. Linux wheels are not portable manylinux wheels;
Android is not a supported untrusted-code deployment target.

## Documentation that travels with the binary

The executable includes version-matched guides, so help works without internet
access or a source checkout:

```sh
sugarbun help
sugarbun help run
sugarbun help permissions
sugarbun help workers
sugarbun help topics
```

| What you want to do | Guide |
| --- | --- |
| Install, run a first tool and troubleshoot | [Installation](docs/installation.md) · [Getting started](docs/getting-started.md) |
| Embed in Python or C | [Python](docs/guides/python.md) · [Python API](docs/reference/python.md) · [C ABI](docs/reference/c-abi.md) |
| Build and expose tools | [Toolkits](docs/guides/toolkits.md) · [npm](docs/guides/npm.md) · [Host operations](docs/guides/host-calls.md) |
| Operate workers safely | [Workers](docs/guides/workers.md) · [Permissions](docs/guides/permissions.md) · [Deployment](docs/guides/deployment.md) |
| Understand internals and tradeoffs | [Architecture](docs/architecture.md) · [Security](docs/security.md) · [Benchmarks](bench/README.md) |
| Explore integrations | [Examples](examples/README.md) · [Full documentation index](docs/README.md) |

## Contributing and support

Bug reports, documentation improvements and focused pull requests are welcome.
Start with [CONTRIBUTING.md](CONTRIBUTING.md) for the development setup and
platform prerequisites. From a prepared checkout, `scripts/ci.sh` runs the
source validation suite; `python3 scripts/check-docs.py` checks documentation.
CI also covers installed artifacts, dependency advisories, native sanitizers
and parser fuzzing. See [security-check maintenance](scripts/security/README.md).

For bugs, open a [GitHub issue](https://github.com/esconsulting-io/sugarbun/issues)
with your version, platform, redacted `sugarbun info` and a minimal reproducer.
For vulnerabilities, follow [SECURITY.md](SECURITY.md) instead of posting details
publicly. No response time or long-term support period is promised for this
prerelease. Larger changes should start with an issue discussing the approach.

## License

SugarBun is licensed under [MIT](LICENSE). Linked and bundled dependencies keep
their own licenses; see [distribution license provenance](licenses/README.md).
The [visual asset notes](docs/assets/README.md) describe the SugarBun identity,
ES Consulting artwork and font provenance; the code license does not grant
trademark rights.
