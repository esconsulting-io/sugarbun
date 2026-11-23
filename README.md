# SugarBun

It's like [bun](https://bun.com) but smaller and sweeter. 

SugarBun runs one TypeScript or JavaScript module, in a safe way, and gives you JSON back. It is a drop in replacement for `deno run` and a much simpler way to run JavaScript/Typescript than using `jsc` directly. 

Oh and did we mention it's a lot safer? 

## Highlights

- Simple CLI based on `deno run`. It'll even bundle your module all together for you so you don't have to do it yourself. 
- The engine is JavaScriptCore, which you likely already have on your machine. It's built into macOS or a simple package install on Linux.
- Permissions start at deny. You have to opt-in to access anything else like network, environment variables, or files. Everything stays off. `--allow-read=DIR` and `--allow-write=DIR` open a directory tree, with Deno's async file calls (`sugarbun.readTextFile`, `writeTextFile`, `readDir`, `walk`, ...).
- Packages are a normal `package.json` and a lockfile, installed by you. SugarBun never runs npm. It bundles from your `node_modules`, reads only inside the tool's project root (the nearest `package.json` directory, never `$HOME` or `/`), and refuses lockfile sources that aren't `https` registry tarballs.
- The result is JSON on stdout. Logs stay on stderr. One run, one worker, then it exits.
- Toolkits: a module whose exported functions are tools, in AgentFlow's JSDoc format. `sugarbun inspect` reports their names, schemas, and raw tags without running anything, `sugarbun run --export NAME` calls one, and a warm worker (`sugarbun serve`, Python `Worker`) is bound to one bundle and runs every call in a fresh JavaScript context. Grants come only from the caller; tools can call back to the host with `sugarbun.hostCall`. See [Toolkits](docs/getting-started.md#toolkits).
- The core is Rust. Python can call it. The license is MIT.

## Overview

JavaScript/Typescript are unique languages in a developer's toolbox. Because of the unique browser ecosystem, there are these magic bundlers that allow you to essentially have one source file that includes any dependent library you want to pull in automatically. Imagine a python file, `analyze.py`, that analyzes some data but it starts with the entire source code of pandas as a global at the top of the file and then executes. That would never work right but in JavaScript. Yea, that's really how it works. 

So if you can run it securely it's a great way for you to just run a bunch of one-off code whether it's an agent writing it on the fly or it's a developer shipping it to you. 

For years, we used the amazing Deno runtime to run this stuff and SugarBun is designed to be as much of a drop-in replacement for `deno run` as we could get.  If you need javascript/typescript tools to run, you need a sandbox to run them in.  SugarBun is that sandbox.

You hand it a `.ts`, `.js`, `.mjs`, or `.cjs` file, or a `.sugar` file you already bundled. It calls the default export. `JSON.stringify` of the return value is the only thing on stdout. The worker never opens a socket. `fetch` is a message to the parent, and the parent does the HTTP.

### What it is not

Does that sound great? Well, it also means there are several things SugarBun is not going to do for you. 

- **Not Node.** No `fs` (the file calls live on `sugarbun`), no `process`, no `require("crypto")`. A package that needs a Node built-in fails the bundle, unless an npm package of that name (such as `buffer` or `events`) is installed. We inject some polyfills so check out the documentation but generally no Node apis are available. 
- **Not a browser.** No DOM. Timers, `AbortController`, `atob`/`btoa`, `structuredClone`, Web Streams (`ReadableStream`, `TransformStream`, `TextDecoderStream`, ...), `Blob`, `File`, and `FormData` are there; the run deadline still bounds them. `Response.body` is a `ReadableStream`, but a response arrives whole, not chunk by chunk.


Also not a package manager, a test runner, or a language server. If you want those things then you are writing a whole JavaScript/Typescript application and you are in the wrong place (maybe get the bun without all the sugar).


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

Runnable examples, including the Vercel AI SDK against OpenRouter, are in [examples/](examples/README.md).

## Installation

Not published yet. The wheel below is the target. Until then, build from source. Tagged releases will attach Linux wheels, CLI tarballs (x86_64 and aarch64), and Android `libsugarbun.so` tarballs to a GitHub Release; how that works, and the one-time PyPI and macOS signing setup, is in [Releasing](docs/releasing.md). Embedding the Android library is in [Android](docs/android.md).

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

On Linux the memory and CPU caps are a cgroup when `SUGARBUN_CGROUP` points at a delegated cgroup v2 directory and the caller runs inside that tree; `scripts/setup-cgroup.sh -- <command>` sets both up. Without it (ECS Fargate, say) the supervisor falls back to a memory watchdog; `sugarbun info` says which applies. Build and test details are in [CONTRIBUTING.md](CONTRIBUTING.md).



### Who made this

Sugarbun is a project of [esconsulting-io](https://github.com/esconsulting-io). Copyright 2026. The license on this repository is [MIT](LICENSE).

On Linux the binary links `libjavascriptcoregtk` and GLib as shared libraries. Those stay under their own LGPL and BSD terms. We don't vendor them, and we don't statically link them. The details are in [docs/decisions.md](docs/decisions.md).

