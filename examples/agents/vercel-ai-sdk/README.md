# The Vercel AI SDK against OpenRouter, sandboxed by sugarbun

A sugarbun tool, `vercel-ai-sdk.ts`, that drives the [Vercel AI SDK](https://ai-sdk.dev) (`ai` 6) against [OpenRouter](https://openrouter.ai). It uses `@ai-sdk/openai` 3 (`createOpenAI` with the base URL `https://openrouter.ai/api/v1`) and `zod` 4. The whole SDK runs inside sugarbun, which grants it one host and one environment variable:

| Grant | Value |
| --- | --- |
| `--allow-net` | `openrouter.ai` only |
| `--allow-env` | `OPENROUTER_API_TOKEN` only. The tool reads it with `sugarbun.env.get` |

The default model is `openai/gpt-4o-mini`.

## Setup

You need Node.js (for `npm`), a Rust toolchain, and the sugarbun CLI. On Linux you also need `libjavascriptcoregtk-6.0` and optionally a delegated cgroup for stronger resource caps; [CONTRIBUTING.md](../../../CONTRIBUTING.md) covers both.

```bash
# from the repository root
cargo build --release                       # the sugarbun CLI: target/release/sugarbun
export OPENROUTER_API_KEY=...               # your OpenRouter key (OPENROUTER_API_TOKEN works too)
```

## Run

`run.sh` does everything: it runs `npm ci --ignore-scripts` here, finds the CLI (`$SUGARBUN_CLI`, `sugarbun` on `PATH`, or `target/{release,debug}`, building it with `cargo build --release` when there is none), enters the delegated cgroup on Linux through `scripts/setup-cgroup.sh` (sudo once), and runs the tool with the grants above. It stops with an error before installing anything when no key is set.

```bash
examples/agents/vercel-ai-sdk/run.sh                                  # mode "text"
examples/agents/vercel-ai-sdk/run.sh --mode object
examples/agents/vercel-ai-sdk/run.sh --mode stream "Name three rivers."
examples/agents/vercel-ai-sdk/run.sh --mode all                       # text, object, then stream
examples/agents/vercel-ai-sdk/run.sh --model google/gemini-2.5-flash  # or VERCEL_AI_SDK_MODEL=...
```

Each mode prints one JSON result on stdout; the script's own progress goes to stderr.

| `mode` | Calls | Returns |
| --- | --- | --- |
| `text` (default) | `generateText` with an `add` tool, up to three steps | `text`, the tool calls the model made, the step count, and usage |
| `object` | `generateObject` with a zod schema | the parsed `object` and usage |
| `stream` | `streamText`, reading `textStream` | the joined `text`, the number of chunks, and usage |

### Without the script

SugarBun never runs npm, so install the locked packages yourself, then run the tool. sugarbun reads only inside the example's project root, which is this directory (the nearest `package.json`).

```bash
(cd examples/agents/vercel-ai-sdk && npm ci --ignore-scripts)
export OPENROUTER_API_TOKEN=...   # the name the tool reads

sugarbun run --allow-net=openrouter.ai --allow-env=OPENROUTER_API_TOKEN examples/agents/vercel-ai-sdk/vercel-ai-sdk.ts
sugarbun run --allow-net=openrouter.ai --allow-env=OPENROUTER_API_TOKEN examples/agents/vercel-ai-sdk/vercel-ai-sdk.ts --args='{"mode":"object"}'
sugarbun run --allow-net=openrouter.ai --allow-env=OPENROUTER_API_TOKEN examples/agents/vercel-ai-sdk/vercel-ai-sdk.ts --args='{"mode":"stream","prompt":"Name three rivers."}'
sugarbun run --allow-net=openrouter.ai --allow-env=OPENROUTER_API_TOKEN examples/agents/vercel-ai-sdk/vercel-ai-sdk.ts --args='{"model":"google/gemini-2.5-flash"}'
```

On Linux, prefix those with `scripts/setup-cgroup.sh --`.

You can also bundle it once and run the `.sugar` file. It needs no `node_modules` at run time:

```bash
sugarbun bundle examples/agents/vercel-ai-sdk/vercel-ai-sdk.ts -o agent.sugar
sugarbun run --allow-net=openrouter.ai --allow-env=OPENROUTER_API_TOKEN agent.sugar --args='{"mode":"text"}'
```

The bundle reports two warnings, and both are expected:

- `@ai-sdk/gateway` calls `Buffer.from` without a guard when it inlines file parts. sugarbun reports a bare `Buffer` in `node_modules` as a warning. That path only runs for the Vercel AI Gateway provider with file inputs, and this example does not use it.
- `ai` reads `globalThis.Buffer` behind a check. That read is guarded.

`fetch` responses arrive whole: `streamText` gets every server-sent event at once when the response finishes, not token by token. Bodies are capped at 1 MiB each way. Raise the cap with `--max-body-mb=N` for long generations or large file inputs.

## Tests

[`crates/sugarbun-cli/tests/ai_sdk.rs`](../../../crates/sugarbun-cli/tests/ai_sdk.rs) runs `npm ci` here, bundles the tool, and loads the bundle (all of `ai` and the provider evaluate, then the tool stops at its key check or at the refused host). It also runs the SDK against a local mock of the chat completions API, and runs all three modes against OpenRouter only when `OPENROUTER_API_TOKEN` is set.

```bash
scripts/setup-cgroup.sh -- cargo test -p sugarbun-cli --test ai_sdk
```
