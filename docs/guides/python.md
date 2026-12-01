# Python

Install the source binding or a compatible release wheel as described in
[installation](../installation.md). Bindings launch a separate CLI; they do not
execute JavaScript inside Python on Linux/macOS. Set `SUGARBUN_CLI` to the matching
CLI if needed. All programs below run without a network grant.

## One-shot calls and errors

Save `hello.ts` from [getting started](../getting-started.md), then run:

```python
import sugarbun

try:
    result = sugarbun.run("hello.ts", args={"name": "Ada"}, timeout_s=5)
    print(result.value)   # {'greeting': 'Hello, Ada!'}
    print(result.stderr)  # running hello
    assert sugarbun.Context().eval("1 + 1") == 2
except sugarbun.SugarbunError as error:
    print(error.exit_code, error.stderr)
    raise
```

`run` returns `RunResult(value, json, stderr)`; `Context.eval` returns the decoded
value directly. `CliNotFoundError` is a `FileNotFoundError`, separate from guest
or sandbox errors. See [all exception types](../reference/python.md).

## Asyncio

```python
import asyncio
import sugarbun

async def main():
    result = await sugarbun.run_async("hello.ts", args={"name": "Ada"})
    assert result.value == {"greeting": "Hello, Ada!"}
    ctx = sugarbun.AsyncContext()
    assert await ctx.eval("2 * 3") == 6

asyncio.run(main())
```

Cancellation terminates the CLI/worker. SugarBun creates no implicit pool or
concurrency cap: use an application semaphore for fan-out. Guest execution
limits do not replace host limits on submitted source, artifacts or callback
work. See [deployment](deployment.md).

## Inspect and store a toolkit

```python
import sugarbun

source = "export function add(a: number, b: number): number { return a + b; }"
preview = sugarbun.inspect_source(source)
assert preview.ok, preview.diagnostics
artifact = sugarbun.bundle_source(source, toolkit=True)
artifact.write("math.sugar")
assert artifact.bytes
with sugarbun.Worker.spawn() as worker:
    worker.load(artifact)
    result = worker.call("add", {"a": 2, "b": 3}, timeout_s=5)
    assert result.value == 5
```

Inspection returns diagnostics even for compatibility/type extraction errors;
check `.ok` before presenting tools. `inspect` can still raise for usage, I/O or
process failures. Artifact hashes are conveniences, not authenticated claims.
See [worker lifecycle](workers.md), [host calls](host-calls.md), and the
[Python reference](../reference/python.md) for complete signatures.

## Inspection diagnostics

Inspection errors are data when the inspector can produce a report. This
invalid toolkit uses a default export, which is not a named tool:

```python
import sugarbun

preview = sugarbun.inspect_source("export default function () { return 1; }")
assert not preview.ok
assert any(item.severity == "error" for item in preview.diagnostics)
```
