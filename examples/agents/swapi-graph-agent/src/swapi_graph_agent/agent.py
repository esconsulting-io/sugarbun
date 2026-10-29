"""The agent: every toolkit tool, as ``inspect`` describes it, routed to one worker."""

from __future__ import annotations

import os
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

import sugarbun
from pydantic_ai import Agent, Tool
from pydantic_ai.models import Model
from pydantic_ai.models.openai import OpenAIChatModel
from pydantic_ai.providers.openai import OpenAIProvider

from .graphs import is_graph, save_graph, summarize
from .toolkit import SwapiToolkit, ToolSpec

OPENROUTER_BASE_URL = "https://openrouter.ai/api/v1"
DEFAULT_MODEL = "openai/gpt-4.1-mini"
KEY_NAMES = ("OPENROUTER_API_KEY", "OPENROUTER_API_TOKEN")

DEFAULT_QUESTION = "Show me Luke Skywalker's relationships and Tatooine's."

INSTRUCTIONS = """You answer questions about Star Wars with the Star Wars API tools.
Use search_* to find ids, get_* for details, and character_graph or planet_graph
when the user asks about relationships or connections. A graph tool saves the
graph to files and returns a summary: who is in it, the counts, and the saved
paths. Answer in a few sentences, name the most connected or notable nodes, and
list the files that were saved. If a tool returns an error, fix the arguments
and try again."""


def openrouter_key() -> str | None:
    return next((os.environ[n] for n in KEY_NAMES if os.environ.get(n)), None)


def openrouter_model(name: str | None = None, api_key: str | None = None) -> OpenAIChatModel:
    """An OpenRouter model through pydantic-ai's OpenAI-compatible provider."""
    key = api_key or openrouter_key()
    if not key:
        raise RuntimeError("OPENROUTER_API_KEY (or OPENROUTER_API_TOKEN) is not set")
    name = name or os.environ.get("SWAPI_AGENT_MODEL") or DEFAULT_MODEL
    return OpenAIChatModel(name, provider=OpenAIProvider(base_url=OPENROUTER_BASE_URL, api_key=key))


@dataclass
class GraphSaver:
    """Where graphs go, and the ones saved so far."""

    out_dir: Path
    saved: list[dict[str, str]] = field(default_factory=list)

    def save(self, graph: dict) -> dict[str, str]:
        paths = save_graph(graph, self.out_dir)
        self.saved.append(paths)
        return paths


async def run_tool(toolkit: SwapiToolkit, saver: GraphSaver, name: str, args: dict[str, Any]) -> Any:
    """One tool call on the warm worker. A graph is saved and summarized; a
    tool's error comes back as data so the model can correct itself."""
    try:
        value = await toolkit.call(name, args)
    except sugarbun.SugarbunError as e:
        return {"error": str(e).removeprefix("error: ").splitlines()[0]}
    if is_graph(value):
        return summarize(value, saver.save(value))
    return value


def make_tool(toolkit: SwapiToolkit, saver: GraphSaver, spec: ToolSpec) -> Tool:
    async def call(**args: Any) -> Any:
        return await run_tool(toolkit, saver, spec.name, args)

    call.__name__ = spec.name
    return Tool.from_schema(call, name=spec.name, description=spec.description, json_schema=spec.args_schema)


def build_agent(toolkit: SwapiToolkit, saver: GraphSaver, model: Model | str | None = None) -> Agent[None, str]:
    """``toolkit`` must be started: its specs come from the bundle's tool previews."""
    tools = [make_tool(toolkit, saver, s) for s in toolkit.specs]
    return Agent(model, instructions=INSTRUCTIONS, tools=tools, defer_model_check=True)
