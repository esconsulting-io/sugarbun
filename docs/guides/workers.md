# Workers

A warm worker keeps a process for repeated calls of one bundle. By default each
call gets a fresh JavaScript context: module globals do not persist. A process
is not reset to pristine OS state between calls. Treat one worker as belonging
to one trusted session/tenant and bundle; do not share it across hostile users.

```python
import sugarbun

with sugarbun.Worker.spawn() as worker:
    worker.load_source("export function twice(n: number) { return n * 2; }")
    assert worker.call("twice", {"n": 4}).value == 8
```

```python
import asyncio
import sugarbun

async def main():
    async with await sugarbun.AsyncWorker.spawn() as worker:
        await worker.load_source("export function twice(n: number) { return n * 2; }")
        result = await worker.call("twice", {"n": 4})
        assert result.value == 8

asyncio.run(main())
```

A worker binds to the loaded bundle hash. Spawn another worker to use another
bundle. Calls are serialized per worker; SugarBun provides no automatic pool.
`kill()` terminates a worker; `close()` shuts it down and reaps it. Always close
workers with context managers or `finally`. Do not rely on finalizers.

## Stateful mode

`Worker.spawn(stateful=True)` (or async equivalent) keeps module state and
`globalThis` between calls. `load_source(source, toolkit=False)` loads a default
export; `call(None, args)` invokes it. Use this for expensive initialization
only within a single trusted session. Close and respawn between users. Revoking
a grant cannot erase secrets already stored in module state.

## Grants, failures and deadlines

Load-time grants are defaults. Omitting a call override inherits them;
`allow_net=[]` replaces network grants with none. An override replaces its
category, rather than merging. Environment values are refreshed per call.
Memory and CPU policy belongs to the worker lifetime; wall time is per call.

Timeout, memory kill, crash or malformed protocol makes the worker unusable;
spawn and reload a new one. A guest exception or non-JSON result generally
fails that call without killing the worker. Check `alive` and handle
`SugarbunError`; never retry a state-changing operation blindly.

Host callback work runs in the host and needs its own bounds. See
[host operations](host-calls.md), [security](../security.md), and the
[Python API](../reference/python.md) for current scheduler/cancellation details.
