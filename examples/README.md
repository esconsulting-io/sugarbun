# Examples

Most examples are sugarbun tools: a module whose default export is a function. Examples that need npm packages share a directory with one `package.json` and one `package-lock.json`. Python examples that call sugarbun from a host program get a directory of their own with a `pyproject.toml` for uv.

SugarBun never runs npm. Run `npm ci --ignore-scripts` in the example's directory yourself before you run or bundle it. sugarbun bundles from the `node_modules` you installed, and it reads only inside the example's project root, which is the nearest `package.json` directory (`examples/agents/` for the agent examples, `examples/page-to-markdown/` for that one). Every lockfile here lists only registry tarballs with integrity hashes, which is all sugarbun accepts.

Commands below run from the repository root, with a built `sugarbun` on `PATH` (`cargo build --release` puts it in `target/release/`). On Linux a run also needs a delegated cgroup; see [CONTRIBUTING.md](../CONTRIBUTING.md).

| Example | What it shows | Grants |
| --- | --- | --- |
| [`agents/vercel-ai-sdk.ts`](agents/vercel-ai-sdk.ts) | The Vercel AI SDK (`ai` v6) against OpenRouter: `generateText` with a tool call, `generateObject`, and `streamText` | `--allow-net=openrouter.ai --allow-env=OPENROUTER_API_TOKEN` |
| [`toolkits/weather/`](toolkits/weather/weather.ts) | A toolkit in AgentFlow's format: three exported functions (one an arrow function) with JSDoc tags and TypeScript types, one relative import, no npm packages | `get_forecast` needs `--allow-net=api.open-meteo.com`, the host its `@allowNet` tag names; SugarBun reports the tag and the caller grants the host |
| [`toolkits/swapi/`](toolkits/swapi/README.md) | Seven related Star Wars API tools in one bundle: search, details, and two tools that return relationship graphs as node-link JSON | every tool needs `--allow-net=swapi.dev`, the host its `@allowNet` tag names |
| [`agents/swapi-graph-agent/`](agents/swapi-graph-agent/README.md) | A Python pydantic-ai agent that loads the swapi toolkit into one warm worker, gives the model every tool from `inspect`, and saves each graph as JSON, PNG, and HTML | the worker gets only `allow_net=["swapi.dev"]`, 128 MiB, and 30 s per call |
| [`agents/pydantic-ai-codemode/`](agents/pydantic-ai-codemode/README.md) | A Python pydantic-ai agent in code mode: the model writes one JavaScript program against the Star Wars API, and sugarbun runs it through the async Python API | the program gets only `allow_net=["swapi.dev"]`, 30 s, 128 MiB |
| [`page-to-markdown/`](page-to-markdown/README.md) | A web page's main article as Markdown: linkedom's worker build for the DOM, Mozilla's Readability, and Turndown, with its own `package.json` and lockfile | `--allow-net=` the page's host |

## agents/vercel-ai-sdk.ts

Uses `ai` 6, `@ai-sdk/openai` 3 (`createOpenAI` with the OpenRouter base URL `https://openrouter.ai/api/v1`), and `zod` 4. The API key comes from `sugarbun.env.get("OPENROUTER_API_TOKEN")`. The default model is `openai/gpt-4o-mini`.

```bash
(cd examples/agents && npm ci --ignore-scripts)
export OPENROUTER_API_TOKEN=...   # your OpenRouter key

sugarbun run --allow-net=openrouter.ai --allow-env=OPENROUTER_API_TOKEN examples/agents/vercel-ai-sdk.ts
```

Pick a mode, a prompt, or a model with `--args`:

```bash
sugarbun run --allow-net=openrouter.ai --allow-env=OPENROUTER_API_TOKEN examples/agents/vercel-ai-sdk.ts --args='{"mode":"object"}'
sugarbun run --allow-net=openrouter.ai --allow-env=OPENROUTER_API_TOKEN examples/agents/vercel-ai-sdk.ts --args='{"mode":"stream","prompt":"Name three rivers."}'
sugarbun run --allow-net=openrouter.ai --allow-env=OPENROUTER_API_TOKEN examples/agents/vercel-ai-sdk.ts --args='{"model":"google/gemini-2.5-flash"}'
```

| `mode` | Calls | Returns |
| --- | --- | --- |
| `text` (default) | `generateText` with an `add` tool, up to three steps | `text`, the tool calls the model made, the step count, and usage |
| `object` | `generateObject` with a zod schema | the parsed `object` and usage |
| `stream` | `streamText`, reading `textStream` | the joined `text`, the number of chunks, and usage |

You can also bundle it once and run the `.sugar` file. It needs no `node_modules` at run time:

```bash
sugarbun bundle examples/agents/vercel-ai-sdk.ts -o agent.sugar
sugarbun run --allow-net=openrouter.ai --allow-env=OPENROUTER_API_TOKEN agent.sugar --args='{"mode":"text"}'
```

The bundle reports two warnings, and both are expected:

- `@ai-sdk/gateway` calls `Buffer.from` without a guard when it inlines file parts. sugarbun reports a bare `Buffer` in `node_modules` as a warning. That path only runs for the Vercel AI Gateway provider with file inputs, and this example does not use it.
- `ai` reads `globalThis.Buffer` behind a check. That read is guarded.

`fetch` responses arrive whole: `streamText` gets every server-sent event at once when the response finishes, not token by token. Bodies are capped at 1 MiB each way. Raise the cap with `--max-body-mb=N` for long generations or large file inputs.

## toolkits/weather/

Every exported function in `weather.ts` is a tool. `inspect` shows the previews (names, descriptions, `args_schema` from the parameter types, and the raw JSDoc tags, `@allowNet` among them) without running anything:

```bash
sugarbun inspect examples/toolkits/weather/weather.ts
sugarbun run examples/toolkits/weather/weather.ts --export convert_temperature --args '{"value": 21}'
sugarbun run examples/toolkits/weather/weather.ts --export get_forecast --allow-net=api.open-meteo.com --args '{"latitude": 59.91, "longitude": 10.75, "days": 2}'
```

Bundle it once and keep a warm worker for many calls (see [Toolkits](../docs/getting-started.md#toolkits)):

```bash
sugarbun bundle examples/toolkits/weather/weather.ts --toolkit -o weather.sugar
printf '%s\n' '{"op":"load","path":"weather.sugar"}' '{"op":"call","export":"convert_temperature","args":{"value":100}}' | sugarbun serve
```

## toolkits/swapi/ and agents/swapi-graph-agent/

The toolkit and its schema are in [toolkits/swapi/README.md](toolkits/swapi/README.md). The agent that drives it from one warm worker is in [agents/swapi-graph-agent/README.md](agents/swapi-graph-agent/README.md).

```bash
sugarbun inspect examples/toolkits/swapi/swapi.ts
sugarbun run examples/toolkits/swapi/swapi.ts --export character_graph --allow-net=swapi.dev --args '{"character": "Luke Skywalker"}'
(cd examples/agents/swapi-graph-agent && uv sync && uv run agent.py --demo)
```

## Adding an example

1. Put the tool in a directory under `examples/` by topic (`agents/`, ...). Tools in one directory can share its `package.json`.
2. Pin exact versions in `package.json` and commit the `package-lock.json` that `npm install --ignore-scripts` writes. Do not commit `node_modules`.
3. Read secrets with `sugarbun.env.get`, never from a file in the repository, and name the grant in the header comment and in the table above.
4. Add a row to the table and a section with the exact `npm ci` and `sugarbun run` commands.
5. Add a test that at least bundles or runs the example, so CI notices when a dependency starts touching a Node built-in. JavaScript examples get one in `crates/sugarbun-cli/tests/`. A Python example keeps its own `tests/`, and `scripts/ci.sh` runs them. A test that needs a secret or the network must skip when it is missing.
6. A Python example depends on `sugarbun` through `[tool.uv.sources]` with a path to `bindings/python`, and commits its `uv.lock`.
