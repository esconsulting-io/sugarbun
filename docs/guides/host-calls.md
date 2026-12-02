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

## Deadlines and cancellation

Payloads and replies must be JSON and fit the body limit; at most eight host
requests wait per guest call. Callback failures reject the guest promise.
Guest deadlines terminate the worker and discard late replies. They cannot
undo host-side effects or forcibly interrupt arbitrary synchronous host code.
Use service/client deadlines and cancellation-aware operations. Async handlers
should cooperate with cancellation; do not block the event loop.

Python runs a synchronous handler on the thread that is reading the call's
result, and awaits an async handler on the caller's event loop. The call's
timeout keeps counting while the handler runs, and the call cannot finish
until the handler returns, so a slow handler delays the result. If the call
timed out meanwhile, the late reply is discarded. A timed-out synchronous
callback may still finish later; it provides neither host process nor host
memory isolation. In Rust/C, the dispatch callback must not block for long:
copy borrowed data, hand the work to your own bounded executor and answer with
`sugarbun_host_reply_send` (or the Rust reply handle) exactly once, now or later.
No runtime can make an arbitrary trusted callback safe.

Returning a token to the guest transfers possession: it can be logged,
returned to a caller, used with granted APIs or retained in stateful memory.
Prefer narrow operations that retain credentials in the host.
