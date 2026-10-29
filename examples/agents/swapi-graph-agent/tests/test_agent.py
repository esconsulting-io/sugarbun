"""The agent loop with pydantic-ai's FunctionModel standing in for the LLM:
the tools come from inspect, calls route to the one worker, and graphs are
saved. One live run against OpenRouter when a key is set."""

import json
from pathlib import Path

import pytest
from pydantic_ai.messages import ModelResponse, TextPart, ToolCallPart, ToolReturnPart
from pydantic_ai.models.function import AgentInfo, FunctionModel

from swapi_graph_agent.agent import DEFAULT_QUESTION, GraphSaver, build_agent, openrouter_key, openrouter_model
from swapi_graph_agent.cli import print_saved, print_transcript
from swapi_graph_agent.graphs import is_graph
from swapi_graph_agent.toolkit import SwapiToolkit


def tool_returns(messages):
    return [p.content for m in messages for p in m.parts if isinstance(p, ToolReturnPart)]


def scripted(*calls):
    """A model that makes each (tool, args) call in turn, then answers with
    everything the tools returned."""
    seen = []

    def model(messages, info: AgentInfo) -> ModelResponse:
        seen.append(info)
        returns = tool_returns(messages)
        if len(returns) < len(calls):
            name, args = calls[len(returns)]
            return ModelResponse(parts=[ToolCallPart(name, args)])
        return ModelResponse(parts=[TextPart(json.dumps(returns))])

    return FunctionModel(model), seen


async def test_the_model_sees_every_tool_from_inspect(toolkit, tmp_path):
    model, seen = scripted()
    await build_agent(toolkit, GraphSaver(tmp_path), model).run("hi")
    tools = {t.name: t for t in seen[0].function_tools}
    assert list(tools) == [s.name for s in toolkit.specs]
    assert len(tools) == 7
    for s in toolkit.specs:
        assert tools[s.name].description == s.description
        assert tools[s.name].parameters_json_schema == s.args_schema
    assert "api_base" not in tools["character_graph"].parameters_json_schema["properties"]


async def test_graphs_are_saved_and_summarized(toolkit, tmp_path, capsys):
    saver = GraphSaver(tmp_path / "out")
    model, _ = scripted(
        ("character_graph", {"character": "Luke Skywalker", "depth": 2}),
        ("planet_graph", {"planet": "Tatooine"}),
        ("get_character", {"character": "Leia"}),
    )
    pid = toolkit.worker_pid
    result = await build_agent(toolkit, saver, model).run(DEFAULT_QUESTION)
    luke, tatooine, leia = json.loads(result.output)

    assert toolkit.worker_pid == pid and toolkit.spawned == 1 and toolkit.calls == 3
    assert leia["name"] == "Leia Organa" and leia["homeworld"]["name"] == "Alderaan"

    assert luke["node_count"] == 63 and luke["edge_count"] == 119
    assert "Leia Organa" in luke["nodes_by_type"]["character"]
    assert tatooine["graph"]["root"] == "planet:1"
    assert [Path(p["json"]).name for p in saver.saved] == [
        "luke-skywalker-character-graph-d2.json", "tatooine-planet-graph-d2.json"]
    for paths, summary in zip(saver.saved, (luke, tatooine)):
        assert summary["saved"] == paths
        g = json.loads(Path(paths["json"]).read_text())
        assert is_graph(g) and len(g["nodes"]) == summary["node_count"]
        assert Path(paths["png"]).read_bytes()[:8] == b"\x89PNG\r\n\x1a\n"
        page = Path(paths["html"]).read_text()
        assert "vis.Network" in page and g["nodes"][0]["label"] in page

    print_transcript(result.all_messages())
    print_saved(saver)
    out = capsys.readouterr().out
    assert '-> character_graph({"character": "Luke Skywalker", "depth": 2})' in out
    assert "luke-skywalker-character-graph-d2.png" in out


async def test_a_tool_error_goes_back_to_the_model(toolkit, tmp_path):
    saver = GraphSaver(tmp_path)
    model, _ = scripted(("get_character", {"character": "999"}), ("get_character", {"character": "Yoda"}))
    first, second = json.loads((await build_agent(toolkit, saver, model).run("who is 999")).output)
    assert first == {"error": "Error: no character with id 999"}
    assert second["name"] == "Yoda"
    assert saver.saved == [] and toolkit.spawned == 1


async def test_a_dead_worker_is_replaced(toolkit):
    await toolkit._worker._kill()
    hits = await toolkit.call("search_planets", {"name": "hoth"})
    assert hits[0]["name"] == "Hoth" and toolkit.spawned == 2


@pytest.mark.live
@pytest.mark.network
@pytest.mark.skipif(not openrouter_key(), reason="OPENROUTER_API_KEY is not set")
async def test_live_openrouter(live_api, tmp_path, capsys):
    saver = GraphSaver(tmp_path)
    async with SwapiToolkit(api_base=live_api) as kit:
        result = await build_agent(kit, saver, openrouter_model()).run(DEFAULT_QUESTION)
        assert kit.spawned == 1
    with capsys.disabled():
        print_transcript(result.all_messages())
        print(f"\n--- answer ---\n{result.output}\n({result.usage})")
    tools = {Path(p["json"]).name.split("-graph")[0] for p in saver.saved}
    assert {"luke-skywalker-character", "tatooine-planet"} <= tools, saver.saved
