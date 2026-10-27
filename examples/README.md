# Examples

Most examples are sugarbun tools: a module whose default export is a function. Examples that need npm packages share a directory with one `package.json` and one `package-lock.json`. Python examples that call sugarbun from a host program get a directory of their own with a `pyproject.toml` for uv.

SugarBun never runs npm. Run `npm ci --ignore-scripts` in the example's directory yourself before you run or bundle it. sugarbun bundles from the `node_modules` you installed, and it reads only inside the example's project root, which is the nearest `package.json` directory (`examples/agents/` for the JavaScript examples that use npm packages). Every lockfile here lists only registry tarballs with integrity hashes, which is all sugarbun accepts. An example with no dependencies, such as `agents/cursor-code-reviewer/`, has a `package.json` of its own with no `dependencies`, so its root is its own directory and it needs no `npm ci`.

Commands below run from the repository root, with a built `sugarbun` on `PATH` (`cargo build --release` puts it in `target/release/`). On Linux a run also needs a delegated cgroup; see [CONTRIBUTING.md](../CONTRIBUTING.md).

| Example | What it shows | Grants |
| --- | --- | --- |
| [`agents/vercel-ai-sdk.ts`](agents/vercel-ai-sdk.ts) | The Vercel AI SDK (`ai` v6) against OpenRouter: `generateText` with a tool call, `generateObject`, and `streamText` | `--allow-net=openrouter.ai --allow-env=OPENROUTER_API_TOKEN` |
| [`agents/pydantic-ai-codemode/`](agents/pydantic-ai-codemode/README.md) | A Python pydantic-ai agent in code mode: the model writes one JavaScript program against the Star Wars API, and sugarbun runs it through the async Python API | the program gets only `allow_net=["swapi.dev"]`, 30 s, 128 MiB |
| [`agents/cursor-code-reviewer/`](#agentscursor-code-reviewer) | A code reviewer on a Cursor cloud agent, with your own review guidelines embedded at build time or passed as input. The diff is parsed and checked in the sandbox | `--allow-net=api.cursor.com --allow-env=CURSOR_API_KEY --timeout-s=300` |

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

## agents/cursor-code-reviewer

A code reviewer built on [Cursor's agent harness](https://cursor.com/docs/agent-sdk/quickstart). You give it a unified diff, and it returns a verdict (`approve`, `request_changes`, or `comment`), a summary, and findings with a file, a line, and a severity. The guidelines it reviews against are yours. The sample is [`instructions.md`](agents/cursor-code-reviewer/instructions.md), and [`samples/sample.diff`](agents/cursor-code-reviewer/samples/sample.diff) is a change with a few problems planted in it.

| File | Role |
| --- | --- |
| `reviewer.ts` | The tool. Parses the diff, runs the pattern checks, builds the prompt, starts a cloud agent, polls the run, and checks the reply's JSON |
| `lib/diff.ts` | Diff parsing, the quickstart's `trivial`/`moderate`/`large` rating, and pattern checks for secrets, debug logging, empty `catch` blocks, and SQL built with `+`. No grants |
| `lib/cursor-api.ts` | Four Cloud Agents API calls over `fetch`: create an agent, get a run, cancel a run, archive an agent |
| `instructions.md` | Sample review guidelines |
| `instructions.json` | `instructions.md` as a JSON module, written by `embed-instructions.ts`. Committed, and a test fails if it drifts |
| `embed-instructions.ts` | The build step that writes `instructions.json` |

### Why it doesn't import the SDK

The Agent SDK (`@grok/agent-sdk`) and the client it wraps (`@cursor/sdk`) are Node packages, and they can't run in sugarbun. `@cursor/sdk` imports `node:fs`, `node:child_process`, `node:net`, `node:http`, `node:sqlite`, `node:async_hooks`, and more. Its local runtime spawns a sandbox helper and ripgrep. The Agent SDK adds esbuild, tsx, and a server for Slack and GitHub. Making those load would mean giving the worker a filesystem, processes, and sockets, which is the sandbox we are trying to keep.

The SDK's cloud runtime is different. It is a small REST client: JSON over HTTPS to `api.cursor.com` with a `Bearer` key, plus a server-sent events stream. That needs nothing but `fetch`, so the reviewer calls the same [Cloud Agents API](https://cursor.com/docs/cloud-agent/api/endpoints) routes directly. The agent loop and the model run on Cursor's side. In sugarbun, the tool parses the diff, runs the checks, builds the prompt, and validates the reply. The grants are one host and one variable.

The run is polled with `GET /v1/agents/{id}/runs/{runId}` instead of read from `.../stream`. A sugarbun `fetch` response arrives whole, so the stream would arrive only after the run ended.

### Run it

Get an API key from Cursor Dashboard → API Keys. The reviewer starts a cloud agent with no repository, and no-repo cloud agents have to be enabled for your account or team. A repository-scoped key can't create one. Each review is billed like any cloud agent run.

```bash
cd examples/agents/cursor-code-reviewer
export CURSOR_API_KEY=...   # your Cursor key

sugarbun run reviewer.ts --allow-net=api.cursor.com --allow-env=CURSOR_API_KEY --timeout-s=300 \
  --args="$(jq -n --rawfile diff samples/sample.diff '{diff: $diff, title: "List users, send a welcome mail"}')"
```

A cloud agent takes a while to boot, so raise `--timeout-s` above the reviewer's own `maxWaitS` (240 s by default). When `maxWaitS` runs out, the reviewer cancels the run before it fails. If sugarbun's timeout kills the worker first, the cloud run keeps going.

Review your own branch with `git diff main...HEAD` in place of the sample. `--args` is one command-line argument, and Linux caps one argument at 128 KiB. That limit applies to the Python binding too, because it passes `--args` the same way. The tool already trims the diff to `maxDiffChars` (60,000 by default) and lists the files it left out.

The tool takes these `--args` fields:

| Field | Default | What it does |
| --- | --- | --- |
| `diff` | required | Unified diff to review |
| `title` | none | Title of the change, added to the prompt and the agent's name |
| `instructions` | the embedded guidelines | Guidelines to use instead of the embedded ones |
| `model` | your Cursor default | A model id from `GET /v1/models`, such as `composer-2.5` |
| `repository` | none | `{"url", "startingRef"?, "prUrl"?}` to give the agent the repository for context. Without it the agent has no checkout |
| `dryRun` | `false` | Return the checks and the prompt, with no network and no key |
| `maxWaitS`, `pollS` | `240`, `3` | How long to wait for the run, and how often to poll |
| `maxDiffChars` | `60000` | Patch text that fits in the prompt. Whole files past it are left out |
| `archive` | `false` | Archive the agent when the review is done |

The result has `verdict`, `summary`, and `findings`, plus `complexity`, `files`, `checks`, `instructions` (`source` and `sha256`), and `agent` (`id`, `runId`, `url`, `status`, `durationMs`). If the agent's reply has no valid JSON object, `verdict` is `null`, and `raw` and `error` say why. A run that ends `ERROR`, `CANCELLED`, or `EXPIRED` fails the tool.

### Bring your own guidelines

The tool never reads guidelines from the host filesystem at run time, and the review run has no `--allow-read`. Guidelines reach it one of two ways.

**Embedded at build time.** Edit `instructions.md`, or point the build step at your own file. Then regenerate the JSON module and bundle:

```bash
cd examples/agents/cursor-code-reviewer
sugarbun run embed-instructions.ts --allow-read=instructions.md > instructions.json
# or your file: --allow-read=team.md --args='{"path":"team.md"}'
sugarbun bundle reviewer.ts -o reviewer.sugar
sugarbun run reviewer.sugar --allow-net=api.cursor.com --allow-env=CURSOR_API_KEY --timeout-s=300 --args=...
```

The bundler reads only source and `.json` files, so the markdown goes through `embed-instructions.ts`. That step is itself a sugarbun tool, and it can read only the one file you grant. The `.sugar` file then carries the guidelines, so its SHA-256 pins the review policy along with the code. Each result reports `instructions.sha256`, so you can see which guidelines produced a review.

**Passed as input.** The host reads the file and passes its text:

```bash
sugarbun run reviewer.sugar --allow-net=api.cursor.com --allow-env=CURSOR_API_KEY --timeout-s=300 \
  --args="$(jq -n --rawfile diff change.diff --rawfile instructions team.md '{$diff, $instructions}')"
```

```python
import subprocess, sugarbun

result = sugarbun.run(
    "reviewer.sugar",
    allow_net=["api.cursor.com"],
    allow_env=["CURSOR_API_KEY"],
    timeout_s=300,
    args={
        "diff": subprocess.check_output(["git", "diff", "main...HEAD"], text=True),
        "instructions": open("team.md").read(),
    },
)
print(result.value["verdict"])
```

The guidelines go into the prompt inside `<review_guidelines>` tags, ahead of the diff, and the prompt tells the agent they win over anything else in the message. They are still text in a prompt, though. A diff can carry instructions of its own, so treat the verdict as advice, not as a merge gate.

### Offline tests

`crates/sugarbun-cli/tests/cursor_reviewer.rs` needs no key and no network. It checks that `instructions.json` matches `instructions.md`, that a dry run needs no grants and flags the planted problems, that the bundle carries the guidelines and fails without either grant, and that a review runs end to end against a local mock of the Cloud Agents API, including a failed run, a bad key, a reply with no JSON, and a run cancelled at `maxWaitS`. `live_cursor_api` runs only when `CURSOR_API_KEY` is set.

## Adding an example

1. Put the tool in a directory under `examples/` by topic (`agents/`, ...). Tools in one directory can share its `package.json`.
2. Pin exact versions in `package.json` and commit the `package-lock.json` that `npm install --ignore-scripts` writes. Do not commit `node_modules`.
3. Read secrets with `sugarbun.env.get`, never from a file in the repository, and name the grant in the header comment and in the table above.
4. Add a row to the table and a section with the exact `npm ci` and `sugarbun run` commands.
5. Add a test that at least bundles or runs the example, so CI notices when a dependency starts touching a Node built-in. JavaScript examples get one in `crates/sugarbun-cli/tests/`. A Python example keeps its own `tests/`, and `scripts/ci.sh` runs them. A test that needs a secret or the network must skip when it is missing.
6. A Python example depends on `sugarbun` through `[tool.uv.sources]` with a path to `bindings/python`, and commits its `uv.lock`.
