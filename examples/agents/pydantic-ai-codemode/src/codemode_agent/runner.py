"""Run model-written JavaScript in sugarbun, granted one API host and nothing else."""

from __future__ import annotations

import tempfile
from dataclasses import dataclass
from pathlib import Path
from typing import Any
from urllib.parse import urlsplit

import sugarbun

DEFAULT_API = "https://swapi.dev/api"

# What goes back to the model is cut to this many characters, so one huge
# result cannot blow the context window.
MAX_RETURN_CHARS = 20_000


def _clip(text: str, limit: int) -> str:
    return text if len(text) <= limit else text[:limit] + f"\n... ({len(text) - limit} more characters cut)"


@dataclass(frozen=True)
class CodeRunner:
    """One sugarbun context for the agent's code: ``allow_net`` is only the
    API's host, with a wall-clock and a memory cap. No env, no files."""

    api_base: str = DEFAULT_API
    timeout_s: float = 30
    memory_mb: int = 128
    max_body_mb: int = 1

    @property
    def host(self) -> str:
        """The ``--allow-net`` entry for the API: the host, plus the port if it is not 443."""
        u = urlsplit(self.api_base)
        if u.scheme != "https" or not u.hostname:
            raise ValueError(f"the API base must be an https URL, not {self.api_base!r}")
        return u.hostname if u.port in (None, 443) else f"{u.hostname}:{u.port}"

    def context(self) -> sugarbun.AsyncContext:
        return sugarbun.AsyncContext(
            allow_net=[self.host],
            timeout_s=self.timeout_s,
            memory_mb=self.memory_mb,
            max_body_mb=self.max_body_mb,
        )

    async def run(self, code: str, args: Any = None) -> dict[str, Any]:
        """Bundle and run ``code`` as a sugarbun tool. Never raises for a
        failure of the code itself: the error comes back as data, so the model
        can read it and fix its script."""
        with tempfile.TemporaryDirectory(prefix="codemode-") as d:
            path = Path(d) / "tool.ts"
            path.write_text(code)
            try:
                r = await self.context().run(path, args)
            except sugarbun.SugarbunError as e:
                failed = {"ok": False, "error": type(e).__name__, "message": str(e)}
                stderr = e.stderr.strip()
                if stderr and stderr != str(e):
                    failed["stderr"] = _clip(stderr, 4000)
                return failed
        logs = r.stderr.strip()
        out: dict[str, Any] = {"ok": True, "result": r.value}
        if len(r.json) > MAX_RETURN_CHARS:
            out = {"ok": True, "result_truncated": _clip(r.json, MAX_RETURN_CHARS)}
        if logs:
            out["logs"] = _clip(logs, 4000)
        return out


def describe(runner: CodeRunner) -> str:
    """The tool description: sugarbun's contract, as the model needs it."""
    return f"""Run one JavaScript or TypeScript program in a sandbox and get its JSON result back.

Write a whole module whose default export is an async function. Its return
value is JSON-serialized and returned to you. Do all the work in one program:
paginate, fetch details in parallel with Promise.all, join and aggregate in
code, and return only the small answer you need, not raw API pages.

    export default async function () {{
      const r = await fetch("{runner.api_base.rstrip('/')}/...");
      if (!r.ok) throw new Error(`HTTP ${{r.status}}`);
      const data = await r.json();
      return {{ answer: data }};
    }}

The sandbox:
- fetch works only for https://{runner.host}. Any other host is refused. Follow
  the API's own "next" links for pagination; they stay on that host.
- At most 8 fetch calls in flight at once; batch larger fan-outs.
- Web APIs only: fetch, Response, URL, URLSearchParams, TextEncoder/TextDecoder,
  crypto.subtle, setTimeout, AbortController, structuredClone, console.
- No Node APIs: no require, no import of fs/path/http, no process, no Buffer.
  No npm packages: write plain code.
- console.log output comes back as "logs". The run is killed after
  {runner.timeout_s:g} s or {runner.memory_mb} MiB of memory.

On failure you get ok=false with the error message and stderr. Read it, fix
the program, and call this tool again."""

