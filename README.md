# sugarbun

sugarbun runs one sandboxed TypeScript or JavaScript tool and gives you JSON back.

> First working version, not published. Built and tested on glibc Linux (`libjavascriptcoregtk-6.0`). macOS passes the test suite in CI (GitHub's Apple Silicon runner) but nobody has run it by hand. What works, what is stubbed, and the open calls are in [docs/implementation.md](docs/implementation.md).

## Highlights

- The CLI is shaped like `deno run`, for tools that already live behind a sandbox.
- The engine is JavaScriptCore, the one already on the machine. Apple's framework on macOS. The distro `libjavascriptcoregtk` on Linux.
- Permissions start at deny. You name the host, the env var, or the file. Everything else stays off.
- Packages are a normal `package.json` and a lockfile, installed by you. sugarbun never runs npm. It bundles from your `node_modules`, reads only inside the tool's own directory, and refuses lockfile sources that aren't `https` registry tarballs. No `npm:` specifiers, no `jsr:`, no URL imports.
- The result is JSON on stdout. Logs stay on stderr. One run, one worker, then it exits.
- The core is Rust. Python can call it. The license is MIT.

## Overview

Deno is being deprecated. If your tools already sit behind `deno run` and `--allow-*`, you still need a sandbox to run them in. We want to preserve that system, mostly. sugarbun is that sandbox.

You hand it a `.ts`, `.js`, `.mjs`, or `.cjs` file, or a `.sugar` file you already bundled. It calls the default export. `JSON.stringify` of the return value is the only thing on stdout. The worker never opens a socket. `fetch` is a message to the parent, and the parent does the HTTP.

### What it is not

A few boundaries, so nobody has to guess.

- **Not Node.** No `fs`, no `process`, no `require("crypto")`. A package that needs a Node built-in fails the bundle, unless an npm package of that name (such as `buffer` or `events`) is installed. WebCrypto is a separate host API, and that one is in: `crypto.subtle`, `crypto.getRandomValues`, `crypto.randomUUID`.
- **Not a Deno clone.** The flags look familiar. There is no `Deno` namespace. `Deno.env.get` becomes `sugarbun.env.get`.
- **Not a browser.** No DOM. Timers, `AbortController`, `atob`/`btoa`, and `structuredClone` are there; the run deadline still bounds them.
- **Not a host, and not a trust platform.** sugarbun runs a file. It does not store it, sign it, or decide who was allowed to submit it. Hash locking and signing belong to whatever calls sugarbun. AgentFlow is the first of those.
- **Not Windows, and not a daemon.** macOS and Linux. One run, then exit.

Also not a package manager, a test runner, or a language server. Bundling a tool's own dependencies is part of running it. Publishing packages is somebody else's job. The full list is [Non-goals](docs/decisions.md#non-goals).

### Who made this

sugarbun is a project of [esconsulting-io](https://github.com/esconsulting-io). Copyright 2026. The license on this repository is [MIT](LICENSE).

On Linux the binary links `libjavascriptcoregtk` and GLib as shared libraries. Those stay under their own LGPL and BSD terms. We don't vendor them, and we don't statically link them. The details are in [docs/decisions.md](docs/decisions.md).

## Usage

A tool is a module whose default export is a function.

```ts
// hello.ts
export default function () {
  return "hello from sugarbun";
}
```

```bash
sugarbun run hello.ts
```

stdout:

```json
"hello from sugarbun"
```

`console.log` goes to stderr, so a log line can't sneak into the result. No allow flags means no network, no environment, and no filesystem. You opt in:

```bash
sugarbun run lookup.ts --allow-net=api.example.com
```

Coming from Deno, the file moves in front of the flags:

```bash
deno run --allow-net=api.example.com tool.ts
sugarbun run tool.ts --allow-net=api.example.com
```

Fetch, env, files, WebCrypto, npm, `check`, `.sugar`, limits, Python, and the rest of that translation are in [Getting started](docs/getting-started.md). They run from a source build today (see below).

## Installation

Not published yet. The wheel below is the target. Until then, build from source.

```bash
pip install sugarbun
```

That wheel is the install we are aiming at. It carries the `sugarbun` CLI, so Python `run` doesn't depend on `PATH`. macOS and glibc Linux. Not Windows.

On Linux you also install the distro `libjavascriptcoregtk`, with apt or yum. The wheel does not include that library, and we do not build WebKit. Debian 13 is the image this plan pins. Package names, the wheel policy, and what a future build needs are in [Prerequisites](docs/decisions.md#prerequisites).

From source on Linux:

```bash
sudo apt-get install libjavascriptcoregtk-6.0-dev
cargo build --release              # target/release/sugarbun
scripts/setup-cgroup.sh            # isolated runs need a delegated cgroup v2 (SUGARBUN_CGROUP)
```

On Linux a run fails closed unless `SUGARBUN_CGROUP` points at a delegated cgroup v2 directory and the caller runs inside that tree. `scripts/setup-cgroup.sh -- <command>` sets both up. Build and test details are in [CONTRIBUTING.md](CONTRIBUTING.md).

## Feedback and contributing

The useful work right now is the plan. Read [docs/decisions.md](docs/decisions.md) and react to it. A **proposal** there is a default, not a decision anyone has signed. If the default is wrong, say so on the open question.

How to build, test, and benchmark it is in [CONTRIBUTING.md](CONTRIBUTING.md).

## Further reading

- [Getting started](docs/getting-started.md) — the planned commands, with examples, and the Deno cheat sheet.
- [Decisions and open questions](docs/decisions.md) — settled calls, and the defaults still open. Benchmarks are listed there.
- [Order of work](docs/decisions.md#order-of-work) — macOS CLI, then glibc Linux, then a microVM guest that already has the library.
- [Implementation status](docs/implementation.md) — what the first version does, the defaults it took, and the calls it needs from Luke.
- [Benchmark results](bench/RESULTS.md) — measured against Deno on one Linux VM.
- [Architecture](docs/architecture.md) — the two processes, and why `fetch` lives in the parent.
- [Security](docs/security.md) — who the sandbox is for, and what it refuses to promise.
- [License](LICENSE)
