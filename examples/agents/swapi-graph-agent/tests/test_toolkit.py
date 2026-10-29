"""The toolkit in one warm worker against the recorded API: the tool
metadata, the graph shape, the caps, and the grant."""

import networkx as nx
import pytest
import sugarbun
from conftest import lab

from swapi_graph_agent.toolkit import TOOLKIT

TOOLS = ["search_characters", "get_character", "search_planets", "get_planet", "list_films",
         "character_graph", "planet_graph"]
RELATIONS = {"appears_in", "homeworld", "species", "pilots"}
TYPES = {"character", "planet", "film", "species", "starship", "vehicle"}


def check_shape(g: dict) -> dict:
    """The documented graph schema, and that it loads into networkx."""
    assert g["directed"] is True and g["multigraph"] is False
    ids = [n["id"] for n in g["nodes"]]
    assert len(ids) == len(set(ids))
    for n in g["nodes"]:
        assert {"id", "label", "type", "depth"} <= n.keys(), n
        assert n["type"] in TYPES and n["id"].startswith(n["type"] + ":")
    roots = [n for n in g["nodes"] if n.get("root")]
    assert len(roots) == 1 and roots[0]["id"] == g["graph"]["root"] and roots[0]["depth"] == 0
    keys = set()
    for e in g["edges"]:
        assert e.keys() == {"source", "target", "relation"}
        assert e["source"] in ids and e["target"] in ids and e["relation"] in RELATIONS
        keys.add((e["source"], e["relation"], e["target"]))
    assert len(keys) == len(g["edges"])
    nxg = nx.node_link_graph(g, directed=True, multigraph=False, edges="edges")
    assert nxg.number_of_nodes() == len(ids) and nxg.number_of_edges() == len(g["edges"])
    return {n["id"]: n for n in g["nodes"]}


def test_inspect_reports_seven_tools_with_schemas():
    ins = sugarbun.inspect(TOOLKIT)
    assert ins.ok, ins.diagnostics
    assert [t["name"] for t in ins.tools] == TOOLS
    by = {t["name"]: t for t in ins.tools}
    for t in ins.tools:
        assert {"name": "allowNet", "text": "swapi.dev"} in t["jsdoc_tags"]
        assert t["args_schema"]["properties"]["api_base"] == {
            "type": "string", "description": "SWAPI base URL; leave it out for https://swapi.dev/api"}
    g = by["character_graph"]["args_schema"]
    assert g["required"] == ["character"]
    assert g["properties"]["depth"]["type"] == "integer"
    assert g["properties"]["max_nodes"]["type"] == "integer"


async def test_the_specs_hide_api_base(toolkit):
    assert [s.name for s in toolkit.specs] == TOOLS
    for s in toolkit.specs:
        assert "api_base" not in s.args_schema["properties"]
        assert "api_base" not in s.args_schema.get("required", [])
        assert s.allow_net == ("swapi.dev",)


async def test_search_and_details(toolkit):
    hits = await toolkit.call("search_characters", {"name": "skywalker"})
    assert [h["name"] for h in hits] == ["Luke Skywalker", "Anakin Skywalker", "Shmi Skywalker"]
    # "a" matches more than one page of ten: pagination is followed.
    assert len(await toolkit.call("search_characters", {"name": "a"})) > 10
    luke = await toolkit.call("get_character", {"character": "1"})
    assert luke["homeworld"] == {"id": 1, "name": "Tatooine"}
    assert [f["name"] for f in luke["films"]] == ["A New Hope", "The Empire Strikes Back", "Return of the Jedi",
                                                  "Revenge of the Sith"]
    assert {"id": 12, "name": "X-wing"} in luke["starships"]
    tat = await toolkit.call("get_planet", {"planet": "tatooine"})
    assert tat["id"] == 1 and {"id": 1, "name": "Luke Skywalker"} in tat["residents"]
    films = await toolkit.call("list_films")
    assert [f["episode_id"] for f in films] == [1, 2, 3, 4, 5, 6]


async def test_character_graph_depth_2(toolkit):
    g = await toolkit.call("character_graph", {"character": "Luke Skywalker"})
    nodes = check_shape(g)
    assert g["graph"]["root"] == "character:1" and g["graph"]["depth"] == 2 and not g["graph"]["truncated"]
    assert (len(g["nodes"]), len(g["edges"])) == (63, 119)
    for id_ in ("film:1", "film:2", "film:3", "film:6", "planet:1", "starship:12", "vehicle:14"):
        assert nodes[id_]["depth"] == 1
    assert nodes["character:5"]["label"] == "Leia Organa" and nodes["character:5"]["depth"] == 2
    edges = {(e["source"], e["relation"], e["target"]) for e in g["edges"]}
    assert ("character:1", "homeworld", "planet:1") in edges
    assert ("character:1", "pilots", "starship:12") in edges
    assert ("character:5", "appears_in", "film:1") in edges
    # Through the homeworld, Owen Lars; and Wedge Antilles pilots Luke's X-wing too.
    assert ("character:6", "homeworld", "planet:1") in edges
    assert ("character:18", "pilots", "starship:12") in edges


async def test_character_graph_depth_1_and_3(toolkit):
    g = await toolkit.call("character_graph", {"character": "1", "depth": 1})
    check_shape(g)
    assert sorted(n["id"] for n in g["nodes"]) == sorted(
        ["character:1", "film:1", "film:2", "film:3", "film:6", "planet:1", "starship:12", "starship:22",
         "vehicle:14", "vehicle:30"])
    assert len([e for e in g["edges"] if e["source"] == "character:1"]) == 9
    # The homeworld, starships, and vehicles link to the films they share with Luke.
    assert {"source": "planet:1", "target": "film:1", "relation": "appears_in"} in g["edges"]
    g3 = await toolkit.call("character_graph", {"character": "1", "depth": 3, "max_nodes": 250})
    nodes = check_shape(g3)
    assert g3["graph"]["depth"] == 3 and max(n["depth"] for n in g3["nodes"]) == 3
    assert any(n["type"] == "species" for n in nodes.values())


async def test_the_node_cap_truncates(toolkit):
    g = await toolkit.call("character_graph", {"character": "Luke Skywalker", "max_nodes": 20})
    check_shape(g)
    assert len(g["nodes"]) == 20 and g["graph"]["truncated"] is True and g["graph"]["max_nodes"] == 20
    g = await toolkit.call("character_graph", {"character": "1", "depth": 99, "max_nodes": 100000})
    assert g["graph"]["depth"] == 3 and g["graph"]["max_nodes"] == 250


async def test_planet_graph(toolkit):
    g = await toolkit.call("planet_graph", {"planet": "Tatooine"})
    nodes = check_shape(g)
    assert g["graph"]["root"] == "planet:1"
    assert (len(g["nodes"]), len(g["edges"])) == (36, 71)
    assert nodes["character:1"]["depth"] == 1 and nodes["film:1"]["depth"] == 1
    # Naboo is connected through the films its residents share with Tatooine.
    assert nodes["planet:8"]["label"] == "Naboo" and nodes["planet:8"]["depth"] == 2
    g1 = await toolkit.call("planet_graph", {"planet": "1", "depth": 1})
    check_shape(g1)
    assert {n["type"] for n in g1["nodes"]} == {"planet", "character", "film"}
    g3 = await toolkit.call("planet_graph", {"planet": "1", "depth": 3, "max_nodes": 120})
    check_shape(g3)
    assert max(n["depth"] for n in g3["nodes"]) == 3


async def test_every_call_shares_one_worker(toolkit):
    pid = toolkit.worker_pid
    for name, args in [("search_planets", {"name": "hoth"}), ("character_graph", {"character": "yoda", "depth": 1}),
                       ("planet_graph", {"planet": "naboo", "depth": 1})]:
        await toolkit.call(name, args)
        assert toolkit.worker_pid == pid
    assert toolkit.spawned == 1 and toolkit.calls == 3


async def test_errors_are_tool_errors(toolkit):
    with pytest.raises(sugarbun.GuestError, match="no character with id 999"):
        await toolkit.call("get_character", {"character": "999"})
    with pytest.raises(sugarbun.GuestError, match="no planet matches"):
        await toolkit.call("planet_graph", {"planet": "Alderaan-not-a-planet"})
    assert toolkit.spawned == 1


async def test_only_the_granted_host(toolkit):
    # Without api_base the tool goes to swapi.dev, which this worker was not granted.
    with pytest.raises(sugarbun.GuestError, match="swapi.dev:443 is not a granted host"):
        await toolkit._worker.call("search_characters", {"name": "luke"}, timeout_s=10)


async def test_the_swapi_info_shape(swapi):
    async with lab(swapi, swapi.info_base) as kit:
        hits = await kit.call("search_characters", {"name": "skywalker"})
        assert [h["id"] for h in hits] == [1, 11, 43]
        g = await kit.call("character_graph", {"character": "Luke Skywalker"})
        check_shape(g)
        assert (len(g["nodes"]), len(g["edges"])) == (63, 119)
        assert g["graph"]["source"] == swapi.info_base


@pytest.mark.network
async def test_live_api(live_api):
    from swapi_graph_agent.toolkit import SwapiToolkit

    async with SwapiToolkit(api_base=live_api) as kit:
        g = await kit.call("character_graph", {"character": "Luke Skywalker", "depth": 1})
        check_shape(g)
        assert "film:1" in {n["id"] for n in g["nodes"]}
