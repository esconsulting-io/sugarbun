"""Binary host calls and host streams from Python."""

import array
import asyncio
import time

import pytest

import sugarbun

SOURCE = """
export async function rev(values: number[]) {
  const f = new Float32Array(values);
  const { value, bytes } = await sugarbun.hostCallBytes("rev", { n: f.length }, f);
  return { value, back: Array.from(new Float32Array(bytes.buffer)) };
}

export async function plain() {
  try { return await sugarbun.hostCall("rev", {}, new Uint8Array([1, 2, 3, 4])); }
  catch (e) { return { error: e.message }; }
}

export async function upload(parts: number, size: number) {
  const s = sugarbun.hostStream("sum", { parts });
  const w = s.writable.getWriter();
  for (let i = 0; i < parts; i++) await w.write(new Uint8Array(size).fill(i % 251));
  await w.close();
  return await s.result;
}

export async function download(count: number) {
  const s = sugarbun.hostStream("frames", { count });
  await s.writable.close();
  let total = 0, chunks = 0;
  for await (const c of s.readable) { total += c.length; chunks++; }
  return { total, chunks, result: await s.result };
}

export async function echo(text: string) {
  const s = sugarbun.hostStream("echo", null);
  const w = s.writable.getWriter();
  await w.write(text);
  await w.close();
  const out = [];
  for await (const c of s.readable) out.push(new TextDecoder().decode(c));
  return { out: out.join(""), result: await s.result };
}

export async function abort() {
  const s = sugarbun.hostStream("abort", null);
  const w = s.writable.getWriter();
  await w.write(new Uint8Array([7]));
  await w.abort("stop");
  try { await s.result; return "resolved"; } catch (e) { return e.message; }
}
"""


def host_call(name, payload, data=None):
    if data is None:
        return payload
    floats = array.array("f")
    floats.frombytes(data)
    floats.reverse()
    return sugarbun.HostAnswer({"n": payload.get("n"), "got": len(data)}, floats.tobytes())


def host_stream(name, payload, stream):
    if name == "sum":
        n, total = 0, 0
        for chunk in stream:
            assert len(chunk) <= sugarbun.STREAM_CHUNK
            n += len(chunk)
            total += sum(chunk)
        return {"bytes": n, "sum": total}
    if name == "frames":
        assert stream.read() is None
        for i in range(payload["count"]):
            stream.write(bytes([i % 256]) * 100_000)
        return {"sent": payload["count"]}
    if name == "echo":
        text = b"".join(stream)
        stream.write(text.upper())
        return len(text)
    if name == "abort":
        first = stream.read()
        try:
            stream.read()
        except sugarbun.StreamError as e:
            raise RuntimeError(f"{first!r} then {e}")
        return "no error"
    raise LookupError(name)


@pytest.fixture(scope="module")
def worker():
    with sugarbun.Worker.spawn() as w:
        w.load_source(SOURCE)
        yield w


def call(w, export, args=None, **kw):
    return w.call(export, args or {}, host_call=host_call, host_stream=host_stream, timeout_s=30, **kw).value


def test_bytes_round_trip_as_float32(worker):
    out = call(worker, "rev", {"values": [1.5, -2.0, 3.25]})
    assert out == {"value": {"n": 3, "got": 12}, "back": [3.25, -2.0, 1.5]}


def test_two_argument_handlers_refuse_bytes(worker):
    out = worker.call("plain", {}, host_call=lambda name, payload: payload).value
    assert "does not accept bytes" in out["error"]
    # A bytes answer to a plain hostCall is refused by the guest.
    out = call(worker, "plain")
    assert "hostCallBytes" in out["error"]


def test_guest_streams_past_the_body_cap(worker):
    parts, size = 30, 100_000
    out = call(worker, "upload", {"parts": parts, "size": size})
    assert out == {"bytes": parts * size, "sum": sum((i % 251) * size for i in range(parts))}


def test_host_streams_to_the_guest(worker):
    out = call(worker, "download", {"count": 25})
    assert out["total"] == 25 * 100_000
    assert out["result"] == {"sent": 25}


def test_both_directions_and_text(worker):
    assert call(worker, "echo", {"text": "hello stream"}) == {"out": "HELLO STREAM", "result": 12}


def test_guest_abort_reaches_the_host(worker):
    out = call(worker, "abort")
    assert out == "b'\\x07' then the guest aborted the stream"


def test_no_stream_handler(worker):
    out = worker.call("abort", {}, timeout_s=10).value
    assert "no host_stream handler" in out


def test_a_slow_reader_does_not_buffer_everything():
    # The host reads slowly; the guest can only get a window ahead.
    src = """
    export async function flood() {
      const s = sugarbun.hostStream("slow", null);
      const w = s.writable.getWriter();
      let done = 0;
      const writes = (async () => {
        for (let i = 0; i < 10; i++) { await w.write(new Uint8Array(65536)); done++; }
        await w.close();
      })();
      await new Promise((r) => setTimeout(r, 400));
      const early = done;
      await writes;
      return { early, result: await s.result };
    }
    """

    def slow(name, payload, stream):
        time.sleep(1.0)
        return sum(1 for _ in stream)

    with sugarbun.Worker.spawn() as w:
        w.load_source(src)
        out = w.call("flood", {}, host_stream=slow, timeout_s=20).value
    # Four chunks in serve's window plus four in Python's.
    assert out["early"] <= 2 * sugarbun.STREAM_WINDOW
    assert out["result"] == 10


def test_async_worker_streams():
    async def main():
        async with await sugarbun.AsyncWorker.spawn() as w:
            await w.load_source(SOURCE)
            a = (await w.call("echo", {"text": "async"}, host_stream=host_stream)).value
            b = (await w.call("rev", {"values": [1.0, 2.0]}, host_call=host_call)).value
            return a, b

    a, b = asyncio.run(main())
    assert a == {"out": "ASYNC", "result": 5}
    assert b["back"] == [2.0, 1.0]


def test_open_streams_cannot_starve_host_calls_or_other_workers():
    # Guests that leave streams open hold their own worker's stream slots
    # until their deadline. Host calls keep their own slots, other workers
    # keep theirs, and a call opens at most two streams.
    src = """
    export async function hold() {
      sugarbun.hostStream("hold", null);
      sugarbun.hostStream("hold", null);
      let third = "opened";
      try { sugarbun.hostStream("hold", null); } catch (e) { third = e.message; }
      await new Promise((r) => setTimeout(r, 3000));
      return third;
    }
    export async function ask() { return await sugarbun.hostCall("echo", 7); }
    export async function one() {
      const s = sugarbun.hostStream("hold", null);
      await s.writable.close();
      try { return await s.result; } catch (e) { return e.message; }
    }
    """
    import threading

    entered = threading.Semaphore(0)

    def holding(name, payload, stream):
        entered.release()
        for _ in stream:  # waits for as long as the guest keeps it open
            pass
        return "done"

    workers = [sugarbun.Worker.spawn() for _ in range(5)]
    try:
        for w in workers:
            w.load_source(src)
        results = [None] * 4

        def run(i):
            results[i] = workers[i].call("hold", {}, host_stream=holding, timeout_s=20).value

        threads = [threading.Thread(target=run, args=(i,)) for i in range(4)]
        for t in threads:
            t.start()
        for _ in range(8):  # eight handlers wait on guests
            assert entered.acquire(timeout=10)
        other = workers[4]
        assert other.call("ask", {}, host_call=lambda n, p: p, timeout_s=10).value == 7
        assert other.call("one", {}, host_stream=holding, timeout_s=10).value == "done"
        assert all(t.is_alive() for t in threads), "the held streams closed early"
        for t in threads:
            t.join(20)
        assert all("at most 2 host streams" in r for r in results), results
    finally:
        for w in workers:
            w.close()


def test_a_handler_that_outlives_its_call_holds_only_its_workers_slots():
    src = """
    export async function linger() {
      // The handler's first chunk shows it is running: a handler whose call
      // ended before it started is skipped and gives its slot back at once.
      const s = sugarbun.hostStream("linger", null);
      await s.readable.getReader().read();
      return "opened";
    }
    export async function one() {
      const s = sugarbun.hostStream("sum", null);
      await s.writable.close();
      try { return await s.result; } catch (e) { return e.message; }
    }
    """
    import threading

    release = threading.Event()

    def handler(name, payload, stream):
        if name == "linger":
            stream.write(b"started")
            release.wait(10)  # keeps running after its call ended
            return None
        return sum(len(c) for c in stream)

    with sugarbun.Worker.spawn() as busy, sugarbun.Worker.spawn() as other:
        busy.load_source(src)
        other.load_source(src)
        for _ in range(sugarbun.STREAM_SLOTS):
            assert busy.call("linger", {}, host_stream=handler, timeout_s=5).value == "opened"
        refused = busy.call("one", {}, host_stream=handler, timeout_s=5).value
        assert "this worker's 2 stream handlers have not returned" in refused
        assert other.call("one", {}, host_stream=handler, timeout_s=5).value == 0
        release.set()
        deadline = time.monotonic() + 5
        while (v := busy.call("one", {}, host_stream=handler, timeout_s=5).value) != 0:
            assert time.monotonic() < deadline, v
            time.sleep(0.02)
