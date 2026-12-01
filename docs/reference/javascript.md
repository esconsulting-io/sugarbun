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
| `sugarbun.hostCall(name, payload)` | On a warm worker call with a host handler; rejects everywhere else |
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

## Compatibility and migration

| Existing program | SugarBun equivalent / limitation |
| --- | --- |
| Deno permission flags | similar --allow-* syntax; explicit values required |
| Deno.env.get | sugarbun.env.get after --allow-env |
| Deno.readTextFile | sugarbun.readText after --allow-read |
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
