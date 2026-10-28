"""`swapi-graph-agent`: ask about Star Wars; graphs the tools return are saved to files."""

from __future__ import annotations

import argparse
import asyncio
import json
import os
import sys
from pathlib import Path

from pydantic_ai.messages import ModelRequest, ModelResponse, ToolCallPart, ToolReturnPart

from .agent import DEFAULT_MODEL, DEFAULT_QUESTION, GraphSaver, build_agent, openrouter_model, run_tool
from .toolkit import DEFAULT_API, SwapiToolkit


def print_transcript(messages, out=None) -> None:
    """Each tool call the model made, and a short form of what came back."""
    out = out or sys.stdout
    for m in messages:
        for part in m.parts:
            if isinstance(m, ModelResponse) and isinstance(part, ToolCallPart):
                print(f"\n-> {part.tool_name}({json.dumps(part.args_as_dict(), ensure_ascii=False)})", file=out)
            elif isinstance(m, ModelRequest) and isinstance(part, ToolReturnPart):
                text = part.model_response_str()
                print(f"<- {text[:400] + ' ...' if len(text) > 400 else text}", file=out)


def print_saved(saver: GraphSaver, out=None) -> None:
    out = out or sys.stdout
    if saver.saved:
        print("\nsaved graphs:", file=out)
        for paths in saver.saved:
            print("  " + "  ".join(paths.values()), file=out)


async def _demo(toolkit: SwapiToolkit, saver: GraphSaver) -> int:
    for name, args in (("character_graph", {"character": "Luke Skywalker"}), ("planet_graph", {"planet": "Tatooine"})):
        r = await run_tool(toolkit, saver, name, args)
        print(f"-> {name}({json.dumps(args)})")
        print(f"<- {r.get('node_count')} nodes, {r.get('edge_count')} edges, {r.get('edges_by_relation')}"
              if "node_count" in r else f"<- {r}")
    print_saved(saver)
    return 0


async def _ask(toolkit: SwapiToolkit, saver: GraphSaver, question: str, model_name: str | None) -> int:
    agent = build_agent(toolkit, saver, openrouter_model(model_name))
    result = await agent.run(question)
    print(f"question: {question}")
    print_transcript(result.all_messages())
    print(f"\n--- answer ---\n{result.output}")
    print_saved(saver)
    u = result.usage
    print(f"\n({u.requests} model requests, {toolkit.calls} tool calls on one worker (pid {toolkit.worker_pid}), "
          f"{u.input_tokens} input / {u.output_tokens} output tokens)")
    return 0


async def _main(a: argparse.Namespace) -> int:
    saver = GraphSaver(Path(a.out_dir))
    async with SwapiToolkit(api_base=a.api_base, timeout_s=a.timeout_s) as toolkit:
        print(f"toolkit: {len(toolkit.specs)} tools from one bundle ({toolkit.artifact.hash[:12]}), "
              f"one worker (pid {toolkit.worker_pid}), granted {toolkit.host}", file=sys.stderr)
        if a.demo:
            return await _demo(toolkit, saver)
        return await _ask(toolkit, saver, a.question, a.model)


def main(argv: list[str] | None = None) -> int:
    p = argparse.ArgumentParser(prog="swapi-graph-agent", description=__doc__)
    p.add_argument("question", nargs="?", default=DEFAULT_QUESTION)
    p.add_argument("--model", help=f"OpenRouter model id (default $SWAPI_AGENT_MODEL or {DEFAULT_MODEL})")
    p.add_argument("--out-dir", default="graphs", help="where graphs are saved (default ./graphs)")
    p.add_argument("--api-base", default=DEFAULT_API, help=f"the API, and the only host the tools may reach (default {DEFAULT_API})")
    p.add_argument("--timeout-s", type=float, default=30, help="wall-clock cap per tool call")
    p.add_argument("--demo", action="store_true", help="no model: graph Luke Skywalker and Tatooine and save both")
    a = p.parse_args(argv)
    os.environ.setdefault("PYDANTIC_AI_NO_BANNER", "1")
    try:
        return asyncio.run(_main(a))
    except RuntimeError as e:
        print(f"error: {e}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
