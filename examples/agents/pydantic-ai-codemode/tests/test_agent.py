"""The agent loop with pydantic-ai's FunctionModel standing in for the LLM,
and one live run against OpenRouter when a key is set."""

import json
import os

import pytest
from pydantic_ai.messages import ModelResponse, TextPart, ToolCallPart, ToolReturnPart
from pydantic_ai.models.function import AgentInfo, FunctionModel

from codemode_agent import reference
from codemode_agent.agent import DEFAULT_QUESTION, build_agent, openrouter_model
from codemode_agent.cli import print_transcript
from codemode_agent.runner import CodeRunner


def tool_returns(messages):
    return [p.content for m in messages for p in m.parts if isinstance(p, ToolReturnPart)]


def scripted(*programs):
    """A model that sends each program in turn, then reports what it saw."""
    seen = []

    def model(messages, info: AgentInfo) -> ModelResponse:
        seen.append(info)
        returns = tool_returns(messages)
        if len(returns) < len(programs):
            return ModelResponse(parts=[ToolCallPart("run_javascript", {"code": programs[len(returns)]})])
        return ModelResponse(parts=[TextPart(json.dumps(returns))])

    return FunctionModel(model), seen


async def test_one_tool_with_the_sandbox_contract():
    model, seen = scripted("export default () => 'hi'")
    result = await build_agent(CodeRunner(), model).run("say hi")
    tools = seen[0].function_tools
    assert [t.name for t in tools] == ["run_javascript"]
    assert "fetch works only for https://swapi.dev" in tools[0].description
    assert list(tools[0].parameters_json_schema["properties"]) == ["code"]
    assert json.loads(result.output) == [{"ok": True, "result": "hi"}]


async def test_a_refused_host_goes_back_to_the_model_which_retries():
    model, _ = scripted(reference.OTHER_HOST, "export default async () => ({ fixed: true })")
    result = await build_agent(CodeRunner(), model).run("fetch example.com")
    first, second = json.loads(result.output)
    assert first["ok"] is False
    assert "example.com:443 is not in --allow-net" in first["message"]
    assert second == {"ok": True, "result": {"fixed": True}}


async def test_transcript_shows_each_program_and_result(capsys):
    model, _ = scripted("export default () => 40 + 2")
    result = await build_agent(CodeRunner(), model).run("compute")
    print_transcript(result.all_messages())
    out = capsys.readouterr().out
    assert "run_javascript #1: the model's program" in out
    assert "export default () => 40 + 2" in out
    assert '"result": 42' in out or '"result":42' in out


@pytest.mark.network
async def test_the_default_question_with_a_scripted_model(api_base):
    model, _ = scripted(reference.desert_films(api_base))
    result = await build_agent(CodeRunner(api_base=api_base), model).run(DEFAULT_QUESTION)
    [r] = json.loads(result.output)
    assert r["ok"], r
    assert "Tatooine" in [p["name"] for p in r["result"]["desertPlanets"]]


def _key():
    for name in ("OPENROUTER_API_TOKEN", "OPEROUTER_API_OTKEN"):
        if os.environ.get(name):
            return os.environ[name]
    return None


@pytest.mark.live
@pytest.mark.network
@pytest.mark.skipif(not _key(), reason="OPENROUTER_API_TOKEN is not set")
async def test_live_openrouter(api_base, capsys):
    agent = build_agent(CodeRunner(api_base=api_base), openrouter_model(api_key=_key()))
    result = await agent.run(DEFAULT_QUESTION)
    with capsys.disabled():
        print_transcript(result.all_messages())
        print(f"\n--- answer ---\n{result.output}\n({result.usage()})")
    returns = tool_returns(result.all_messages())
    assert any(r.get("ok") for r in returns), returns
    assert "Tatooine" in result.output or "Geonosis" in result.output
