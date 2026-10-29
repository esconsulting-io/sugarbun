"""The Star Wars toolkit in one warm sugarbun worker.

The toolkit is bundled once. One :class:`sugarbun.AsyncWorker` is loaded
with that bundle and the network grant for the API host, and every tool call
goes to that worker. Each call still runs in a fresh JavaScript context.
"""

from __future__ import annotations

import copy
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Self
from urllib.parse import urlsplit

import sugarbun

DEFAULT_API = "https://swapi.dev/api"
TOOLKIT = Path(__file__).resolve().parents[4] / "toolkits" / "swapi" / "swapi.ts"

# The tools take api_base so they can point at a mirror or a test server.
# The host decides that, not the model: it comes off the schemas the model
# sees and goes back into every call.
HOST_ARGS = ("api_base",)


def api_host(api_base: str) -> str:
    """The ``allow_net`` entry for an API base: the host, plus the port if it is not 443."""
    u = urlsplit(api_base)
    if u.scheme != "https" or not u.hostname:
        raise ValueError(f"the API base must be an https URL, not {api_base!r}")
    return u.hostname if u.port in (None, 443) else f"{u.hostname}:{u.port}"


@dataclass(frozen=True)
class ToolSpec:
    """One tool as ``inspect`` reported it, with the host-only arguments removed."""

    name: str
    description: str
    args_schema: dict
    allow_net: tuple[str, ...]


def tool_specs(previews: list[dict]) -> list[ToolSpec]:
    specs = []
    for t in previews:
        schema = copy.deepcopy(t["args_schema"])
        props = schema.get("properties", {})
        for a in HOST_ARGS:
            props.pop(a, None)
        if "required" in schema:
            schema["required"] = [r for r in schema["required"] if r not in HOST_ARGS]
        tags = tuple(x["text"].strip() for x in t["jsdoc_tags"] if x["name"] == "allowNet")
        specs.append(ToolSpec(t["name"], t["description"], schema, tags))
    return specs


@dataclass
class SwapiToolkit:
    """The bundle and the one worker that serves every call.

    ``allow_private_net`` and ``ca_certs`` are for a local test server; the
    real API needs neither. A call that times out kills the worker; the next
    call spawns a fresh one and loads the same bundle.
    """

    api_base: str = DEFAULT_API
    timeout_s: float = 30
    memory_mb: int = 128
    allow_private_net: bool = False
    ca_certs: list[str] | None = None
    toolkit: Path = TOOLKIT
    artifact: sugarbun.Artifact | None = None
    specs: list[ToolSpec] = field(default_factory=list)
    calls: int = 0
    _worker: sugarbun.AsyncWorker | None = None
    spawned: int = 0

    @property
    def host(self) -> str:
        return api_host(self.api_base)

    async def start(self) -> Self:
        self.artifact = await sugarbun.bundle_async(self.toolkit, toolkit=True)
        self.specs = tool_specs(self.artifact.tools or [])
        await self._spawn()
        return self

    async def _spawn(self) -> None:
        self._worker = await sugarbun.AsyncWorker.spawn(memory_mb=self.memory_mb, max_body_mb=4)
        self.spawned += 1
        await self._worker.load(
            self.artifact,
            allow_net=[self.host],
            allow_private_net=self.allow_private_net or None,
            ca_certs=self.ca_certs,
        )

    @property
    def worker_pid(self) -> int | None:
        return self._worker.pid if self._worker else None

    async def call(self, name: str, args: dict[str, Any] | None = None) -> Any:
        """Call one tool on the warm worker. The tool's own failure (a bad
        name, a 404) raises :class:`sugarbun.SugarbunError`."""
        if self._worker is None or not self._worker.alive:
            await self._spawn()
        args = {k: v for k, v in (args or {}).items() if k not in HOST_ARGS and v is not None}
        if self.api_base != DEFAULT_API:
            args["api_base"] = self.api_base
        self.calls += 1
        r = await self._worker.call(name, args, timeout_s=self.timeout_s)
        return r.value

    async def close(self) -> None:
        if self._worker is not None:
            await self._worker.close()
            self._worker = None

    async def __aenter__(self) -> Self:
        return await self.start()

    async def __aexit__(self, *exc) -> None:
        await self.close()
