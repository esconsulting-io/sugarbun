# Serve protocol

The JSON-lines transport is an **internal, pre-1.0, version-coupled integration
surface**, not a separately versioned public RPC API. Prefer matching Python
bindings or C ABI. If implementing a client, pin it to the same CLI revision,
check the ready `sugarbun` version and run protocol tests on upgrade. The CLI
help does not promise compatibility across releases.

Each stdin request and stdout response is one UTF-8 JSON object followed by a
newline. Do not mix logs into stdout. Start `sugarbun serve`; it emits:

```json
{"ready":true,"worker_pid":123,"sugarbun":"VERSION","memory_limit":"watchdog","stateful":false}
```

Illustrative exchange (replace the path with a real toolkit):

```json
{"op":"load","path":"math.sugar","allow_net":[]}
{"ok":true,"hash":"SHA256","tools":[]}
{"op":"call","export":"add","args":{"a":2,"b":3},"timeout_s":5}
{"ok":true,"value":5,"stderr":"","wall_ms":1.2}
{"op":"close"}
```

Load accepts `path`, inline artifact text `sugar`, or source text `source` with
optional `name` and `modules` mapping. `toolkit:false` selects a default-export
bundle, then omit `export` in call. One worker binds to one bundle hash.
Load grants default empty; omitted call grants inherit, present lists replace.
Grant keys are allow_net, allow_env, allow_read, allow_write, allow_private_net,
allow_private_hosts and ca_certs. Start `serve` with `--max-write-mb` to change
the per-call write budget. Execute one call at a time.

During a call, zero or more host requests may arrive before the final result:

```json
{"host_call":{"id":1,"name":"order_status","payload":{"order_id":"order-1"}}}
{"op":"host_result","id":1,"ok":true,"value":{"status":"shipped"}}
```

Authorize the request before answering. Use its exact ID, answer once, and
never reuse a reply for a later call. Errors use `ok:false` and `error` in a
host_result. Host payload/reply sizes obey the body cap. An expired call drops
late replies. Do not block protocol reads while doing host work.

Binary data travels as standard base64. A host call the guest made with bytes
carries a `bytes` field, and a `host_result` may carry one too; the guest
receives answer bytes only through `sugarbun.hostCallBytes`:

```json
{"host_call":{"id":2,"name":"onnx.infer","payload":{"shape":[1,3]},"bytes":"AACAPwAAAEAAAEBA"}}
{"op":"host_result","id":2,"ok":true,"value":{"shape":[1,3]},"bytes":"AABAQAAAAEAAAIA/"}
```

A `sugarbun.hostStream(name, payload)` opens with a `host_stream` line. Until
the `host_result` for that id, chunks flow both ways as base64 lines, each
decoding to at most 64 KiB:

```json
{"host_stream":{"id":3,"name":"audio.classify","payload":{"rate":16000}}}
{"stream_chunk":{"id":3,"data":"..."}}
{"op":"stream_ack","id":3}
{"stream_end":{"id":3}}
{"op":"stream_chunk","id":3,"data":"..."}
{"stream_credit":{"id":3,"n":1}}
{"op":"host_result","id":3,"ok":true,"value":{"label":"speech"}}
```

`stream_chunk` lines from serve are what the guest wrote; acknowledge each one
with `stream_ack` once consumed. serve sends at most four chunks more than you
have acknowledged. `stream_end` means the guest closed its side;
`stream_error` (with `error`) means it aborted, or that your own chunk was
refused. Your `stream_chunk` lines go to the guest; start with four chunks of
credit and send one more per `stream_credit`. A chunk past your credit is
dropped with a `stream_error`. The `host_result` is delivered after your chunks
before it, ends the guest's readable side, and may not carry bytes. A call
opens at most two streams. serve prints no line about a stream after the
call's final result.

A command failure returns `ok:false`, `exit_code`, `error`, `stderr`, `alive`.
When alive is false the process exits; respawn rather than reusing it. EOF closes
the worker. Malformed input, oversized frames and worker crashes are fatal or
produce errors; clients must handle EOF even without a final JSON message.
Bound line lengths before decoding, terminate/reap on cancellation, and never
allow an unauthenticated remote caller direct access to this host protocol.
