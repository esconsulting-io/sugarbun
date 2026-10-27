"""The code-mode tool against the real sugarbun runner. No model."""

import pytest

from codemode_agent import reference
from codemode_agent.runner import CodeRunner, describe


async def test_a_plain_program_returns_its_json():
    r = await CodeRunner().run("export default async () => ({ sum: [1, 2, 3].reduce((a, b) => a + b, 0) })")
    assert r == {"ok": True, "result": {"sum": 6}}


async def test_console_output_comes_back_as_logs():
    r = await CodeRunner().run("export default () => { console.log('looking'); return 1 }")
    assert r["ok"] and r["result"] == 1
    assert "looking" in r["logs"]


async def test_another_host_is_refused_and_the_error_is_data():
    r = await CodeRunner().run(reference.OTHER_HOST)
    assert r["ok"] is False
    assert r["error"] == "GuestError"
    assert "example.com:443 is not in --allow-net" in r["message"]


async def test_no_node_apis():
    r = await CodeRunner().run("import fs from 'node:fs';\nexport default () => fs.readFileSync('/etc/passwd', 'utf8')")
    assert r["ok"] is False and r["error"] == "PrepareError"
    assert "node:fs" in r["message"] + r.get("stderr", "")
    r = await CodeRunner().run("export default () => process.env")
    assert r["ok"] is False and "unbound Node global" in r["message"] + r.get("stderr", "")


async def test_errors_and_limits_come_back_for_a_retry():
    r = await CodeRunner().run("export default () => { throw new RangeError('bad page') }")
    assert r["ok"] is False and "RangeError: bad page" in r["message"]
    r = await CodeRunner().run("export default ( => 1")
    assert r["ok"] is False and r["error"] == "PrepareError"
    r = await CodeRunner(timeout_s=0.5).run("export default () => { for (;;) {} }")
    assert r["ok"] is False and r["error"] == "LimitError"


async def test_big_results_are_clipped():
    r = await CodeRunner().run("export default () => 'x'.repeat(50000)")
    assert r["ok"] and "result" not in r
    assert "more characters cut" in r["result_truncated"]


def test_host_and_description():
    assert CodeRunner().host == "swapi.dev"
    assert CodeRunner(api_base="https://swapi.example:8443/api").host == "swapi.example:8443"
    with pytest.raises(ValueError):
        CodeRunner(api_base="http://swapi.dev/api").host
    d = describe(CodeRunner())
    assert "default export is an async function" in d
    assert "https://swapi.dev" in d and "No Node APIs" in d


@pytest.mark.network
async def test_the_reference_program_against_the_real_api(api_base):
    r = await CodeRunner(api_base=api_base).run(reference.desert_films(api_base))
    assert r["ok"], r
    v = r["result"]
    assert v["planetsScanned"] >= 60
    names = {p["name"] for p in v["desertPlanets"]}
    assert {"Tatooine", "Geonosis"} <= names
    top = v["topFilms"]
    assert top and all(len(f["desertPlanets"]) == len(top[0]["desertPlanets"]) for f in top)
    assert any(f["film"] == "Attack of the Clones" for f in top)
