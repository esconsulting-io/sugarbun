# sugarbun

sugarbun runs one sandboxed TypeScript or JavaScript tool and hands you back JSON.

Deno is being deprecated. If your tools already live behind `deno run` and `--allow-*`, you need a new place to run them, and you need it to stay a sandbox. sugarbun is that place. The CLI is shaped like `deno run`. The engine is JavaScriptCore: the system framework on macOS, the distro `libjavascriptcoregtk` on Linux. Permissions are default-deny. Packages are ordinary npm, from a `package.json` and a lockfile. The core is Rust. Python can call it. The license is MIT.

**Nothing here ships yet.** This repository is the plan. The commands below are the design, not a release. There is no binary and no wheel today.

## What sugarbun is not

- **Not Node.** No `fs`, no `process`, no `Buffer` unless we later polyfill that one name, no `require("crypto")`. A package that needs a Node built-in fails the bundle. WebCrypto (`crypto.subtle`, `crypto.getRandomValues`, `crypto.randomUUID`) is a separate host API, and it is in.
- **Not a Deno clone.** The flags look familiar. There is no `Deno` namespace. `Deno.env.get` becomes `sugarbun.env.get`. `Deno.readTextFile` becomes `sugarbun.readText`.
- **Not a browser.** You get the ECMAScript that JavaScriptCore already implements, plus `fetch`, WebCrypto, and a small `sugarbun` host API. No DOM. No `setTimeout` in the first cut.
- **Not a host, and not a trust platform.** sugarbun runs a file. It does not store it, sign it, or decide who was allowed to submit it. Hash locking and signing belong to the thing that calls sugarbun. AgentFlow is the first of those.
- **Not Windows.** macOS and Linux.
- **Not a daemon.** One run, one worker, then exit. A warm process that keeps untrusted tools in memory is out.

It is also not a package manager, a test runner, or a language server. Bundling a tool's dependencies is part of running it. Publishing packages is not.

## Getting started

Every example on this page is the planned contract. The project is not implemented, so none of these commands run today.

A tool is a module with a default export, and that export is a function. sugarbun calls it. `JSON.stringify` of the return value is the only thing on stdout. `console.log` and `console.error` go to stderr, so a log line cannot corrupt the result. A throw leaves stdout empty, prints the error on stderr, and exits non-zero. The return value has to be JSON: null, bool, number, string, array, or object. A function, a bigint, or `undefined` fails the run.

With no allow flags, the function has no network, no environment variables, and no filesystem.

### Install

Planned, not published.

The CLI is a single `sugarbun` binary. macOS comes first and uses the JavaScriptCore framework that is already on the machine. Linux is a glibc build that dynamically links the distro `libjavascriptcoregtk` package. Debian 13 is the image this plan pins. You install that package with apt or yum. sugarbun does not ship it and does not build WebKit.

```bash
sugarbun run hello.ts
```

Python is the other way in. The planned install is a wheel that carries the CLI, so `run` does not depend on `PATH`.

```bash
pip install sugarbun
```

On Linux that wheel documents a runtime dependency on `libjavascriptcoregtk`. It does not vendor the library.

### Hello world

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

```ts
export default function () {
  console.log("this is a log");
  return { ok: true, n: 2 };
}
```

stdout is `{"ok":true,"n":2}`. stderr gets `this is a log`.

### Permissions

Bare flags grant nothing. Names and hosts are exact. The same flags work on a `.ts` file and on a `.sugar` file.

```bash
sugarbun run lookup.ts --allow-net=api.example.com
sugarbun run show-env.ts --allow-env=API_TOKEN
sugarbun run read-note.ts --allow-read=./notes
```

`--allow-read` is read only. There is no write flag in the first cut.

### Environment

There is no `Deno.env` and no `process.env`. The worker process does not inherit the caller's environment. Granted names are read through the host API.

```ts
// show-env.ts
export default function () {
  console.log("reading the token");
  return sugarbun.env.get("API_TOKEN");
}
```

```bash
sugarbun run show-env.ts --allow-env=API_TOKEN
```

stdout is the JSON string of the token, or `null` if that name was not granted. stderr gets `reading the token`. `sugarbun.env.get("OTHER")` is `null` in that same run.

### Read a file

```ts
// read-note.ts
export default function () {
  return sugarbun.readText("./notes/hello.txt");
}
```

```bash
sugarbun run read-note.ts --allow-read=./notes
```

A path outside `./notes` fails, including through a symlink. Bytes are `sugarbun.readBytes`. There is no directory listing and no write.

### Fetch

`fetch` is denied unless you name the host. The worker does not open the connection. It sends the request to the parent, and the parent is what enforces the allowlist.

```ts
// lookup.ts
export default async function () {
  const response = await fetch("https://api.example.com/v1/items");
  return await response.text();
}
```

```bash
sugarbun run lookup.ts --allow-net=api.example.com
```

`fetch("https://other.example.com")` fails in that run. The planned rule is hostnames, `https` only, and a redirect checked again against the same list. The full rule is [question 10](docs/decisions.md#open-questions).

### WebCrypto

WebCrypto is on the global object. It is not a permission, and it is not Node's `crypto` module. `require("crypto")` and `node:crypto` still fail the bundle.

```ts
// digest.ts
export default async function () {
  const nonce = crypto.getRandomValues(new Uint8Array(16));
  const id = crypto.randomUUID();
  const digest = await crypto.subtle.digest("SHA-256", nonce);
  return { id, digestBytes: digest.byteLength };
}
```

```bash
sugarbun run digest.ts
```

`crypto.subtle`, `crypto.getRandomValues`, and `crypto.randomUUID` are the three calls. Which algorithms land in the first cut is [question 50](docs/decisions.md#open-questions). SHA-256 is the one the plan starts with.

### An npm package

Tools ship a normal `package.json` and a lockfile. No `npm:` specifiers, no `jsr:`, no URL imports. `sugarbun run` on a source file runs `npm ci` next to that file and resolves from `node_modules`. The install happens before the sandbox. The guest never sees the package tree.

```json
{
  "name": "my-tool",
  "private": true,
  "dependencies": {
    "my-tool-lib": "1.0.0"
  }
}
```

```ts
// tool.ts
import { slug } from "my-tool-lib";

export default function () {
  return slug("Hello Sugarbun");
}
```

```bash
sugarbun run tool.ts
```

If `my-tool-lib` imports `node:fs`, or touches an unbound `process`, the run stops before the worker starts and names the package and the file. A pure JavaScript package is the kind that works. Node built-ins are the kind that do not.

### Check, then bundle

`sugarbun check` is the same install and the same Node-builtin checks, and it writes nothing.

```bash
sugarbun check tool.ts
```

`sugarbun bundle` writes one self-contained file. The extension is `.sugar`. It is JSON, format version 1, with the bundled script, a source map, the sugarbun version, and the engine target. No `node_modules` rides along.

```bash
sugarbun bundle tool.ts -o tool.sugar
sugarbun run tool.sugar --allow-net=api.example.com
```

`run` on `tool.sugar` does not install and does not re-bundle. The grants and the caps are the same as they would be for `tool.ts`. sugarbun may hand back a SHA-256 of the file from `bundle`. It does not lock that hash. If a host wants the bytes stored and signed, the host does that, then calls `sugarbun run` on the file it kept.

### Limits

The planned caps for an agent tool are 128 MiB, one CPU, and 30 seconds. Raise them per run:

```bash
sugarbun run tool.ts --memory-mb=128 --cpu=1 --timeout-s=30
```

On Linux the memory and CPU caps are a cgroup on the worker. On macOS they are `setrlimit` plus a process-group kill for the clock. The flag names are the current default in the plan ([question 14](docs/decisions.md#open-questions)).

### Python

`run` is the sandboxed call. It spawns the CLI. A source path and a `.sugar` path take the same arguments.

```python
import sugarbun

result = sugarbun.run(
    "lookup.ts",  # or "lookup.sugar"
    allow_net=["api.example.com"],
    allow_env=["API_TOKEN"],
    allow_read=["./notes"],
    timeout_s=30,
    memory_mb=128,
)
print(result.value)  # parsed JSON from stdout
```

`sugarbun.bundle("lookup.ts")` returns the artifact, including a content hash for you to store if you want to. sugarbun does not store it.

An in-process `Context` exists for trusted code in the same process. It does not get the cgroup or the kill. Untrusted tools use `run`.

### Coming from Deno

| You have this | You write this |
| --- | --- |
| `deno run --allow-net=api.example.com tool.ts` | `sugarbun run tool.ts --allow-net=api.example.com` |
| `deno run --allow-env=API_TOKEN tool.ts` | `sugarbun run tool.ts --allow-env=API_TOKEN` |
| `deno run --allow-read=./notes tool.ts` | `sugarbun run tool.ts --allow-read=./notes` |
| `Deno.env.get("API_TOKEN")` | `sugarbun.env.get("API_TOKEN")` |
| `Deno.readTextFile("./notes/hello.txt")` | `sugarbun.readText("./notes/hello.txt")` |
| `import x from "npm:my-tool-lib"` | `"my-tool-lib"` in `package.json`, then `import x from "my-tool-lib"` |
| `import x from "https://example.com/x.ts"` | A real dependency in `package.json` and the lockfile. URL imports are rejected. |
| `console.log(result)` as the output | `return result`. stdout is the JSON return value. `console.log` is stderr. |
| a bare `--allow-net` | Still write the host. A bare flag grants nothing. |

Flags may sit before or after the file. There is no `Deno` object to import, and there is no second permission prompt. A missing flag is a deny.

### One-off expression

```bash
sugarbun eval '1 + 1'
```

stdout is `2`. `eval` is a local expression, not a file and not a `.sugar` artifact. `console.log` inside it still goes to stderr.

## Architecture

`sugarbun run` is two processes. The parent is the supervisor. The worker is the only place guest JavaScript runs. You can hand the parent a `.ts`, `.js`, `.mjs`, or `.cjs` file, and it will `npm ci`, bundle, and check for Node built-ins before it forks. Or you can hand it a `.sugar` file, and it will skip the install. Either way the worker gets the same grants, the same memory and CPU cap, and the same deadline. The parent kills the worker's process group when time runs out.

```
sugarbun run <file>
  source file                    .sugar file
  npm ci, bundle, checks         parse, check the script
              \                  /
               worker (no network)
               fetch() is a message
                    |
               parent does the HTTP
               JSON on stdout
```

The worker never opens a socket. `fetch` is a message on a pipe or socketpair it inherited, and the parent performs the request. That is also why a later seccomp filter, or an empty network namespace, can sit on the worker without punching a hole for HTTP. Those are not in yet.

The long version of this picture is [docs/architecture.md](docs/architecture.md). Who the sandbox is for, and what it refuses to promise, is [docs/security.md](docs/security.md).

## Status

This is a plan. Implementation has not started.

1. macOS CLI, on the system JavaScriptCore framework.
2. glibc Linux CLI, dynamically linked to distro `libjavascriptcoregtk`.
3. A microVM guest that has that same package installed and runs the same binary. sugarbun does not implement Firecracker or gVisor.

Benchmarks come after a binary exists, measured from sugarbun and compared with Deno: cold start, a `.ts` run against a `.sugar` run, the per-run process and cgroup overhead, `fetch`, and memory. No figures until then.

Settled calls, and the questions still open, are in [docs/decisions.md](docs/decisions.md).

## Contributing

The useful work right now is the plan. Read [docs/decisions.md](docs/decisions.md). A **proposal** there is a default, not a vote that already happened. If the default is wrong, the open question is the place to say so. There is no runtime to patch yet.

## License

sugarbun is [MIT](LICENSE). Copyright 2026 esconsulting-io.

On Linux the binary links `libjavascriptcoregtk` and GLib as shared libraries. Those stay under their own LGPL and BSD terms. sugarbun does not vendor them and does not statically link them. The details are in [docs/decisions.md](docs/decisions.md).
