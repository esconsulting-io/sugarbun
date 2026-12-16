# Python API reference

Generated from the public Python module by `scripts/generate-python-reference.py`.
Do not edit signatures here; regenerate after changing the API.

Use matching CLI and binding revisions. `PathLike` means string or os.PathLike;
grants are iterables of strings/paths, and results crossing the guest boundary are JSON.
Async forms preserve synchronous argument/result semantics except that calls must be awaited.
`Context.eval` returns the decoded value; run returns RunResult; Worker.call returns CallResult.
AsyncContext inherits Context configuration. AsyncWorker.spawn is awaited and supports async with.
Workers expose pid, memory_limit, stateful and alive; close/kill invalidate the worker.
Grant overrides replace individual categories; None inherits and an empty list revokes.
See [Python tutorial](../guides/python.md), [worker lifecycle](../guides/workers.md),
[callback deadlines](../guides/host-calls.md) and [CLI exit categories](cli.md).

SugarbunError has exit_code and stderr. GuestError/UsageError/PrepareError/LimitError/SandboxError
map to exit codes 1/2/3/4/5; CliNotFoundError is a separate FileNotFoundError.
Inspection.ok is false when error diagnostics exist; inspection does not always raise for exit 3.

## run

```python
def run(path: PathLike, *, allow_net: Optional[Iterable[str]]=None, allow_env: Optional[Iterable[str]]=None, allow_read: Optional[Iterable[str]]=None, allow_write: Optional[Iterable[PathLike]]=None, allow_private_net: bool=False, ca_certs: Optional[Iterable[PathLike]]=None, args: Any=None, timeout_s: float=30, memory_mb: int=128, cpu: int=1, cli: Optional[PathLike]=None, max_stdout_bytes: int=DEFAULT_MAX_STDOUT, max_stderr_bytes: int=DEFAULT_MAX_STDERR, max_body_mb: int=1, max_write_mb: int=16, export: Optional[str]=None, modules: Optional[dict]=None, allow_private_hosts: Optional[Iterable[str]]=None) -> RunResult
```

Run a source file or a ``.sugar`` file in the sandbox and return its JSON result.

``args`` (any JSON-serializable value) is the single argument to the
default export. ``None`` calls it with no argument. With ``export``, the
file is a toolkit (a source file, or a ``.sugar`` from
``bundle(..., toolkit=True)``), that export is called, and ``args`` is a
dict of named arguments. The grants you pass are the call's only grants;
nothing in the toolkit adds to them. ``modules`` maps virtual module
names to source for a source toolkit. ``ca_certs`` are PEM
files added to the built-in Mozilla roots for ``fetch``. ``max_body_mb``
caps each ``fetch`` request and response body (1 to 1024 MiB).
``allow_write`` names directories or single files the tool may change
through ``sugarbun.writeText`` and friends; ``max_write_mb`` caps the total
written per run. ``allow_private_hosts`` names the granted hosts that may resolve to
private addresses; every other granted host stays public-only. Raises a
:class:`SugarbunError` subclass on failure. Ctrl-C kills the run.

## run_async

```python
async def run_async(path: PathLike, *, allow_net: Optional[Iterable[str]]=None, allow_env: Optional[Iterable[str]]=None, allow_read: Optional[Iterable[str]]=None, allow_write: Optional[Iterable[PathLike]]=None, allow_private_net: bool=False, ca_certs: Optional[Iterable[PathLike]]=None, args: Any=None, timeout_s: float=30, memory_mb: int=128, cpu: int=1, cli: Optional[PathLike]=None, max_stdout_bytes: int=DEFAULT_MAX_STDOUT, max_stderr_bytes: int=DEFAULT_MAX_STDERR, max_body_mb: int=1, max_write_mb: int=16, export: Optional[str]=None, modules: Optional[dict]=None, allow_private_hosts: Optional[Iterable[str]]=None) -> RunResult
```

Async :func:`run`. Cancelling the task kills the worker's process group.

## bundle

```python
def bundle(entry: PathLike, *, toolkit: bool=False, modules: Optional[dict]=None, cli: Optional[PathLike]=None) -> Artifact
```

Bundle from the installed ``node_modules`` and run both Node built-in
checks. Returns the artifact. Runs no package manager and no sandbox.
``toolkit=True`` inspects the entry first (its errors fail the bundle),
applies the toolkit import policy, and records the tools. ``modules``
maps virtual module names to source: an import of exactly that name
bundles that source (in a toolkit, these are the only bare imports).

## bundle_async

```python
async def bundle_async(entry: PathLike, *, toolkit: bool=False, modules: Optional[dict]=None, cli: Optional[PathLike]=None) -> Artifact
```

## bundle_source

```python
def bundle_source(source: str, *, name: str='toolkit.ts', toolkit: bool=True, modules: Optional[dict]=None, cli: Optional[PathLike]=None) -> Artifact
```

Bundle one module given as a string, with no ``node_modules``. ``name``
picks TypeScript or JavaScript. A toolkit by default.

## bundle_source_async

```python
async def bundle_source_async(source: str, *, name: str='toolkit.ts', toolkit: bool=True, modules: Optional[dict]=None, cli: Optional[PathLike]=None) -> Artifact
```

## inspect

```python
def inspect(path: PathLike, *, modules: Optional[Iterable[str]]=None, cli: Optional[PathLike]=None) -> Inspection
```

A toolkit's tools and diagnostics, from a source file or a toolkit
``.sugar``, without running it. ``modules`` names the virtual modules
the source may import. Errors in the toolkit are diagnostics, not
exceptions; check :attr:`Inspection.ok`.

## inspect_async

```python
async def inspect_async(path: PathLike, *, modules: Optional[Iterable[str]]=None, cli: Optional[PathLike]=None) -> Inspection
```

## inspect_source

```python
def inspect_source(source: str, *, name: str='toolkit.ts', modules: Optional[Iterable[str]]=None, cli: Optional[PathLike]=None) -> Inspection
```

:func:`inspect` on source text.

## inspect_source_async

```python
async def inspect_source_async(source: str, *, name: str='toolkit.ts', modules: Optional[Iterable[str]]=None, cli: Optional[PathLike]=None) -> Inspection
```

## Inspection

```python
class Inspection
```

```python
tools: list
```

Tool previews as dicts: export_name, name, description, args_schema,
    param_names, jsdoc_tags (``[{"name", "text"}]``, uninterpreted), line.

```python
diagnostics: list
```

:class:`Diagnostic` items.

### Inspection.ok

```python
def ok(self) -> bool
```

## info

```python
def info(*, cli: Optional[PathLike]=None) -> dict
```

This host's memory cap: ``{"sugarbun": version, "memory_limit": "cgroup"
or "watchdog", "cgroup": path or None}``. ``watchdog`` means there is no
delegated cgroup and the supervisor kills a worker whose memory passes
the cap.

## Diagnostic

```python
class Diagnostic
```

```python
severity: str
```

``error`` or ``warning``.

```python
message: str
```

```python
line: int
```

1-based; 0 means the whole file.

```python
column: int
```

## Worker

```python
class Worker(_Answers)
```

One warm sandboxed worker process, bound to one toolkit bundle.

``Worker.spawn`` starts ``sugarbun serve``, which starts the worker under
the memory and CPU caps. ``load`` binds it to one bundle (by hash) with
the grants every call gets; loading another bundle raises
:class:`UsageError`. Every ``call`` runs in a brand-new JavaScript global
context, so no globals or module state carry over. A grant argument left
``None`` on a call keeps the load-time grant; any other value (``[]``
too) replaces it for that call. Nothing in the bundle grants anything.
``host_call(name, payload)`` answers the guest's
``sugarbun.hostCall(name, payload)``; what it returns (JSON) resolves the
guest's promise, and an exception rejects it. A timeout, a crash, or the
memory cap kills the worker: the call raises with ``worker_alive = False``
and :attr:`alive` turns false, so spawn a new one. One call at a time per
worker; pooling and routing are the caller's.

``spawn(stateful=True)`` keeps one JavaScript context and the loaded
module alive across calls instead, for a tool whose startup is too heavy
to repeat. Grants, the timeout, console capture, and leftover timers,
fetches, and host calls still reset on every call. Module state and
``globalThis`` do not, so share a stateful worker only within one trusted
session. ``load(..., toolkit=False)`` binds a default-export bundle (a
source file with ``node_modules``, or a ``.sugar`` from ``bundle`` without
``toolkit``); ``call(None, args)`` then calls the default export with
``args`` as its one argument. ``kill`` ends the worker at once, from any
thread, including during a call.

### Worker.spawn

```python
def spawn(cls, *, memory_mb: int=128, cpu: int=1, max_stdout_bytes: int=DEFAULT_MAX_STDOUT, max_stderr_bytes: int=DEFAULT_MAX_STDERR, max_body_mb: int=1, stateful: bool=False, cli: Optional[PathLike]=None, max_write_mb: int=16) -> 'Worker'
```

### Worker.load

```python
def load(self, bundle: Union[PathLike, Artifact, bytes], *, allow_net: Optional[Iterable[str]]=None, allow_env: Optional[Iterable[str]]=None, allow_read: Optional[Iterable[PathLike]]=None, allow_write: Optional[Iterable[PathLike]]=None, allow_private_net: Optional[bool]=None, ca_certs: Optional[Iterable[PathLike]]=None, allow_private_hosts: Optional[Iterable[str]]=None, modules: Optional[dict]=None, toolkit: bool=True) -> str
```

Bind to a toolkit: a path (source or toolkit ``.sugar``), an
:class:`Artifact`, or ``.sugar`` bytes, with the grants every call
gets. ``modules`` maps virtual module names to source when bundling a
source path. ``toolkit=False`` binds a default-export bundle instead,
which may import npm packages and has no tools. Returns the bundle
hash. Loading the bound bundle again replaces the grants.

### Worker.load_source

```python
def load_source(self, source: str, *, name: str='toolkit.ts', allow_net: Optional[Iterable[str]]=None, allow_env: Optional[Iterable[str]]=None, allow_read: Optional[Iterable[PathLike]]=None, allow_write: Optional[Iterable[PathLike]]=None, allow_private_net: Optional[bool]=None, ca_certs: Optional[Iterable[PathLike]]=None, allow_private_hosts: Optional[Iterable[str]]=None, modules: Optional[dict]=None, toolkit: bool=True) -> str
```

Bundle source text (no ``node_modules``) and bind to it: a toolkit,
or with ``toolkit=False`` a default-export module.

### Worker.call

```python
def call(self, export: Optional[str], args: Optional[dict]=None, *, allow_net: Optional[Iterable[str]]=None, allow_env: Optional[Iterable[str]]=None, allow_read: Optional[Iterable[PathLike]]=None, allow_write: Optional[Iterable[PathLike]]=None, allow_private_net: Optional[bool]=None, ca_certs: Optional[Iterable[PathLike]]=None, allow_private_hosts: Optional[Iterable[str]]=None, timeout_s: float=30, host_call: Optional[Callable[..., Any]]=None, host_stream: Optional[Callable[[str, Any, HostStream], Any]]=None) -> CallResult
```

Call one export with named ``args``, or with ``export=None`` the
default export of a bundle loaded with ``toolkit=False``, which gets
``args`` as its one argument. ``host_call(name, payload)`` answers the
guest's host calls on a bounded background scheduler (eight jobs across
all workers, no queue). A guest call that attaches bytes calls
``host_call(name, payload, data)`` instead, so give the handler a third
parameter to accept them; return :class:`HostAnswer` to answer with
bytes. ``host_stream(name, payload, stream)`` serves the guest's
``sugarbun.hostStream`` on this worker's own :data:`STREAM_SLOTS` slots
(at most two streams per call), held until the handler returns, so a
guest's open streams cannot starve host calls or other workers'
streams; see :class:`HostStream`.
Timeout discards late replies but cannot stop arbitrary synchronous
host code or undo effects. Callbacks must be thread-safe; authorize
every operation and make retries idempotent.

### Worker.kill

```python
def kill(self) -> None
```

Kill the worker now. Safe from another thread while a call is in
flight: that call raises :class:`SandboxError`.

### Worker.close

```python
def close(self) -> None
```

Close the worker: it exits when its pipe closes.

## AsyncWorker

```python
class AsyncWorker(_Answers)
```

:class:`Worker` on asyncio. ``await AsyncWorker.spawn(...)``, then
``await w.load(...)`` and ``await w.call(...)``. ``host_call`` may be a
plain function or a coroutine function. Cancelling a call kills the
worker.

### AsyncWorker.spawn

```python
async def spawn(cls, *, memory_mb: int=128, cpu: int=1, max_stdout_bytes: int=DEFAULT_MAX_STDOUT, max_stderr_bytes: int=DEFAULT_MAX_STDERR, max_body_mb: int=1, stateful: bool=False, cli: Optional[PathLike]=None, max_write_mb: int=16) -> 'AsyncWorker'
```

### AsyncWorker.load

```python
async def load(self, bundle: Union[PathLike, Artifact, bytes], *, allow_net: Optional[Iterable[str]]=None, allow_env: Optional[Iterable[str]]=None, allow_read: Optional[Iterable[PathLike]]=None, allow_write: Optional[Iterable[PathLike]]=None, allow_private_net: Optional[bool]=None, ca_certs: Optional[Iterable[PathLike]]=None, allow_private_hosts: Optional[Iterable[str]]=None, modules: Optional[dict]=None, toolkit: bool=True) -> str
```

### AsyncWorker.load_source

```python
async def load_source(self, source: str, *, name: str='toolkit.ts', allow_net: Optional[Iterable[str]]=None, allow_env: Optional[Iterable[str]]=None, allow_read: Optional[Iterable[PathLike]]=None, allow_write: Optional[Iterable[PathLike]]=None, allow_private_net: Optional[bool]=None, ca_certs: Optional[Iterable[PathLike]]=None, allow_private_hosts: Optional[Iterable[str]]=None, modules: Optional[dict]=None, toolkit: bool=True) -> str
```

### AsyncWorker.call

```python
async def call(self, export: Optional[str], args: Optional[dict]=None, *, allow_net: Optional[Iterable[str]]=None, allow_env: Optional[Iterable[str]]=None, allow_read: Optional[Iterable[PathLike]]=None, allow_write: Optional[Iterable[PathLike]]=None, allow_private_net: Optional[bool]=None, ca_certs: Optional[Iterable[PathLike]]=None, allow_private_hosts: Optional[Iterable[str]]=None, timeout_s: float=30, host_call=None, host_stream=None) -> CallResult
```

As :meth:`Worker.call`. ``host_call`` may be async; a
``host_stream`` handler is synchronous and runs on a scheduler thread,
so it does not block the event loop.

### AsyncWorker.kill

```python
async def kill(self) -> None
```

Kill the worker now, including during a call from another task.

### AsyncWorker.close

```python
async def close(self) -> None
```

## CallResult

```python
class CallResult
```

```python
value: Any
```

The parsed JSON return value (``None`` when the tool returned nothing).

```python
stderr: str
```

This call's console output.

```python
wall_ms: float
```

From sending the call to its result, timed by the supervisor.

## HostAnswer

```python
class HostAnswer
```

A host-call answer that carries bytes as well as JSON.

Return it from a ``host_call`` handler to answer the guest's
``sugarbun.hostCallBytes`` with ``{value, bytes}``. A plain
``sugarbun.hostCall`` rejects an answer that carries bytes. JSON and bytes
together must fit ``max_body_mb``.

```python
value: Any = None
```

```python
data: bytes = b''
```

## HostStream

```python
class HostStream
```

The host's end of one ``sugarbun.hostStream(name, payload)``.

Iterate it (or call :meth:`read`) for the chunks the guest writes, as
``bytes`` of at most 64 KiB; iteration ends when the guest closes its
writable side. :meth:`write` sends bytes to the guest's readable side and
blocks while the guest has not read enough of what was already sent.
Both raise :class:`StreamError` when the guest aborts the stream or the
call ends. The ``host_stream`` handler's return value (JSON) settles the
guest's ``result``; an exception rejects it.

Reads and writes are flow-controlled: at most four chunks wait in each
direction, so a slow handler slows the guest rather than growing memory.

### HostStream.__init__

```python
def __init__(self, id_: int, name: str, payload: Any, send: Callable[[bytes], None], active: threading.Event)
```

### HostStream.cancelled

```python
def cancelled(self) -> bool
```

True once the guest call has ended.

### HostStream.read

```python
def read(self, timeout: Optional[float]=None) -> Optional[bytes]
```

The next chunk, or ``None`` once the guest closed its side.

### HostStream.write

```python
def write(self, data: Union[bytes, bytearray, memoryview]) -> None
```

Send bytes to the guest, in chunks of at most 64 KiB.

## StreamError

```python
class StreamError(Exception)
```

The guest aborted a host stream, or the call ended.

## Context

```python
class Context
```

Grants and caps for repeated calls. Each ``eval`` or ``run`` is a fresh
sandboxed worker with these grants and caps; nothing carries over
between calls. ``fetch`` works through the parent proxy as in ``run``.

### Context.__init__

```python
def __init__(self, *, allow_net: Optional[Iterable[str]]=None, allow_env: Optional[Iterable[str]]=None, allow_read: Optional[Iterable[str]]=None, allow_write: Optional[Iterable[PathLike]]=None, allow_private_net: bool=False, ca_certs: Optional[Iterable[PathLike]]=None, timeout_s: float=30, memory_mb: int=128, cpu: int=1, cli: Optional[PathLike]=None, max_stdout_bytes: int=DEFAULT_MAX_STDOUT, max_stderr_bytes: int=DEFAULT_MAX_STDERR, max_body_mb: int=1, max_write_mb: int=16, allow_private_hosts: Optional[Iterable[str]]=None)
```

### Context.eval

```python
def eval(self, code: str) -> Any
```

The JSON value of one expression (awaited if it is a promise).

### Context.run

```python
def run(self, path: PathLike, args: Any=None) -> RunResult
```

## AsyncContext

```python
class AsyncContext(Context)
```

:class:`Context` with awaitable ``eval`` and ``run``. Cancelling the
task kills that worker's process group.

### AsyncContext.eval

```python
async def eval(self, code: str) -> Any
```

### AsyncContext.run

```python
async def run(self, path: PathLike, args: Any=None) -> RunResult
```

## RunResult

```python
class RunResult
```

```python
value: Any
```

The parsed JSON return value.

```python
json: str
```

Exactly what the tool's stdout was.

```python
stderr: str
```

console output and sugarbun's own messages.

## Artifact

```python
class Artifact
```

```python
hash: str
```

Lowercase hex SHA-256 of ``bytes``. A convenience; sugarbun never checks it.

```python
format: int
```

```python
sugarbun_version: str
```

```python
engine_target: str
```

```python
code: str
```

```python
source_map: str
```

```python
bytes: bytes
```

The canonical .sugar file. Write it wherever you keep artifacts.

```python
tools: Optional[list] = None
```

A toolkit bundle's tool previews (dicts, as ``inspect`` reports them), else ``None``.

### Artifact.write

```python
def write(self, path: PathLike) -> None
```

## SugarbunError

```python
class SugarbunError(Exception)
```

A run, eval, bundle, or check that did not produce a result.

### SugarbunError.__init__

```python
def __init__(self, message: str, exit_code: int, stderr: str)
```

## GuestError

```python
class GuestError(SugarbunError)
```

The tool threw, returned a non-JSON value, or never settled.

## UsageError

```python
class UsageError(SugarbunError)
```

Bad arguments or grants.

## PrepareError

```python
class PrepareError(SugarbunError)
```

Install, bundle, or a Node built-in check failed. Nothing ran.

## LimitError

```python
class LimitError(SugarbunError)
```

The worker hit its memory, CPU, or wall-clock cap and was killed.

## SandboxError

```python
class SandboxError(SugarbunError)
```

The sandbox could not be set up (for example, no delegated cgroup).

## CliNotFoundError

```python
class CliNotFoundError(FileNotFoundError)
```

The sugarbun CLI is not bundled, not in SUGARBUN_CLI, and not on PATH.

## __version__

The binding version string supplied by the compiled extension.
