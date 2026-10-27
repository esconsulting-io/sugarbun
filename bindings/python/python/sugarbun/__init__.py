"""sugarbun: run one sandboxed TypeScript or JavaScript tool and get JSON back.

Every call runs the tool in a sandboxed worker process through the sugarbun
CLI, under the grants and caps you pass. Nothing runs in the Python process.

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
"""

from __future__ import annotations

import asyncio
import json
import os
import shutil
import signal
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Iterable, Optional, Union

from . import _sugarbun

__all__ = [
    "run",
    "run_async",
    "bundle",
    "bundle_async",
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

    def write(self, path: PathLike) -> None:
        Path(path).write_bytes(self.bytes)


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

    @staticmethod
    def make(allow_net, allow_env, allow_read, allow_private_net, ca_certs, timeout_s, memory_mb, cpu, cli,
             max_stdout_bytes=DEFAULT_MAX_STDOUT, max_stderr_bytes=DEFAULT_MAX_STDERR, max_body_mb=1):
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
        )

    def argv(self, command: str, target: str, args: Any = None) -> tuple[str, list[str]]:
        args_json = None if args is None else json.dumps(args)
        argv = _sugarbun.argv(
            command, target, self.allow_net, self.allow_env, self.allow_read, self.allow_private_net,
            self.ca_certs, args_json, self.timeout_s, self.memory_mb, self.cpu,
            self.max_stdout_bytes, self.max_stderr_bytes, self.max_body_mb,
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


async def _spawn_async(cli: str, argv: list[str], max_stdout: int = DEFAULT_MAX_STDOUT,
                       max_stderr: int = DEFAULT_MAX_STDERR) -> tuple[int, bytes, str, bool]:
    try:
        proc = await asyncio.create_subprocess_exec(
            cli, *argv, stdin=asyncio.subprocess.DEVNULL,
            stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
        )
    except FileNotFoundError as e:
        raise CliNotFoundError(f"could not start the sugarbun CLI {cli!r}: {e}") from e
    try:
        (out, over), (err, _) = await asyncio.gather(
            _read_capped(proc.stdout, max_stdout),
            _read_capped(proc.stderr, max_stderr + _sugarbun.SLACK),
        )
        await proc.wait()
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
             max_stderr_bytes=DEFAULT_MAX_STDERR, max_body_mb=1) -> _Options:
    return _Options.make(allow_net, allow_env, allow_read, allow_private_net, ca_certs, timeout_s, memory_mb, cpu, cli,
                         max_stdout_bytes, max_stderr_bytes, max_body_mb)


def run(
    path: PathLike,
    *,
    allow_net: Optional[Iterable[str]] = None,
    allow_env: Optional[Iterable[str]] = None,
    allow_read: Optional[Iterable[str]] = None,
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
) -> RunResult:
    """Run a source file or a ``.sugar`` file in the sandbox and return its JSON result.

    ``args`` (any JSON-serializable value) is the single argument to the
    default export. ``None`` calls it with no argument. ``ca_certs`` are PEM
    files added to the built-in Mozilla roots for ``fetch``. ``max_body_mb``
    caps each ``fetch`` request and response body (1 to 1024 MiB). Raises a
    :class:`SugarbunError` subclass on failure. Ctrl-C kills the run.
    """
    o = _options(allow_net, allow_env, allow_read, allow_private_net, ca_certs, timeout_s, memory_mb, cpu, cli,
                 max_stdout_bytes, max_stderr_bytes, max_body_mb)
    cli_path, argv = o.argv("run", os.fspath(path), args)
    return o.spawn(cli_path, argv)


async def run_async(
    path: PathLike,
    *,
    allow_net: Optional[Iterable[str]] = None,
    allow_env: Optional[Iterable[str]] = None,
    allow_read: Optional[Iterable[str]] = None,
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
) -> RunResult:
    """Async :func:`run`. Cancelling the task kills the worker's process group."""
    o = _options(allow_net, allow_env, allow_read, allow_private_net, ca_certs, timeout_s, memory_mb, cpu, cli,
                 max_stdout_bytes, max_stderr_bytes, max_body_mb)
    cli_path, argv = o.argv("run", os.fspath(path), args)
    return await o.spawn_async(cli_path, argv)


def bundle(entry: PathLike, *, cli: Optional[PathLike] = None) -> Artifact:
    """Bundle from the installed ``node_modules`` and run both Node built-in
    checks. Returns the artifact. Runs no package manager and no sandbox."""
    code, out, stderr, _ = _sugarbun.spawn(_cli(cli), _sugarbun.bundle_argv(Path(entry)), _MAX_BUNDLE)
    if code != 0:
        _raise(code, stderr)
    return Artifact(**_sugarbun.artifact(out))


async def bundle_async(entry: PathLike, *, cli: Optional[PathLike] = None) -> Artifact:
    code, out, stderr, _ = await _spawn_async(_cli(cli), _sugarbun.bundle_argv(Path(entry)), _MAX_BUNDLE)
    if code != 0:
        _raise(code, stderr)
    return Artifact(**_sugarbun.artifact(out))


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
        allow_private_net: bool = False,
        ca_certs: Optional[Iterable[PathLike]] = None,
        timeout_s: float = 30,
        memory_mb: int = 128,
        cpu: int = 1,
        cli: Optional[PathLike] = None,
        max_stdout_bytes: int = DEFAULT_MAX_STDOUT,
        max_stderr_bytes: int = DEFAULT_MAX_STDERR,
        max_body_mb: int = 1,
    ):
        self._o = _options(allow_net, allow_env, allow_read, allow_private_net, ca_certs, timeout_s, memory_mb, cpu, cli,
                           max_stdout_bytes, max_stderr_bytes, max_body_mb)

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
