# Authorized host operations

`sugarbun.hostCall(name, payload)` asks the trusted host to perform an operation
while a warm worker call is running. It is not a permission grant, a credential
vault, or an RPC authorization system. The application must validate the name,
payload and current authenticated session before doing work.

The following offline example returns an order summary for one fixed host-side
session. Save the Python block as `host_calls.py`. A real service would obtain
`session_customer` from its authentication layer, never from guest arguments.
Its database credential stays in the host; only the filtered summary returns.

```python
import sugarbun

ORDERS = {"order-1": {"customer": "customer-a", "status": "shipped"},
          "order-2": {"customer": "customer-b", "status": "processing"}}

def handler_for(session_customer):
    def handle(name, payload):
        if name != "order_status":
            raise PermissionError("operation denied")
        if not isinstance(payload, dict) or set(payload) != {"order_id"}:
            raise ValueError("expected only order_id")
        order_id = payload["order_id"]
        if not isinstance(order_id, str) or len(order_id) > 64:
            raise ValueError("invalid order_id")
        order = ORDERS.get(order_id)
        if order is None or order["customer"] != session_customer:
            raise PermissionError("order unavailable")
        return {"status": order["status"]}
    return handle

SOURCE = """
export async function status(order_id: string) {
  return await sugarbun.hostCall("order_status", {order_id});
}
"""

if __name__ == "__main__":
    with sugarbun.Worker.spawn() as worker:
        worker.load_source(SOURCE)
        result = worker.call("status", {"order_id": "order-1"},
                             host_call=handler_for("customer-a"), timeout_s=5)
        assert result.value == {"status": "shipped"}
        try:
            worker.call("status", {"order_id": "order-2"},
                        host_call=handler_for("customer-a"), timeout_s=5)
        except sugarbun.GuestError:
            pass
        else:
            raise AssertionError("cross-session request was accepted")
```

The guest cannot choose the authenticated customer. Unknown operations, extra
fields and another customer's order are rejected. Production callbacks should
also bound database/network time, result size and concurrency, redact errors,
and make retry behavior explicit. Host network clients need their own outbound
policy; guest fetch grants do not constrain callback code.

Callback results must be JSON values with finite numbers. Python rejects
`NaN` and positive or negative infinity, including nested values, as a
catchable host-call error; the worker remains available for subsequent calls.
This also applies to the JSON value in a `HostAnswer`.

## Bytes and streams

A host call may carry binary data next to its JSON payload, in both
directions. In Python, a handler with a third parameter receives the guest's
bytes, and returning `sugarbun.HostAnswer(value, data)` answers with bytes,
which the guest reads through `sugarbun.hostCallBytes`. A two-parameter
handler keeps working: a guest call that attaches bytes is refused with an
error instead.

```python
import array
import sugarbun

SOURCE = """
export async function double(values: number[]) {
  const { value, bytes } = await sugarbun.hostCallBytes(
    "double", { n: values.length }, new Float32Array(values));
  return { value, out: Array.from(new Float32Array(bytes.buffer)) };
}
export async function total(parts: number) {
  const s = sugarbun.hostStream("total", null);
  const w = s.writable.getWriter();
  for (let i = 0; i < parts; i++) await w.write(new Uint8Array(100_000).fill(1));
  await w.close();
  return await s.result;
}
"""

def host_call(name, payload, data=None):
    if name != "double" or data is None or len(data) != 4 * payload["n"]:
        raise PermissionError("operation denied")
    floats = array.array("f", data)
    return sugarbun.HostAnswer({"n": len(floats)}, array.array("f", (2 * x for x in floats)).tobytes())

def host_stream(name, payload, stream):
    if name != "total":
        raise PermissionError("stream denied")
    return sum(len(chunk) for chunk in stream)

if __name__ == "__main__":
    with sugarbun.Worker.spawn() as worker:
        worker.load_source(SOURCE)
        r = worker.call("double", {"values": [1.5, 2]}, host_call=host_call, timeout_s=5)
        assert r.value == {"value": {"n": 2}, "out": [3.0, 4.0]}
        r = worker.call("total", {"parts": 30}, host_stream=host_stream, timeout_s=10)
        assert r.value == 3_000_000  # past the 1 MiB body cap
```

A stream carries data that is larger than the body cap or arrives in pieces.
Iterating a `HostStream` yields the guest's chunks (at most 64 KiB each), and
`write(data)` sends bytes to the guest's `readable`. The handler's return
value settles the guest's `result`. Each direction holds at most four chunks
waiting, so a slow handler slows the guest instead of buffering everything.

A call may have at most two streams open. A `host_stream` handler holds a
slot until it returns, and the guest decides how long that is: it can leave a
stream open until the call's deadline. So stream handlers do not share the
eight host-call slots or a process-wide pool: each worker has two stream
slots of its own. A guest that leaves its streams open delays only its own
worker's streams, never another worker's streams or anyone's host calls. A
handler that keeps running after its call ended keeps its slot, and that
worker refuses new streams until it returns, so stop waiting when
`stream.cancelled` turns true.

Bytes the guest sends are untrusted input that your host parses outside the
sandbox and its memory cap. Accept only the formats you need, check declared
sizes before decoding, and prefer decoding untrusted media in the guest or in a
separate limited process: a decoder bug in the host is a bug in the host.

In Rust, implement `HostHandler::call_bytes` and `HostHandler::stream`, or use
`HostExecutor::with_bytes` and `with_streams`. `HostStream` is `Send + Sync`,
so one thread can `recv` while another `send`s, and `finish` answers it. A
plain `HostHandler::stream` runs on the supervisor thread: move the stream to
a thread of your own before you `recv` or `send`, or the call waits until its
deadline. `with_streams` does that for you, within its stream pool. The
C ABI does not deliver bytes or streams yet: a guest call that uses them is
refused, and JSON host calls are unchanged.

[The SqueezeNet example](../../examples/onnx-squeezenet/README.md) uses both to
run ONNX inference in the host for a sandboxed tool.

## Deadlines and cancellation

Payloads and replies must be JSON and fit the body limit; at most eight host
requests wait per guest call. Callback failures reject the guest promise.
Guest deadlines terminate the worker and discard late replies. They cannot
undo host-side effects or forcibly interrupt arbitrary synchronous host code.
Use service/client deadlines and cancellation-aware operations. Async handlers
should cooperate with cancellation; do not block the event loop.

The Python scheduler bounds outstanding callbacks to eight process-wide daemon
threads, with no queue. Synchronous handlers must be thread-safe. Async awaitables
run on the caller event loop and must cooperate with cancellation. Permits stay
held until work actually finishes. A saturated scheduler fails
closed instead of creating unbounded threads. A timed-out synchronous callback
may still finish later. On a GIL-enabled Python interpreter, a blocking native
extension that holds the GIL can also stall Python timeout/result-handling
threads. Callback threads provide neither host process nor host memory isolation. In Rust/C, the low-level dispatch callback must return
promptly: copy borrowed data before dispatching to your bounded executor and
send each reply exactly once. Rust HostExecutor provides an owned bounded scheduler; HostReply.deadline()
and is_cancelled() let work cooperate. The borrowed HostHandler and C dispatch
callbacks can still delay the caller if they block. No runtime can make an arbitrary trusted callback safe.

Returning a token to the guest transfers possession: it can be logged,
returned to a caller, used with granted APIs or retained in stateful memory.
Prefer narrow operations that retain credentials in the host.
