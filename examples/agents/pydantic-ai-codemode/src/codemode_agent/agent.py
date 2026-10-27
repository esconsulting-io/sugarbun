"""The code-mode agent: one tool, `run_javascript`, backed by sugarbun."""

from __future__ import annotations

import os
from typing import Any

from pydantic_ai import Agent, Tool
from pydantic_ai.models import Model
from pydantic_ai.models.openai import OpenAIChatModel
from pydantic_ai.providers.openai import OpenAIProvider

from .runner import CodeRunner, describe

OPENROUTER_BASE_URL = "https://openrouter.ai/api/v1"
DEFAULT_MODEL = "openai/gpt-4.1-mini"

DEFAULT_QUESTION = (
    "Which Star Wars films feature the most planets whose terrain includes desert, "
    "and how many residents (people records in the API) do those desert planets have in total? "
    "List the desert planets per film."
)

INSTRUCTIONS = """You answer questions about data behind an HTTP API by writing code.
You have one tool, run_javascript. Prefer one program that fetches everything it
needs (all pages, then the linked records), joins and aggregates in code, and
returns a compact result. Do not guess data; compute it. If the tool returns
ok=false, read the error, fix the program, and run it again. When you have the
result, answer in plain language and mention the numbers you computed."""


def openrouter_model(name: str | None = None, api_key: str | None = None) -> OpenAIChatModel:
    """An OpenRouter model through pydantic-ai's OpenAI-compatible provider."""
    key = api_key or os.environ.get("OPENROUTER_API_TOKEN")
    if not key:
        raise RuntimeError("OPENROUTER_API_TOKEN is not set")
    name = name or os.environ.get("CODEMODE_MODEL") or DEFAULT_MODEL
    return OpenAIChatModel(name, provider=OpenAIProvider(base_url=OPENROUTER_BASE_URL, api_key=key))


def build_agent(runner: CodeRunner | None = None, model: Model | str | None = None) -> Agent[None, str]:
    runner = runner or CodeRunner()

    async def run_javascript(code: str) -> dict[str, Any]:
        """Run one sugarbun program (see the tool description).

        Args:
            code: The full TypeScript or JavaScript module. Its default export is
                an async function whose return value is the JSON result.
        """
        return await runner.run(code)

    tool = Tool(run_javascript, description=describe(runner), max_retries=3)
    return Agent(model, instructions=INSTRUCTIONS, tools=[tool], defer_model_check=True)
