import os
import shutil
import sys
import urllib.request
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parents[4]


def _cli() -> str | None:
    env = os.environ.get("SUGARBUN_CLI")
    if env:
        return env
    for p in (REPO / "target/debug/sugarbun", REPO / "target/release/sugarbun"):
        if p.is_file():
            return str(p)
    return shutil.which("sugarbun")


def pytest_configure(config):
    cli = _cli()
    if cli:
        os.environ["SUGARBUN_CLI"] = cli


@pytest.fixture(autouse=True)
def _needs_sugarbun():
    if not os.environ.get("SUGARBUN_CLI"):
        pytest.skip("no sugarbun CLI: build it with cargo build, or set SUGARBUN_CLI")
    if sys.platform.startswith("linux") and not os.environ.get("SUGARBUN_CGROUP"):
        pytest.skip("SUGARBUN_CGROUP is not set: run under scripts/setup-cgroup.sh --")


_reachable: dict[str, bool] = {}


@pytest.fixture
def api_base() -> str:
    """The Star Wars API, or a skip when network tests are off or it is down."""
    base = os.environ.get("CODEMODE_API_BASE", "https://swapi.dev/api")
    if os.environ.get("SKIP_NETWORK_TESTS"):
        pytest.skip("SKIP_NETWORK_TESTS is set")
    if base not in _reachable:
        try:
            req = urllib.request.Request(base + "/planets/", headers={"User-Agent": "codemode-agent-tests"})
            with urllib.request.urlopen(req, timeout=10) as r:
                _reachable[base] = r.status == 200
        except OSError:
            _reachable[base] = False
    if not _reachable[base]:
        pytest.skip(f"{base} is not reachable")
    return base
