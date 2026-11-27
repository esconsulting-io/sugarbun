# Getting started

Every example on this page is the contract. They run on Linux from a source build today. macOS passes the test suite in CI. On Linux, isolated runs need a delegated cgroup: `scripts/setup-cgroup.sh -- sugarbun run hello.ts`. The short page is the [README](../README.md). The design rules, defaults, and known limitations are in [design](design.md).

A tool is a module whose default export is a function. sugarbun calls it. `JSON.stringify` of the return value is the only thing that lands on stdout. `console.log` and `console.error` go to stderr, so a log line can't sneak into the result. A throw leaves stdout empty, prints the error on stderr, and exits non-zero. The return value has to be JSON: null, bool, number, string, array, or object. A function or a bigint fails the run; returning nothing (`undefined`) gives `null`.

No allow flags means no network, no environment variables, and no filesystem. You opt in.

Install is on the [README](../README.md#installation): `pip install sugarbun`, macOS and glibc Linux, and on Linux the distro `libjavascriptcoregtk`. We don't ship that library and we don't build WebKit.

## Hello world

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

stdout is `{"ok":true,"n":2}`. stderr gets `this is a log`. The result and the log don't share a stream.

## Arguments

When the host has a value for the tool, it passes one JSON argument:

```bash
sugarbun run hello.ts --args '{"n":2}'
```

That JSON is the function's argument. There is no `--call` flag and no wrapper document around the result. The return value is still the only thing on stdout.

## Permissions

Bare flags grant nothing. You write the host, the name, or the path, and the match is exact. The same flags work on a `.ts` file and on a `.sugar` file. Flags can sit before or after the file.

```bash
sugarbun run lookup.ts --allow-net=api.example.com
sugarbun run show-env.ts --allow-env=API_TOKEN
sugarbun run read-note.ts --allow-read=./notes
```

`--allow-read` is read only. There is no write flag. Miss a flag and the answer is no. There is no second permission prompt.

## Environment

No `Deno.env`, and no `process.env`. The worker does not inherit your environment. A name you didn't grant isn't there.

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

stdout is the JSON string of the token, or `null` if that name wasn't granted. stderr gets `reading the token`. `sugarbun.env.get("OTHER")` is `null` in that same run.

## Read a file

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

## Fetch

`fetch` is denied until you name the host. The worker doesn't open the connection. It sends the request to the parent, and the parent checks the allowlist and does the HTTP.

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

`fetch("https://other.example.com")` fails in that run. The rule is `https` only, exact host and port (a bare host means port 443; write `--allow-net=api.example.com:8443` for another port), and a redirect checked again against the same list. An IP literal works only when that exact address is listed, and private, loopback, and metadata addresses stay blocked unless `--allow-private-net` is set. To open only some names, list them with `--allow-private-host=printer.local` (Python `allow_private_hosts=[...]`, C `sugarbun_config.private_hosts`): those names may resolve to private addresses, and every other granted host stays public-only. For a server with a private CA, `--ca-cert=ca.pem` adds that certificate to the built-in Mozilla roots. An `AbortSignal` passed to `fetch` cancels the request in the parent. The full rule is in [security](security.md#network). How the parent and the worker pass the request is in [architecture](architecture.md).

## WebCrypto

WebCrypto lives on the global object. It isn't a permission, and it isn't Node's `crypto` module. `require("crypto")` and `node:crypto` still fail the bundle.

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

`crypto.subtle`, `crypto.getRandomValues`, and `crypto.randomUUID` are the three calls. `subtle` supports SHA-256/384/512 digests, HMAC, AES-GCM, and ECDSA P-256; anything else throws `NotSupportedError`. The full list is in [design](design.md#design-rules).

## An npm package

Tools ship a normal `package.json`, and usually a lockfile. No `npm:` specifiers, no `jsr:`, no URL imports. **sugarbun never installs packages and never runs npm.** You install the dependencies yourself, next to `package.json`, and sugarbun bundles from that `node_modules`:

```bash
npm ci --ignore-scripts      # or your package manager; sugarbun does not do this step
sugarbun run tool.ts
```

If `package.json` declares dependencies and there is no `node_modules`, the run stops and says to install. If there is a `package-lock.json`, every package in it must come from an `https` registry tarball with an `integrity` hash. `git+`, `github:`, `file:`, `link:`, and `http:` sources fail the bundle. The tool never sees the package tree.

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

The bundler reads only inside the project root: the nearest directory at or above the entry that has a `package.json`. So `src/tool.ts` can import `../lib/util.ts` and packages from `../node_modules`. The search stops before `$HOME` and `/`, which are never the root. With no `package.json` below them, the root is the entry's own directory, and an entry directly in `$HOME` or `/` is refused. It reads only `.ts`, `.tsx`, `.js`, `.mjs`, `.cjs`, and `.json`. Anything outside the root fails the bundle with an error naming the import, the importing file, and the resolved path. That covers an absolute path, a `../` path, and a symlink. So does any other file type, such as `.txt`, `.env`, or `.pem`. Reading a file at run time is `sugarbun.readText` with `--allow-read`.

If `my-tool-lib` imports `node:fs`, or touches an unbound `process` when it loads, the run stops before the worker starts and names the package and the file. Code in a package that reaches for Node only on a path that never runs here, such as a dynamic `import("node:fs")` or a bare `process` inside a function, is a warning: it throws only if it runs. Your own code gets errors for both. A pure JavaScript package works. A package that wants Node doesn't. A tool that needs `Buffer` or `EventEmitter` installs the `buffer` or `events` npm package and imports it: a bare builtin name is bundled when a package of that name is installed. `node:` specifiers always fail.

## Check, then bundle

`sugarbun check` does the same lockfile check, confined bundle, and Node-builtin checks, and it writes nothing.

```bash
sugarbun check tool.ts
```

`sugarbun bundle` writes one self-contained file. The extension is `.sugar`. It is JSON, format version 1, with the bundled script, a source map, the sugarbun version, and the engine target. No `node_modules` rides along.

```bash
sugarbun bundle tool.ts -o tool.sugar
sugarbun run tool.sugar --allow-net=api.example.com
```

`run` on `tool.sugar` doesn't install and doesn't re-bundle. The grants and the caps are the same as they would be for `tool.ts`. `bundle` can hand back a SHA-256 of the file. sugarbun does not lock that hash. If a host wants the bytes stored and signed, the host does that, then calls `sugarbun run` on the file it kept.

## Limits

The caps we're planning for an agent tool are 128 MiB, one CPU, and 30 seconds. Change them per run:

```bash
sugarbun run tool.ts --memory-mb=128 --cpu=1 --timeout-s=30 --max-body-mb=1
```

Output is capped too. A result over `--max-stdout-bytes` (1 MiB by default) fails the run with exit 4. At most `--max-stderr-bytes` (1 MiB by default) of the tool's logs are kept: the first half and the last half, with a `[sugarbun: N bytes of stderr truncated]` marker between them. Python takes the same caps as `max_stdout_bytes` and `max_stderr_bytes`.

```bash
sugarbun run tool.ts --max-stdout-bytes=4194304 --max-stderr-bytes=65536
```

`--max-body-mb` caps each `fetch` request body and each response body (default 1 MiB, at most 1024). Raise it for large uploads or long model responses.

On Linux the memory and CPU caps are a cgroup on the worker. On macOS they are `setrlimit` for CPU time, a process-group kill for the clock, and a parent-side memory watchdog, because macOS rejects `RLIMIT_AS`. See [known limitations](design.md#known-limitations).

## Python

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

`sugarbun.bundle("lookup.ts")` returns the artifact, including a content hash for you to store if you want one. sugarbun does not store it. The fields are `hash`, `sugarbun_version`, `engine_target`, and `source_map`. You serialize the bytes to a `.sugar` file, or you use the CLI's `-o`.

A `Context` holds grants and caps for repeated calls. Each `eval` runs in a fresh sandboxed worker, exactly like `run`, so `fetch` works through the parent and nothing carries over between calls. Nothing ever runs in the Python process.

```python
ctx = sugarbun.Context(allow_net=["api.example.com"])
print(ctx.eval("1 + 1"))
```

The async forms let a caller fan out with asyncio. sugarbun adds no pool or concurrency cap. Cancelling the task kills that worker:

```python
actx = sugarbun.AsyncContext()
results = await asyncio.gather(*(actx.eval(f"{i} * 2") for i in range(10)))
result = await sugarbun.run_async("lookup.ts", allow_net=["api.example.com"])
```

## Toolkits

A toolkit is a module whose exported functions are tools, described the usual way: a JSDoc block above each one, TypeScript types for the arguments. Exported function declarations are tools, and so are exported `const` arrow functions and function expressions (`export const name = (...) => ...`).

```ts
/**
 * Daily high and low for a location.
 * @param latitude Latitude in degrees
 * @param days How many days
 * @allowNet api.open-meteo.com
 */
export async function get_forecast(latitude: number, longitude: number, days?: integer) { ... }
```

`inspect` reads the tools without running anything. It reports code facts: the name, the description, the parameter names, an input schema built from the types (or from literal defaults), and every JSDoc tag raw. It does not interpret tags such as `@allowNet`; that is the embedder's job. Problems come back as structured diagnostics, and the exit code is 3 when one is an error:

```bash
sugarbun inspect examples/toolkits/weather/weather.ts
```

```json
{"tools":[{"export_name":"get_forecast","name":"get_forecast","description":"Daily high and low for a location.","args_schema":{"type":"object","properties":{"latitude":{"type":"number","description":"Latitude in degrees"},"longitude":{"type":"number"},"days":{"type":"integer","description":"How many days"}},"required":["latitude","longitude"]},"param_names":["latitude","longitude","days"],"jsdoc_tags":[{"name":"param","text":"latitude Latitude in degrees"},{"name":"param","text":"days How many days"},{"name":"allowNet","text":"api.open-meteo.com"}],"line":8}],"diagnostics":[]}
```

Call one tool with named arguments. The grants are yours alone: nothing in the toolkit grants anything, so pass the host that `@allowNet` names yourself:

```bash
sugarbun run examples/toolkits/weather/weather.ts --export get_forecast --allow-net=api.open-meteo.com \
  --args '{"latitude": 59.91, "longitude": 10.75}'
```

Bundle a toolkit once with `--toolkit` (the tools go into the `.sugar` file), from a path or from source on stdin with no `node_modules`:

```bash
sugarbun bundle examples/toolkits/weather/weather.ts --toolkit -o weather.sugar
sugarbun bundle - --toolkit --name=weather.ts -o weather.sugar < weather.ts
```

A toolkit may import relative paths (`./`, `../`) and the modules you supply. Supply one with `--module=NAME=FILE`: an import of exactly `NAME` bundles `FILE`. That is how a host injects its own SDK:

```bash
sugarbun bundle tools.ts --toolkit --module=@my-host/sdk=host-sdk.ts -o tools.sugar
sugarbun inspect tools.ts --module=@my-host/sdk
```

`export default`, overloaded exports, `export declare function`, and destructured or rest parameters are errors in a toolkit. A tool that returns nothing returns `null`.

### Warm workers

For many calls of one toolkit, keep a worker warm. The worker process stays alive and is bound to one bundle; every call runs in a brand-new JavaScript context with that call's grants and timeout, so nothing carries over. A timeout or a crash kills the worker, and you start another. The grants you give at `load` apply to every call; a call can replace any of them (`allow_net=[]` means no network for that call), and one you leave out keeps the load-time grant. From Python:

```python
import sugarbun

kit = sugarbun.bundle("examples/toolkits/weather/weather.ts", toolkit=True)
with sugarbun.Worker.spawn(memory_mb=128) as w:
    w.load(kit, allow_net=["api.open-meteo.com"])
    r = w.call("get_forecast", {"latitude": 59.91, "longitude": 10.75}, timeout_s=10)
    print(r.value, r.stderr, r.wall_ms)
```

`AsyncWorker` is the same with `await`. Underneath, both drive `sugarbun serve`, which speaks one JSON line per request on stdin and stdout. The C ABI has `sugarbun_worker_spawn`, `sugarbun_worker_load`, `sugarbun_worker_call`, and `sugarbun_worker_close`. SugarBun does no pooling: which worker serves which caller is yours to decide.

#### Stateful warm workers and default-export bundles

By default, every call on a warm worker starts in a fresh JavaScript context so no state carries over. When a tool has heavy one-time startup (such as a bundled WebAssembly runtime like [Pyodide](../examples/pyodide/README.md)), pass `--stateful` to `sugarbun serve` (or set `WorkerOptions { stateful: true, .. }` in Rust) to keep one JavaScript context and loaded module alive across calls:

```bash
sugarbun serve --stateful --memory-mb=512 --max-body-mb=32
```

From Python, `stateful=True` on `Worker.spawn` (or `AsyncWorker.spawn`) does the same, `toolkit=False` on `load` or `load_source` binds a default-export bundle, and `call(None, args)` calls it:

```python
with sugarbun.Worker.spawn(memory_mb=512, max_body_mb=32, stateful=True) as w:
    w.load("examples/pyodide/pyodide.ts", toolkit=False, allow_net=["cdn.jsdelivr.net"])
    w.call(None, {"code": "import pandas as pd\npd.__version__"}, timeout_s=120)  # boots Pyodide
    w.call(None, {"code": "1 + 1"}, timeout_s=30)                                  # reuses it
```

`w.stateful` reports the mode, and `w.kill()` ends the worker at once, from any thread, including during a call.

- **Default-export bundles:** `load` defaults to `"toolkit": true`, which expects named tool exports and forbids npm packages. Pass `"toolkit": false` on `load` to load a regular default-export bundle (`.ts`/`.js` with `node_modules`, or a `.sugar` file bundled without `--toolkit`), then omit `"export"` on `call` (or call `WarmWorker::call_default` in Rust) to invoke the default export with `"args"` as its single JSON argument.
- **What stays warm vs. what resets:** Module-level state and `globalThis` persist across calls. Grants (`allow_net`, `allow_env`, `allow_read`), `timeout_s`, stderr capture, and any leftover timers/fetches/host calls still reset on every call. A timeout, OOM, or crash still kills the worker process.
- **Session scope:** Because JavaScript and WASM state persists for the worker's lifetime, use one stateful worker per user or agent session and spawn a fresh worker between untrusted callers.

### Host calls

A tool can ask the host for something it should not hold itself, such as a credential. In the guest, `sugarbun.hostCall(name, payload)` returns a promise; on the host, a handler on the call answers it. The names and payloads mean whatever the host says they mean:

```ts
export async function whoami() {
  const token = await sugarbun.hostCall("credential", { id: "github" });
  const res = await fetch("https://api.github.com/user", { headers: { authorization: `Bearer ${token}` } });
  return (await res.json()).login;
}
```

```python
def host(name, payload):
    if name == "credential":
        return vault.lookup(payload["id"])  # returned JSON resolves the promise
    raise LookupError(name)                 # an exception rejects it

w.call("whoami", host_call=host, allow_net=["api.github.com"], timeout_s=10)
```

The call's timeout keeps running while the host works. One-shot runs (`run`, `eval`) and calls without a handler reject every host call.

### Without a cgroup

On Linux, workers are capped by a delegated cgroup when `SUGARBUN_CGROUP` is set. Where there is none (ECS Fargate, say), SugarBun falls back to a watchdog: the supervisor polls the worker's memory and kills it past `--memory-mb`, and one-shot runs get a CPU-time rlimit. `sugarbun info` (Python `sugarbun.info()`, `Worker.memory_limit`) says which applies:

```bash
sugarbun info
{"sugarbun":"0.0.0","memory_limit":"watchdog","cgroup":null}
```

## Coming from Deno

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

Flags can sit before or after the file. There is no `Deno` object to import, and there is no second permission prompt. Miss a flag and the answer is no.

## One-off expression

One-off commands are in, not only files.

```bash
sugarbun eval '1 + 1'
```

stdout is `2`. `eval` is a local expression. Not a file, and not a `.sugar` artifact. `console.log` inside it still goes to stderr.
