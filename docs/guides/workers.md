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

The difference is visible without dependencies:

```python
import sugarbun

source = "let count = 0; export default function () { return ++count; }"
for stateful, expected in [(False, [1, 1]), (True, [1, 2])]:
    with sugarbun.Worker.spawn(stateful=stateful) as worker:
        worker.load_source(source, toolkit=False)
        assert [worker.call(None).value, worker.call(None).value] == expected
```

## Grants, failures and deadlines

Load-time grants are defaults. Omitting a call override inherits them;
`allow_net=[]` replaces network grants with none. An override replaces its
category, rather than merging. Environment values are refreshed per call.
Memory and CPU policy belongs to the worker lifetime; wall time is per call.

Replacing read grants affects new broker admissions only. Already admitted reads
keep their earlier grants; a successful call does not drain or cancel them. A
native-compromised worker can send an early result and receive an earlier read
reply during a later call. Grant replacement cannot revoke delivered data or
provide isolation between untrusted callers. Close and respawn between callers;
see the [file-broker threat model](../security.md#files-and-preparation).

Timeout, memory kill, crash or malformed protocol makes the worker unusable;
spawn and reload a new one. A guest exception or non-JSON result generally
fails that call without killing the worker. Check `alive` and handle
`SugarbunError`; never retry a state-changing operation blindly.

Host callback work runs in the host and needs its own bounds. See
[host operations](host-calls.md), [security](../security.md), and the
[Python API](../reference/python.md) for callback timing and cancellation details.

## Grant replacement and respawn

This offline program demonstrates inheritance, an explicit empty override and
recovery after a worker is killed. Application code must decide whether retrying
a real operation is safe; this pure lookup has no external side effect.

```python
import os
import sugarbun

os.environ["SUGARBUN_DEMO"] = "hello"
source = 'export function read() { return sugarbun.env.get("SUGARBUN_DEMO"); }'
with sugarbun.Worker.spawn() as worker:
    worker.load_source(source, allow_env=["SUGARBUN_DEMO"])
    assert worker.call("read").value == "hello"
    assert worker.call("read", allow_env=[]).value is None
    assert worker.call("read").value == "hello"
    worker.kill()
    assert not worker.alive
    try:
        worker.call("read")
    except sugarbun.SandboxError:
        pass
    else:
        raise AssertionError("dead worker was reused")
with sugarbun.Worker.spawn() as replacement:
    replacement.load_source(source)
    assert replacement.call("read").value is None
```
