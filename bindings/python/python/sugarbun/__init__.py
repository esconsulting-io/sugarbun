"""sugarbun: run one sandboxed TypeScript or JavaScript tool and get JSON back.

``run`` is the sandboxed call. It spawns the sugarbun CLI, which forks a
worker under the grants and caps. A source path and a ``.sugar`` path take
the same arguments::

    import sugarbun

    result = sugarbun.run("lookup.ts", allow_net=["api.example.com"], timeout_s=30, memory_mb=128)
    print(result.value)

``bundle`` returns the artifact, including a SHA-256 for you to store if you
want one. sugarbun does not store or check it.

``Context`` is in-process and trusted. It exists only when the extension was
built with the ``context`` feature; it is off in the default wheel.
"""

from __future__ import annotations

import json
import os
import shutil
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Iterable, Optional, Union

from . import _sugarbun

__all__ = [
    "run",
    "bundle",
    "RunResult",
    "Artifact",
    "SugarbunError",
    "GuestError",
    "UsageError",
    "PrepareError",
    "LimitError",
    "SandboxError",
    "CliNotFoundError",
    "Context",
    "__version__",
]

__version__ = _sugarbun.VERSION

PathLike = Union[str, os.PathLike]


class SugarbunError(Exception):
    """A run, bundle, or check that did not produce a result."""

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
        "and there is no sugarbun on PATH. sugarbun.run() needs the CLI; it never runs a tool in-process."
    )


def _list(name: str, items: Optional[Iterable[str]]) -> list[str]:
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


def run(
    path: PathLike,
    *,
    allow_net: Optional[Iterable[str]] = None,
    allow_env: Optional[Iterable[str]] = None,
    allow_read: Optional[Iterable[str]] = None,
    allow_private_net: bool = False,
    args: Any = None,
    timeout_s: float = 30,
    memory_mb: int = 128,
    cpu: int = 1,
    cli: Optional[PathLike] = None,
) -> RunResult:
    """Run a source file or a ``.sugar`` file in the sandbox and return its JSON result.

    ``args`` (any JSON-serializable value) is the single argument to the
    default export. Leave it as ``None`` to call the function with no
    argument. Raises a :class:`SugarbunError` subclass on failure. Ctrl-C
    kills the run.
    """
    args_json = None if args is None else json.dumps(args)
    code, stdout, stderr = _sugarbun.run(
        _cli(cli),
        Path(path),
        _list("allow_net", allow_net),
        _list("allow_env", allow_env),
        _list("allow_read", allow_read),
        bool(allow_private_net),
        args_json,
        float(timeout_s),
        int(memory_mb),
        int(cpu),
    )
    if code != 0:
        _raise(code, stderr)
    return RunResult(value=json.loads(stdout), json=stdout, stderr=stderr)


def bundle(entry: PathLike, *, cli: Optional[PathLike] = None) -> Artifact:
    """``npm ci``, bundle, and both Node built-in checks. Returns the artifact. No sandbox."""
    code, artifact, stderr = _sugarbun.bundle(_cli(cli), Path(entry))
    if code != 0 or artifact is None:
        _raise(code, stderr)
    return Artifact(**artifact)


class Context:
    """Trusted, in-process evaluation. Shares the Python process: no cgroup,
    no kill switch, and no ``fetch``. Untrusted tools use :func:`run`."""

    def __init__(self, *, allow_env: Optional[Iterable[str]] = None, allow_read: Optional[Iterable[str]] = None):
        if not _sugarbun.has_context():
            raise RuntimeError(
                "this sugarbun build has no in-process Context; it is a build feature (`context`), "
                "off in the default wheel. Use sugarbun.run() for tools."
            )
        self._inner = _sugarbun._Context(_list("allow_env", allow_env), _list("allow_read", allow_read))

    def eval(self, code: str) -> Any:
        return json.loads(self._inner.eval_json(code))
