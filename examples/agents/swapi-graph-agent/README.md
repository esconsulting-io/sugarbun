# A graph agent on one warm sugarbun worker

A [pydantic-ai](https://ai.pydantic.dev) agent that answers Star Wars questions with the [Star Wars API toolkit](../../toolkits/swapi/README.md). The agent bundles the toolkit once and loads it into one `sugarbun.AsyncWorker`. Every tool the bundle reports goes to the model, and every call the model makes goes to that same worker. When a tool returns a graph, the agent saves it as JSON, a PNG, and an interactive HTML page.

```bash
uv run agent.py "Show me Luke Skywalker's relationships and Tatooine's"
```

![Luke Skywalker's relationship graph: 63 nodes and 119 edges, with his four films, Tatooine, two starships, two vehicles, and the characters who share them](samples/luke-skywalker-character-graph-d2.png)

## Setup

You need [uv](https://docs.astral.sh/uv/), a Rust toolchain, and the sugarbun CLI. On Linux you also need `libjavascriptcoregtk-6.0` and optionally a delegated cgroup for stronger resource caps; [CONTRIBUTING.md](../../../CONTRIBUTING.md) covers both.

```bash
# from the repository root
cargo build --release                       # the sugarbun CLI: target/release/sugarbun
export SUGARBUN_CLI=$PWD/target/release/sugarbun

cd examples/agents/swapi-graph-agent
uv sync                                     # pydantic-ai, networkx, matplotlib, and sugarbun from bindings/python
export OPENROUTER_API_KEY=...               # your OpenRouter key (OPENROUTER_API_TOKEN works too)
```

`uv sync` builds the `sugarbun` Python package from `../../../bindings/python` through its source-package backend, including the CLI. The explicit `SUGARBUN_CLI` selects the development CLI built above; remove it to use the packaged binary. On Linux, run the commands below inside the delegated cgroup by prefixing them with `../../../scripts/setup-cgroup.sh --`.

## Run

```bash
uv run agent.py "Show me Luke Skywalker's relationships and Tatooine's"
uv run swapi-graph-agent "Who shares a homeworld with Padmé Amidala, and which films are they in?"
uv run swapi-graph-agent --model google/gemini-2.5-flash "Map Naboo's connections"   # or SWAPI_AGENT_MODEL=...
uv run swapi-graph-agent --demo        # no model and no key: graph Luke and Tatooine, then save both
```

`agent.py` and `swapi-graph-agent` are the same program. The default model is `openai/gpt-4.1-mini` on OpenRouter, through pydantic-ai's OpenAI-compatible provider. Graphs go to `./graphs` unless you pass `--out-dir`. The other flags are `--api-base` (default `https://swapi.dev/api`) and `--timeout-s` (default 30, per tool call).

A run with a real model printed this:

```text
toolkit: 7 tools from one bundle (f19a38be5021), one worker (pid 13811), granted swapi.dev
question: Show me Luke Skywalker's relationships and Tatooine's

-> character_graph({"character": "Luke Skywalker", "depth": 2})
-> planet_graph({"planet": "Tatooine", "depth": 2})
<- {"graph":{"name":"Luke Skywalker (character)","root":"character:1",...},"node_count":63,"edge_count":119,...}
<- {"graph":{"name":"Tatooine (planet)","root":"planet:1",...},"node_count":36,"edge_count":71,...}

--- answer ---
Luke Skywalker's relationship graph includes 63 nodes and 119 edges. Notable connected characters are
Darth Vader, Leia Organa, Obi-Wan Kenobi, Han Solo, Yoda, and Palpatine. ...

saved graphs:
  graphs/luke-skywalker-character-graph-d2.json  graphs/luke-skywalker-character-graph-d2.png  graphs/luke-skywalker-character-graph-d2.html
  graphs/tatooine-planet-graph-d2.json  graphs/tatooine-planet-graph-d2.png  graphs/tatooine-planet-graph-d2.html

(2 model requests, 2 tool calls on one worker (pid 13811), 2175 input / 293 output tokens)
```

[`samples/`](samples/) has the JSON and PNG from `--demo` for both graphs. The schema is in [the toolkit's README](../../toolkits/swapi/README.md#the-graph-schema).

## How it works

| Step | Where | What happens |
| --- | --- | --- |
| Bundle once | `toolkit.py`, `SwapiToolkit.start` | `sugarbun.bundle_async(swapi.ts, toolkit=True)` returns the `.sugar` artifact and the tool previews that `inspect` would report |
| One worker | `SwapiToolkit._spawn` | `AsyncWorker.spawn(memory_mb=128)`, then `load(artifact, allow_net=["swapi.dev"])`. The grant is set once, at load |
| Tools from metadata | `agent.py`, `make_tool` | each preview becomes `Tool.from_schema(name, description, args_schema)`. The agent adds no hand-written tool schema |
| Route | `run_tool` | every call goes to `worker.call(name, args)` on that worker. A tool's error comes back to the model as `{"error": ...}` |
| Save | `graphs.py` | a result with `nodes` and `edges` is written as `<root>-<tool>-d<depth>.json`, `.png` (networkx and matplotlib), and `.html` (vis-network from unpkg). The model gets a summary instead of the whole graph: the counts, who is in it, and the paths |

`api_base` is removed from the schemas the model sees. The host chooses the API and its grant, so the model cannot send a tool to another host. If a call times out, the timeout kills the worker; the next call spawns a fresh worker and loads the same bundle. Each call runs in a fresh JavaScript context, so a warm worker saves process startup without sharing state between calls.

Grants, per worker:

| Grant | Value |
| --- | --- |
| `allow_net` | the API host only (`swapi.dev`, or the host of `--api-base`) |
| `allow_env`, `allow_read` | none. The OpenRouter key stays in Python |
| caps | 128 MiB for the worker, 30 s per call |

## Tests

```bash
SKIP_NETWORK_TESTS=1 uv run pytest     # offline: what CI runs
uv run pytest                          # adds one live swapi.dev test, and an OpenRouter run when a key is set
```

The offline tests never touch the internet and need no key:

- `tests/swapi_server.py` serves the recorded API over HTTPS on localhost, signed by a throwaway CA from [trustme](https://github.com/python-trio/trustme). Under `/api` it answers like swapi.dev (paged `?search=`). Under `/info/api` it answers like swapi.info (whole arrays). The worker gets that host, `allow_private_net` (because it is loopback), and the CA. The records keep their real `swapi.dev` links, so a tool that followed a link as is would be refused.
- `tests/fixtures/swapi.json` has every record from swapi.dev: 82 people, 60 planets, 6 films, 37 species, 36 starships, and 39 vehicles. It was recorded with `uv run python tests/record_swapi.py`, without `created`, `edited`, or the opening crawls.
- `tests/test_toolkit.py` checks the seven tools from `inspect`, then runs each tool through the warm worker. It validates the graph schema (unique ids, edge ends in the graph, known relations and types, and that networkx loads it), checks the exact node and edge counts at each depth, the `max_nodes` cap, both mirror shapes, one worker for every call, errors, and a refused `swapi.dev` request.
- `tests/test_agent.py` drives the agent with pydantic-ai's `FunctionModel`. It checks that the model sees exactly the `inspect` tools, and that graph calls save JSON, PNG, and HTML while the model gets summaries. It also checks that a tool error goes back to the model and that a dead worker is replaced.

The tests find the CLI in `SUGARBUN_CLI` or in `target/{debug,release}`, and skip when there is none. On Linux they also skip without `SUGARBUN_CGROUP`.
