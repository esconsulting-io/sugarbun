# pydantic-ai in code mode, sandboxed by sugarbun

A [pydantic-ai](https://ai.pydantic.dev) agent that answers questions about the [Star Wars API](https://swapi.dev) by writing a program. The agent has one tool, `run_javascript`. The model writes a TypeScript or JavaScript module, sugarbun runs it in a sandbox that can reach only the API's host, and the JSON result (or the error) goes back to the model.

The default question needs every page of planets, then a join against the films:

> Which Star Wars films feature the most planets whose terrain includes desert, and how many residents do those desert planets have in total?

## Setup

You need [uv](https://docs.astral.sh/uv/), a Rust toolchain, and the sugarbun CLI. On Linux you also need `libjavascriptcoregtk-6.0` and optionally a delegated cgroup for stronger resource caps; [CONTRIBUTING.md](../../../CONTRIBUTING.md) covers both.

```bash
# from the repository root
cargo build --release                       # the sugarbun CLI: target/release/sugarbun
export SUGARBUN_CLI=$PWD/target/release/sugarbun

cd examples/agents/pydantic-ai-codemode
uv sync                                     # pydantic-ai, and sugarbun built from bindings/python
export OPENROUTER_API_TOKEN=...             # your OpenRouter key
```

`uv sync` installs the `sugarbun` Python package from this repository: `[tool.uv.sources]` points it at `../../../bindings/python`, and uv invokes its build backend. The source package builds the extension and bundled CLI. The explicit `SUGARBUN_CLI` above selects your development CLI so the example tests the binary you just built; remove that override to use the packaged binary. Direct `maturin develop` remains an extension-only developer path.

On Linux, run the commands below inside the delegated cgroup: prefix them with `../../../scripts/setup-cgroup.sh --`.

## Run

```bash
uv run codemode-agent                                   # the default question
uv run codemode-agent "Which species has the most people with blue eyes?"
uv run codemode-agent --model openai/gpt-5-mini         # or CODEMODE_MODEL=...
```

The default model is `openai/gpt-4.1-mini` on OpenRouter, through pydantic-ai's OpenAI-compatible provider (`OpenAIChatModel` with `OpenAIProvider(base_url="https://openrouter.ai/api/v1")`). The output is a transcript: each program the model wrote, what sugarbun returned, and the answer.

Two demos need no model and no key:

```bash
uv run codemode-agent --demo-script     # the reference program for the default question
uv run codemode-agent --demo-denied     # a fetch to example.com, refused
```

`--demo-denied` prints what the model would get back:

```json
{
  "ok": false,
  "error": "GuestError",
  "message": "error: TypeError: fetch failed: https://example.com/ denied: example.com:443 is not a granted host"
}
```

Other flags: `--api-base` (default `https://swapi.dev/api`), `--timeout-s` (default 30), and `--memory-mb` (default 128), all applied per program.

## What code mode is

The usual way to give an agent an API is a tool per endpoint: `list_planets(page)`, `get_film(id)`, and so on. The model calls them one at a time. Every page and record passes through the context window, and the model does the joins in its head. The default question takes six pages of planets plus five films, which is about a dozen round trips through the model.

In code mode the model writes one program instead. The program follows the `next` links, fetches the films in parallel with `Promise.all`, joins and counts in code, and returns a small JSON answer. That makes one or two model turns, fewer tokens, and arithmetic done by a computer. The API needs no tool schema per endpoint: the model reads its own responses. When the program fails, the error is returned as data, and the model fixes the program and tries again.

The tool description (`describe()` in `runner.py`) teaches the model sugarbun's contract:

- The default export is an async function, and its return value is the JSON result.
- `fetch` works only for the API's host. At most 8 requests can be in flight.
- Web APIs only: no `require`, no `node:*` imports, no `process`, no `Buffer`, no npm packages.
- `console.log` output comes back as `logs`.

## Security model

The model's code is untrusted, so it runs in sugarbun, never in this Python process. `CodeRunner` makes a `sugarbun.AsyncContext` for each program:

| Grant | Value |
| --- | --- |
| `allow_net` | only the API's host (`swapi.dev`), https only. Everything else is refused in sugarbun's parent process before a socket opens, redirects included |
| `allow_env` | none. The OpenRouter key stays in Python; the program cannot read it |
| `allow_read` | none |
| `timeout_s`, `memory_mb` | 30 s and 128 MiB per program, enforced outside JavaScript (cgroup caps or a watchdog on Linux) |

That is the same as `sugarbun run tool.ts --allow-net=swapi.dev --timeout-s=30 --memory-mb=128`. The hostname grant restricts guest fetch destinations; it does not authorize individual operations or guarantee read-only access. An allowed API may accept writes or uploaded data. The model credential remains in the Python host, while native-runtime bugs and host callback behavior remain part of the [security model](../../../docs/security.md). Use additional deployment isolation for hostile code.

## Tests

```bash
uv run pytest                           # SKIP_NETWORK_TESTS=1 to stay offline
```

- `tests/test_runner.py` runs the tool against the real sugarbun runner with no model. It covers a fixed program against the real API, the refused `example.com` fetch, Node APIs failing the bundle, errors and limits coming back as data, and clipping of big results.
- `tests/test_agent.py` drives the agent with pydantic-ai's `FunctionModel`. It checks that there is one tool and that the description carries the contract. It also checks that a refused host goes back to the model, which retries.
- `test_live_openrouter` runs the default question for real, and only when `OPENROUTER_API_TOKEN` is set.

The tests find the CLI in `SUGARBUN_CLI` or in `target/{debug,release}`, and they skip when there is none. On Linux they also skip without `SUGARBUN_CGROUP`.

## The API

`https://swapi.dev/api` worked over TLS from sugarbun's client (webpki roots) when this was written, so it is the default. If it is down, `--api-base https://swapi.info/api` works with the same program: swapi.info returns each list as one array instead of pages, and the reference program handles both. `https://swapi.tech/api` is a different shape (records nest under `properties`, and lists hold only names and links), so a model has to adapt to it. Set `CODEMODE_API_BASE` to point the tests at another mirror.
