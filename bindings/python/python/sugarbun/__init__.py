"""sugarbun: run one sandboxed TypeScript or JavaScript tool and get JSON back.

Every call runs the tool in a sandboxed worker process through the sugarbun
CLI, under the grants and caps you pass. Guest code stays out of the Python
process; explicitly supplied host callbacks run in the application.

    import sugarbun

    result = sugarbun.run("lookup.ts", allow_net=["api.example.com"], timeout_s=30, memory_mb=128)
    print(result.value)

    ctx = sugarbun.Context(allow_env=["API_TOKEN"])
    ctx.eval("1 + 1")                       # 2, in a fresh worker

Async callers fan out with asyncio; sugarbun adds no pool, queue, or
concurrency cap. Cancelling the task kills the worker's process group:

    result = await sugarbun.run_async("lookup.ts", allow_net=["api.example.com"])
    actx = sugarbun.AsyncContext(allow_net=["api.example.com"])
    values = await asyncio.gather(*(actx.eval(f"{i} * 2") for i in range(10)))

``bundle`` returns the artifact, including a SHA-256 for you to store if you
want one. sugarbun does not store or check it.

Toolkits are modules whose exported functions are tools. ``inspect`` reads
their names, parameters, schemas, descriptions, and raw JSDoc tags without
running anything; ``run(..., export=...)`` calls one; a ``Worker`` keeps one
sandboxed worker process warm for one bundle, and every call runs in a fresh
JavaScript context. Grants come only from you, never from the bundle:

    preview = sugarbun.inspect("tools.ts")      # tools and diagnostics
    kit = sugarbun.bundle("tools.ts", toolkit=True)
    with sugarbun.Worker.spawn(memory_mb=128) as w:
        w.load(kit, allow_net=["api.open-meteo.com"])
        w.call("get_forecast", {"latitude": 59.9, "longitude": 10.7}, timeout_s=10,
               host_call=lambda name, payload: {"ok": True}).value

A tool with heavy one-time startup (a bundled WebAssembly runtime such as
Pyodide) can keep its module state: ``stateful=True`` keeps one JavaScript
context alive across calls, and ``toolkit=False`` loads a default-export
bundle, which ``call(None, args)`` invokes. Share a stateful worker only
within one trusted session:

    with sugarbun.Worker.spawn(memory_mb=512, max_body_mb=32, stateful=True) as w:
        w.load("pyodide.ts", toolkit=False, allow_net=["cdn.jsdelivr.net"])
        w.call(None, {"code": "1 + 1"}, timeout_s=120).value   # boots the runtime
        w.call(None, {"code": "2 + 2"}, timeout_s=30).value    # reuses it
"""

from __future__ import annotations

import asyncio
import base64
import json
import os
import queue
import contextlib
import inspect as inspect_module
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Callable, Iterable, Optional, Union

from . import _sugarbun

__all__ = [
    "run",
    "run_async",
    "bundle",
    "bundle_async",
    "bundle_source",
    "bundle_source_async",
    "inspect",
    "inspect_async",
    "inspect_source",
    "inspect_source_async",
    "Inspection",
    "info",
    "Diagnostic",
    "Worker",
    "AsyncWorker",
    "CallResult",
    "HostAnswer",
    "HostStream",
    "StreamError",
    "Context",
    "AsyncContext",
    "RunResult",
    "Artifact",
    "SugarbunError",
    "GuestError",
    "UsageError",
    "PrepareError",
    "LimitError",
    "SandboxError",
    "CliNotFoundError",
    "__version__",
]

__version__ = _sugarbun.VERSION

PathLike = Union[str, os.PathLike]


class SugarbunError(Exception):
    """A run, eval, bundle, or check that did not produce a result."""

    def __init__(self, message: str, exit_code: int, stderr: str):
        super().__init__(message)
        self.exit_code = exit_code
        self.stderr = stderr


class GuestError(SugarbunError):
    """The tool threw, returned a non-JSON value, or never settled."""


class UsageError(SugarbunError):
    """Bad arguments or grants."""


class PrepareError(SugarbunError):
    """Install, bundle, or a Node built-in check failed. Nothing ran."""


class LimitError(SugarbunError):
    """The worker hit its memory, CPU, or wall-clock cap and was killed."""


class SandboxError(SugarbunError):
    """The sandbox could not be set up (for example, no delegated cgroup)."""


class CliNotFoundError(FileNotFoundError):
    """The sugarbun CLI is not bundled, not in SUGARBUN_CLI, and not on PATH."""


_ERRORS = {1: GuestError, 2: UsageError, 3: PrepareError, 4: LimitError, 5: SandboxError}


@dataclass(frozen=True)
class RunResult:
    value: Any
    """The parsed JSON return value."""
    json: str
    """Exactly what the tool's stdout was."""
    stderr: str
    """console output and sugarbun's own messages."""


@dataclass(frozen=True)
class Artifact:
    hash: str
    """Lowercase hex SHA-256 of ``bytes``. A convenience; sugarbun never checks it."""
    format: int
    sugarbun_version: str
    engine_target: str
    code: str
    source_map: str
    bytes: bytes
    """The canonical .sugar file. Write it wherever you keep artifacts."""
    tools: Optional[list] = None
    """A toolkit bundle's tool previews (dicts, as ``inspect`` reports them), else ``None``."""

    def write(self, path: PathLike) -> None:
        Path(path).write_bytes(self.bytes)


def _artifact(out: bytes) -> Artifact:
    d = _sugarbun.artifact(out)
    tools = d.pop("tools_json")
    return Artifact(**d, tools=None if tools is None else json.loads(tools))


@dataclass(frozen=True)
class Diagnostic:
    severity: str
    """``error`` or ``warning``."""
    message: str
    line: int
    """1-based; 0 means the whole file."""
    column: int


@dataclass(frozen=True)
class Inspection:
    tools: list
    """Tool previews as dicts: export_name, name, description, args_schema,
    param_names, jsdoc_tags (``[{"name", "text"}]``, uninterpreted), line."""
    diagnostics: list
    """:class:`Diagnostic` items."""

    @property
    def ok(self) -> bool:
        return not any(d.severity == "error" for d in self.diagnostics)


def _inspection(code: int, out: bytes, stderr: str) -> Inspection:
    if code not in (0, 3) or not out.strip():
        _raise(code, stderr)
    v = json.loads(out)
    return Inspection(tools=v["tools"], diagnostics=[Diagnostic(**d) for d in v["diagnostics"]])


def _cli(cli: Optional[PathLike]) -> str:
    if cli is not None:
        return os.fspath(cli)
    env = os.environ.get("SUGARBUN_CLI")
    if env:
        return env
    bundled = Path(__file__).with_name("_bin") / "sugarbun"
    if bundled.is_file():
        return str(bundled)
    found = shutil.which("sugarbun")
    if found:
        return found
    raise CliNotFoundError(
        "the sugarbun CLI was not found: it is not bundled in this wheel, SUGARBUN_CLI is not set, "
        "and there is no sugarbun on PATH. sugarbun never runs a tool in-process."
    )


def _list(name: str, items: Optional[Iterable[Any]]) -> list[str]:
    if items is None:
        return []
    if isinstance(items, (str, bytes)):
        raise TypeError(f"{name} takes a list of strings, not a single string")
    out = [os.fspath(i) for i in items]
    for i in out:
        if not i or "," in i:
            raise ValueError(f"{name}: invalid entry {i!r}")
    return out


def _raise(code: int, stderr: str) -> None:
    lines = [l for l in stderr.strip().splitlines() if l.strip()]
    message = next((l for l in lines if l.startswith("error:")), lines[-1] if lines else f"exit {code}")
    raise _ERRORS.get(code, SandboxError)(message, code, stderr)


DEFAULT_MAX_STDOUT = 1024 * 1024
DEFAULT_MAX_STDERR = 1024 * 1024
# Bundles are sugarbun's own output, not the guest's, but are still capped.
_MAX_BUNDLE = 256 * 1024 * 1024


def _result(code: int, stdout: bytes, stderr: str, stdout_over: bool = False, cap: int = DEFAULT_MAX_STDOUT) -> RunResult:
    if stdout_over:
        # The CLI never prints more than the cap; this is a backstop.
        raise LimitError(f"error: the tool's result on stdout was over the {cap}-byte cap", 4, stderr)
    if code != 0:
        _raise(code, stderr)
    text = stdout.decode()
    return RunResult(value=json.loads(text), json=text, stderr=stderr)


@dataclass(frozen=True)
class _Options:
    allow_net: list = field(default_factory=list)
    allow_env: list = field(default_factory=list)
    allow_read: list = field(default_factory=list)
    allow_private_net: bool = False
    ca_certs: list = field(default_factory=list)
    timeout_s: float = 30
    memory_mb: int = 128
    cpu: int = 1
    cli: Optional[str] = None
    max_stdout_bytes: int = DEFAULT_MAX_STDOUT
    max_stderr_bytes: int = DEFAULT_MAX_STDERR
    max_body_mb: int = 1
    allow_private_hosts: list = field(default_factory=list)
    allow_write: list = field(default_factory=list)
    max_write_mb: int = 16

    @staticmethod
    def make(allow_net, allow_env, allow_read, allow_private_net, ca_certs, timeout_s, memory_mb, cpu, cli,
             max_stdout_bytes=DEFAULT_MAX_STDOUT, max_stderr_bytes=DEFAULT_MAX_STDERR, max_body_mb=1,
             allow_private_hosts=None, allow_write=None, max_write_mb=16):
        for name, v in (("max_stdout_bytes", max_stdout_bytes), ("max_stderr_bytes", max_stderr_bytes)):
            if int(v) < 16:
                raise ValueError(f"{name} must be at least 16")
        return _Options(
            _list("allow_net", allow_net),
            _list("allow_env", allow_env),
            _list("allow_read", allow_read),
            bool(allow_private_net),
            _list("ca_certs", ca_certs),
            float(timeout_s),
            int(memory_mb),
            int(cpu),
            None if cli is None else os.fspath(cli),
            int(max_stdout_bytes),
            int(max_stderr_bytes),
            int(max_body_mb),
            _list("allow_private_hosts", allow_private_hosts),
            _list("allow_write", allow_write),
            int(max_write_mb),
        )

    def argv(self, command: str, target: str, args: Any = None, export: Optional[str] = None) -> tuple[str, list[str]]:
        args_json = None if args is None else json.dumps(args)
        argv = _sugarbun.argv(
            command, target, self.allow_net, self.allow_env, self.allow_read, self.allow_private_net,
            self.ca_certs, args_json, self.timeout_s, self.memory_mb, self.cpu,
            self.max_stdout_bytes, self.max_stderr_bytes, self.max_body_mb, export, self.allow_private_hosts,
            self.allow_write, self.max_write_mb,
        )
        return _cli(self.cli), argv

    def spawn(self, cli: str, argv: list[str]) -> RunResult:
        code, out, err, over = _sugarbun.spawn(cli, argv, self.max_stdout_bytes, self.max_stderr_bytes)
        return _result(code, out, err, over, self.max_stdout_bytes)

    async def spawn_async(self, cli: str, argv: list[str]) -> RunResult:
        code, out, err, over = await _spawn_async(cli, argv, self.max_stdout_bytes, self.max_stderr_bytes)
        return _result(code, out, err, over, self.max_stdout_bytes)


async def _read_capped(stream: asyncio.StreamReader, cap: int) -> tuple[bytes, bool]:
    """Read to EOF in chunks, keeping at most ``cap`` bytes (never buffering
    more), so a flood neither stalls the CLI nor fills this process."""
    kept = bytearray()
    over = False
    while True:
        chunk = await stream.read(64 * 1024)
        if not chunk:
            return bytes(kept), over
        room = cap - len(kept)
        if room > 0:
            kept += chunk[:room]
        over = over or len(chunk) > room


async def _feed(proc, data: bytes) -> None:
    try:
        proc.stdin.write(data)
        await proc.stdin.drain()
    except (BrokenPipeError, ConnectionResetError):
        pass
    finally:
        proc.stdin.close()


async def _spawn_async(cli: str, argv: list[str], max_stdout: int = DEFAULT_MAX_STDOUT,
                       max_stderr: int = DEFAULT_MAX_STDERR, stdin: Optional[bytes] = None) -> tuple[int, bytes, str, bool]:
    try:
        proc = await asyncio.create_subprocess_exec(
            cli, *argv, stdin=asyncio.subprocess.DEVNULL if stdin is None else asyncio.subprocess.PIPE,
            stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
        )
    except FileNotFoundError as e:
        raise CliNotFoundError(f"could not start the sugarbun CLI {cli!r}: {e}") from e
    feeder = None if stdin is None else asyncio.ensure_future(_feed(proc, stdin))
    try:
        (out, over), (err, _) = await asyncio.gather(
            _read_capped(proc.stdout, max_stdout),
            _read_capped(proc.stderr, max_stderr + _sugarbun.SLACK),
        )
        await proc.wait()
        if feeder is not None:
            await feeder
    except asyncio.CancelledError:
        # The CLI kills the worker's process group on SIGTERM and removes its
        # cgroup leaf. SIGKILL is the fallback; the worker still dies with it.
        if proc.returncode is None:
            proc.send_signal(signal.SIGTERM)
            try:
                await asyncio.wait_for(proc.wait(), 5)
            except asyncio.TimeoutError:
                proc.kill()
                await proc.wait()
        raise
    return proc.returncode, out, err.decode(errors="replace"), over


def _options(allow_net=None, allow_env=None, allow_read=None, allow_private_net=False, ca_certs=None,
             timeout_s=30, memory_mb=128, cpu=1, cli=None, max_stdout_bytes=DEFAULT_MAX_STDOUT,
             max_stderr_bytes=DEFAULT_MAX_STDERR, max_body_mb=1, allow_private_hosts=None, allow_write=None,
             max_write_mb=16) -> _Options:
    return _Options.make(allow_net, allow_env, allow_read, allow_private_net, ca_certs, timeout_s, memory_mb, cpu, cli,
                         max_stdout_bytes, max_stderr_bytes, max_body_mb, allow_private_hosts, allow_write, max_write_mb)


def run(
    path: PathLike,
    *,
    allow_net: Optional[Iterable[str]] = None,
    allow_env: Optional[Iterable[str]] = None,
    allow_read: Optional[Iterable[str]] = None,
    allow_write: Optional[Iterable[PathLike]] = None,
    allow_private_net: bool = False,
    ca_certs: Optional[Iterable[PathLike]] = None,
    args: Any = None,
    timeout_s: float = 30,
    memory_mb: int = 128,
    cpu: int = 1,
    cli: Optional[PathLike] = None,
    max_stdout_bytes: int = DEFAULT_MAX_STDOUT,
    max_stderr_bytes: int = DEFAULT_MAX_STDERR,
    max_body_mb: int = 1,
    max_write_mb: int = 16,
    export: Optional[str] = None,
    modules: Optional[dict] = None,
    allow_private_hosts: Optional[Iterable[str]] = None,
) -> RunResult:
    """Run a source file or a ``.sugar`` file in the sandbox and return its JSON result.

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
    """
    o = _options(allow_net, allow_env, allow_read, allow_private_net, ca_certs, timeout_s, memory_mb, cpu, cli,
                 max_stdout_bytes, max_stderr_bytes, max_body_mb, allow_private_hosts, allow_write, max_write_mb)
    cli_path, argv = o.argv("run", os.fspath(path), args, export)
    with _module_flags(modules) as flags:
        return o.spawn(cli_path, _add_module_flags(argv, flags))


async def run_async(
    path: PathLike,
    *,
    allow_net: Optional[Iterable[str]] = None,
    allow_env: Optional[Iterable[str]] = None,
    allow_read: Optional[Iterable[str]] = None,
    allow_write: Optional[Iterable[PathLike]] = None,
    allow_private_net: bool = False,
    ca_certs: Optional[Iterable[PathLike]] = None,
    args: Any = None,
    timeout_s: float = 30,
    memory_mb: int = 128,
    cpu: int = 1,
    cli: Optional[PathLike] = None,
    max_stdout_bytes: int = DEFAULT_MAX_STDOUT,
    max_stderr_bytes: int = DEFAULT_MAX_STDERR,
    max_body_mb: int = 1,
    max_write_mb: int = 16,
    export: Optional[str] = None,
    modules: Optional[dict] = None,
    allow_private_hosts: Optional[Iterable[str]] = None,
) -> RunResult:
    """Async :func:`run`. Cancelling the task kills the worker's process group."""
    o = _options(allow_net, allow_env, allow_read, allow_private_net, ca_certs, timeout_s, memory_mb, cpu, cli,
                 max_stdout_bytes, max_stderr_bytes, max_body_mb, allow_private_hosts, allow_write, max_write_mb)
    cli_path, argv = o.argv("run", os.fspath(path), args, export)
    with _module_flags(modules) as flags:
        return await o.spawn_async(cli_path, _add_module_flags(argv, flags))


def _source_bytes(source: str) -> bytes:
    if not isinstance(source, str) or len(source) > 8 * 1024 * 1024:
        raise ValueError("source exceeds 8 MiB preparation budget")
    data = source.encode()
    if len(data) > 8 * 1024 * 1024:
        raise ValueError("source exceeds 8 MiB preparation budget")
    return data


def _validate_modules(modules):
    if not modules:
        return
    if len(modules) > 1024:
        raise ValueError("modules exceed 1024-module preparation budget")
    total = 0
    for name, source in modules.items():
        if not isinstance(name, str) or len(name) > 4096:
            raise ValueError("invalid module name")
        total += len(_source_bytes(source))
        if total > 32 * 1024 * 1024:
            raise ValueError("modules exceed 32 MiB aggregate preparation budget")


@contextlib.contextmanager
def _module_flags(modules: Optional[dict]):
    """``--module=NAME=FILE`` flags for ``modules`` (name -> source), with the
    sources in a private temporary directory for the length of the call."""
    _validate_modules(modules)
    if not modules:
        yield []
        return
    with tempfile.TemporaryDirectory(prefix="sugarbun-modules-") as d:
        flags = []
        for i, (name, source) in enumerate(modules.items()):
            if not isinstance(name, str) or not isinstance(source, str) or "=" in name:
                raise ValueError("modules maps module names (without '=') to source strings")
            f = Path(d) / f"module{i}.ts"
            f.write_text(source)
            flags.append(f"--module={name}={f}")
        yield flags


def _bundle_argv(entry: PathLike, toolkit: bool, name: Optional[str] = None) -> list[str]:
    return _sugarbun.bundle_argv(Path(entry), toolkit, name)


def _add_module_flags(argv: list[str], flags: list[str]) -> list[str]:
    # Native argv ends in ['--', target]; options must precede that boundary.
    return argv[:-2] + flags + argv[-2:]


def bundle(entry: PathLike, *, toolkit: bool = False, modules: Optional[dict] = None,
           cli: Optional[PathLike] = None) -> Artifact:
    """Bundle from the installed ``node_modules`` and run both Node built-in
    checks. Returns the artifact. Runs no package manager and no sandbox.
    ``toolkit=True`` inspects the entry first (its errors fail the bundle),
    applies the toolkit import policy, and records the tools. ``modules``
    maps virtual module names to source: an import of exactly that name
    bundles that source (in a toolkit, these are the only bare imports)."""
    with _module_flags(modules) as flags:
        code, out, stderr, _ = _sugarbun.spawn(_cli(cli), _add_module_flags(_bundle_argv(entry, toolkit), flags), _MAX_BUNDLE)
    if code != 0:
        _raise(code, stderr)
    return _artifact(out)


async def bundle_async(entry: PathLike, *, toolkit: bool = False, modules: Optional[dict] = None,
                       cli: Optional[PathLike] = None) -> Artifact:
    with _module_flags(modules) as flags:
        code, out, stderr, _ = await _spawn_async(_cli(cli), _add_module_flags(_bundle_argv(entry, toolkit), flags), _MAX_BUNDLE)
    if code != 0:
        _raise(code, stderr)
    return _artifact(out)


def bundle_source(source: str, *, name: str = "toolkit.ts", toolkit: bool = True, modules: Optional[dict] = None,
                  cli: Optional[PathLike] = None) -> Artifact:
    """Bundle one module given as a string, with no ``node_modules``. ``name``
    picks TypeScript or JavaScript. A toolkit by default."""
    with _module_flags(modules) as flags:
        argv = _add_module_flags(_bundle_argv("-", toolkit, name), flags)
        code, out, stderr, _ = _sugarbun.spawn(_cli(cli), argv, _MAX_BUNDLE, DEFAULT_MAX_STDERR, _source_bytes(source))
    if code != 0:
        _raise(code, stderr)
    return _artifact(out)


async def bundle_source_async(source: str, *, name: str = "toolkit.ts", toolkit: bool = True,
                              modules: Optional[dict] = None, cli: Optional[PathLike] = None) -> Artifact:
    with _module_flags(modules) as flags:
        argv = _add_module_flags(_bundle_argv("-", toolkit, name), flags)
        code, out, stderr, _ = await _spawn_async(_cli(cli), argv, _MAX_BUNDLE, stdin=_source_bytes(source))
    if code != 0:
        _raise(code, stderr)
    return _artifact(out)


def _inspect_argv(target: str, modules: Optional[Iterable[str]], name: Optional[str] = None) -> list[str]:
    argv = ["inspect"]
    if name is not None:
        argv.append(f"--name={name}")
    for m in _list("modules", modules):
        argv.append(f"--module={m}")
    argv.extend(["--", target])
    return argv


def inspect(path: PathLike, *, modules: Optional[Iterable[str]] = None, cli: Optional[PathLike] = None) -> Inspection:
    """A toolkit's tools and diagnostics, from a source file or a toolkit
    ``.sugar``, without running it. ``modules`` names the virtual modules
    the source may import. Errors in the toolkit are diagnostics, not
    exceptions; check :attr:`Inspection.ok`."""
    code, out, stderr, _ = _sugarbun.spawn(_cli(cli), _inspect_argv(os.fspath(path), modules), _MAX_BUNDLE)
    return _inspection(code, out, stderr)


async def inspect_async(path: PathLike, *, modules: Optional[Iterable[str]] = None,
                        cli: Optional[PathLike] = None) -> Inspection:
    code, out, stderr, _ = await _spawn_async(_cli(cli), _inspect_argv(os.fspath(path), modules), _MAX_BUNDLE)
    return _inspection(code, out, stderr)


def inspect_source(source: str, *, name: str = "toolkit.ts", modules: Optional[Iterable[str]] = None,
                   cli: Optional[PathLike] = None) -> Inspection:
    """:func:`inspect` on source text."""
    argv = _inspect_argv("-", modules, name)
    code, out, stderr, _ = _sugarbun.spawn(_cli(cli), argv, _MAX_BUNDLE, DEFAULT_MAX_STDERR, _source_bytes(source))
    return _inspection(code, out, stderr)


async def inspect_source_async(source: str, *, name: str = "toolkit.ts", modules: Optional[Iterable[str]] = None,
                               cli: Optional[PathLike] = None) -> Inspection:
    argv = _inspect_argv("-", modules, name)
    code, out, stderr, _ = await _spawn_async(_cli(cli), argv, _MAX_BUNDLE, stdin=_source_bytes(source))
    return _inspection(code, out, stderr)


def info(*, cli: Optional[PathLike] = None) -> dict:
    """This host's memory cap: ``{"sugarbun": version, "memory_limit": "cgroup"
    or "watchdog", "cgroup": path or None}``. ``watchdog`` means there is no
    delegated cgroup and the supervisor kills a worker whose memory passes
    the cap."""
    code, out, stderr, _ = _sugarbun.spawn(_cli(cli), ["info"])
    if code != 0:
        _raise(code, stderr)
    return json.loads(out)


class Context:
    """Grants and caps for repeated calls. Each ``eval`` or ``run`` is a fresh
    sandboxed worker with these grants and caps; nothing carries over
    between calls. ``fetch`` works through the parent proxy as in ``run``."""

    def __init__(
        self,
        *,
        allow_net: Optional[Iterable[str]] = None,
        allow_env: Optional[Iterable[str]] = None,
        allow_read: Optional[Iterable[str]] = None,
        allow_write: Optional[Iterable[PathLike]] = None,
        allow_private_net: bool = False,
        ca_certs: Optional[Iterable[PathLike]] = None,
        timeout_s: float = 30,
        memory_mb: int = 128,
        cpu: int = 1,
        cli: Optional[PathLike] = None,
        max_stdout_bytes: int = DEFAULT_MAX_STDOUT,
        max_stderr_bytes: int = DEFAULT_MAX_STDERR,
        max_body_mb: int = 1,
        max_write_mb: int = 16,
        allow_private_hosts: Optional[Iterable[str]] = None,
    ):
        self._o = _options(allow_net, allow_env, allow_read, allow_private_net, ca_certs, timeout_s, memory_mb, cpu, cli,
                           max_stdout_bytes, max_stderr_bytes, max_body_mb, allow_private_hosts, allow_write,
                           max_write_mb)

    def eval(self, code: str) -> Any:
        """The JSON value of one expression (awaited if it is a promise)."""
        cli, argv = self._o.argv("eval", code)
        return self._o.spawn(cli, argv).value

    def run(self, path: PathLike, args: Any = None) -> RunResult:
        cli, argv = self._o.argv("run", os.fspath(path), args)
        return self._o.spawn(cli, argv)


class AsyncContext(Context):
    """:class:`Context` with awaitable ``eval`` and ``run``. Cancelling the
    task kills that worker's process group."""

    async def eval(self, code: str) -> Any:  # type: ignore[override]
        cli, argv = self._o.argv("eval", code)
        return (await self._o.spawn_async(cli, argv)).value

    async def run(self, path: PathLike, args: Any = None) -> RunResult:  # type: ignore[override]
        cli, argv = self._o.argv("run", os.fspath(path), args)
        return await self._o.spawn_async(cli, argv)


@dataclass(frozen=True)
class CallResult:
    value: Any
    """The parsed JSON return value (``None`` when the tool returned nothing)."""
    stderr: str
    """This call's console output."""
    wall_ms: float
    """From sending the call to its result, timed by the supervisor."""


def _serve_argv(memory_mb, cpu, max_stdout_bytes, max_stderr_bytes, max_body_mb, stateful=False,
                max_write_mb=16) -> list[str]:
    for name, v in (("max_stdout_bytes", max_stdout_bytes), ("max_stderr_bytes", max_stderr_bytes)):
        if int(v) < 16:
            raise ValueError(f"{name} must be at least 16")
    argv = ["serve", f"--memory-mb={int(memory_mb)}", f"--cpu={int(cpu)}",
            f"--max-stdout-bytes={int(max_stdout_bytes)}", f"--max-stderr-bytes={int(max_stderr_bytes)}",
            f"--max-body-mb={int(max_body_mb)}", f"--max-write-mb={int(max_write_mb)}"]
    if stateful:
        argv.append("--stateful")
    return argv


def _grants(allow_net, allow_env, allow_read, allow_private_net, ca_certs, allow_private_hosts=None,
            allow_write=None) -> dict:
    """Grant keys for a serve request. ``None`` leaves a key out: at load
    that grants nothing, on a call it keeps the load-time grant. ``[]``
    grants nothing explicitly. ``allow_private_hosts`` names the granted
    hosts that may resolve to private addresses; the others stay public-only."""
    g = {}
    for key, v in (("allow_net", allow_net), ("allow_env", allow_env), ("allow_read", allow_read),
                   ("allow_write", allow_write), ("allow_private_hosts", allow_private_hosts), ("ca_certs", ca_certs)):
        if v is not None:
            g[key] = _list(key, v)
    if allow_private_net is not None:
        g["allow_private_net"] = bool(allow_private_net)
    return g


def _load_request(bundle: Union[PathLike, Artifact, bytes], grants: dict, modules: Optional[dict],
                  toolkit: bool = True) -> dict:
    _validate_modules(modules)
    if isinstance(bundle, Artifact):
        if len(bundle.bytes) > 32 * 1024 * 1024:
            raise ValueError("artifact exceeds 32 MiB preparation budget")
        req = {"op": "load", "sugar": bundle.bytes.decode()}
    elif isinstance(bundle, (bytes, bytearray)):
        if len(bundle) > 32 * 1024 * 1024:
            raise ValueError("artifact exceeds 32 MiB preparation budget")
        req = {"op": "load", "sugar": bytes(bundle).decode()}
    else:
        req = {"op": "load", "path": os.path.abspath(os.fspath(bundle))}
    if modules:
        req["modules"] = dict(modules)
    if not toolkit:
        req["toolkit"] = False
    req.update(grants)
    return req


def _load_source_request(source: str, name: str, grants: dict, modules: Optional[dict], toolkit: bool = True) -> dict:
    _source_bytes(source)
    _validate_modules(modules)
    req = {"op": "load", "source": source, "name": name}
    if modules:
        req["modules"] = dict(modules)
    if not toolkit:
        req["toolkit"] = False
    req.update(grants)
    return req


def _call_request(export, args, grants: dict, timeout_s) -> dict:
    req = {"op": "call", "args": {} if args is None else args, "timeout_s": float(timeout_s)}
    if export is not None:
        req["export"] = export
    req.update(grants)
    return req


@dataclass(frozen=True)
class HostAnswer:
    """A host-call answer that carries bytes as well as JSON.

    Return it from a ``host_call`` handler to answer the guest's
    ``sugarbun.hostCallBytes`` with ``{value, bytes}``. A plain
    ``sugarbun.hostCall`` rejects an answer that carries bytes. JSON and bytes
    together must fit ``max_body_mb``.
    """

    value: Any = None
    data: bytes = b""


class StreamError(Exception):
    """The guest aborted a host stream, or the call ended."""


#: Each direction of a host stream sends at most this much per chunk.
STREAM_CHUNK = 64 * 1024
#: Chunks either side may have unacknowledged.
STREAM_WINDOW = 4


def _host_result(id_, value=None, error: Optional[BaseException] = None, max_bytes: int = 1 << 20) -> bytes:
    if error is not None:
        msg = {"op": "host_result", "id": id_, "ok": False, "error": (str(error) or type(error).__name__)[:4096]}
    elif isinstance(value, HostAnswer):
        data = bytes(value.data)
        msg = {"op": "host_result", "id": id_, "ok": True, "value": value.value}
        if data:
            if len(data) > max_bytes:
                return _host_result(id_, error=ValueError("host answer exceeds max_body_mb budget"))
            msg["bytes"] = base64.b64encode(data).decode("ascii")
    else:
        msg = {"op": "host_result", "id": id_, "ok": True, "value": value}
    # base64 makes bytes a third larger on the line; serve enforces the exact
    # JSON-plus-bytes cap.
    line_budget = max_bytes + (max_bytes + 2) // 3 + 4096 if "bytes" in msg else max_bytes
    chunks, size = [], 0
    for chunk in json.JSONEncoder().iterencode(msg):
        encoded = chunk.encode()
        size += len(encoded)
        if size > line_budget:
            return _host_result(id_, error=ValueError("host answer exceeds max_body_mb budget"))
        chunks.append(encoded)
    return b"".join(chunks) + b"\n"


# No executor queue or interpreter-exit join: arbitrary synchronous callbacks
# cannot be interrupted. Across ALL workers, eight jobs may remain outstanding
# until their code (including cooperative async cleanup) actually finishes.
_HOST_SLOTS = threading.BoundedSemaphore(8)
# Stream handlers do not use those slots. The guest decides how long a stream
# stays open (up to the call's deadline), so a shared pool would let one
# guest's open streams refuse everyone else's. Each worker has its own
# STREAM_SLOTS instead, held until the handler returns: a guest that leaves
# streams open delays only its own worker, and stream threads stay bounded by
# the workers you run.
#: Stream handlers that may run at once for one worker; also the most streams
#: one call may open.
STREAM_SLOTS = 2


def _accepts_bytes(fn) -> bool:
    """Whether ``fn(name, payload, data)`` is a valid call."""
    try:
        inspect_module.signature(fn).bind("name", None, b"")
        return True
    except (TypeError, ValueError):
        return False


def _launch_host(host_call, hc, complete, active, max_bytes, schedule=None):
    if not _HOST_SLOTS.acquire(blocking=False):
        complete(_host_result(hc["id"], error=RuntimeError("host callback capacity exhausted (eight active jobs)")))
        return

    def run():
        transferred = False
        try:
            if not active.is_set():
                return
            if host_call is None:
                raise LookupError(f"no host_call handler for {hc['name']!r}")
            if "bytes" in hc:
                if not _accepts_bytes(host_call):
                    raise TypeError("this host does not accept bytes in host calls "
                                    "(give host_call a third parameter to receive them)")
                value = host_call(hc["name"], hc["payload"], base64.b64decode(hc["bytes"]))
            else:
                value = host_call(hc["name"], hc["payload"])
            if inspect_module.isawaitable(value):
                if schedule is not None:
                    transferred = schedule(value, hc, complete)
                    return
                if inspect_module.iscoroutine(value):
                    value.close()
                raise TypeError("Worker callbacks must be synchronous; use AsyncWorker for async callbacks")
            complete(_host_result(hc["id"], value, max_bytes=max_bytes))
        except BaseException as e:
            complete(_host_result(hc["id"], error=e, max_bytes=max_bytes))
        finally:
            if not transferred:
                _HOST_SLOTS.release()

    try:
        threading.Thread(target=run, name="sugarbun-host", daemon=True).start()
    except BaseException:
        _HOST_SLOTS.release()
        raise


_END = object()


class HostStream:
    """The host's end of one ``sugarbun.hostStream(name, payload)``.

    Iterate it (or call :meth:`read`) for the chunks the guest writes, as
    ``bytes`` of at most 64 KiB; iteration ends when the guest closes its
    writable side. :meth:`write` sends bytes to the guest's readable side and
    blocks while the guest has not read enough of what was already sent.
    Both raise :class:`StreamError` when the guest aborts the stream or the
    call ends. The ``host_stream`` handler's return value (JSON) settles the
    guest's ``result``; an exception rejects it.

    Reads and writes are flow-controlled: at most four chunks wait in each
    direction, so a slow handler slows the guest rather than growing memory.
    """

    def __init__(self, id_: int, name: str, payload: Any, send: Callable[[bytes], None],
                 active: threading.Event):
        self.id = id_
        self.name = name
        self.payload = payload
        self._send = send
        self._active = active
        self._inbox: "queue.Queue[Any]" = queue.Queue()
        self._credit = threading.Semaphore(STREAM_WINDOW)
        self._error: Optional[str] = None
        self._ended = False
        self._write_lock = threading.Lock()

    # Called from the line reader.
    def _chunk(self, data: bytes) -> None:
        self._inbox.put(data)

    def _end(self) -> None:
        self._inbox.put(_END)

    def _fail(self, error: str) -> None:
        if self._error is None:
            self._error = error
        self._inbox.put(StreamError(error))
        for _ in range(STREAM_WINDOW):
            self._credit.release()  # wake blocked writers; they see the error

    def _granted(self, n: int) -> None:
        for _ in range(n):
            self._credit.release()

    @property
    def cancelled(self) -> bool:
        """True once the guest call has ended."""
        return not self._active.is_set()

    def read(self, timeout: Optional[float] = None) -> Optional[bytes]:
        """The next chunk, or ``None`` once the guest closed its side."""
        if self._ended:
            return None
        while True:
            if not self._active.is_set():
                raise StreamError("the call ended")
            try:
                item = self._inbox.get(timeout=0.05 if timeout is None else min(timeout, 0.05))
            except queue.Empty:
                if timeout is not None:
                    timeout -= 0.05
                    if timeout <= 0:
                        raise TimeoutError("no chunk arrived in time") from None
                continue
            if item is _END:
                self._ended = True
                return None
            if isinstance(item, StreamError):
                self._inbox.put(item)  # keep failing
                raise item
            self._send(json.dumps({"op": "stream_ack", "id": self.id}).encode() + b"\n")
            return item

    def __iter__(self):
        while True:
            chunk = self.read()
            if chunk is None:
                return
            yield chunk

    def write(self, data: Union[bytes, bytearray, memoryview]) -> None:
        """Send bytes to the guest, in chunks of at most 64 KiB."""
        view = memoryview(data).cast("B")
        with self._write_lock:
            for off in range(0, len(view), STREAM_CHUNK):
                while not self._credit.acquire(timeout=0.05):
                    if not self._active.is_set():
                        raise StreamError("the call ended")
                if self._error is not None:
                    raise StreamError(self._error)
                if not self._active.is_set():
                    raise StreamError("the call ended")
                piece = base64.b64encode(view[off:off + STREAM_CHUNK]).decode("ascii")
                self._send(json.dumps({"op": "stream_chunk", "id": self.id, "data": piece}).encode() + b"\n")


class _Streams:
    """The open host streams of one call, fed by the line reader."""

    def __init__(self, handler, complete, active, max_bytes, slots):
        self.handler = handler
        self.slots = slots
        self.complete = complete
        self.active = active
        self.max_bytes = max_bytes
        self.open: dict = {}

    def line(self, line: bytes) -> bool:
        """Handle a stream line; False when it is not one."""
        if line.startswith(b'{"host_stream"'):
            self._start(json.loads(line)["host_stream"])
        elif line.startswith(b'{"stream_chunk"'):
            m = json.loads(line)["stream_chunk"]
            st = self.open.get(m["id"])
            if st is not None:
                st._chunk(base64.b64decode(m["data"]))
        elif line.startswith(b'{"stream_end"'):
            st = self.open.get(json.loads(line)["stream_end"]["id"])
            if st is not None:
                st._end()
        elif line.startswith(b'{"stream_error"'):
            m = json.loads(line)["stream_error"]
            st = self.open.get(m["id"])
            if st is not None:
                st._fail(m.get("error", "the stream failed"))
        elif line.startswith(b'{"stream_credit"'):
            m = json.loads(line)["stream_credit"]
            st = self.open.get(m["id"])
            if st is not None:
                st._granted(int(m.get("n", 1)))
        else:
            return False
        return True

    def close(self) -> None:
        for st in self.open.values():
            st._fail("the call ended")
        self.open.clear()

    def _start(self, hs: dict) -> None:
        id_ = hs["id"]
        if self.handler is None:
            self.complete(_host_result(id_, error=LookupError(f"no host_stream handler for {hs['name']!r}")))
            return
        if not self.slots.acquire(blocking=False):
            self.complete(_host_result(id_, error=RuntimeError(
                f"host stream capacity exhausted (this worker's {STREAM_SLOTS} stream handlers have not returned)")))
            return
        st = HostStream(id_, hs["name"], hs.get("payload"), self.complete, self.active)
        self.open[id_] = st

        def run():
            try:
                if not self.active.is_set():
                    return
                value = self.handler(st.name, st.payload, st)
                if inspect_module.isawaitable(value):
                    if inspect_module.iscoroutine(value):
                        value.close()
                    raise TypeError("host_stream handlers must be synchronous functions")
                if isinstance(value, HostAnswer):
                    raise TypeError("a stream's answer cannot carry bytes; write them to the stream")
                self.complete(_host_result(id_, value, max_bytes=self.max_bytes))
            except BaseException as e:
                self.complete(_host_result(id_, error=e, max_bytes=self.max_bytes))
            finally:
                self.slots.release()

        try:
            threading.Thread(target=run, name="sugarbun-host-stream", daemon=True).start()
        except BaseException:
            self.slots.release()
            raise


class _Answers:
    """Turns `sugarbun serve` answer lines into results or exceptions."""

    def _reset(self) -> None:
        self.hash: Optional[str] = None
        """The bound bundle's hash, once loaded."""
        self.tools: list = []
        """The bound bundle's tool previews."""
        self.alive = True
        """False once the worker was killed or died."""
        self.memory_limit: str = ""
        """``cgroup`` or ``watchdog``: how the worker's memory is capped."""
        self.stateful = False
        """True when one JavaScript context is kept across calls."""

    def _check(self, line: Union[str, bytes]) -> dict:
        if not line:
            self.alive = False
            raise SandboxError("error: the sugarbun serve process exited", 5, "")
        r = json.loads(line)
        if not r.get("ok"):
            if not r.get("alive", True):
                self.alive = False
            err = _ERRORS.get(r.get("exit_code"), SandboxError)(r.get("error", ""), r.get("exit_code", 5),
                                                                 r.get("stderr", ""))
            err.worker_alive = r.get("alive", True)
            raise err
        return r

    def _loaded(self, line) -> str:
        r = self._check(line)
        self.hash, self.tools = r["hash"], r["tools"]
        return r["hash"]

    def _called(self, line) -> CallResult:
        r = self._check(line)
        return CallResult(value=r["value"], stderr=r["stderr"], wall_ms=r["wall_ms"])


def _ready(first: bytes) -> dict:
    return json.loads(first)


def _drain_worker_stderr(stream) -> None:
    # The drain thread owns this pipe, including its close at EOF. Do not
    # retain a Worker here: its finalizer must still be able to stop the child.
    with stream:
        while stream.read(65536):
            pass


class Worker(_Answers):
    """One warm sandboxed worker process, bound to one toolkit bundle.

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
    """

    def __init__(self, proc: "subprocess.Popen[bytes]", ready: dict):
        self._reset()
        self._proc = proc
        self._lock = threading.RLock()
        self._drain = None
        self._max_body_bytes = ready.get("max_body_bytes", 1 << 20)
        self._stream_slots = threading.BoundedSemaphore(STREAM_SLOTS)
        self.pid = ready["worker_pid"]
        """The worker process id."""
        self.memory_limit = ready.get("memory_limit", "")
        self.stateful = bool(ready.get("stateful", False))

    @classmethod
    def spawn(cls, *, memory_mb: int = 128, cpu: int = 1, max_stdout_bytes: int = DEFAULT_MAX_STDOUT,
              max_stderr_bytes: int = DEFAULT_MAX_STDERR, max_body_mb: int = 1,
              stateful: bool = False, cli: Optional[PathLike] = None, max_write_mb: int = 16) -> "Worker":
        argv = _serve_argv(memory_mb, cpu, max_stdout_bytes, max_stderr_bytes, max_body_mb, stateful, max_write_mb)
        exe = _cli(cli)
        try:
            proc = subprocess.Popen([exe, *argv], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                    stderr=subprocess.PIPE)
        except FileNotFoundError as e:
            raise CliNotFoundError(f"could not start the sugarbun CLI {exe!r}: {e}") from e
        first = proc.stdout.readline()
        if not first.startswith(b'{"ready"'):
            stderr = proc.communicate()[1].decode(errors="replace")
            _raise(proc.returncode or 5, stderr)
        ready = _ready(first)
        ready["max_body_bytes"] = int(max_body_mb) * 1024 * 1024
        worker = cls(proc, ready)
        # serve writes nothing on stderr after it is ready; drain it anyway.
        worker._drain = threading.Thread(target=_drain_worker_stderr,
                                        args=(proc.stderr,), daemon=True)
        worker._drain.start()
        return worker

    def _ask(self, req: dict, host_call: Optional[Callable[..., Any]] = None,
             host_stream: Optional[Callable[[str, Any, HostStream], Any]] = None) -> bytes:
        with self._lock:
            if not self.alive:
                raise SandboxError("error: the worker is gone; spawn a new one", 5, "")
            active = threading.Event()
            active.set()
            write_lock = threading.Lock()

            def complete(reply):
                with write_lock:
                    if active.is_set():
                        try:
                            self._proc.stdin.write(reply)
                            self._proc.stdin.flush()
                        except (OSError, ValueError):
                            pass

            streams = _Streams(host_stream, complete, active, self._max_body_bytes, self._stream_slots)
            try:
                self._proc.stdin.write((json.dumps(req) + "\n").encode())
                self._proc.stdin.flush()
                while True:
                    line = self._proc.stdout.readline()
                    if line.startswith(b'{"host_call"'):
                        hc = json.loads(line)["host_call"]
                        _launch_host(host_call, hc, complete, active, self._max_body_bytes)
                    elif not streams.line(line):
                        return line
            except BaseException:
                self._kill()
                raise
            finally:
                active.clear()  # late replies are ignored; host effects may continue
                streams.close()

    def load(self, bundle: Union[PathLike, Artifact, bytes], *, allow_net: Optional[Iterable[str]] = None,
             allow_env: Optional[Iterable[str]] = None, allow_read: Optional[Iterable[PathLike]] = None,
             allow_write: Optional[Iterable[PathLike]] = None,
             allow_private_net: Optional[bool] = None, ca_certs: Optional[Iterable[PathLike]] = None,
             allow_private_hosts: Optional[Iterable[str]] = None,
             modules: Optional[dict] = None, toolkit: bool = True) -> str:
        """Bind to a toolkit: a path (source or toolkit ``.sugar``), an
        :class:`Artifact`, or ``.sugar`` bytes, with the grants every call
        gets. ``modules`` maps virtual module names to source when bundling a
        source path. ``toolkit=False`` binds a default-export bundle instead,
        which may import npm packages and has no tools. Returns the bundle
        hash. Loading the bound bundle again replaces the grants."""
        g = _grants(allow_net, allow_env, allow_read, allow_private_net, ca_certs, allow_private_hosts, allow_write)
        return self._loaded(self._ask(_load_request(bundle, g, modules, toolkit)))

    def load_source(self, source: str, *, name: str = "toolkit.ts", allow_net: Optional[Iterable[str]] = None,
                    allow_env: Optional[Iterable[str]] = None, allow_read: Optional[Iterable[PathLike]] = None,
                    allow_write: Optional[Iterable[PathLike]] = None,
                    allow_private_net: Optional[bool] = None, ca_certs: Optional[Iterable[PathLike]] = None,
                    allow_private_hosts: Optional[Iterable[str]] = None,
                    modules: Optional[dict] = None, toolkit: bool = True) -> str:
        """Bundle source text (no ``node_modules``) and bind to it: a toolkit,
        or with ``toolkit=False`` a default-export module."""
        g = _grants(allow_net, allow_env, allow_read, allow_private_net, ca_certs, allow_private_hosts, allow_write)
        return self._loaded(self._ask(_load_source_request(source, name, g, modules, toolkit)))

    def call(self, export: Optional[str], args: Optional[dict] = None, *, allow_net: Optional[Iterable[str]] = None,
             allow_env: Optional[Iterable[str]] = None, allow_read: Optional[Iterable[PathLike]] = None,
             allow_write: Optional[Iterable[PathLike]] = None,
             allow_private_net: Optional[bool] = None, ca_certs: Optional[Iterable[PathLike]] = None,
             allow_private_hosts: Optional[Iterable[str]] = None,
             timeout_s: float = 30, host_call: Optional[Callable[..., Any]] = None,
             host_stream: Optional[Callable[[str, Any, HostStream], Any]] = None) -> CallResult:
        """Call one export with named ``args``, or with ``export=None`` the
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
        every operation and make retries idempotent."""
        g = _grants(allow_net, allow_env, allow_read, allow_private_net, ca_certs, allow_private_hosts, allow_write)
        return self._called(self._ask(_call_request(export, args, g, timeout_s), host_call, host_stream))

    def _kill(self) -> None:
        self.alive = False
        if self._proc.poll() is None:
            self._proc.kill()
        self._proc.wait()
        self._close_pipes()

    def _close_pipes(self) -> None:
        # Reap before acquiring the request lock: a concurrent readline must
        # see EOF and finish, rather than deadlocking kill behind a live call.
        # RLock also permits cleanup from _ask's own exception path.
        with self._lock:
            for stream in (self._proc.stdin, self._proc.stdout):
                try:
                    stream.close()
                except OSError:
                    pass
            if self._drain is None:
                self._proc.stderr.close()
            elif not sys.is_finalizing():
                # The drainer closes stderr itself. Keep teardown bounded if
                # an unexpected descendant has inherited the write end.
                # At interpreter shutdown Python forbids joining a daemon;
                # do not close its BufferedReader from this thread either.
                self._drain.join(timeout=1)

    def kill(self) -> None:
        """Kill the worker now. Safe from another thread while a call is in
        flight: that call raises :class:`SandboxError`."""
        self._kill()

    def close(self) -> None:
        """Close the worker: it exits when its pipe closes."""
        self.alive = False
        if self._proc.poll() is None:
            try:
                self._proc.stdin.close()
                self._proc.wait(5)
            except (OSError, subprocess.TimeoutExpired):
                self._kill()
        self._close_pipes()

    def __enter__(self) -> "Worker":
        return self

    def __exit__(self, *exc) -> None:
        self.close()

    def __del__(self) -> None:
        proc = getattr(self, "_proc", None)
        if proc is not None:
            self._kill()


class AsyncWorker(_Answers):
    """:class:`Worker` on asyncio. ``await AsyncWorker.spawn(...)``, then
    ``await w.load(...)`` and ``await w.call(...)``. ``host_call`` may be a
    plain function or a coroutine function. Cancelling a call kills the
    worker."""

    def __init__(self, proc, ready: dict):
        self._reset()
        self._proc = proc
        self._max_body_bytes = ready.get("max_body_bytes", 1 << 20)
        self._stream_slots = threading.BoundedSemaphore(STREAM_SLOTS)
        self.pid = ready["worker_pid"]
        self.memory_limit = ready.get("memory_limit", "")
        self.stateful = bool(ready.get("stateful", False))
        self._lock = asyncio.Lock()

    @classmethod
    async def spawn(cls, *, memory_mb: int = 128, cpu: int = 1, max_stdout_bytes: int = DEFAULT_MAX_STDOUT,
                    max_stderr_bytes: int = DEFAULT_MAX_STDERR, max_body_mb: int = 1,
                    stateful: bool = False, cli: Optional[PathLike] = None,
                    max_write_mb: int = 16) -> "AsyncWorker":
        argv = _serve_argv(memory_mb, cpu, max_stdout_bytes, max_stderr_bytes, max_body_mb, stateful, max_write_mb)
        exe = _cli(cli)
        # One answer line carries a result and its stderr, JSON-escaped; a
        # host-call line carries a payload of up to max_body_mb.
        limit = 8 * (int(max_stdout_bytes) + int(max_stderr_bytes) + int(max_body_mb) * 1024 * 1024) + (1 << 20)
        try:
            proc = await asyncio.create_subprocess_exec(
                exe, *argv, stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE,
                stderr=asyncio.subprocess.PIPE, limit=limit,
            )
        except FileNotFoundError as e:
            raise CliNotFoundError(f"could not start the sugarbun CLI {exe!r}: {e}") from e
        first = await proc.stdout.readline()
        if not first.startswith(b'{"ready"'):
            stderr = (await proc.stderr.read()).decode(errors="replace")
            await proc.wait()
            _raise(proc.returncode or 5, stderr)
        ready = _ready(first)
        ready["max_body_bytes"] = int(max_body_mb) * 1024 * 1024
        w = cls(proc, ready)
        w._drain = asyncio.ensure_future(proc.stderr.read())
        return w

    async def _ask(self, req: dict, host_call=None, host_stream=None) -> bytes:
        async with self._lock:
            if not self.alive:
                raise SandboxError("error: the worker is gone; spawn a new one", 5, "")
            active = threading.Event()
            active.set()
            loop = asyncio.get_running_loop()
            tasks = set()

            def complete(reply):
                def write():
                    if active.is_set():
                        try:
                            self._proc.stdin.write(reply)
                        except (OSError, ValueError):
                            pass
                try:
                    loop.call_soon_threadsafe(write)
                except RuntimeError:
                    pass  # the event loop ended after this call timed out

            def schedule(awaitable, hc, done):
                started = False
                async def answer():
                    nonlocal started
                    started = True
                    try:
                        value = await awaitable
                        done(_host_result(hc["id"], value, max_bytes=self._max_body_bytes))
                    except asyncio.CancelledError:
                        raise
                    except BaseException as e:
                        done(_host_result(hc["id"], error=e, max_bytes=self._max_body_bytes))

                def finished(task):
                    # A task cancelled before its first step never executes
                    # its coroutine's finally block. Release exactly once at
                    # actual completion, also when cancellation is suppressed.
                    if not started and inspect_module.iscoroutine(awaitable):
                        awaitable.close()
                    tasks.discard(task)
                    _HOST_SLOTS.release()

                def start():
                    if not active.is_set():
                        if inspect_module.iscoroutine(awaitable):
                            awaitable.close()
                        _HOST_SLOTS.release()
                        return
                    task = loop.create_task(answer())
                    tasks.add(task)
                    task.add_done_callback(finished)
                try:
                    loop.call_soon_threadsafe(start)
                    return True  # permit belongs to async task until it really ends
                except RuntimeError:
                    if inspect_module.iscoroutine(awaitable):
                        awaitable.close()
                    return False

            streams = _Streams(host_stream, complete, active, self._max_body_bytes, self._stream_slots)
            try:
                self._proc.stdin.write((json.dumps(req) + "\n").encode())
                await self._proc.stdin.drain()
                while True:
                    line = await self._proc.stdout.readline()
                    if line.startswith(b'{"host_call"'):
                        hc = json.loads(line)["host_call"]
                        _launch_host(host_call, hc, complete, active, self._max_body_bytes, schedule)
                    elif not streams.line(line):
                        return line
            except BaseException:
                await self._kill()
                raise
            finally:
                active.clear()
                streams.close()
                for task in tuple(tasks):
                    task.cancel()  # cooperative; do not await arbitrary callback cleanup

    async def load(self, bundle: Union[PathLike, Artifact, bytes], *, allow_net: Optional[Iterable[str]] = None,
                   allow_env: Optional[Iterable[str]] = None, allow_read: Optional[Iterable[PathLike]] = None,
                   allow_write: Optional[Iterable[PathLike]] = None,
                   allow_private_net: Optional[bool] = None, ca_certs: Optional[Iterable[PathLike]] = None,
                   allow_private_hosts: Optional[Iterable[str]] = None,
                   modules: Optional[dict] = None, toolkit: bool = True) -> str:
        g = _grants(allow_net, allow_env, allow_read, allow_private_net, ca_certs, allow_private_hosts, allow_write)
        return self._loaded(await self._ask(_load_request(bundle, g, modules, toolkit)))

    async def load_source(self, source: str, *, name: str = "toolkit.ts", allow_net: Optional[Iterable[str]] = None,
                          allow_env: Optional[Iterable[str]] = None, allow_read: Optional[Iterable[PathLike]] = None,
                          allow_write: Optional[Iterable[PathLike]] = None,
                          allow_private_net: Optional[bool] = None, ca_certs: Optional[Iterable[PathLike]] = None,
                          allow_private_hosts: Optional[Iterable[str]] = None,
                          modules: Optional[dict] = None, toolkit: bool = True) -> str:
        g = _grants(allow_net, allow_env, allow_read, allow_private_net, ca_certs, allow_private_hosts, allow_write)
        return self._loaded(await self._ask(_load_source_request(source, name, g, modules, toolkit)))

    async def call(self, export: Optional[str], args: Optional[dict] = None, *, allow_net: Optional[Iterable[str]] = None,
                   allow_env: Optional[Iterable[str]] = None, allow_read: Optional[Iterable[PathLike]] = None,
                   allow_write: Optional[Iterable[PathLike]] = None,
                   allow_private_net: Optional[bool] = None, ca_certs: Optional[Iterable[PathLike]] = None,
                   allow_private_hosts: Optional[Iterable[str]] = None,
                   timeout_s: float = 30, host_call=None, host_stream=None) -> CallResult:
        """As :meth:`Worker.call`. ``host_call`` may be async; a
        ``host_stream`` handler is synchronous and runs on a scheduler thread,
        so it does not block the event loop."""
        g = _grants(allow_net, allow_env, allow_read, allow_private_net, ca_certs, allow_private_hosts, allow_write)
        return self._called(await self._ask(_call_request(export, args, g, timeout_s), host_call, host_stream))

    async def _kill(self) -> None:
        self.alive = False
        if self._proc.returncode is None:
            self._proc.kill()
        await self._proc.wait()

    async def kill(self) -> None:
        """Kill the worker now, including during a call from another task."""
        await self._kill()

    async def close(self) -> None:
        self.alive = False
        if self._proc.returncode is None:
            self._proc.stdin.close()
            try:
                await asyncio.wait_for(self._proc.wait(), 5)
            except asyncio.TimeoutError:
                await self._kill()

    async def __aenter__(self) -> "AsyncWorker":
        return self

    async def __aexit__(self, *exc) -> None:
        await self.close()
