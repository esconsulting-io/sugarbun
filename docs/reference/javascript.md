# JavaScript and TypeScript reference

SugarBun executes the language implemented by the linked JavaScriptCore. It
strips TypeScript annotations rather than checking types. The module default
export is a function accepting one JSON value and returning JSON (or a Promise
of JSON). Named toolkit exports receive arguments by parameter name.

## Host globals

| Global | Present |
| --- | --- |
| ECMAScript built-ins | Yes, whatever that JavaScriptCore build has |
| `console` | Yes, and it writes to stderr so stdout stays the JSON return value |
| `fetch`, `Headers`, `Request`, `Response` | Yes. The worker serializes the request. The parent checks the host and does the HTTP |
| `sugarbun.env.get(name)` | Yes, and it only sees granted names |
| `sugarbun.readText(path)`, `sugarbun.readBytes(path)` | Yes, and only under a granted prefix |
| `sugarbun.writeText`, `writeBytes`, `appendText`, `appendBytes`, `insertLines`, `mkdir`, `remove`, `rename` | Yes, and only under an `--allow-write` grant. The parent performs each write; see [file writes](#file-writes) |
| `sugarbun.hostCall(name, payload, bytes?)`, `sugarbun.hostCallBytes(name, payload, bytes?)`, `sugarbun.hostStream(name, payload)` | On a warm worker call with a host handler; rejects everywhere else. See [host calls](#host-calls-bytes-and-streams) |
| `crypto`, `CryptoKey`, `SubtleCrypto` | Yes. Host global, not a Node module |
| `setTimeout`, `clearTimeout`, `setInterval`, `clearInterval` | Yes, on the worker's job pump, bounded by the run deadline. A throw in a callback fails the run |
| `queueMicrotask`, `atob`, `btoa`, `structuredClone` | Yes |
| `AbortController`, `AbortSignal` (`abort`, `timeout`, `any`) | Yes. Aborting a `fetch` rejects it and makes the parent shut that connection down |
| `TextEncoder`, `TextDecoder`, `URL`, `URLSearchParams`, `DOMException` | Yes. `TextDecoder` handles UTF-8, UTF-16LE/BE, and windows-1252 under every WHATWG label for them, and `{ stream: true }` |
| `ReadableStream`, `WritableStream`, `TransformStream`, their readers and controllers, the queuing strategies | Yes, from the vendored web-streams-polyfill 4.3.0, evaluated the first time one is read |
| `TextEncoderStream`, `TextDecoderStream` | Yes, built on `TransformStream` |
| `Blob`, `File`, `FormData` | Yes. `fetch` sends `FormData` as `multipart/form-data` |
| `performance.now()`, `performance.timeOrigin` | Yes. A monotonic clock at 100 µs resolution. No marks or measures |
| `WebAssembly.compile`, `instantiate`, `compileStreaming`, `instantiateStreaming` | Yes. Built on the synchronous constructors, because the worker does not run JavaScriptCore's run loop |
| `import.meta` | `{ url: "sugarbun:bundle" }`, one object for the whole bundle |
| `Deno.*`, `process`, `require`, `fs`, `net`, Node's `crypto` | No. `require("crypto")` and `node:crypto` fail the bundle |
| `Buffer` | No. A tool that needs it installs the `buffer` npm package and imports it |
| `self`, `WorkerGlobalScope`, `location`, `EventTarget`, `Event` | No. sugarbun does not present itself as a web worker |

Bodies: `Response.body` and `Request.body` are `ReadableStream`s. A body is single-use, `clone()` tees it, and a `ReadableStream` request body is read to the end in the worker under the body cap. A body crosses the parent/worker channel whole, so a streamed response (such as server-sent events) arrives all at once.

`Response.json(value, init)` serializes the value once before constructing the response. Values without a JSON representation, including top-level `undefined`, functions and symbols, throw `TypeError`. Standard JSON rules still apply: `NaN` becomes `null`, undefined object properties are omitted, and undefined array entries become `null`.

## Host calls, bytes and streams

`sugarbun.hostCall(name, payload)` sends a JSON payload to the embedder's
handler and resolves with its JSON answer. A third argument attaches binary
data: a `Uint8Array`, an `ArrayBuffer`, or any typed array or `DataView` (only
the view's own bytes are sent, copied). A `Float32Array` crosses as its raw
little-endian floats, with no JSON encoding.

```ts
const pixels = new Float32Array(3 * 224 * 224);
const { value, bytes } = await sugarbun.hostCallBytes(
  "onnx.infer", { model: "squeezenet", shape: [1, 3, 224, 224], dtype: "float32" }, pixels);
const scores = new Float32Array(bytes.buffer, bytes.byteOffset, bytes.byteLength / 4);
```

`hostCallBytes` takes the same arguments and resolves with `{ value, bytes }`,
where `bytes` is a `Uint8Array` (empty when the host sent none). Plain
`hostCall` rejects an answer that carries bytes, so existing code never sees a
changed result. The payload's JSON and the bytes together must fit
`--max-body-mb` in each direction.

`sugarbun.hostStream(name, payload)` returns `{ writable, readable, result }`
for data that is larger than the body cap or arrives in pieces:

```ts
const s = sugarbun.hostStream("audio.classify", { sampleRate: 16000 });
const w = s.writable.getWriter();
for (const block of blocks) await w.write(block);  // each write waits for credit
await w.close();
for await (const chunk of s.readable) { /* the host's chunks, as Uint8Array */ }
return await s.result;  // the host's JSON answer
```

Writes accept the same byte types as `hostCall`, or a string (sent as UTF-8),
and are split into chunks of at most 64 KiB. Each direction may have four
chunks unacknowledged: a `write()` waits while the host is four chunks behind,
and the host waits while the tool has not read. The host's answer settles
`result`, ends `readable` after the chunks already sent, and makes later
writes reject. `writer.abort()` or `readable.cancel()` tells the host the tool
gave up and ends both directions: later writes reject and the readable errors
with "the stream was aborted". A call may have at most two streams open, and they count against the
eight host calls that may be in flight; a third `hostStream` throws. The
call's deadline covers them. Streams left open when a call ends are
closed with it.

## File writes

Every write call is synchronous, needs an `--allow-write` grant (or
`allow_write` in `serve` and the bindings), and is performed by the parent
process as its own user, so ordinary OS permissions also apply. The worker's
own sandbox never gains filesystem access.

| Call | Behavior |
| --- | --- |
| `writeText(path, text, {mode})`, `writeBytes(path, data, {mode})` | `mode: "create"` (default) fails with `AlreadyExists` if the path exists. `"overwrite"` replaces a regular file atomically (temp file and rename), or creates it. The parent must be able to write the existing file itself, not just its directory, so a read-only file is refused. The read, write and execute bits carry over; setuid, setgid and sticky do not |
| `appendText(path, text)`, `appendBytes(path, data)` | Appends in place, creating the file if missing. A file with more than one hard link is refused |
| `insertLines(path, line, text)` | Inserts `text` before 1-based `line`; `line` = line count + 1 appends. Keeps the file's `\n` or `\r\n` endings. Returns `{ lines }`, the new line count. Needs `--allow-read` on the file as well, works on UTF-8 files up to the body cap, and replaces the file atomically |
| `mkdir(path, {recursive})` | Creates a directory; `recursive` creates missing parents and accepts an existing directory. Each directory created counts as one write operation |
| `remove(path, {recursive})` | Removes a file, a symlink (never its target) or an empty directory; `recursive` removes a tree but stops at another mounted filesystem, like `rm --one-file-system`. A granted directory itself cannot be removed |
| `rename(from, to, {overwrite})` | Renames or moves within directory grants (both paths must be covered). Fails with `AlreadyExists` unless `overwrite`. No cross-filesystem copy |

New files are mode `0644` and new directories `0755`; the umask does not
apply. Paths may be relative to the working directory or absolute, at most
4096 bytes and at most 64 levels below their grant. A path may reach a grant
through a symlink above it (on macOS, `/tmp/job` for a grant that resolved to
`/private/tmp/job`). `..` is refused, and so is any symlink below a grant,
even one pointing back inside it. A grant on a single file allows only overwrite, append and `insertLines`
on that file.

Errors carry these names: `PermissionDenied` (outside the grants, a symlink,
or an OS permission error), `NotFound`, `AlreadyExists`, `TypeError` (bad
arguments, not a regular file, not UTF-8), `RangeError` (bad line),
`QuotaExceededError` (write budget, disk full, or file over the body cap) and
`Error` (for example a non-empty directory or a cross-device rename).

Each run (each call on a warm worker) may make at most 1024 write operations
and write at most `--max-write-mb` MiB (default 16). A recursive `mkdir`
counts each directory it creates, and a recursive remove each entry it
deletes.

## Compatibility and migration

| Existing program | SugarBun equivalent / limitation |
| --- | --- |
| Deno permission flags | similar --allow-* syntax; explicit values required |
| Deno.env.get | sugarbun.env.get after --allow-env |
| Deno.readTextFile | sugarbun.readText after --allow-read |
| Deno.writeTextFile, Deno.mkdir, Deno.remove, Deno.rename | sugarbun.writeText, mkdir, remove, rename after --allow-write |
| console.log as output | return a JSON value; logs go to stderr |
| Node process, fs, net, require built-ins | unavailable; rewrite to supported host APIs |
| Browser DOM/document/window | unavailable |
| Streaming network response | response buffered first, then exposed as ReadableStream |
| HTTP URL | HTTPS only |
| Remote/npm:/jsr: imports | install dependencies locally before bundling |

WebCrypto supports SHA-256/384/512 digest, HMAC, AES-GCM (128/256), and ECDSA
P-256. Operations include generateKey/importKey/exportKey, sign/verify,
encrypt/decrypt where appropriate; unsupported algorithms throw
NotSupportedError. EC key formats include raw/JWK/SPKI/PKCS8 where supported.
Crypto and randomness do not require grants.

Timers and jobs run until the returned Promise settles, there is no pending
work able to settle it, or the deadline kills the worker. A timer callback
exception fails the run. WebAssembly runs in the same worker and resource caps.
Fetch rechecks redirects and restricts headers/addresses in the parent; see
[security](../security.md). It is not a browser's cookie jar or CORS environment.

Editor declarations for SugarBun's own globals and `integer` are in
[types/sugarbun.d.ts](../types/sugarbun.d.ts). Standard Web API types may be
supplied by TypeScript's DOM library, but that library also declares APIs absent
here: this reference is the runtime compatibility authority.
