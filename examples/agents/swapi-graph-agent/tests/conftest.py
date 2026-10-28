import os
import shutil
import sys
import urllib.request
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).parent))

from swapi_server import SwapiServer

from swapi_graph_agent.toolkit import DEFAULT_API, SwapiToolkit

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


@pytest.fixture(scope="session")
def swapi(tmp_path_factory):
    """The recorded Star Wars API on localhost, over HTTPS with a throwaway CA."""
    server = SwapiServer(tmp_path_factory.mktemp("swapi"))
    yield server
    server.close()


def lab(server: SwapiServer, base: str | None = None, **kw) -> SwapiToolkit:
    """A toolkit for the fixture server: its port, its CA, and the private-net
    flag (it is on loopback)."""
    return SwapiToolkit(api_base=base or server.base, allow_private_net=True, ca_certs=[str(server.ca_file)], **kw)


@pytest.fixture
async def toolkit(swapi):
    async with lab(swapi) as kit:
        yield kit


@pytest.fixture
def live_api() -> str:
    """The real API, or a skip when network tests are off or it is down."""
    base = os.environ.get("SWAPI_API_BASE", DEFAULT_API)
    if os.environ.get("SKIP_NETWORK_TESTS"):
        pytest.skip("SKIP_NETWORK_TESTS is set")
    try:
        req = urllib.request.Request(base + "/people/1/", headers={"User-Agent": "swapi-graph-agent-tests"})
        with urllib.request.urlopen(req, timeout=10) as r:
            ok = r.status == 200
    except OSError:
        ok = False
    if not ok:
        pytest.skip(f"{base} is not reachable")
    return base
