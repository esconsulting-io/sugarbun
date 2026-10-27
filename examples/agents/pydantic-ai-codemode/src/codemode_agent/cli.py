"""`codemode-agent`: ask a question; the model answers by writing one program."""

from __future__ import annotations

import argparse
import asyncio
import json
import sys

from pydantic_ai.messages import ModelRequest, ModelResponse, ToolCallPart, ToolReturnPart

from . import reference
from .agent import DEFAULT_MODEL, DEFAULT_QUESTION, build_agent, openrouter_model
from .runner import DEFAULT_API, CodeRunner


def print_transcript(messages, out=None) -> None:
    """Each program the model wrote, and what sugarbun returned for it."""
    out = out or sys.stdout
    n = 0
    for m in messages:
        for part in m.parts:
            if isinstance(m, ModelResponse) and isinstance(part, ToolCallPart):
                n += 1
                code = part.args_as_dict().get("code", "")
                print(f"\n--- run_javascript #{n}: the model's program ---\n{code.strip()}", file=out)
            elif isinstance(m, ModelRequest) and isinstance(part, ToolReturnPart):
                text = part.model_response_str()
                if len(text) > 3000:
                    text = text[:3000] + " ..."
                print(f"\n--- sugarbun returned ---\n{text}", file=out)


async def _demo(runner: CodeRunner, code: str) -> int:
    print(f"--- program (granted only {runner.host}) ---\n{code.strip()}\n")
    result = await runner.run(code)
    print("--- sugarbun returned ---")
    print(json.dumps(result, indent=2, ensure_ascii=False))
    return 0


async def _ask(runner: CodeRunner, question: str, model_name: str | None) -> int:
    agent = build_agent(runner, openrouter_model(model_name))
    result = await agent.run(question)
    print(f"question: {question}")
    print_transcript(result.all_messages())
    print(f"\n--- answer ---\n{result.output}")
    usage = result.usage()
    print(f"\n({usage.requests} model requests, {usage.input_tokens} input / {usage.output_tokens} output tokens)")
    return 0


def main(argv: list[str] | None = None) -> int:
    p = argparse.ArgumentParser(prog="codemode-agent", description=__doc__)
    p.add_argument("question", nargs="?", default=DEFAULT_QUESTION)
    p.add_argument("--model", help=f"OpenRouter model id (default $CODEMODE_MODEL or {DEFAULT_MODEL})")
    p.add_argument("--api-base", default=DEFAULT_API, help=f"the API, and the only host fetch may reach (default {DEFAULT_API})")
    p.add_argument("--timeout-s", type=float, default=30, help="wall-clock cap per program")
    p.add_argument("--memory-mb", type=int, default=128, help="memory cap per program")
    demo = p.add_mutually_exclusive_group()
    demo.add_argument("--demo-script", action="store_true", help="no model: run the reference program for the default question")
    demo.add_argument("--demo-denied", action="store_true", help="no model: show a fetch to example.com being refused")
    a = p.parse_args(argv)

    runner = CodeRunner(api_base=a.api_base, timeout_s=a.timeout_s, memory_mb=a.memory_mb)
    try:
        if a.demo_script:
            return asyncio.run(_demo(runner, reference.desert_films(a.api_base)))
        if a.demo_denied:
            return asyncio.run(_demo(runner, reference.OTHER_HOST))
        return asyncio.run(_ask(runner, a.question, a.model))
    except RuntimeError as e:
        print(f"error: {e}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())

